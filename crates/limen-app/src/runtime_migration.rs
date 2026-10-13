//! Runtime 4 -> 5 updates an independent disk, never the original snapshot.
//!
//! Only runtime-owned paths are copied from the verified seed. Home directories,
//! /var (including Steam and Proton state), accounts, machine identity and host
//! preferences are outside this policy. A generation record selects the new disk
//! after verification; the old disk remains available for rollback.

use crate::{
    disk_store::{DiskStore, PreparedDisk, clone_or_copy},
    setup_control::{SetupControl, SetupProgress},
};
use anyhow::{Context, Result, bail};
use limen_disk_lease::{DiskAccess, DiskReuseState, DiskSession};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::{Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{NamedTempFile, tempdir_in};

const ROOTS: &[&str] = &[
    "/opt/limen",
    "/usr/local/bin",
    "/usr/local/sbin",
    "/usr/local/lib/limen",
    "/usr/local/share/limen",
    "/usr/sbin/limen-runtime-init",
    "/usr/share/fex-emu",
    "/usr/lib/aarch64-linux-gnu/fex-emu",
    "/usr/share/wine",
    "/usr/bin/FEX",
    "/usr/bin/FEXBash",
    "/usr/bin/FEXGetConfig",
    "/usr/bin/FEXOfflineCompiler",
    "/usr/bin/FEXServer",
    "/usr/bin/FEXServerManager",
    "/usr/bin/FEXpidof",
    "/usr/lib/aarch64-linux-gnu/libvulkan_virtio.so",
    "/usr/lib/aarch64-linux-gnu/libplank.so.1.0.0",
    "/usr/share/doc/libplank1/limen-build",
    "/usr/share/vulkan/icd.d/virtio_icd.json",
    "/etc/limen",
    "/etc/xdg/labwc",
    "/etc/xdg/waybar",
    "/etc/xdg/pcmanfm-qt/limen",
    "/etc/xdg/tint2/limen.tint2rc",
    "/etc/xdg/openbox/limen-menu.xml",
    "/etc/asound.conf",
    "/etc/skel/.config/picom",
    "/etc/skel/.config/pcmanfm/limen",
    "/etc/skel/.config/mimeapps.list",
    "/usr/share/backgrounds/limen",
    "/usr/share/themes/Limen",
    "/usr/share/themes/Limen-Retina",
    "/usr/share/applications/limen-settings.desktop",
    "/usr/share/applications/limen-steam.desktop",
    "/usr/share/applications/limen-browser.desktop",
    "/usr/share/applications/limen-files.desktop",
    "/usr/share/applications/limen-downloads.desktop",
    "/usr/share/applications/limen-terminal.desktop",
    "/usr/share/applications/limen-exe.desktop",
    // Runtimes 4 and 5 used the project's earlier name for the same paths.
    "/opt/asterion",
    "/usr/local/lib/asterion",
    "/usr/local/share/asterion",
    "/usr/sbin/asterion-runtime-init",
    "/usr/share/doc/libplank1/asterion-build",
    "/etc/asterion",
    "/etc/xdg/pcmanfm-qt/asterion",
    "/etc/xdg/tint2/asterion.tint2rc",
    "/etc/xdg/openbox/asterion-menu.xml",
    "/etc/skel/.config/pcmanfm/asterion",
    "/usr/share/backgrounds/asterion",
    "/usr/share/themes/Asterion",
    "/usr/share/themes/Asterion-Retina",
    "/usr/share/applications/asterion-settings.desktop",
    "/usr/share/applications/asterion-steam.desktop",
    "/usr/share/applications/asterion-browser.desktop",
    "/usr/share/applications/asterion-files.desktop",
    "/usr/share/applications/asterion-downloads.desktop",
    "/usr/share/applications/asterion-terminal.desktop",
    "/usr/share/applications/asterion-exe.desktop",
];

#[derive(Debug, Clone)]
pub struct MigrationTools {
    pub debugfs: PathBuf,
    pub e2fsck: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    File { sha256: String, mode: u32 },
    Symlink(PathBuf),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format_version: u32,
    source_runtime_version: String,
    target_runtime_version: String,
    source_sha256: String,
    seed_archive_sha256: String,
    migrated_sha256: String,
    changed_files: Vec<String>,
}

fn quote(path: &Path) -> Result<String> {
    let text = path.to_str().context("migration path isn't UTF-8")?;
    if text
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        bail!("unsupported character in migration path");
    }
    Ok(format!("\"{text}\""))
}

