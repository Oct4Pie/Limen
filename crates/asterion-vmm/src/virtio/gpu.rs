use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

#[cfg(all(target_os = "macos", feature = "venus"))]
use crate::virgl::VenusRenderer;

const DEVICE_ID: u32 = 16;
const CONTROL_QUEUE: u16 = 0;
const CURSOR_QUEUE: u16 = 1;
const CONTROL_QUEUE_SIZE: u16 = 256;
const CURSOR_QUEUE_SIZE: u16 = 16;
const HEADER_BYTES: usize = 24;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_RESOURCE_BYTES: usize = 256 * 1024 * 1024;
const MAX_BACKING_ENTRIES: usize = 16_384;
const DISPLAY_WIDTH: u32 = 1280;
const DISPLAY_HEIGHT: u32 = 720;
const BYTES_PER_PIXEL: usize = 4;

const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;
const CMD_GET_CAPSET_INFO: u32 = 0x0108;
const CMD_GET_CAPSET: u32 = 0x0109;
const CMD_UPDATE_CURSOR: u32 = 0x0300;
const CMD_MOVE_CURSOR: u32 = 0x0301;

const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const RESP_OK_CAPSET_INFO: u32 = 0x1102;
const RESP_OK_CAPSET: u32 = 0x1103;
const RESP_ERR_UNSPEC: u32 = 0x1200;
const RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
const RESP_ERR_INVALID_SCANOUT_ID: u32 = 0x1202;
const RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
const RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;

const FLAG_FENCE: u32 = 1;
#[cfg(all(target_os = "macos", feature = "venus"))]
const FEATURE_VIRGL: u64 = 1;
#[cfg(all(target_os = "macos", feature = "venus"))]
const FEATURE_RESOURCE_BLOB: u64 = 1 << 3;
#[cfg(all(target_os = "macos", feature = "venus"))]
const FEATURE_CONTEXT_INIT: u64 = 1 << 4;
const CAPSET_VENUS: u32 = 4;
const SUPPORTED_FORMATS: [u32; 8] = [1, 2, 3, 4, 67, 68, 121, 134];

#[derive(Debug, Clone, Copy)]
struct ControlHeader {
    flags: u32,
    fence_id: u64,
    context_id: u32,
    ring_index: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rectangle {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Debug, Clone, Copy)]
struct MemoryEntry {
    address: u64,
    length: u32,
}

#[derive(Debug)]
struct Resource {
    format: u32,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    backing: Vec<MemoryEntry>,
}

impl Resource {
    fn rectangle_is_valid(&self, rectangle: Rectangle) -> bool {
        rectangle.width != 0
            && rectangle.height != 0
            && rectangle
                .x
                .checked_add(rectangle.width)
                .is_some_and(|right| right <= self.width)
            && rectangle
                .y
                .checked_add(rectangle.height)
                .is_some_and(|bottom| bottom <= self.height)
    }

    fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

#[derive(Debug, Clone, Copy)]
struct Scanout {
    resource_id: u32,
    rectangle: Rectangle,
}

#[derive(Debug, Clone, Copy, Default)]
struct CursorState {
    resource_id: u32,
    x: u32,
    y: u32,
    hot_x: u32,
    hot_y: u32,
}

/// Minimum correct virtio-gpu 2D device used to validate Linux transport and
/// resource lifetime before accelerated capsets are enabled.
pub(crate) struct GpuDevice {
    transport: MmioTransport,
    resources: BTreeMap<u32, Resource>,
    scanout: Option<Scanout>,
    cursor: CursorState,
    events_read: u32,
    flush_count: u64,
    last_frame_checksum: Option<u64>,
    venus: Option<VenusState>,
}

struct VenusState {
    version: u32,
    capset: Vec<u8>,
    #[cfg(all(target_os = "macos", feature = "venus"))]
    _renderer: VenusRenderer,
}

impl GpuDevice {
    pub(crate) fn new() -> Self {
        Self {
            transport: MmioTransport::new(DEVICE_ID, 0, &[CONTROL_QUEUE_SIZE, CURSOR_QUEUE_SIZE]),
            resources: BTreeMap::new(),
            scanout: None,
            cursor: CursorState::default(),
            events_read: 0,
            flush_count: 0,
            last_frame_checksum: None,
            venus: None,
        }
    }

