use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

const DEVICE_ID: u32 = 2;
const QUEUE_SIZE: u16 = 256;
const VIRTIO_BLK_F_FLUSH: u64 = 1 << 9;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;
const VIRTIO_BLK_S_UNSUPP: u8 = 2;
const SECTOR_SIZE: u64 = 512;
const SECTOR_SIZE_USIZE: usize = 512;
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct BlockDevice {
    file: File,
    capacity_bytes: u64,
    transport: MmioTransport,
}

impl BlockDevice {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .with_context(|| format!("could not open virtio block image {}", path.display()))?;
        let capacity_bytes = file.metadata()?.len();
        if capacity_bytes == 0 || !capacity_bytes.is_multiple_of(SECTOR_SIZE) {
            bail!("virtio block image must be a non-empty multiple of 512 bytes");
        }
        Ok(Self {
            file,
            capacity_bytes,
            transport: MmioTransport::new(DEVICE_ID, VIRTIO_BLK_F_FLUSH, &[QUEUE_SIZE]),
        })
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        read_config(&self.capacity_sectors().to_le_bytes(), offset - 0x100, size)
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            bail!("virtio block configuration is read-only");
        }
        let value: u32 = value
            .try_into()
            .map_err(|_| anyhow::anyhow!("virtio-mmio control write does not fit u32"))?;
        match self.transport.write(offset, size, value)? {
            MmioAction::None | MmioAction::Reset => {}
            MmioAction::Notify(queue_index) => self.process_queue(queue_index, memory)?,
        }
        Ok(())
    }

    pub(crate) fn interrupt_asserted(&self) -> bool {
        self.transport.interrupt_asserted()
    }

    fn capacity_sectors(&self) -> u64 {
        self.capacity_bytes / SECTOR_SIZE
    }

    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        loop {
            let chain = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?;
            let Some(chain) = chain else {
                break;
            };
            let written = self.process_request(memory, &chain)?;
            let notify = self
                .transport
                .queue_mut(queue_index)?
                .add_used(memory, chain.head, written)?;
            if notify {
                self.transport.raise_used_interrupt();
            }
        }
        Ok(())
    }

    fn process_request(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        chain: &DescriptorChain,
    ) -> Result<u32> {
        let first_writable = chain
            .descriptors
            .iter()
            .position(|descriptor| descriptor.writable)
            .context("virtio block request has no writable status byte")?;
        let readable = &chain.descriptors[..first_writable];
        let writable = &chain.descriptors[first_writable..];
        let request = read_descriptors(memory, readable)?;
        if request.len() < 16 {
            bail!("virtio block request header is shorter than 16 bytes");
        }
        let request_type = u32::from_le_bytes(request[0..4].try_into().unwrap());
        let sector = u64::from_le_bytes(request[8..16].try_into().unwrap());
        let writable_bytes = descriptor_bytes(writable)?;
        if writable_bytes == 0 {
            bail!("virtio block request has no writable status byte");
        }

        let result = match request_type {
            VIRTIO_BLK_T_IN => {
                let data_bytes = writable_bytes - 1;
                self.read_request(memory, writable, sector, data_bytes)
            }
            VIRTIO_BLK_T_OUT => self.write_request(sector, &request[16..]),
            VIRTIO_BLK_T_FLUSH => self
                .file
                .sync_data()
                .context("could not flush virtio block image")
                .map(|()| 0),
            _ => {
                write_status(memory, writable, VIRTIO_BLK_S_UNSUPP)?;
                return Ok(1);
            }
        };

        match result {
            Ok(data_written) => {
                write_status(memory, writable, VIRTIO_BLK_S_OK)?;
                u32::try_from(data_written + 1).context("virtio block used length exceeds u32")
            }
            Err(error) => {
                eprintln!("virtio block request failed: {error:#}");
                write_status(memory, writable, VIRTIO_BLK_S_IOERR)?;
                Ok(1)
            }
        }
    }

    fn read_request(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        writable: &[Descriptor],
        sector: u64,
        data_bytes: usize,
    ) -> Result<usize> {
        validate_data_length(data_bytes)?;
        let offset = self.disk_offset(sector, data_bytes)?;
        let mut data = vec![0_u8; data_bytes];
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(&mut data)?;
        write_descriptor_prefix(memory, writable, &data)?;
        Ok(data_bytes)
    }

    fn write_request(&mut self, sector: u64, data: &[u8]) -> Result<usize> {
        validate_data_length(data.len())?;
        let offset = self.disk_offset(sector, data.len())?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(data)?;
        Ok(0)
    }

    fn disk_offset(&self, sector: u64, bytes: usize) -> Result<u64> {
        let offset = sector
            .checked_mul(SECTOR_SIZE)
            .context("virtio block sector offset overflows")?;
        let end = offset
            .checked_add(bytes as u64)
            .context("virtio block request range overflows")?;
        if end > self.capacity_bytes {
            bail!(
                "virtio block request ends at {end}, beyond capacity {}",
                self.capacity_bytes
            );
        }
        Ok(offset)
    }
}