pub(crate) fn digest(path: &Path, control: &SetupControl) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0; 1024 * 1024];
    loop {
        control.check_cancelled()?;
        let size = file.read(&mut bytes)?;
        if size == 0 {
            break;
        }
        hash.update(&bytes[..size]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn debug(
    tools: &MigrationTools,
    disk: &Path,
    request: &str,
    control: &SetupControl,
) -> Result<String> {
    let output = control.run_filtered(
        Command::new(&tools.debugfs)
            .arg("-R")
            .arg(request)
            .arg(disk)
            .env("LC_ALL", "C"),
        None,
        expected_host_ownership_warning,
    )?;
    if !output.status.success() {
        bail!("migration image inspection failed");
    }
    if (request.starts_with("rdump ") || request.starts_with("dump "))
        && String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| !line.starts_with("debugfs ") && !line.trim().is_empty())
    {
        bail!(
            "runtime extraction reported an error: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8(output.stdout).context("invalid debugfs inspection output")
}

fn expected_host_ownership_warning(line: &str) -> bool {
    // Extracted host files stay owned by the app user. Guest payload ownership
    // is set explicitly when writing; there is no reason to chown host dumps.
    ["rdump", "dump_file"].iter().any(|command| {
        line.starts_with(&format!(
            "{command}: Operation not permitted while changing ownership of "
        ))
    })
}

fn check(tools: &MigrationTools, disk: &Path, control: &SetupControl) -> Result<()> {
    let output = control.run(
        // Full consistency checking, without proposing optional rewrites
        // which a read-only check must decline (and our verdict rejects).
        Command::new(&tools.e2fsck)
            .args(["-f", "-n", "-E", "no_optimize_extents"])
            .arg(disk),
        None,
    )?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() || !text.contains("Pass 5:") || !text.contains(" blocks") {
        bail!(
            "migration requires a clean, fully checked filesystem: {}",
            disk.display()
        );
    }
    // A clean exit alone can hide skipped checks; use the same diagnostic
    // rejection list as the existing recovery/image contracts.
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/ext4_verdict.json"))?;
    let lower = text.to_lowercase();
    if contract["reject"]
        .as_array()
        .context("invalid filesystem check contract")?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .any(|s| lower.contains(s))
    {
        bail!(
            "filesystem diagnostics reject migration: {}",
            disk.display()
        );
    }
    Ok(())
}

fn extract(tools: &MigrationTools, disk: &Path, tree: &Path, control: &SetupControl) -> Result<()> {
    fs::create_dir_all(tree)?;
    for root in ROOTS {
        control.check_cancelled()?;
        let guest = Path::new(root);
        let stat = debug(tools, disk, &format!("stat {}", quote(guest)?), control)?;
        if !stat.contains("Inode:") {
            continue;
        }
        let destination = tree.join(root.trim_start_matches('/'));
        fs::create_dir_all(
            destination
                .parent()
                .context("migration root has no parent")?,
        )?;
        if stat.contains("Type: directory") {
            debug(
                tools,
                disk,
                &format!(
                    "rdump {} {}",
                    quote(guest)?,
                    quote(destination.parent().unwrap())?
                ),
                control,
            )?;
        } else if stat.contains("Type: symlink") || stat.contains("Type: symbolic link") {
            let target = stat
                .lines()
                .find_map(|line| line.trim().strip_prefix("Fast link dest: "))
                .context("unsupported long symbolic link at migration root")?;
            symlink(target.trim_matches('"'), &destination)?;
        } else {
            debug(
                tools,
                disk,
                &format!("dump -p {} {}", quote(guest)?, quote(&destination)?),
                control,
            )?;
        }
        if destination.symlink_metadata().is_err() {
            bail!("could not extract runtime path {root}");
        }
    }
    Ok(())
}

fn entries(tree: &Path, control: &SetupControl) -> Result<BTreeMap<String, Entry>> {
    fn walk(
        base: &Path,
        path: &Path,
        output: &mut BTreeMap<String, Entry>,
        control: &SetupControl,
    ) -> Result<()> {
        for child in fs::read_dir(path)? {
            control.check_cancelled()?;
            let child = child?;
            let path = child.path();
            let metadata = fs::symlink_metadata(&path)?;
            let name = format!(
                "/{}",
                path.strip_prefix(base)?
                    .to_str()
                    .context("invalid runtime filename")?
            );
            quote(Path::new(&name))?;
            let entry = if metadata.is_dir() {
                Entry::Directory
            } else if metadata.file_type().is_symlink() {
                Entry::Symlink(fs::read_link(&path)?)
            } else if metadata.is_file() {
                Entry::File {
                    sha256: digest(&path, control)?,
                    mode: metadata.permissions().mode() & 0o7777,
                }
            } else {
                bail!("unsupported runtime inode {name}");
            };
            output.insert(name, entry);
            if metadata.is_dir() {
                walk(base, &path, output, control)?;
            }
        }
        Ok(())
    }
    let mut output = BTreeMap::new();
    walk(tree, tree, &mut output, control)?;
    Ok(output)
}

fn owned(name: &str) -> bool {
    ROOTS.iter().any(|root| {
        name == *root
            || name
                .strip_prefix(root)
                .is_some_and(|tail| tail.starts_with('/'))
    })
}

fn apply(
    tools: &MigrationTools,
    disk: &Path,
    source: &Path,
    old: &BTreeMap<String, Entry>,
    new: &BTreeMap<String, Entry>,
    control: &SetupControl,
) -> Result<Vec<String>> {
    let mut commands = String::new();
    let mut changed = Vec::new();
    for (name, entry) in new {
        // Extraction creates scaffolding parents; only directory creation is
        // allowed there. It must never replace a pre-existing symlink/file.
        if !owned(name) && *entry != Entry::Directory {
            bail!("unowned runtime path {name}");
        }
        let guest = quote(Path::new(name))?;
        if matches!(entry, Entry::Directory) {
            if owned(name) && old.get(name) == Some(entry) {
                continue;
            }
            // Verify every scaffolding ancestor inside the image, rather than
            // trusting host directories produced by rdump.
            let stat = debug(tools, disk, &format!("stat {guest}"), control)?;
            if stat.contains("Inode:") && !stat.contains("Type: directory") {
                bail!("migration ancestor isn't a directory: {name}");
            }
            if !stat.contains("Inode:") {
                writeln!(commands, "mkdir {guest}")?;
            }
            continue;
        }
        if old.get(name) == Some(entry) {
            continue;
        }
        if old
            .get(name)
            .is_some_and(|value| matches!(value, Entry::Directory))
        {
            bail!("runtime inode type changed at {name}; migration requires inspection");
        }
        changed.push(name.clone());
        if old.contains_key(name) {
            writeln!(commands, "rm {guest}")?;
        }
        match entry {
            Entry::File { mode, .. } => {
                writeln!(
                    commands,
                    "write {} {guest}\nset_inode_field {guest} mode 0{:o}\nset_inode_field {guest} uid 0\nset_inode_field {guest} gid 0",
                    quote(&source.join(name.trim_start_matches('/')))?,
                    0o100_000 | mode
                )?;
            }
            Entry::Symlink(target) => {
                writeln!(commands, "symlink {guest} {}", quote(target)?)?;
            }
            Entry::Directory => unreachable!(),
        }
    }
    let mut pending = String::new();
    let run_batch = |text: &str| -> Result<()> {
        let mut batch =
            NamedTempFile::new_in(source.parent().context("migration tree has no parent")?)?;
        batch.write_all(text.as_bytes())?;
        batch.flush()?;
        let output = control.run(
            Command::new(&tools.debugfs)
                .args(["-w", "-f"])
                .arg(batch.path())
                .arg(disk),
            None,
        )?;
        if !output.status.success() {
            bail!("runtime update failed");
        }
        Ok(())
    };
    for command in commands.split_inclusive('\n') {
        if pending.len() + command.len() > 16 * 1024 {
            run_batch(&pending)?;
            pending.clear();
        }
        pending.push_str(command);
    }
    if !pending.is_empty() {
        run_batch(&pending)?;
    }
    // debugfs can report individual failures with exit zero. Re-extraction and
    // comparison below checks every expected file and link, not its exit alone.
    Ok(changed)
}

fn exists_without_following(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Migrate the app-owned Runtime-4 snapshot using explicitly validated tools.
///
/// # Errors
/// Failure or cancellation preserves the selected original disk. A prepared
/// disk left after publication interruption is reusable only with a matching
/// source/seed/result receipt. No incomplete migration gets a Runtime-5 record.
pub fn migrate_4_to_5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    update_runtime5(disks, archive, tools, control, None)
}

/// Refresh Runtime 5 from a verified seed, retaining the selected disk for rollback.
/// The expected hash comes from the installed package's verified manifest.
///
/// # Errors
/// Rejects changed seeds, live/quarantined disks and incomplete prepared copies.
pub fn refresh_5(
    disks: &DiskStore,
    archive: &Path,
    expected_seed_sha256: &str,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    if disks.recorded_runtime_version()?.as_deref() != Some("5") {
        bail!("runtime refresh requires a recorded Runtime-5 machine");
    }
    control.check_cancelled()?;
    if disks.recorded_seed_sha256()?.as_deref() == Some(expected_seed_sha256) {
        return Ok(PreparedDisk::Existing(disks.default_disk_path()));
    }
    if digest(archive, control)? != expected_seed_sha256 {
        bail!("runtime refresh seed doesn't match the verified package");
    }
    update_runtime5(disks, archive, tools, control, Some(expected_seed_sha256))
}

#[allow(clippy::too_many_lines)]
fn update_runtime5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
    refresh_seed: Option<&str>,
) -> Result<PreparedDisk> {
    let source_version = if refresh_seed.is_some() { "5" } else { "4" };
    if disks.recorded_runtime_version()?.as_deref() != Some(source_version) {
        bail!("Runtime 4 -> 5 migration requires a recorded Runtime-4 machine");
    }
    for tool in [&tools.debugfs, &tools.e2fsck] {
        let metadata = fs::symlink_metadata(tool)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("invalid native migration tool");
        }
    }
    let original = disks.default_disk_path();
    let lease = DiskSession::acquire(&original, DiskAccess::ReadOnly)?;
    if lease.reuse_state()? != DiskReuseState::Reusable {
        bail!("recover the quarantined disk before migrating");
    }
    control.set_progress(SetupProgress::MigratingMachine);
    check(tools, &original, control)?;
    let parent = original.parent().context("machine has no directory")?;
    let source_sha256 = digest(&original, control)?;
    let seed_archive_sha256 = digest(archive, control)?;
    if refresh_seed.is_some_and(|hash| hash != seed_archive_sha256) {
        bail!("refresh seed changed during preparation");
    }
    let filename = if refresh_seed.is_some() {
        let generation = format!(
            "{:x}",
            Sha256::digest(format!("{source_sha256}:{seed_archive_sha256}").as_bytes())
        );
        format!("runtime-5-{generation}.ext4")
    } else {
        "runtime-5.ext4".into()
    };
    let destination = parent.join(&filename);
    let receipt_path = destination.with_extension("migration.json");
    if exists_without_following(&destination)? {
        for path in [&destination, &receipt_path] {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                bail!("prepared migration path isn't a regular file");
            }
        }
        let receipt: Receipt = serde_json::from_slice(
            &fs::read(&receipt_path).context("prepared migration has no receipt")?,
        )?;
        if receipt.format_version != 1
            || receipt.source_runtime_version != source_version
            || receipt.target_runtime_version != "5"
            || receipt.source_sha256 != source_sha256
            || receipt.seed_archive_sha256 != seed_archive_sha256
            || receipt.migrated_sha256 != digest(&destination, control)?
        {
            bail!(
                "prepared migration doesn't match this source and seed; original remains selected"
            );
        }
        check(tools, &destination, control)?;
    } else {
        let work = tempdir_in(parent)?;
        let seed_store = DiskStore::new(work.path().join("seed"))?;
        let seed = seed_store.prepare_default_disk_with_control(archive, "5", control)?;
        let seed = match seed {
            PreparedDisk::Created(path) | PreparedDisk::Existing(path) => path,
        };
        control.set_progress(SetupProgress::MigratingMachine);
        check(tools, &seed, control)?;
        let candidate = work.path().join("candidate.ext4");
        clone_or_copy(&original, &candidate)?;
        let new_tree = work.path().join("new");
        let old_tree = work.path().join("old");
        extract(tools, &seed, &new_tree, control)?;
        extract(tools, &candidate, &old_tree, control)?;
        let new = entries(&new_tree, control)?;
        let old = entries(&old_tree, control)?;
        if !new.contains_key("/usr/sbin/limen-runtime-init") || !new.contains_key("/opt/limen/zink")
        {
            bail!("Runtime-5 seed lacks required runtime update content");
        }
        let changed_files = apply(tools, &candidate, &new_tree, &old, &new, control)?;
        check(tools, &candidate, control)?;
        let verified_tree = work.path().join("verified");
        extract(tools, &candidate, &verified_tree, control)?;
        let verified = entries(&verified_tree, control)?;
        for (name, entry) in &new {
            if verified.get(name) != Some(entry) {
                bail!("runtime update verification failed at {name}");
            }
        }
        let receipt = Receipt {
            format_version: 1,
            source_runtime_version: source_version.into(),
            target_runtime_version: "5".into(),
            source_sha256,
            seed_archive_sha256: seed_archive_sha256.clone(),
            migrated_sha256: digest(&candidate, control)?,
            changed_files,
        };
        fs::File::open(&candidate)?.sync_all()?;
        write_json(&receipt_path, &receipt)?;
        control.check_cancelled()?;
        lease.validate_identity()?;
        fs::hard_link(&candidate, &destination)
            .context("could not publish prepared Runtime-5 copy")?;
        fs::File::open(parent)?.sync_all()?;
    }
    control.check_cancelled()?;
    lease.validate_identity()?;
    if refresh_seed.is_some() {
        disks.select_refreshed_runtime5(&original, &filename, &seed_archive_sha256)?;
    } else {
        disks.select_migrated_runtime5(&seed_archive_sha256)?;
    }
    lease.finish_clean()?;
    Ok(PreparedDisk::Existing(destination))
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("record has no directory")?;
    let mut file = NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ownership_policy_excludes_persistent_state() {
        for name in [
            "/home/limen",
            "/var/lib/limen/proton-prefix",
            "/etc/passwd",
            "/etc/machine-id",
            "/opt/limen-extra/data",
        ] {
            assert!(!owned(name));
        }
        assert!(owned("/opt/limen/proton/proton"));
        assert!(owned("/usr/sbin/limen-runtime-init"));
    }
    #[test]
    fn command_paths_reject_debugfs_injection() {
        for text in ["/file\nrm /home", "/a\"b", "/a\\b"] {
            assert!(quote(Path::new(text)).is_err());
        }
        assert_eq!(quote(Path::new("/with space")).unwrap(), "\"/with space\"");
    }
}