    #[cfg(all(target_os = "macos", feature = "venus"))]
    pub(crate) fn new_venus() -> Result<Self> {
        let renderer = VenusRenderer::initialize()?;
        let (version, capset) = VenusRenderer::capset()?;
        let mut device = Self::new();
        device.transport = MmioTransport::new(
            DEVICE_ID,
            FEATURE_VIRGL | FEATURE_RESOURCE_BLOB | FEATURE_CONTEXT_INIT,
            &[CONTROL_QUEUE_SIZE, CURSOR_QUEUE_SIZE],
        );
        eprintln!(
            "virtio-gpu Venus enabled: capset version {version}, {} bytes",
            capset.len()
        );
        device.venus = Some(VenusState {
            version,
            capset,
            _renderer: renderer,
        });
        Ok(device)
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        let config = self.config_bytes();
        read_config(&config, offset - 0x100, size)
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            return self.write_config(offset - 0x100, size, value);
        }
        let value: u32 = value
            .try_into()
            .map_err(|_| anyhow::anyhow!("virtio-gpu MMIO control write does not fit u32"))?;
        match self.transport.write(offset, size, value)? {
            MmioAction::None => {}
            MmioAction::Reset => self.reset(),
            MmioAction::Notify(queue) => self.process_queue(queue, memory)?,
        }
        Ok(())
    }

    pub(crate) fn interrupt_asserted(&self) -> bool {
        self.transport.interrupt_asserted()
    }

    fn config_bytes(&self) -> [u8; 20] {
        let mut config = [0_u8; 20];
        config[0..4].copy_from_slice(&self.events_read.to_le_bytes());
        config[8..12].copy_from_slice(&1_u32.to_le_bytes());
        config[12..16].copy_from_slice(&u32::from(self.venus.is_some()).to_le_bytes());
        config
    }

    fn write_config(&mut self, offset: u64, size: usize, value: u64) -> Result<()> {
        if offset != 4 || size != 4 {
            bail!("virtio-gpu configuration only permits 32-bit events_clear writes");
        }
        let clear: u32 = value
            .try_into()
            .map_err(|_| anyhow::anyhow!("virtio-gpu events_clear does not fit u32"))?;
        self.events_read &= !clear;
        Ok(())
    }