fn read_config(config: &[u8], offset: u64, size: usize) -> Result<u64> {
    if !matches!(size, 1 | 2 | 4) || !offset.is_multiple_of(size as u64) {
        bail!("invalid virtio block config access: offset={offset:#x}, size={size}");
    }
    let start: usize = offset
        .try_into()
        .context("config offset does not fit usize")?;
    let end = start.checked_add(size).context("config range overflows")?;
    if end > config.len() {
        bail!("virtio block config read exceeds capacity field");
    }
    let mut value = [0_u8; 8];
    value[..size].copy_from_slice(&config[start..end]);
    Ok(u64::from_le_bytes(value))
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let length: usize = descriptor.length.try_into()?;
        let total = total
            .checked_add(length)
            .context("descriptor length overflow")?;
        if total > MAX_REQUEST_BYTES {
            bail!("virtio block request exceeds {MAX_REQUEST_BYTES} bytes");
        }
        Ok(total)
    })
}

fn read_descriptors(
    memory: &impl GuestAddressSpace,
    descriptors: &[Descriptor],
) -> Result<Vec<u8>> {
    let total = descriptor_bytes(descriptors)?;
    let mut result = Vec::with_capacity(total);
    for descriptor in descriptors {
        let length: usize = descriptor.length.try_into()?;
        let start = result.len();
        result.resize(start + length, 0);
        memory.read(descriptor.address, &mut result[start..])?;
    }
    Ok(result)
}

fn write_descriptor_prefix(
    memory: &mut impl GuestAddressSpace,
    descriptors: &[Descriptor],
    bytes: &[u8],
) -> Result<()> {
    let mut consumed = 0;
    for descriptor in descriptors {
        if consumed == bytes.len() {
            break;
        }
        let length: usize = descriptor.length.try_into()?;
        let count = length.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    if consumed != bytes.len() {
        bail!("virtio descriptor chain is too short for block response");
    }
    Ok(())
}

fn write_status(
    memory: &mut impl GuestAddressSpace,
    writable: &[Descriptor],
    status: u8,
) -> Result<()> {
    let last = writable
        .last()
        .context("virtio block request has no status descriptor")?;
    if last.length == 0 {
        bail!("virtio block status descriptor is empty");
    }
    let address = last
        .address
        .checked_add(u64::from(last.length) - 1)
        .context("virtio block status address overflows")?;
    memory.write(address, &[status])
}

fn validate_data_length(bytes: usize) -> Result<()> {
    if bytes > MAX_REQUEST_BYTES || !bytes.is_multiple_of(SECTOR_SIZE_USIZE) {
        bail!("virtio block data length {bytes} is not a supported sector multiple");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_capacity_as_little_endian_config_words() {
        let capacity = 0x0102_0304_0506_0708_u64.to_le_bytes();
        assert_eq!(read_config(&capacity, 0, 4).unwrap(), 0x0506_0708);
        assert_eq!(read_config(&capacity, 4, 4).unwrap(), 0x0102_0304);
    }

    #[test]
    fn rejects_non_sector_sized_data() {
        assert!(validate_data_length(513).is_err());
        assert!(validate_data_length(4096).is_ok());
    }
}
