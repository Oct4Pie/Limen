//! Read only the QCOW2 v2 metadata subset emitted by pinned e2image 1.47.4.
//! This isn't a VM image backend. Restore represented blocks without truncating
//! the player's raw disk; absent clusters never mean zero game data. e2image
//! omits zero metadata, so fixed bitmap/inode-table ranges are saved
//! separately.

use crate::setup_control::SetupControl;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, os::unix::fs::FileExt, path::Path};

pub(crate) const LIMIT: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ZeroRange {
    offset: u64,
    length: u64,
}

fn read<const N: usize>(file: &File, offset: u64) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    file.read_exact_at(&mut bytes, offset)?;
    Ok(bytes)
}
fn le32(bytes: &[u8], offset: usize) -> u64 {
    u64::from(u32::from_le_bytes(
        bytes[offset..offset + 4].try_into().expect("fixed field"),
    ))
}
fn le16(bytes: &[u8], offset: usize) -> u64 {
    u64::from(u16::from_le_bytes(
        bytes[offset..offset + 2].try_into().expect("fixed field"),
    ))
}

/// Fixed metadata whose all-zero blocks e2image may omit. Refuse layouts this
/// narrowly scoped restorer hasn't implemented, before publishing any intent.
pub(crate) fn zero_ranges(disk: &Path) -> Result<Vec<ZeroRange>> {
    let file = File::open(disk)?;
    let disk_size = file.metadata()?.len();
    let sb = read::<1024>(&file, 1024)?;
    let feature = le32(&sb, 96);
    if le16(&sb, 56) != 0xef53 || feature & 0x10 != 0 || le32(&sb, 24) > 6 {
        bail!("runtime updates require ext4 without meta_bg metadata layout");
    }
    let block = 1024_u64 << le32(&sb, 24);
    let blocks = le32(&sb, 4)
        | if feature & 0x80 != 0 {
            le32(&sb, 336) << 32
        } else {
            0
        };
    let first = le32(&sb, 20);
    let per_group = le32(&sb, 32);
    let inode_bytes = le32(&sb, 40)
        .checked_mul(le16(&sb, 88))
        .context("inode table overflow")?;
    let inode_blocks = inode_bytes.div_ceil(block);
    let desc_size = if feature & 0x80 != 0 {
        le16(&sb, 254)
    } else {
        32
    };
    if per_group == 0
        || blocks <= first
        || !(32..=64).contains(&desc_size)
        || inode_bytes == 0
        || blocks
            .checked_mul(block)
            .is_none_or(|size| size > disk_size)
    {
        bail!("unsupported ext4 metadata geometry");
    }
    let groups = (blocks - first).div_ceil(per_group);
    if groups > 65536 {
        bail!("too many ext4 groups for bounded metadata recovery");
    }
    let mut ranges = Vec::new();
    let mut total = 0_u64;
    for group in 0..groups {
        let offset = (first + 1) * block + group * desc_size;
        let mut desc = [0; 64];
        file.read_exact_at(&mut desc[..usize::try_from(desc_size)?], offset)?;
        for (low, high, count) in [(0, 32, 1), (4, 36, 1), (8, 40, inode_blocks)] {
            let start = le32(&desc, low)
                | if desc_size == 64 {
                    le32(&desc, high) << 32
                } else {
                    0
                };
            if start == 0 || start.checked_add(count).is_none_or(|end| end > blocks) {
                bail!("invalid ext4 metadata range");
            }
            let length = count * block;
            total = total
                .checked_add(length)
                .context("metadata size overflow")?;
            if total > LIMIT {
                bail!("filesystem metadata exceeds the 4 GiB update limit");
            }
            ranges.push(ZeroRange {
                offset: start * block,
                length,
            });
        }
    }
    ranges.sort_by_key(|range| range.offset);
    if ranges
        .windows(2)
        .any(|p| p[0].offset + p[0].length > p[1].offset)
    {
        bail!("overlapping ext4 metadata ranges");
    }
    Ok(ranges)
}

struct MetadataImage {
    block: u64,
    virtual_size: u64,
    represented: BTreeMap<u64, u64>,
}