    fn reset(&mut self) {
        self.resources.clear();
        self.scanout = None;
        self.cursor = CursorState::default();
        self.events_read = 0;
        self.last_frame_checksum = None;
    }

    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if !matches!(queue_index, CONTROL_QUEUE | CURSOR_QUEUE) {
            bail!("virtio-gpu queue {queue_index} does not exist");
        }
        loop {
            let chain = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?;
            let Some(chain) = chain else { break };
            let written = self.process_chain(queue_index, memory, &chain)?;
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

    fn process_chain(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
        chain: &DescriptorChain,
    ) -> Result<u32> {
        let first_writable = chain
            .descriptors
            .iter()
            .position(|descriptor| descriptor.writable)
            .context("virtio-gpu request has no writable response descriptor")?;
        if first_writable == 0 {
            bail!("virtio-gpu request has no readable command descriptor");
        }
        let request = read_descriptors(memory, &chain.descriptors[..first_writable])?;
        let writable = &chain.descriptors[first_writable..];
        let response = self.command(queue_index, memory, &request);
        write_descriptors(memory, writable, &response)?;
        response
            .len()
            .try_into()
            .context("virtio-gpu response length exceeds u32")
    }

    fn command(
        &mut self,
        queue_index: u16,
        memory: &impl GuestAddressSpace,
        request: &[u8],
    ) -> Vec<u8> {
        let Ok((command, header)) = parse_header(request) else {
            return response_header(RESP_ERR_UNSPEC, None);
        };
        let response_type = if queue_index == CURSOR_QUEUE {
            CommandResponse::Header(self.cursor_command(command, request))
        } else {
            self.control_command(command, memory, request)
        };
        match response_type {
            CommandResponse::Header(kind) => response_header(kind, Some(header)),
            CommandResponse::DisplayInfo => display_info_response(header),
            CommandResponse::CapsetInfo {
                capset_id,
                version,
                size,
            } => capset_info_response(header, capset_id, version, size),
            CommandResponse::Capset(capset) => capset_response(header, &capset),
        }
    }

    fn control_command(
        &mut self,
        command: u32,
        memory: &impl GuestAddressSpace,
        request: &[u8],
    ) -> CommandResponse {
        let kind = match command {
            CMD_GET_DISPLAY_INFO if request.len() >= HEADER_BYTES => {
                return CommandResponse::DisplayInfo;
            }
            CMD_RESOURCE_CREATE_2D => self.create_resource(request),
            CMD_RESOURCE_UNREF => self.unref_resource(request),
            CMD_SET_SCANOUT => self.set_scanout(request),
            CMD_RESOURCE_FLUSH => self.flush_resource(request),
            CMD_TRANSFER_TO_HOST_2D => self.transfer_to_host(memory, request),
            CMD_RESOURCE_ATTACH_BACKING => self.attach_backing(request),
            CMD_RESOURCE_DETACH_BACKING => self.detach_backing(request),
            CMD_GET_CAPSET_INFO => {
                return self.capset_info(request);
            }
            CMD_GET_CAPSET => {
                return self.capset(request);
            }
            _ => RESP_ERR_UNSPEC,
        };
        CommandResponse::Header(kind)
    }

    fn capset_info(&self, request: &[u8]) -> CommandResponse {
        let Some(index) = get_u32(request, 24) else {
            return CommandResponse::Header(RESP_ERR_INVALID_PARAMETER);
        };
        let Some(venus) = self.venus.as_ref().filter(|_| index == 0) else {
            return CommandResponse::Header(RESP_ERR_INVALID_PARAMETER);
        };
        let Ok(size) = u32::try_from(venus.capset.len()) else {
            return CommandResponse::Header(RESP_ERR_OUT_OF_MEMORY);
        };
        CommandResponse::CapsetInfo {
            capset_id: CAPSET_VENUS,
            version: venus.version,
            size,
        }
    }

    fn capset(&self, request: &[u8]) -> CommandResponse {
        let (Some(capset_id), Some(version)) = (get_u32(request, 24), get_u32(request, 28)) else {
            return CommandResponse::Header(RESP_ERR_INVALID_PARAMETER);
        };
        let Some(venus) = self
            .venus
            .as_ref()
            .filter(|venus| capset_id == CAPSET_VENUS && version <= venus.version)
        else {
            return CommandResponse::Header(RESP_ERR_INVALID_PARAMETER);
        };
        eprintln!(
            "virtio-gpu guest requested Venus capset version {version}: {} bytes",
            venus.capset.len()
        );
        CommandResponse::Capset(venus.capset.clone())
    }

    fn create_resource(&mut self, request: &[u8]) -> u32 {
        let Some(resource_id) = get_u32(request, 24) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        let (Some(format), Some(width), Some(height)) = (
            get_u32(request, 28),
            get_u32(request, 32),
            get_u32(request, 36),
        ) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if resource_id == 0
            || self.resources.contains_key(&resource_id)
            || width == 0
            || height == 0
            || !SUPPORTED_FORMATS.contains(&format)
        {
            return RESP_ERR_INVALID_PARAMETER;
        }
        let Some(byte_len) = resource_byte_len(width, height) else {
            return RESP_ERR_OUT_OF_MEMORY;
        };
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(byte_len).is_err() {
            return RESP_ERR_OUT_OF_MEMORY;
        }
        pixels.resize(byte_len, 0);
        self.resources.insert(
            resource_id,
            Resource {
                format,
                width,
                height,
                pixels,
                backing: Vec::new(),
            },
        );
        RESP_OK_NODATA
    }

    fn unref_resource(&mut self, request: &[u8]) -> u32 {
        let Some(resource_id) = get_u32(request, 24) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if self.resources.remove(&resource_id).is_none() {
            return RESP_ERR_INVALID_RESOURCE_ID;
        }
        if self
            .scanout
            .is_some_and(|scanout| scanout.resource_id == resource_id)
        {
            self.scanout = None;
        }
        if self.cursor.resource_id == resource_id {
            self.cursor.resource_id = 0;
        }
        RESP_OK_NODATA
    }

    fn attach_backing(&mut self, request: &[u8]) -> u32 {
        let (Some(resource_id), Some(entry_count)) = (get_u32(request, 24), get_u32(request, 28))
        else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        let Ok(entry_count) = usize::try_from(entry_count) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if entry_count == 0 || entry_count > MAX_BACKING_ENTRIES {
            return RESP_ERR_INVALID_PARAMETER;
        }
        let Some(expected) = entry_count
            .checked_mul(16)
            .and_then(|bytes| 32_usize.checked_add(bytes))
        else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if request.len() < expected {
            return RESP_ERR_INVALID_PARAMETER;
        }
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return RESP_ERR_INVALID_RESOURCE_ID;
        };
        if !resource.backing.is_empty() {
            return RESP_ERR_INVALID_PARAMETER;
        }
        let mut entries = Vec::with_capacity(entry_count);
        let mut total = 0_u64;
        for index in 0..entry_count {
            let offset = 32 + index * 16;
            let (Some(address), Some(length)) =
                (get_u64(request, offset), get_u32(request, offset + 8))
            else {
                return RESP_ERR_INVALID_PARAMETER;
            };
            if address == 0 || length == 0 {
                return RESP_ERR_INVALID_PARAMETER;
            }
            let Some(next_total) = total.checked_add(u64::from(length)) else {
                return RESP_ERR_INVALID_PARAMETER;
            };
            total = next_total;
            entries.push(MemoryEntry { address, length });
        }
        if total < resource.byte_len() as u64 {
            return RESP_ERR_INVALID_PARAMETER;
        }
        resource.backing = entries;
        RESP_OK_NODATA
    }

    fn detach_backing(&mut self, request: &[u8]) -> u32 {
        let Some(resource_id) = get_u32(request, 24) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return RESP_ERR_INVALID_RESOURCE_ID;
        };
        if resource.backing.is_empty() {
            return RESP_ERR_INVALID_PARAMETER;
        }
        resource.backing.clear();
        RESP_OK_NODATA
    }

    fn transfer_to_host(&mut self, memory: &impl GuestAddressSpace, request: &[u8]) -> u32 {
        let (Some(rectangle), Some(offset), Some(resource_id)) = (
            parse_rectangle(request, 24),
            get_u64(request, 40),
            get_u32(request, 48),
        ) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return RESP_ERR_INVALID_RESOURCE_ID;
        };
        if resource.backing.is_empty() || !resource.rectangle_is_valid(rectangle) {
            return RESP_ERR_INVALID_PARAMETER;
        }
        let stride = usize::try_from(resource.width)
            .ok()
            .and_then(|width| width.checked_mul(BYTES_PER_PIXEL));
        let row_bytes = usize::try_from(rectangle.width)
            .ok()
            .and_then(|width| width.checked_mul(BYTES_PER_PIXEL));
        let (Some(stride), Some(row_bytes)) = (stride, row_bytes) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        for row in 0..rectangle.height {
            let Some(source_offset) = offset.checked_add(u64::from(row) * stride as u64) else {
                return RESP_ERR_INVALID_PARAMETER;
            };
            let destination = (rectangle.y as usize + row as usize)
                .checked_mul(stride)
                .and_then(|start| start.checked_add(rectangle.x as usize * BYTES_PER_PIXEL));
            let Some(destination) = destination else {
                return RESP_ERR_INVALID_PARAMETER;
            };
            if read_backing(
                memory,
                &resource.backing,
                source_offset,
                &mut resource.pixels[destination..destination + row_bytes],
            )
            .is_err()
            {
                return RESP_ERR_INVALID_PARAMETER;
            }
        }
        RESP_OK_NODATA
    }

    fn set_scanout(&mut self, request: &[u8]) -> u32 {
        let (Some(rectangle), Some(scanout_id), Some(resource_id)) = (
            parse_rectangle(request, 24),
            get_u32(request, 40),
            get_u32(request, 44),
        ) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if scanout_id != 0 {
            return RESP_ERR_INVALID_SCANOUT_ID;
        }
        if resource_id == 0 {
            self.scanout = None;
            return RESP_OK_NODATA;
        }
        let Some(resource) = self.resources.get(&resource_id) else {
            return RESP_ERR_INVALID_RESOURCE_ID;
        };
        if !resource.rectangle_is_valid(rectangle) {
            return RESP_ERR_INVALID_PARAMETER;
        }
        self.scanout = Some(Scanout {
            resource_id,
            rectangle,
        });
        RESP_OK_NODATA
    }

    fn flush_resource(&mut self, request: &[u8]) -> u32 {
        let (Some(rectangle), Some(resource_id)) =
            (parse_rectangle(request, 24), get_u32(request, 40))
        else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        let Some(resource) = self.resources.get(&resource_id) else {
            return RESP_ERR_INVALID_RESOURCE_ID;
        };
        if !resource.rectangle_is_valid(rectangle) {
            return RESP_ERR_INVALID_PARAMETER;
        }
        self.flush_count = self.flush_count.saturating_add(1);
        self.last_frame_checksum = Some(checksum(&resource.pixels) ^ u64::from(resource.format));
        if self.flush_count == 1 {
            let scanout = self
                .scanout
                .filter(|scanout| scanout.resource_id == resource_id)
                .map_or_else(
                    || "detached".to_owned(),
                    |scanout| {
                        format!(
                            "{}x{}+{},{}",
                            scanout.rectangle.width,
                            scanout.rectangle.height,
                            scanout.rectangle.x,
                            scanout.rectangle.y
                        )
                    },
                );
            eprintln!(
                "virtio-gpu first frame: resource={resource_id}, format={}, {}x{}, scanout={scanout}, checksum={:#018x}",
                resource.format,
                resource.width,
                resource.height,
                self.last_frame_checksum
                    .expect("checksum was just recorded")
            );
        }
        RESP_OK_NODATA
    }

    fn cursor_command(&mut self, command: u32, request: &[u8]) -> u32 {
        if !matches!(command, CMD_UPDATE_CURSOR | CMD_MOVE_CURSOR) {
            return RESP_ERR_UNSPEC;
        }
        let (Some(scanout_id), Some(x), Some(y)) = (
            get_u32(request, 24),
            get_u32(request, 28),
            get_u32(request, 32),
        ) else {
            return RESP_ERR_INVALID_PARAMETER;
        };
        if scanout_id != 0 {
            return RESP_ERR_INVALID_SCANOUT_ID;
        }
        self.cursor.x = x;
        self.cursor.y = y;
        if command == CMD_UPDATE_CURSOR {
            let (Some(resource_id), Some(hot_x), Some(hot_y)) = (
                get_u32(request, 40),
                get_u32(request, 44),
                get_u32(request, 48),
            ) else {
                return RESP_ERR_INVALID_PARAMETER;
            };
            if resource_id != 0 {
                let Some(resource) = self.resources.get(&resource_id) else {
                    return RESP_ERR_INVALID_RESOURCE_ID;
                };
                if resource.width != 64 || resource.height != 64 {
                    return RESP_ERR_INVALID_PARAMETER;
                }
            }
            self.cursor.resource_id = resource_id;
            self.cursor.hot_x = hot_x;
            self.cursor.hot_y = hot_y;
        }
        RESP_OK_NODATA
    }
}