fn image_plan(file: &File, disk_size: u64) -> Result<MetadataImage> {
    let header = read::<72>(file, 0)?;
    let be32 = |at| u32::from_be_bytes(header[at..at + 4].try_into().expect("fixed field"));
    let be64 = |at| u64::from_be_bytes(header[at..at + 8].try_into().expect("fixed field"));
    let bits = be32(20);
    if &header[..4] != b"QFI\xfb"
        || be32(4) != 2
        || be64(8) != 0
        || be32(16) != 0
        || !(10..=16).contains(&bits)
        || be64(24) == 0
        || be64(24) > disk_size
        || be32(32) != 0
        || be32(60) != 0
        || be64(64) != 0
    {
        bail!("unsupported saved filesystem metadata image");
    }
    let length = file.metadata()?.len();
    if length > LIMIT {
        bail!("metadata image exceeds its limit");
    }
    let block = 1_u64 << bits;
    let virtual_size = be64(24);
    let l1_count = u64::from(be32(36));
    let l1_offset = be64(40);
    let covered = block
        .checked_mul(block / 8)
        .context("metadata geometry overflow")?;
    if l1_count != virtual_size.div_ceil(covered) || l1_count > 1024 * 1024 {
        bail!("invalid metadata L1 size");
    }
    let checked_offset = |entry: u64, size: u64| -> Result<u64> {
        // e2image emits uncompressed clusters; reject every other flag/format.
        let offset = entry & !(1_u64 << 63);
        if offset == 0
            || !offset.is_multiple_of(block)
            || offset.checked_add(size).is_none_or(|end| end > length)
        {
            bail!("invalid saved metadata cluster");
        }
        Ok(offset)
    };
    checked_offset(l1_offset, l1_count * 8)?;
    let mut represented = BTreeMap::new();
    let mut total_tables = 0_u64;
    for l1 in 0..l1_count {
        let entry = u64::from_be_bytes(read::<8>(file, l1_offset + l1 * 8)?);
        if entry == 0 {
            continue;
        }
        total_tables += block;
        if total_tables > LIMIT {
            bail!("metadata tables exceed their size limit");
        }
        let l2 = checked_offset(entry, block)?;
        let mut table = vec![0; usize::try_from(block)?];
        file.read_exact_at(&mut table, l2)?;
        for (index, bytes) in table.as_chunks::<8>().0.iter().enumerate() {
            let entry = u64::from_be_bytes(*bytes);
            if entry == 0 {
                continue;
            }
            let source = checked_offset(entry, block)?;
            let destination = l1 * covered + u64::try_from(index)? * block;
            if destination
                .checked_add(block)
                .is_none_or(|end| end > virtual_size)
            {
                bail!("metadata writes beyond disk");
            }
            represented.insert(destination, source);
            if u64::try_from(represented.len())? * block > LIMIT {
                bail!("metadata restore exceeds its limit");
            }
        }
    }
    if !represented.contains_key(&(1024 / block * block)) {
        bail!("saved metadata lacks superblock cluster");
    }
    Ok(MetadataImage {
        block,
        virtual_size,
        represented,
    })
}

pub(crate) fn validate(image: &Path, disk_size: u64) -> Result<()> {
    image_plan(&File::open(image)?, disk_size)?;
    Ok(())
}