enum CommandResponse {
    Header(u32),
    DisplayInfo,
    CapsetInfo {
        capset_id: u32,
        version: u32,
        size: u32,
    },
    Capset(Vec<u8>),
}

fn parse_header(request: &[u8]) -> Result<(u32, ControlHeader)> {
    if request.len() < HEADER_BYTES {
        bail!("virtio-gpu request header is shorter than {HEADER_BYTES} bytes");
    }
    let command = get_u32(request, 0).expect("validated request header");
    let flags = get_u32(request, 4).expect("validated request header");
    if flags & !FLAG_FENCE != 0 {
        bail!("virtio-gpu request contains unsupported flags {flags:#x}");
    }
    Ok((
        command,
        ControlHeader {
            flags,
            fence_id: get_u64(request, 8).expect("validated request header"),
            context_id: get_u32(request, 16).expect("validated request header"),
            ring_index: request[20],
        },
    ))
}

fn response_header(response_type: u32, request: Option<ControlHeader>) -> Vec<u8> {
    let mut response = vec![0_u8; HEADER_BYTES];
    response[0..4].copy_from_slice(&response_type.to_le_bytes());
    if let Some(request) = request.filter(|request| request.flags & FLAG_FENCE != 0) {
        response[4..8].copy_from_slice(&FLAG_FENCE.to_le_bytes());
        response[8..16].copy_from_slice(&request.fence_id.to_le_bytes());
        response[16..20].copy_from_slice(&request.context_id.to_le_bytes());
        response[20] = request.ring_index;
    }
    response
}

fn display_info_response(header: ControlHeader) -> Vec<u8> {
    let mut response = response_header(RESP_OK_DISPLAY_INFO, Some(header));
    response.resize(HEADER_BYTES + 16 * 24, 0);
    response[32..36].copy_from_slice(&DISPLAY_WIDTH.to_le_bytes());
    response[36..40].copy_from_slice(&DISPLAY_HEIGHT.to_le_bytes());
    response[40..44].copy_from_slice(&1_u32.to_le_bytes());
    response
}

fn capset_info_response(header: ControlHeader, capset_id: u32, version: u32, size: u32) -> Vec<u8> {
    let mut response = response_header(RESP_OK_CAPSET_INFO, Some(header));
    response.resize(40, 0);
    response[24..28].copy_from_slice(&capset_id.to_le_bytes());
    response[28..32].copy_from_slice(&version.to_le_bytes());
    response[32..36].copy_from_slice(&size.to_le_bytes());
    response
}

fn capset_response(header: ControlHeader, capset: &[u8]) -> Vec<u8> {
    let mut response = response_header(RESP_OK_CAPSET, Some(header));
    response.extend_from_slice(capset);
    response
}

fn resource_byte_len(width: u32, height: u32) -> Option<usize> {
    let bytes = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(BYTES_PER_PIXEL)?;
    (bytes <= MAX_RESOURCE_BYTES).then_some(bytes)
}

fn parse_rectangle(bytes: &[u8], offset: usize) -> Option<Rectangle> {
    Some(Rectangle {
        x: get_u32(bytes, offset)?,
        y: get_u32(bytes, offset + 4)?,
        width: get_u32(bytes, offset + 8)?,
        height: get_u32(bytes, offset + 12)?,
    })
}