/// The caller holds an active exclusive disk lease and has checked image hash.
/// Every write is repeatable after a second interruption, including restoration.
pub(crate) fn restore(
    image: &Path,
    disk: &Path,
    zeros: &[ZeroRange],
    control: &SetupControl,
) -> Result<()> {
    let source = File::open(image)?;
    let target = File::options().read(true).write(true).open(disk)?;
    let size = target.metadata()?.len();
    let plan = image_plan(&source, size)?;
    let mut total = 0_u64;
    for range in zeros {
        total = total
            .checked_add(range.length)
            .context("metadata range overflow")?;
        if range.offset % plan.block != 0
            || range.length % plan.block != 0
            || total > LIMIT
            || range
                .offset
                .checked_add(range.length)
                .is_none_or(|end| end > plan.virtual_size)
        {
            bail!("invalid zero metadata range");
        }
    }
    let mut buffer = vec![0; usize::try_from(plan.block)?];
    let mut existing = buffer.clone();
    for range in zeros {
        for at in (range.offset..range.offset + range.length).step_by(usize::try_from(plan.block)?)
        {
            if plan.represented.contains_key(&at) {
                continue;
            }
            control.check_cancelled()?;
            target.read_exact_at(&mut existing, at)?;
            if existing != buffer {
                target.write_all_at(&buffer, at)?;
            }
            #[cfg(test)]
            if control.injects_interruptions() {
                control.checkpoint("zero metadata block restored")?;
            }
        }
    }
    for (at, from) in plan.represented {
        control.check_cancelled()?;
        source.read_exact_at(&mut buffer, from)?;
        target.read_exact_at(&mut existing, at)?;
        if existing != buffer {
            target.write_all_at(&buffer, at)?;
        }
        #[cfg(test)]
        if control.injects_interruptions() {
            control.checkpoint("saved metadata block restored")?;
        }
    }
    target.sync_all()?;
    control.checkpoint("filesystem metadata restored")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn image() -> Vec<u8> {
        let mut data = vec![0; 5 * 4096];
        data[..4].copy_from_slice(b"QFI\xfb");
        data[4..8].copy_from_slice(&2_u32.to_be_bytes());
        data[20..24].copy_from_slice(&12_u32.to_be_bytes());
        data[24..32].copy_from_slice(&(4 * 4096_u64).to_be_bytes());
        data[36..40].copy_from_slice(&1_u32.to_be_bytes());
        data[40..48].copy_from_slice(&4096_u64.to_be_bytes());
        data[4096..4104].copy_from_slice(&((1_u64 << 63) | 8192).to_be_bytes());
        data[8192..8200].copy_from_slice(&((1_u64 << 63) | 0x3000).to_be_bytes());
        data[8208..8216].copy_from_slice(&((1_u64 << 63) | 16384).to_be_bytes());
        data[12288..16384].fill(0x41);
        data[16384..].fill(0x42);
        data
    }

    #[test]
    fn metadata_restore_resumes_after_every_block_without_touching_game_data() {
        for fail_at in 0..=3 {
            let work = tempfile::tempdir().unwrap();
            let snapshot = work.path().join("metadata");
            let disk = work.path().join("disk");
            fs::write(&snapshot, image()).unwrap();
            fs::write(&disk, vec![0x7f; 4 * 4096]).unwrap();
            let zeros = [ZeroRange {
                offset: 4096,
                length: 4096,
            }];
            let error = restore(
                &snapshot,
                &disk,
                &zeros,
                &SetupControl::fail_at_checkpoint(fail_at),
            )
            .unwrap_err();
            assert!(error.to_string().contains("injected interruption"));
            restore(&snapshot, &disk, &zeros, &SetupControl::default()).unwrap();
            let after = fs::read(&disk).unwrap();
            assert_eq!(after.len(), 4 * 4096);
            assert_eq!(&after[..4096], vec![0x41; 4096]);
            assert_eq!(&after[4096..8192], vec![0; 4096]);
            assert_eq!(&after[8192..12288], vec![0x42; 4096]);
            assert_eq!(&after[12288..], vec![0x7f; 4096]);
        }
    }

    #[test]
    fn malformed_or_unsupported_metadata_never_starts_restoration() {
        let work = tempfile::tempdir().unwrap();
        let snapshot = work.path().join("metadata");
        let disk = work.path().join("disk");
        let original = vec![0x7f; 4 * 4096];
        fs::write(&disk, &original).unwrap();
        for (offset, value) in [(7, 3), (15, 1), (23, 63), (35, 1), (63, 1), (8192, 0x40)] {
            let mut data = image();
            data[offset] = value;
            fs::write(&snapshot, &data).unwrap();
            assert!(restore(&snapshot, &disk, &[], &SetupControl::default()).is_err());
            assert_eq!(fs::read(&disk).unwrap(), original);
        }
        fs::write(&snapshot, &image()[..8192]).unwrap();
        assert!(restore(&snapshot, &disk, &[], &SetupControl::default()).is_err());
        assert_eq!(fs::read(disk).unwrap(), original);
    }

    #[test]
    fn filesystem_metadata_can_restore_inside_a_larger_grown_backing_file() {
        let work = tempfile::tempdir().unwrap();
        let snapshot = work.path().join("metadata");
        let disk = work.path().join("disk");
        fs::write(&snapshot, image()).unwrap();
        fs::write(&disk, vec![0x7f; 5 * 4096]).unwrap();
        restore(&snapshot, &disk, &[], &SetupControl::default()).unwrap();
        let after = fs::read(disk).unwrap();
        assert_eq!(after.len(), 5 * 4096);
        assert_eq!(&after[4 * 4096..], vec![0x7f; 4096]);
    }
}