fn get_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn get_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn read_backing(
    memory: &impl GuestAddressSpace,
    entries: &[MemoryEntry],
    mut offset: u64,
    output: &mut [u8],
) -> Result<()> {
    let mut written = 0;
    for entry in entries {
        if offset >= u64::from(entry.length) {
            offset -= u64::from(entry.length);
            continue;
        }
        let available = u64::from(entry.length) - offset;
        let count = usize::try_from(available)
            .unwrap_or(usize::MAX)
            .min(output.len() - written);
        let address = entry
            .address
            .checked_add(offset)
            .context("virtio-gpu backing address overflows")?;
        memory.read(address, &mut output[written..written + count])?;
        written += count;
        offset = 0;
        if written == output.len() {
            return Ok(());
        }
    }
    bail!("virtio-gpu backing is too short for transfer")
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let length: usize = descriptor.length.try_into()?;
        let total = total
            .checked_add(length)
            .context("descriptor length overflow")?;
        if total > MAX_REQUEST_BYTES {
            bail!("virtio-gpu descriptor chain exceeds {MAX_REQUEST_BYTES} bytes");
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

fn write_descriptors(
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
        bail!("virtio-gpu response descriptors are too short");
    }
    Ok(())
}

fn read_config(config: &[u8], offset: u64, size: usize) -> Result<u64> {
    if !matches!(size, 1 | 2 | 4) || !offset.is_multiple_of(size as u64) {
        bail!("invalid virtio-gpu config access: offset={offset:#x}, size={size}");
    }
    let start: usize = offset
        .try_into()
        .context("config offset does not fit usize")?;
    let end = start.checked_add(size).context("config range overflows")?;
    if end > config.len() {
        bail!("virtio-gpu config read exceeds the device configuration");
    }
    let mut value = [0_u8; 8];
    value[..size].copy_from_slice(&config[start..end]);
    Ok(u64::from_le_bytes(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMORY_BASE: u64 = 0x1000;

    struct TestMemory(Vec<u8>);

    impl TestMemory {
        fn new() -> Self {
            Self(vec![0; 0x10_000])
        }

        fn range(&self, address: u64, length: usize) -> Result<std::ops::Range<usize>> {
            let start: usize = address
                .checked_sub(MEMORY_BASE)
                .context("below memory")?
                .try_into()?;
            let end = start.checked_add(length).context("range overflow")?;
            if end > self.0.len() {
                bail!("outside memory");
            }
            Ok(start..end)
        }
    }

    impl GuestAddressSpace for TestMemory {
        fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
            bytes.copy_from_slice(&self.0[self.range(address, bytes.len())?]);
            Ok(())
        }

        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
            let range = self.range(address, bytes.len())?;
            self.0[range].copy_from_slice(bytes);
            Ok(())
        }
    }

    fn request(command: u32, bytes: usize) -> Vec<u8> {
        let mut request = vec![0; bytes];
        request[0..4].copy_from_slice(&command.to_le_bytes());
        request
    }

    #[test]
    fn exposes_one_scanout_and_no_accelerated_capsets() {
        let gpu = GpuDevice::new();
        assert_eq!(gpu.read(0x108, 4).unwrap(), 1);
        assert_eq!(gpu.read(0x10c, 4).unwrap(), 0);
        let (_, header) = parse_header(&request(CMD_GET_DISPLAY_INFO, 24)).unwrap();
        let response = display_info_response(header);
        assert_eq!(get_u32(&response, 0), Some(RESP_OK_DISPLAY_INFO));
        assert_eq!(get_u32(&response, 32), Some(DISPLAY_WIDTH));
        assert_eq!(get_u32(&response, 36), Some(DISPLAY_HEIGHT));
        assert_eq!(get_u32(&response, 40), Some(1));
    }

    #[test]
    fn preserves_fence_identity_in_responses() {
        let mut request = request(CMD_GET_DISPLAY_INFO, 24);
        request[4..8].copy_from_slice(&FLAG_FENCE.to_le_bytes());
        request[8..16].copy_from_slice(&42_u64.to_le_bytes());
        let (_, header) = parse_header(&request).unwrap();
        let response = display_info_response(header);
        assert_eq!(get_u32(&response, 4), Some(FLAG_FENCE));
        assert_eq!(get_u64(&response, 8), Some(42));
    }

    #[test]
    fn serializes_venus_capset_metadata_and_bytes() {
        let (_, header) = parse_header(&request(CMD_GET_CAPSET, 32)).unwrap();
        let info = capset_info_response(header, CAPSET_VENUS, 7, 3);
        assert_eq!(info.len(), 40);
        assert_eq!(get_u32(&info, 0), Some(RESP_OK_CAPSET_INFO));
        assert_eq!(get_u32(&info, 24), Some(CAPSET_VENUS));
        assert_eq!(get_u32(&info, 28), Some(7));
        assert_eq!(get_u32(&info, 32), Some(3));

        let capset = capset_response(header, &[0xaa, 0xbb, 0xcc]);
        assert_eq!(get_u32(&capset, 0), Some(RESP_OK_CAPSET));
        assert_eq!(&capset[24..], &[0xaa, 0xbb, 0xcc]);
    }

    #[test]
    fn transfers_backing_into_a_scanned_out_resource() {
        let mut gpu = GpuDevice::new();
        let mut memory = TestMemory::new();

        let mut create = request(CMD_RESOURCE_CREATE_2D, 40);
        create[24..28].copy_from_slice(&1_u32.to_le_bytes());
        create[28..32].copy_from_slice(&1_u32.to_le_bytes());
        create[32..36].copy_from_slice(&2_u32.to_le_bytes());
        create[36..40].copy_from_slice(&2_u32.to_le_bytes());
        assert_eq!(
            gpu.control_command(CMD_RESOURCE_CREATE_2D, &memory, &create)
                .header(),
            RESP_OK_NODATA
        );

        memory.write(0x2000, &[1; 16]).unwrap();
        let mut attach = request(CMD_RESOURCE_ATTACH_BACKING, 48);
        attach[24..28].copy_from_slice(&1_u32.to_le_bytes());
        attach[28..32].copy_from_slice(&1_u32.to_le_bytes());
        attach[32..40].copy_from_slice(&0x2000_u64.to_le_bytes());
        attach[40..44].copy_from_slice(&16_u32.to_le_bytes());
        assert_eq!(
            gpu.control_command(CMD_RESOURCE_ATTACH_BACKING, &memory, &attach)
                .header(),
            RESP_OK_NODATA
        );

        let mut transfer = request(CMD_TRANSFER_TO_HOST_2D, 56);
        transfer[32..36].copy_from_slice(&2_u32.to_le_bytes());
        transfer[36..40].copy_from_slice(&2_u32.to_le_bytes());
        transfer[48..52].copy_from_slice(&1_u32.to_le_bytes());
        assert_eq!(
            gpu.control_command(CMD_TRANSFER_TO_HOST_2D, &memory, &transfer)
                .header(),
            RESP_OK_NODATA
        );
        assert_eq!(gpu.resources[&1].pixels, vec![1; 16]);
    }

    #[test]
    fn rejects_short_backing_without_reading_guest_memory() {
        let mut gpu = GpuDevice::new();
        let memory = TestMemory::new();
        let mut create = request(CMD_RESOURCE_CREATE_2D, 40);
        create[24..28].copy_from_slice(&1_u32.to_le_bytes());
        create[28..32].copy_from_slice(&1_u32.to_le_bytes());
        create[32..36].copy_from_slice(&64_u32.to_le_bytes());
        create[36..40].copy_from_slice(&64_u32.to_le_bytes());
        assert_eq!(
            gpu.control_command(CMD_RESOURCE_CREATE_2D, &memory, &create)
                .header(),
            RESP_OK_NODATA
        );
        let mut attach = request(CMD_RESOURCE_ATTACH_BACKING, 48);
        attach[24..28].copy_from_slice(&1_u32.to_le_bytes());
        attach[28..32].copy_from_slice(&1_u32.to_le_bytes());
        attach[32..40].copy_from_slice(&0x2000_u64.to_le_bytes());
        attach[40..44].copy_from_slice(&4_u32.to_le_bytes());
        assert_eq!(
            gpu.control_command(CMD_RESOURCE_ATTACH_BACKING, &memory, &attach)
                .header(),
            RESP_ERR_INVALID_PARAMETER
        );
    }

    impl CommandResponse {
        fn header(self) -> u32 {
            match self {
                Self::Header(header) => header,
                Self::DisplayInfo | Self::CapsetInfo { .. } | Self::Capset(_) => {
                    panic!("expected header response")
                }
            }
        }
    }
}
