#![allow(unsafe_code)]

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::c_void,
    fs,
    io::{self, Write},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use asterion_protocol::{
    FrameDecoder, Message, PROTOCOL_VERSION, Request, RequestCommand, Response, ResponseBody,
    ResponsePayload, encode_message,
};

use crate::{
    ControlMode, DirectBootRequest,
    machine::{
        self, DTB_START, DeviceTree, GICD_START, GICR_START, INITRD_START, RAM_START, UART_SIZE,
        UART_START, VIRTIO_BLOCK_SIZE, VIRTIO_BLOCK_SPI_OFFSET, VIRTIO_BLOCK_START,
        VIRTIO_CONSOLE_SIZE, VIRTIO_CONSOLE_SPI_OFFSET, VIRTIO_CONSOLE_START, VIRTIO_GPU_SIZE,
        VIRTIO_GPU_SPI_OFFSET, VIRTIO_GPU_START, VIRTIO_INPUT_SIZE, VIRTIO_INPUT_SPI_OFFSETS,
        VIRTIO_INPUT_STARTS, VIRTIO_NET_SIZE, VIRTIO_NET_SPI_OFFSET, VIRTIO_NET_START,
        VIRTIO_SOUND_SIZE, VIRTIO_SOUND_SPI_OFFSET, VIRTIO_SOUND_START,
    },
    presentation::MetalWindowSink,
    virtio::{
        BlockDevice, ConsoleDevice, GpuDevice, GuestAddressSpace, HostInputEvent, InputDevice,
        InputKind, NetDevice, SoundDevice,
    },
};

const GUEST_RAM_BASE: u64 = RAM_START;
const HV_SUCCESS: i32 = 0;
const HV_MEMORY_READ: u64 = 1 << 0;
const HV_MEMORY_WRITE: u64 = 1 << 1;
const HV_MEMORY_EXEC: u64 = 1 << 2;
const HV_EXIT_REASON_CANCELED: u32 = 0;
const HV_EXIT_REASON_EXCEPTION: u32 = 1;
const HV_EXIT_REASON_VTIMER_ACTIVATED: u32 = 2;
const HV_REG_PC: u32 = 31;
const HV_REG_CPSR: u32 = 34;
const HV_SYS_REG_MPIDR_EL1: u16 = 0xc005;
const HV_SYS_REG_ACTLR_EL1: u16 = 0xc081;
const PSTATE_EL1H_DAIF_MASKED: u64 = 0x3c5;
const ESR_EC_HVC_AARCH64: u64 = 0x16;
const CONTROL_READY_MARKER: &[u8] = b"ASTERION_CONTROL_READY";
const INPUT_READY_MARKER: &[u8] = b"ASTERION_INPUT_READY";

#[link(name = "Hypervisor", kind = "framework")]
unsafe extern "C" {
    fn hv_vm_get_max_vcpu_count(max_vcpu_count: *mut u32) -> i32;
    fn hv_vm_create(config: *mut c_void) -> i32;
    fn hv_vm_destroy() -> i32;
    fn hv_vm_allocate(address: *mut *mut c_void, size: usize, flags: u64) -> i32;
    fn hv_vm_deallocate(address: *mut c_void, size: usize) -> i32;
    fn hv_vm_map(address: *mut c_void, ipa: u64, size: usize, flags: u64) -> i32;
    fn hv_vm_unmap(ipa: u64, size: usize) -> i32;
    fn hv_gic_get_distributor_size(size: *mut usize) -> i32;
    fn hv_gic_get_distributor_base_alignment(alignment: *mut usize) -> i32;
    fn hv_gic_get_redistributor_size(size: *mut usize) -> i32;
    fn hv_gic_get_redistributor_region_size(size: *mut usize) -> i32;
    fn hv_gic_get_redistributor_base_alignment(alignment: *mut usize) -> i32;
    fn hv_gic_config_create() -> *mut c_void;
    fn hv_gic_config_set_distributor_base(config: *mut c_void, address: u64) -> i32;
    fn hv_gic_config_set_redistributor_base(config: *mut c_void, address: u64) -> i32;
    fn hv_gic_create(config: *mut c_void) -> i32;
    fn hv_gic_set_spi(intid: u32, level: bool) -> i32;
    fn hv_gic_get_redistributor_base(vcpu: u64, address: *mut u64) -> i32;
    fn os_release(object: *mut c_void);
    fn hv_vcpu_create(vcpu: *mut u64, exit: *mut *mut c_void, config: *mut c_void) -> i32;
    fn hv_vcpu_destroy(vcpu: u64) -> i32;
    fn hv_vcpu_get_reg(vcpu: u64, reg: u32, value: *mut u64) -> i32;
    fn hv_vcpu_set_reg(vcpu: u64, reg: u32, value: u64) -> i32;
    fn hv_vcpu_set_sys_reg(vcpu: u64, reg: u16, value: u64) -> i32;
    fn hv_vcpu_run(vcpu: u64) -> i32;
    fn hv_vcpus_exit(vcpus: *mut u64, vcpu_count: u32) -> i32;
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct VcpuExitException {
    syndrome: u64,
    virtual_address: u64,
    physical_address: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct VcpuExit {
    reason: u32,
    exception: VcpuExitException,
}

#[derive(Debug)]
pub(super) struct ProbeReport {
    pub(super) maximum_vcpus: u32,
    pub(super) memory_bytes: usize,
    pub(super) guest_ram_base: u64,
    pub(super) vcpu_id: u64,
    pub(super) exit_state_available: bool,
}

#[derive(Debug)]
pub(super) struct BootReport {
    pub(super) vcpu_id: u64,
    pub(super) completion: &'static str,
    pub(super) serial_bytes: usize,
}

pub(super) fn probe(memory_bytes: usize) -> Result<ProbeReport> {
    let mut vm = VirtualMachine::create()?;
    let maximum_vcpus = vm.maximum_vcpus()?;
    let mut memory = GuestMemory::allocate(memory_bytes, GUEST_RAM_BASE)?;
    let mut vcpu = VirtualCpu::create()?;

    let report = ProbeReport {
        maximum_vcpus,
        memory_bytes,
        guest_ram_base: GUEST_RAM_BASE,
        vcpu_id: vcpu.id,
        exit_state_available: !vcpu.exit_state.is_null(),
    };

    vcpu.destroy()?;
    memory.destroy()?;
    vm.destroy()?;
    Ok(report)
}

#[allow(clippy::too_many_lines)]
pub(super) fn boot(request: &DirectBootRequest) -> Result<BootReport> {
    let memory_bytes: usize = request
        .memory_bytes
        .try_into()
        .context("guest memory does not fit the host address space")?;
    let kernel = fs::read(&request.kernel)
        .with_context(|| format!("could not read kernel {}", request.kernel.display()))?;
    let initrd = fs::read(&request.initrd)
        .with_context(|| format!("could not read initrd {}", request.initrd.display()))?;
    let mut vm = VirtualMachine::create()?;
    let maximum_vcpus = vm.maximum_vcpus()?;
    let requested_vcpus: u32 = request
        .cpus
        .try_into()
        .context("requested vCPU count does not fit u32")?;
    if requested_vcpus > maximum_vcpus {
        bail!(
            "requested {} vCPUs, but Hypervisor.framework supports at most {maximum_vcpus}",
            request.cpus
        );
    }
    let gic = GicLayout::query()?;
    let advertised_gicr_size = gic.redistributor_size_for(request.cpus)?;
    let kernel_start = kernel_entry(&kernel)?;
    let initrd_end = checked_end(INITRD_START, initrd.len(), "initrd")?;
    let dtb = machine::build_device_tree(&DeviceTree {
        cpu_count: request.cpus,
        memory_size: request.memory_bytes,
        command_line: &request.command_line,
        initrd: Some((INITRD_START, initrd_end)),
        gicd_size: gic.distributor_size as u64,
        gicr_size: advertised_gicr_size,
        has_block_device: request.disk.is_some(),
        has_console_device: request.control != ControlMode::Disabled,
        has_gpu_device: request.gpu,
        has_input_devices: request.input,
        has_network_device: request.network || request.internet,
        has_sound_device: request.audio,
    })?;
    validate_boot_layout(
        memory_bytes,
        kernel_start,
        kernel.len(),
        initrd.len(),
        dtb.len(),
    )?;

    vm.create_gic(&gic)?;
    let mut memory = GuestMemory::allocate(memory_bytes, GUEST_RAM_BASE)?;
    memory.write(kernel_start, &kernel)?;
    memory.write(INITRD_START, &initrd)?;
    memory.write(DTB_START, &dtb)?;
    let mut block = request.disk.as_deref().map(BlockDevice::open).transpose()?;
    let mut console = (request.control != ControlMode::Disabled).then(ConsoleDevice::new);
    let mut gpu = if request.gpu {
        Some(create_gpu(request.graphics, request.display)?)
    } else {
        None
    };
    let mut inputs = request.input.then(|| {
        [
            InputDevice::new(InputKind::Keyboard),
            InputDevice::new(InputKind::RelativePointer),
            InputDevice::new(InputKind::Gamepad),
        ]
    });
    let mut network = if request.internet {
        Some(NetDevice::internet()?)
    } else {
        request.network.then(NetDevice::deterministic)
    };
    let mut sound = request.audio.then(SoundDevice::deterministic);
    let mut control = DirectControl::new(request.control);

    eprintln!(
        "starting direct guest: {} vCPUs, {} MiB; kernel={kernel_start:#x}, initrd={INITRD_START:#x}, dtb={DTB_START:#x}",
        request.cpus,
        memory_bytes / (1024 * 1024),
    );
    let mut serial = SerialOutput::new(&request.success_marker);
    let (boot_vcpu_id, completion) = run_vcpus(
        request.cpus,
        kernel_start,
        &mut memory,
        &mut block,
        &mut console,
        &mut gpu,
        &mut inputs,
        &mut network,
        &mut sound,
        &mut control,
        &mut serial,
        request.display,
        request.wait_for_poweroff,
    )?;
    let report = BootReport {
        vcpu_id: boot_vcpu_id,
        completion,
        serial_bytes: serial.bytes.len(),
    };

    if let Some(gpu) = gpu.as_mut() {
        gpu.shutdown(&mut memory)?;
    }
    if let Some(sound) = sound.as_mut() {
        sound.shutdown()?;
    }
    drop(gpu);
    memory.destroy()?;
    vm.destroy()?;
    Ok(report)
}

fn create_gpu(graphics: bool, display: bool) -> Result<GpuDevice> {
    let frame_sink = display.then(MetalWindowSink::create).transpose()?;
    if graphics {
        #[cfg(feature = "venus")]
        {
            return if let Some(frame_sink) = frame_sink {
                GpuDevice::new_graphics_with_frame_sink(frame_sink)
            } else {
                GpuDevice::new_graphics()
            };
        }
        #[cfg(not(feature = "venus"))]
        bail!("--graphics requires building asterion-vmm with the venus feature");
    }
    Ok(frame_sink.map_or_else(GpuDevice::new, GpuDevice::new_with_frame_sink))
}

fn checked_end(start: u64, len: usize, label: &str) -> Result<u64> {
    start
        .checked_add(len as u64)
        .with_context(|| format!("{label} address range overflows"))
}

fn kernel_entry(kernel: &[u8]) -> Result<u64> {
    let text_offset = kernel
        .get(8..16)
        .context("kernel is too short to contain an ARM64 Image header")?;
    let text_offset = u64::from_le_bytes(
        text_offset
            .try_into()
            .expect("the ARM64 Image text_offset field is eight bytes"),
    );
    RAM_START
        .checked_add(text_offset)
        .context("kernel text offset overflows the guest address space")
}

fn validate_boot_layout(
    memory_bytes: usize,
    kernel_start: u64,
    kernel_bytes: usize,
    initrd_bytes: usize,
    dtb_bytes: usize,
) -> Result<()> {
    let ram_end = checked_end(RAM_START, memory_bytes, "guest RAM")?;
    let kernel_end = checked_end(kernel_start, kernel_bytes, "kernel")?;
    let initrd_end = checked_end(INITRD_START, initrd_bytes, "initrd")?;
    let dtb_end = checked_end(DTB_START, dtb_bytes, "device tree")?;
    if kernel_end > INITRD_START {
        bail!("kernel ends at {kernel_end:#x}, overlapping initrd at {INITRD_START:#x}");
    }
    if initrd_end > DTB_START {
        bail!("initrd ends at {initrd_end:#x}, overlapping device tree at {DTB_START:#x}");
    }
    if dtb_end > ram_end {
        bail!("device tree ends at {dtb_end:#x}, past guest RAM end {ram_end:#x}");
    }
    Ok(())
}

struct GicLayout {
    distributor_size: usize,
    redistributor_size: usize,
    redistributor_region_size: usize,
    distributor_alignment: usize,
    redistributor_alignment: usize,
}

impl GicLayout {
    fn query() -> Result<Self> {
        let distributor_size =
            query_size("hv_gic_get_distributor_size", hv_gic_get_distributor_size)?;
        let redistributor_size = query_size(
            "hv_gic_get_redistributor_size",
            hv_gic_get_redistributor_size,
        )?;
        let redistributor_region_size = query_size(
            "hv_gic_get_redistributor_region_size",
            hv_gic_get_redistributor_region_size,
        )?;
        let distributor_alignment = query_size(
            "hv_gic_get_distributor_base_alignment",
            hv_gic_get_distributor_base_alignment,
        )?;
        let redistributor_alignment = query_size(
            "hv_gic_get_redistributor_base_alignment",
            hv_gic_get_redistributor_base_alignment,
        )?;
        if !GICD_START.is_multiple_of(distributor_alignment as u64) {
            bail!("GIC distributor base is not aligned to {distributor_alignment:#x}");
        }
        if !GICR_START.is_multiple_of(redistributor_alignment as u64) {
            bail!("GIC redistributor base is not aligned to {redistributor_alignment:#x}");
        }
        if GICD_START + distributor_size as u64 > GICR_START {
            bail!("GIC distributor overlaps the redistributor region");
        }
        if GICR_START + redistributor_region_size as u64 > UART_START {
            bail!(
                "GIC redistributor region {GICR_START:#x}..{:#x} overlaps the UART at {UART_START:#x}",
                GICR_START + redistributor_region_size as u64
            );
        }
        Ok(Self {
            distributor_size,
            redistributor_size,
            redistributor_region_size,
            distributor_alignment,
            redistributor_alignment,
        })
    }

    fn redistributor_size_for(&self, cpu_count: usize) -> Result<u64> {
        let size = self
            .redistributor_size
            .checked_mul(cpu_count)
            .context("GIC redistributor size overflows")?;
        if size > self.redistributor_region_size {
            bail!(
                "{cpu_count} vCPUs need {size:#x} bytes of GIC redistributors, but the host region has {:#x}",
                self.redistributor_region_size
            );
        }
        Ok(size as u64)
    }
}

fn query_size(operation: &str, query: unsafe extern "C" fn(*mut usize) -> i32) -> Result<usize> {
    let mut value = 0;
    // SAFETY: `value` is valid writable storage for this synchronous call.
    check(operation, unsafe { query(&raw mut value) })?;
    if value == 0 {
        bail!("{operation} returned zero")
    }
    Ok(value)
}

struct SerialOutput {
    bytes: Vec<u8>,
    marker: Vec<u8>,
    goal_reached: bool,
}

impl SerialOutput {
    fn new(marker: &str) -> Self {
        Self {
            bytes: Vec::new(),
            marker: marker.as_bytes().to_vec(),
            goal_reached: false,
        }
    }

    fn write(&mut self, byte: u8) -> Result<bool> {
        io::stdout().write_all(&[byte])?;
        io::stdout().flush()?;
        self.bytes.push(byte);
        let matched = self.bytes.ends_with(&self.marker);
        self.goal_reached |= matched;
        Ok(matched)
    }

    fn contains(&self, needle: &[u8]) -> bool {
        self.bytes
            .windows(needle.len())
            .any(|window| window == needle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlStage {
    WaitingForPort,
    AwaitHello,
    AwaitCapabilities,
    AwaitShutdown,
    WaitingForPoweroff,
    Complete,
}

struct DirectControl {
    shutdown_after_probe: bool,
    stage: ControlStage,
    decoder: FrameDecoder,
}

impl DirectControl {
    fn new(mode: ControlMode) -> Option<Self> {
        (mode != ControlMode::Disabled).then_some(Self {
            shutdown_after_probe: mode == ControlMode::ProbeAndShutdown,
            stage: ControlStage::WaitingForPort,
            decoder: FrameDecoder::new(),
        })
    }

    fn poll(
        &mut self,
        console: &mut ConsoleDevice,
        memory: &mut impl GuestAddressSpace,
        agent_ready: bool,
    ) -> Result<bool> {
        let console_output = console.take_output(0)?;
        if !console_output.is_empty() {
            io::stdout().write_all(&console_output)?;
            io::stdout().flush()?;
        }

        if self.stage == ControlStage::WaitingForPort && console.guest_open(1) && agent_ready {
            let hello = Message::Request(Request {
                id: 1,
                command: RequestCommand::Hello {
                    host_version: env!("CARGO_PKG_VERSION").to_owned(),
                    minimum_protocol: PROTOCOL_VERSION,
                    maximum_protocol: PROTOCOL_VERSION,
                },
            });
            queue_message(console, memory, &hello)?;
            self.stage = ControlStage::AwaitHello;
        }

        let output = console.take_output(1)?;
        if !output.is_empty() {
            self.decoder.push(&output)?;
        }
        while let Some(message) = self.decoder.next_message()? {
            let Message::Response(response) = message else {
                bail!("guest control agent sent a request to the host");
            };
            self.handle_response(console, memory, response)?;
        }
        Ok(self.stage == ControlStage::Complete)
    }

    fn handle_response(
        &mut self,
        console: &mut ConsoleDevice,
        memory: &mut impl GuestAddressSpace,
        response: Response,
    ) -> Result<()> {
        let expected_id = match self.stage {
            ControlStage::AwaitHello => 1,
            ControlStage::AwaitCapabilities => 2,
            ControlStage::AwaitShutdown => 3,
            stage => bail!("guest sent a control response while host was in {stage:?}"),
        };
        if response.id != expected_id {
            bail!(
                "guest response ID {} does not match request {expected_id}",
                response.id
            );
        }

        match (self.stage, response.body) {
            (
                ControlStage::AwaitHello,
                ResponseBody::Success {
                    payload:
                        ResponsePayload::Hello {
                            agent_version,
                            protocol_version,
                        },
                },
            ) => {
                if protocol_version != PROTOCOL_VERSION {
                    bail!(
                        "agent selected protocol {protocol_version}, expected {PROTOCOL_VERSION}"
                    );
                }
                eprintln!(
                    "direct control connected: protocol {protocol_version}, agent {agent_version}"
                );
                queue_message(
                    console,
                    memory,
                    &Message::Request(Request {
                        id: 2,
                        command: RequestCommand::GetCapabilities,
                    }),
                )?;
                self.stage = ControlStage::AwaitCapabilities;
            }
            (
                ControlStage::AwaitCapabilities,
                ResponseBody::Success {
                    payload: ResponsePayload::Capabilities { capabilities },
                },
            ) => {
                let guest = capabilities
                    .guest
                    .as_ref()
                    .context("capability response omitted guest information")?;
                eprintln!(
                    "direct guest capabilities: runtime={}, arch={}, kernel={}, ntsync={}, fex={}, backends={}",
                    capabilities
                        .runtime_bundle
                        .as_deref()
                        .unwrap_or("unverified"),
                    guest.architecture,
                    guest.kernel_release,
                    guest.ntsync_available,
                    guest.fex.is_some(),
                    capabilities.backends.len()
                );
                if self.shutdown_after_probe {
                    queue_message(
                        console,
                        memory,
                        &Message::Request(Request {
                            id: 3,
                            command: RequestCommand::Shutdown,
                        }),
                    )?;
                    self.stage = ControlStage::AwaitShutdown;
                } else {
                    self.stage = ControlStage::Complete;
                }
            }
            (
                ControlStage::AwaitShutdown,
                ResponseBody::Success {
                    payload: ResponsePayload::ShutdownAccepted,
                },
            ) => {
                eprintln!("direct guest accepted shutdown request");
                self.stage = ControlStage::WaitingForPoweroff;
            }
            (_, ResponseBody::Error { error }) => {
                bail!("guest control error {}: {}", error.code, error.message)
            }
            (stage, body) => bail!("unexpected control response in {stage:?}: {body:?}"),
        }
        Ok(())
    }

    fn shutdown_accepted(&self) -> bool {
        self.stage == ControlStage::WaitingForPoweroff
    }
}

fn queue_message(
    console: &mut ConsoleDevice,
    memory: &mut impl GuestAddressSpace,
    message: &Message,
) -> Result<()> {
    let frame = encode_message(message)?;
    console.queue_input(1, &frame, memory)
}

#[derive(Debug)]
enum CpuEvent {
    Ready {
        index: usize,
        id: u64,
        redistributor: u64,
    },
    Exit {
        index: usize,
        kind: CpuExitKind,
    },
    Failed {
        index: usize,
        error: String,
    },
}

#[derive(Debug)]
enum CpuExitKind {
    Hvc {
        function: u64,
        arguments: [u64; 3],
    },
    Mmio {
        exception: VcpuExitException,
        write_value: Option<u64>,
    },
}

#[derive(Debug)]
enum CpuCommand {
    Start {
        pc: u64,
        arguments: [u64; 4],
    },
    Resume {
        register: Option<(u32, u64)>,
        advance_pc: bool,
    },
    Park,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CpuPowerState {
    Off,
    On,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_vcpus(
    cpu_count: usize,
    kernel_start: u64,
    memory: &mut GuestMemory,
    block: &mut Option<BlockDevice>,
    console: &mut Option<ConsoleDevice>,
    gpu: &mut Option<GpuDevice>,
    inputs: &mut Option<[InputDevice; 3]>,
    network: &mut Option<NetDevice>,
    sound: &mut Option<SoundDevice>,
    control: &mut Option<DirectControl>,
    serial: &mut SerialOutput,
    display: bool,
    wait_for_poweroff: bool,
) -> Result<(u64, &'static str)> {
    let stopping = Arc::new(AtomicBool::new(false));
    let live_ids = Arc::new(Mutex::new(Vec::with_capacity(cpu_count)));
    let (event_sender, event_receiver) = mpsc::channel();

    thread::scope(|scope| -> Result<(u64, &'static str)> {
        let mut command_senders = Vec::with_capacity(cpu_count);
        let mut workers = Vec::with_capacity(cpu_count);
        for index in 0..cpu_count {
            let (command_sender, command_receiver) = mpsc::channel();
            command_senders.push(command_sender);
            let event_sender = event_sender.clone();
            let stopping = Arc::clone(&stopping);
            let live_ids = Arc::clone(&live_ids);
            workers.push(scope.spawn(move || {
                let result = run_vcpu_worker(
                    index,
                    &event_sender,
                    &command_receiver,
                    &stopping,
                    &live_ids,
                );
                if let Err(error) = &result {
                    let _ = event_sender.send(CpuEvent::Failed {
                        index,
                        error: format!("{error:#}"),
                    });
                }
                result
            }));
        }
        drop(event_sender);

        let coordinator_result = (|| -> Result<(Vec<u64>, &'static str)> {
            let mut vcpu_ids = vec![None; cpu_count];
            let mut redistributors = vec![None; cpu_count];
            while vcpu_ids.iter().any(Option::is_none) {
                match event_receiver
                    .recv()
                    .context("vCPU workers exited during creation")?
                {
                    CpuEvent::Ready {
                        index,
                        id,
                        redistributor,
                    } => {
                        if index >= cpu_count || vcpu_ids[index].replace(id).is_some() {
                            bail!("duplicate or invalid ready event from vCPU {index}");
                        }
                        redistributors[index] = Some(redistributor);
                    }
                    CpuEvent::Failed { index, error } => {
                        bail!("vCPU {index} failed during creation: {error}")
                    }
                    CpuEvent::Exit { index, .. } => {
                        bail!("vCPU {index} ran before all vCPUs were created")
                    }
                }
            }

            validate_redistributors(&redistributors)?;
            command_senders[0]
                .send(CpuCommand::Start {
                    pc: kernel_start,
                    arguments: [DTB_START, 0, 0, 0],
                })
                .context("could not start boot vCPU")?;
            let mut states = vec![CpuPowerState::Off; cpu_count];
            states[0] = CpuPowerState::On;
            let mut completion = None;
            let mut inputs_injected = false;
            let mut host_input = VecDeque::<HostInputEvent>::new();

            while completion.is_none() {
                let event = if display || network.is_some() {
                    match event_receiver.recv_timeout(Duration::from_millis(8)) {
                        Ok(event) => Some(event),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => {
                            bail!("all vCPU workers stopped")
                        }
                    }
                } else {
                    Some(event_receiver.recv().context("all vCPU workers stopped")?)
                };
                if let Some(gpu) = gpu.as_mut()
                    && display
                    && !gpu.pump_host_events(&mut host_input)?
                {
                    completion = Some("display window closed");
                    continue;
                }
                if let Some(inputs) = inputs.as_mut() {
                    while let Some(host_event) = host_input.pop_front() {
                        for input in inputs.iter_mut() {
                            input.inject_host_event(host_event, memory)?;
                        }
                    }
                    for (index, input) in inputs.iter().enumerate() {
                        set_input_irq(index, input.interrupt_asserted())?;
                    }
                } else {
                    host_input.clear();
                }
                if let Some(network) = network.as_mut() {
                    network.pump_backend(memory)?;
                    set_net_irq(network.interrupt_asserted())?;
                }
                let Some(event) = event else {
                    continue;
                };
                match event {
                    CpuEvent::Ready { index, .. } => {
                        bail!("duplicate ready event from vCPU {index}")
                    }
                    CpuEvent::Failed { index, error } => bail!("vCPU {index} failed: {error}"),
                    CpuEvent::Exit {
                        index,
                        kind:
                            CpuExitKind::Hvc {
                                function,
                                arguments,
                            },
                    } => {
                        if accepts_workload_poweroff(
                            function,
                            wait_for_poweroff,
                            serial.goal_reached,
                        ) {
                            completion = Some("workload completed and guest powered off");
                            continue;
                        }
                        completion = handle_psci(
                            index,
                            function,
                            arguments,
                            memory,
                            control.as_ref(),
                            &mut states,
                            &command_senders,
                        )?;
                    }
                    CpuEvent::Exit {
                        index,
                        kind:
                            CpuExitKind::Mmio {
                                exception,
                                write_value,
                            },
                    } => {
                        let result = handle_mmio_access(
                            &exception,
                            write_value,
                            memory,
                            block,
                            console,
                            gpu,
                            inputs,
                            network,
                            sound,
                            serial,
                        )?;
                        let register = mmio_target_register(exception.syndrome)?;
                        command_senders[index]
                            .send(CpuCommand::Resume {
                                register: result.read_value.map(|value| (register, value)),
                                advance_pc: true,
                            })
                            .with_context(|| format!("could not resume vCPU {index}"))?;
                        if result.marker_seen && control.is_none() && !wait_for_poweroff {
                            completion = Some("serial boot marker observed");
                        }
                    }
                }

                if completion.is_none()
                    && let (Some(control), Some(console)) = (control.as_mut(), console.as_mut())
                    && control.poll(console, memory, serial.contains(CONTROL_READY_MARKER))?
                {
                    completion = Some("control protocol capability probe completed");
                }
                if !inputs_injected
                    && serial.contains(INPUT_READY_MARKER)
                    && let Some(inputs) = inputs.as_mut()
                {
                    for input in inputs {
                        input.inject_scripted_events(memory)?;
                    }
                    inputs_injected = true;
                }
                if let Some(console) = console.as_ref() {
                    set_console_irq(console.interrupt_asserted())?;
                }
                if let Some(gpu) = gpu.as_ref() {
                    set_gpu_irq(gpu.interrupt_asserted())?;
                }
                if let Some(inputs) = inputs.as_ref() {
                    for (index, input) in inputs.iter().enumerate() {
                        set_input_irq(index, input.interrupt_asserted())?;
                    }
                }
                if let Some(network) = network.as_ref() {
                    set_net_irq(network.interrupt_asserted())?;
                }
                if let Some(sound) = sound.as_ref() {
                    set_sound_irq(sound.interrupt_asserted())?;
                }
            }

            let ids = vcpu_ids
                .into_iter()
                .map(|id| id.expect("all vCPU IDs were collected"))
                .collect::<Vec<_>>();
            Ok((
                ids,
                completion.expect("loop exits only with a completion reason"),
            ))
        })();

        stopping.store(true, Ordering::Release);
        let live_ids = live_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let cleanup_result = cancel_vcpus(&live_ids);
        for sender in &command_senders {
            let _ = sender.send(CpuCommand::Stop);
        }
        let mut join_result = Ok(());
        for worker in workers {
            let result = worker
                .join()
                .map_err(|_| anyhow::anyhow!("vCPU worker panicked"))
                .and_then(|result| result);
            if join_result.is_ok() {
                join_result = result;
            }
        }

        let (ids, completion) = coordinator_result?;
        cleanup_result?;
        join_result?;
        Ok((ids[0], completion))
    })
}

fn run_vcpu_worker(
    index: usize,
    event_sender: &Sender<CpuEvent>,
    command_receiver: &Receiver<CpuCommand>,
    stopping: &AtomicBool,
    live_ids: &Mutex<Vec<u64>>,
) -> Result<()> {
    let mut vcpu = VirtualCpu::create()?;
    live_ids
        .lock()
        .map_err(|_| anyhow::anyhow!("live vCPU ID lock is poisoned"))?
        .push(vcpu.id);
    let mpidr: u64 = index.try_into().context("vCPU index does not fit MPIDR")?;
    vcpu.set_sys_reg(HV_SYS_REG_MPIDR_EL1, mpidr)?;
    vcpu.set_sys_reg(HV_SYS_REG_ACTLR_EL1, 1 << 1)?;
    vcpu.set_reg(HV_REG_CPSR, PSTATE_EL1H_DAIF_MASKED)?;
    let mut redistributor = 0_u64;
    // SAFETY: The GIC exists, the vCPU is live on its owning thread, and its
    // MPIDR affinity was set immediately above.
    check("hv_gic_get_redistributor_base", unsafe {
        hv_gic_get_redistributor_base(vcpu.id, &raw mut redistributor)
    })?;
    event_sender
        .send(CpuEvent::Ready {
            index,
            id: vcpu.id,
            redistributor,
        })
        .context("vCPU coordinator stopped during creation")?;

    'worker: loop {
        let command = command_receiver
            .recv()
            .context("vCPU coordinator closed command channel")?;
        let CpuCommand::Start { pc, arguments } = command else {
            match command {
                CpuCommand::Stop => break,
                CpuCommand::Park => continue,
                CpuCommand::Resume { .. } => {
                    bail!("vCPU {index} received resume while powered off")
                }
                CpuCommand::Start { .. } => unreachable!(),
            }
        };
        prepare_vcpu_start(&vcpu, pc, arguments)?;

        loop {
            vcpu.run()?;
            let exit = vcpu.exit()?;
            match exit.reason {
                HV_EXIT_REASON_EXCEPTION => {
                    let syndrome = exit.exception.syndrome;
                    let exception_class = (syndrome >> 26) & 0x3f;
                    let kind = match exception_class {
                        ESR_EC_HVC_AARCH64 => CpuExitKind::Hvc {
                            function: vcpu.get_reg(0)?,
                            arguments: [vcpu.get_reg(1)?, vcpu.get_reg(2)?, vcpu.get_reg(3)?],
                        },
                        0x18 => {
                            handle_sysreg(&vcpu, syndrome)?;
                            continue;
                        }
                        0x24 | 0x25 => CpuExitKind::Mmio {
                            exception: exit.exception,
                            write_value: mmio_write_value(&vcpu, syndrome)?,
                        },
                        _ => {
                            let pc = vcpu.get_reg(HV_REG_PC)?;
                            bail!(
                                "unhandled vCPU {index} exception: ec={exception_class:#x}, esr={syndrome:#x}, pc={pc:#x}, ipa={:#x}",
                                exit.exception.physical_address
                            );
                        }
                    };
                    event_sender
                        .send(CpuEvent::Exit { index, kind })
                        .context("vCPU coordinator stopped while handling an exit")?;
                    match command_receiver
                        .recv()
                        .context("vCPU coordinator closed command channel")?
                    {
                        CpuCommand::Resume {
                            register,
                            advance_pc: should_advance_pc,
                        } => {
                            if let Some((register, value)) = register {
                                write_gpr(&vcpu, register, value)?;
                            }
                            if should_advance_pc {
                                advance_pc(&vcpu)?;
                            }
                        }
                        CpuCommand::Park => continue 'worker,
                        CpuCommand::Stop => break 'worker,
                        CpuCommand::Start { .. } => {
                            bail!("vCPU {index} received start while already running")
                        }
                    }
                }
                HV_EXIT_REASON_VTIMER_ACTIVATED => {}
                HV_EXIT_REASON_CANCELED if stopping.load(Ordering::Acquire) => break 'worker,
                HV_EXIT_REASON_CANCELED => {
                    bail!("vCPU {index} execution was canceled unexpectedly")
                }
                reason => bail!("unexpected vCPU {index} exit reason {reason}"),
            }
        }
    }

    vcpu.destroy()
}

fn prepare_vcpu_start(vcpu: &VirtualCpu, pc: u64, arguments: [u64; 4]) -> Result<()> {
    vcpu.set_reg(HV_REG_CPSR, PSTATE_EL1H_DAIF_MASKED)?;
    vcpu.set_reg(HV_REG_PC, pc)?;
    for (register, value) in arguments.into_iter().enumerate() {
        vcpu.set_reg(
            register
                .try_into()
                .expect("four argument registers fit u32"),
            value,
        )?;
    }
    Ok(())
}

fn advance_pc(vcpu: &VirtualCpu) -> Result<()> {
    let pc = vcpu.get_reg(HV_REG_PC)?;
    vcpu.set_reg(HV_REG_PC, pc + 4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrappedSystemRegister {
    op0: u64,
    op1: u64,
    crn: u64,
    crm: u64,
    op2: u64,
}

fn decode_sysreg(syndrome: u64) -> (TrappedSystemRegister, u32, bool) {
    let iss = syndrome & 0x01ff_ffff;
    (
        TrappedSystemRegister {
            op0: (iss >> 20) & 0x3,
            op1: (iss >> 14) & 0x7,
            crn: (iss >> 10) & 0xf,
            crm: (iss >> 1) & 0xf,
            op2: (iss >> 17) & 0x7,
        },
        ((iss >> 5) & 0x1f) as u32,
        (iss & 1) != 0,
    )
}

fn handle_sysreg(vcpu: &VirtualCpu, syndrome: u64) -> Result<()> {
    const ID_AA64ISAR2_EL1: TrappedSystemRegister = TrappedSystemRegister {
        op0: 3,
        op1: 0,
        crn: 0,
        crm: 6,
        op2: 2,
    };
    const MDSCR_EL1: TrappedSystemRegister = TrappedSystemRegister {
        op0: 2,
        op1: 0,
        crn: 0,
        crm: 2,
        op2: 2,
    };
    const OSDLR_EL1: TrappedSystemRegister = TrappedSystemRegister {
        op0: 2,
        op1: 0,
        crn: 1,
        crm: 3,
        op2: 4,
    };
    const OSLAR_EL1: TrappedSystemRegister = TrappedSystemRegister {
        op0: 2,
        op1: 0,
        crn: 1,
        crm: 0,
        op2: 4,
    };

    let (register, target, is_read) = decode_sysreg(syndrome);
    let known_debug_register = matches!(register, MDSCR_EL1 | OSDLR_EL1 | OSLAR_EL1);
    if is_read && (known_debug_register || register == ID_AA64ISAR2_EL1) {
        write_gpr(vcpu, target, 0)?;
    } else if !is_read && known_debug_register {
        // Asterion does not expose guest debug facilities in this first boot
        // slice. Linux may still lock or initialize their architectural
        // registers, so accept those writes without changing host state.
    } else {
        let pc = vcpu.get_reg(HV_REG_PC)?;
        bail!(
            "unhandled system-register trap: {register:?}, target=x{target}, {}, esr={syndrome:#x}, pc={pc:#x}",
            if is_read { "read" } else { "write" }
        );
    }

    let pc = vcpu.get_reg(HV_REG_PC)?;
    vcpu.set_reg(HV_REG_PC, pc + 4)
}

fn accepts_workload_poweroff(function: u64, wait_for_poweroff: bool, goal_reached: bool) -> bool {
    const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
    function == PSCI_SYSTEM_OFF && wait_for_poweroff && goal_reached
}

#[allow(clippy::too_many_arguments)]
fn handle_psci(
    cpu_index: usize,
    function: u64,
    arguments: [u64; 3],
    memory: &GuestMemory,
    control: Option<&DirectControl>,
    states: &mut [CpuPowerState],
    command_senders: &[Sender<CpuCommand>],
) -> Result<Option<&'static str>> {
    const PSCI_VERSION: u64 = 0x8400_0000;
    const PSCI_CPU_OFF: u64 = 0x8400_0002;
    const PSCI_CPU_ON_64: u64 = 0xc400_0003;
    const PSCI_AFFINITY_INFO_64: u64 = 0xc400_0004;
    const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
    const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;
    const PSCI_FEATURES: u64 = 0x8400_000a;
    const PSCI_VERSION_0_2: u64 = 0x0000_0002;
    const PSCI_NOT_SUPPORTED: u64 = u64::MAX;
    const PSCI_INVALID_PARAMETERS: u64 = u64::MAX - 1;
    const PSCI_ALREADY_ON: u64 = u64::MAX - 3;
    const PSCI_AFFINITY_ON: u64 = 0;
    const PSCI_AFFINITY_OFF: u64 = 1;

    if matches!(function, PSCI_SYSTEM_OFF | PSCI_SYSTEM_RESET) {
        if control.is_some_and(DirectControl::shutdown_accepted) {
            return Ok(Some("control protocol completed and guest powered off"));
        }
        bail!("guest requested system shutdown before completing the boot goal");
    }

    if function == PSCI_CPU_OFF {
        states[cpu_index] = CpuPowerState::Off;
        command_senders[cpu_index]
            .send(CpuCommand::Park)
            .with_context(|| format!("could not park vCPU {cpu_index}"))?;
        return Ok(None);
    }

    let result = match function {
        PSCI_VERSION => PSCI_VERSION_0_2,
        PSCI_CPU_ON_64 => {
            let Some(target) = affinity_index(arguments[0], states.len()) else {
                send_psci_result(cpu_index, PSCI_INVALID_PARAMETERS, command_senders)?;
                return Ok(None);
            };
            if states[target] == CpuPowerState::On {
                PSCI_ALREADY_ON
            } else if memory
                .checked_offset(arguments[1], 4, "secondary CPU entry")
                .is_err()
            {
                PSCI_INVALID_PARAMETERS
            } else {
                command_senders[target]
                    .send(CpuCommand::Start {
                        pc: arguments[1],
                        arguments: [arguments[2], 0, 0, 0],
                    })
                    .with_context(|| format!("could not start vCPU {target}"))?;
                states[target] = CpuPowerState::On;
                0
            }
        }
        PSCI_AFFINITY_INFO_64 if arguments[1] == 0 => {
            let Some(target) = affinity_index(arguments[0], states.len()) else {
                send_psci_result(cpu_index, PSCI_INVALID_PARAMETERS, command_senders)?;
                return Ok(None);
            };
            match states[target] {
                CpuPowerState::On => PSCI_AFFINITY_ON,
                CpuPowerState::Off => PSCI_AFFINITY_OFF,
            }
        }
        PSCI_FEATURES => match arguments[0] {
            PSCI_VERSION
            | PSCI_CPU_OFF
            | PSCI_CPU_ON_64
            | PSCI_AFFINITY_INFO_64
            | PSCI_SYSTEM_OFF
            | PSCI_SYSTEM_RESET
            | PSCI_FEATURES => 0,
            _ => PSCI_NOT_SUPPORTED,
        },
        _ => PSCI_NOT_SUPPORTED,
    };
    send_psci_result(cpu_index, result, command_senders)?;
    Ok(None)
}

fn send_psci_result(
    cpu_index: usize,
    result: u64,
    command_senders: &[Sender<CpuCommand>],
) -> Result<()> {
    command_senders[cpu_index]
        .send(CpuCommand::Resume {
            register: Some((0, result)),
            advance_pc: false,
        })
        .with_context(|| format!("could not resume vCPU {cpu_index} after PSCI"))
}

fn affinity_index(mpidr: u64, cpu_count: usize) -> Option<usize> {
    if mpidr & !0xff != 0 {
        return None;
    }
    usize::try_from(mpidr)
        .ok()
        .filter(|index| *index < cpu_count)
}

struct MmioResult {
    read_value: Option<u64>,
    marker_seen: bool,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn handle_mmio_access(
    exception: &VcpuExitException,
    write_value: Option<u64>,
    memory: &mut GuestMemory,
    block: &mut Option<BlockDevice>,
    console: &mut Option<ConsoleDevice>,
    gpu: &mut Option<GpuDevice>,
    inputs: &mut Option<[InputDevice; 3]>,
    network: &mut Option<NetDevice>,
    sound: &mut Option<SoundDevice>,
    serial: &mut SerialOutput,
) -> Result<MmioResult> {
    let syndrome = exception.syndrome;
    if (syndrome & (1 << 24)) == 0 {
        bail!("MMIO data abort has no valid instruction syndrome: {syndrome:#x}");
    }
    let address = exception.physical_address;
    let is_uart = (UART_START..UART_START + UART_SIZE).contains(&address);
    let is_block = (VIRTIO_BLOCK_START..VIRTIO_BLOCK_START + VIRTIO_BLOCK_SIZE).contains(&address)
        && block.is_some();
    let is_console = (VIRTIO_CONSOLE_START..VIRTIO_CONSOLE_START + VIRTIO_CONSOLE_SIZE)
        .contains(&address)
        && console.is_some();
    let is_gpu =
        (VIRTIO_GPU_START..VIRTIO_GPU_START + VIRTIO_GPU_SIZE).contains(&address) && gpu.is_some();
    let input_index = VIRTIO_INPUT_STARTS.iter().position(|start| {
        (*start..*start + VIRTIO_INPUT_SIZE).contains(&address) && inputs.is_some()
    });
    let is_network = (VIRTIO_NET_START..VIRTIO_NET_START + VIRTIO_NET_SIZE).contains(&address)
        && network.is_some();
    let is_sound = (VIRTIO_SOUND_START..VIRTIO_SOUND_START + VIRTIO_SOUND_SIZE).contains(&address)
        && sound.is_some();
    if !is_uart
        && !is_block
        && !is_console
        && !is_gpu
        && input_index.is_none()
        && !is_network
        && !is_sound
    {
        bail!("unhandled MMIO at {address:#x}, esr={syndrome:#x}");
    }

    let is_write = ((syndrome >> 6) & 1) != 0;
    let size = 1_usize << ((syndrome >> 22) & 0x3);
    if !matches!(size, 1 | 2 | 4 | 8) {
        bail!("invalid MMIO access size {size}");
    }
    if is_write != write_value.is_some() {
        bail!("MMIO access direction does not match captured register value");
    }
    let mut marker_seen = false;
    let mut read_value = None;
    if is_uart {
        let offset = address - UART_START;
        if is_write {
            let value = write_value.expect("validated MMIO write value");
            if offset == 0 {
                marker_seen = serial.write(value.to_le_bytes()[0])?;
            }
        } else {
            read_value = Some(match offset {
                0x18 => (1 << 7) | (1 << 4),
                _ => 0,
            });
        }
    } else if is_block {
        let block = block
            .as_mut()
            .expect("block address requires a block device");
        let offset = address - VIRTIO_BLOCK_START;
        if is_write {
            block.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(block.read(offset, size)?);
        }
        set_block_irq(block.interrupt_asserted())?;
    } else if is_console {
        let console = console
            .as_mut()
            .expect("console address requires a console device");
        let offset = address - VIRTIO_CONSOLE_START;
        if is_write {
            console.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(console.read(offset, size)?);
        }
        set_console_irq(console.interrupt_asserted())?;
    } else if is_gpu {
        let gpu = gpu.as_mut().expect("GPU address requires a GPU device");
        let offset = address - VIRTIO_GPU_START;
        if is_write {
            gpu.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(gpu.read(offset, size)?);
        }
        set_gpu_irq(gpu.interrupt_asserted())?;
    } else if let Some(index) = input_index {
        let input = &mut inputs.as_mut().expect("input address requires devices")[index];
        let offset = address - VIRTIO_INPUT_STARTS[index];
        if is_write {
            input.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(input.read(offset, size)?);
        }
        set_input_irq(index, input.interrupt_asserted())?;
    } else if is_network {
        let network = network
            .as_mut()
            .expect("network address requires a network device");
        let offset = address - VIRTIO_NET_START;
        if is_write {
            network.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(network.read(offset, size)?);
        }
        set_net_irq(network.interrupt_asserted())?;
    } else {
        let sound = sound
            .as_mut()
            .expect("sound address requires a sound device");
        let offset = address - VIRTIO_SOUND_START;
        if is_write {
            sound.write(
                offset,
                size,
                write_value.expect("validated MMIO write value"),
                memory,
            )?;
        } else {
            read_value = Some(sound.read(offset, size)?);
        }
        set_sound_irq(sound.interrupt_asserted())?;
    }
    Ok(MmioResult {
        read_value,
        marker_seen,
    })
}

fn mmio_target_register(syndrome: u64) -> Result<u32> {
    if syndrome & (1 << 24) == 0 {
        bail!("MMIO data abort has no valid instruction syndrome: {syndrome:#x}");
    }
    Ok(((syndrome >> 16) & 0x1f) as u32)
}

fn mmio_write_value(vcpu: &VirtualCpu, syndrome: u64) -> Result<Option<u64>> {
    let register = mmio_target_register(syndrome)?;
    (((syndrome >> 6) & 1) != 0)
        .then(|| read_gpr(vcpu, register).map(|value| truncate_mmio_write_value(value, syndrome)))
        .transpose()
}

fn truncate_mmio_write_value(value: u64, syndrome: u64) -> u64 {
    let bytes = 1_u32 << ((syndrome >> 22) & 0x3);
    if bytes == 8 {
        value
    } else {
        value & ((1_u64 << (bytes * 8)) - 1)
    }
}

fn validate_redistributors(redistributors: &[Option<u64>]) -> Result<()> {
    let stride = query_size(
        "hv_gic_get_redistributor_size",
        hv_gic_get_redistributor_size,
    )? as u64;
    let mut addresses = redistributors
        .iter()
        .copied()
        .collect::<Option<Vec<_>>>()
        .context("a vCPU omitted its GIC redistributor address")?;
    addresses.sort_unstable();
    for (index, address) in addresses.into_iter().enumerate() {
        let expected = GICR_START + u64::try_from(index).expect("vCPU index fits u64") * stride;
        if address != expected {
            bail!(
                "vCPU redistributor layout is not contiguous: slot {index} is {address:#x}, expected {expected:#x}"
            );
        }
    }
    Ok(())
}

fn cancel_vcpus(ids: &[u64]) -> Result<()> {
    let mut first_error = None;
    for id in ids {
        let mut id = *id;
        // SAFETY: The ID was returned by `hv_vcpu_create`. A one-element
        // writable array remains valid for this synchronous cancellation.
        let result = unsafe { hv_vcpus_exit(&raw mut id, 1) };
        if result != HV_SUCCESS && first_error.is_none() {
            first_error = Some(result);
        }
    }
    if let Some(result) = first_error {
        check("hv_vcpus_exit", result)?;
    }
    Ok(())
}

fn set_block_irq(asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    let intid = GIC_SPI_BASE + VIRTIO_BLOCK_SPI_OFFSET;
    // SAFETY: The native GIC is active for the VM and `intid` is the SPI
    // advertised for the block device in Asterion's generated FDT.
    check("hv_gic_set_spi", unsafe { hv_gic_set_spi(intid, asserted) })
}

fn set_console_irq(asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    let intid = GIC_SPI_BASE + VIRTIO_CONSOLE_SPI_OFFSET;
    // SAFETY: The native GIC is active and `intid` matches the generated FDT.
    check("hv_gic_set_spi", unsafe { hv_gic_set_spi(intid, asserted) })
}

fn set_gpu_irq(asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    let intid = GIC_SPI_BASE + VIRTIO_GPU_SPI_OFFSET;
    // SAFETY: The native GIC is active and `intid` matches the generated FDT.
    check("hv_gic_set_spi", unsafe { hv_gic_set_spi(intid, asserted) })
}

fn set_input_irq(index: usize, asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    let offset = *VIRTIO_INPUT_SPI_OFFSETS
        .get(index)
        .context("virtio-input IRQ index is out of range")?;
    // SAFETY: The native GIC is active and this SPI matches the indexed input
    // node in the generated FDT.
    check("hv_gic_set_spi", unsafe {
        hv_gic_set_spi(GIC_SPI_BASE + offset, asserted)
    })
}

fn set_net_irq(asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    // SAFETY: The native GIC is active and this SPI matches the virtio-net
    // node in the generated FDT.
    check("hv_gic_set_spi", unsafe {
        hv_gic_set_spi(GIC_SPI_BASE + VIRTIO_NET_SPI_OFFSET, asserted)
    })
}

fn set_sound_irq(asserted: bool) -> Result<()> {
    const GIC_SPI_BASE: u32 = 32;
    // SAFETY: The native GIC is active and this SPI matches the virtio-snd
    // node in the generated FDT.
    check("hv_gic_set_spi", unsafe {
        hv_gic_set_spi(GIC_SPI_BASE + VIRTIO_SOUND_SPI_OFFSET, asserted)
    })
}

fn read_gpr(vcpu: &VirtualCpu, register: u32) -> Result<u64> {
    if register == 31 {
        Ok(0)
    } else {
        vcpu.get_reg(register)
    }
}

fn write_gpr(vcpu: &VirtualCpu, register: u32, value: u64) -> Result<()> {
    if register == 31 {
        Ok(())
    } else {
        vcpu.set_reg(register, value)
    }
}

struct VirtualMachine {
    active: bool,
}

impl VirtualMachine {
    fn create() -> Result<Self> {
        // SAFETY: A null configuration requests Apple's documented default VM
        // configuration. This process owns the single VM until `destroy`.
        check("hv_vm_create", unsafe { hv_vm_create(ptr::null_mut()) })?;
        Ok(Self { active: true })
    }

    fn maximum_vcpus(&self) -> Result<u32> {
        debug_assert!(self.active);
        let mut count = 0_u32;
        // SAFETY: `count` is valid writable storage for the duration of the
        // call and a VM is active.
        check("hv_vm_get_max_vcpu_count", unsafe {
            hv_vm_get_max_vcpu_count(&raw mut count)
        })?;
        Ok(count)
    }

    fn create_gic(&self, layout: &GicLayout) -> Result<()> {
        debug_assert!(self.active);
        debug_assert_ne!(layout.distributor_alignment, 0);
        debug_assert_ne!(layout.redistributor_alignment, 0);
        let config = GicConfig::create()?;
        // SAFETY: `config` is live, both addresses were checked against the
        // alignments reported by Hypervisor.framework, and the VM is active.
        check("hv_gic_config_set_distributor_base", unsafe {
            hv_gic_config_set_distributor_base(config.object, GICD_START)
        })?;
        // SAFETY: Same ownership and alignment argument as above.
        check("hv_gic_config_set_redistributor_base", unsafe {
            hv_gic_config_set_redistributor_base(config.object, GICR_START)
        })?;
        // SAFETY: The VM exists, no vCPU has been created, and the live config
        // contains non-overlapping distributor and redistributor regions.
        check("hv_gic_create", unsafe { hv_gic_create(config.object) })?;
        Ok(())
    }

    fn destroy(&mut self) -> Result<()> {
        if self.active {
            // SAFETY: All vCPUs and mappings are destroyed before this method
            // is called by `probe`.
            check("hv_vm_destroy", unsafe { hv_vm_destroy() })?;
            self.active = false;
        }
        Ok(())
    }
}

struct GicConfig {
    object: *mut c_void,
}

impl GicConfig {
    fn create() -> Result<Self> {
        // SAFETY: This constructor has no inputs and returns an owned OS
        // object, which `Drop` releases with `os_release`.
        let object = unsafe { hv_gic_config_create() };
        if object.is_null() {
            bail!("hv_gic_config_create returned null")
        }
        Ok(Self { object })
    }
}

impl Drop for GicConfig {
    fn drop(&mut self) {
        // SAFETY: `object` is the single retained reference returned by
        // `hv_gic_config_create` and is released exactly once here.
        unsafe { os_release(self.object) };
    }
}

impl Drop for VirtualMachine {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Best-effort cleanup for the VM owned by this process.
            let _ = unsafe { hv_vm_destroy() };
        }
    }
}

struct GuestMemory {
    address: *mut c_void,
    size: usize,
    guest_address: u64,
    mapped: bool,
    allocated: bool,
    external_mappings: BTreeMap<u64, usize>,
}

impl GuestMemory {
    fn allocate(size: usize, guest_address: u64) -> Result<Self> {
        if size == 0 {
            bail!("guest memory must not be empty");
        }
        let mut address = ptr::null_mut();
        // SAFETY: `address` is valid output storage. Hypervisor.framework
        // allocates page-aligned anonymous memory owned by this process.
        check("hv_vm_allocate", unsafe {
            hv_vm_allocate(&raw mut address, size, 0)
        })?;
        if address.is_null() {
            bail!("hv_vm_allocate succeeded without returning an address");
        }

        let flags = HV_MEMORY_READ | HV_MEMORY_WRITE | HV_MEMORY_EXEC;
        // SAFETY: `address` and `size` describe the allocation returned above;
        // the guest address is page aligned and the VM is active.
        let result = unsafe { hv_vm_map(address, guest_address, size, flags) };
        if result != HV_SUCCESS {
            // SAFETY: Mapping failed, so only the allocation needs cleanup.
            let _ = unsafe { hv_vm_deallocate(address, size) };
            check("hv_vm_map", result)?;
        }

        Ok(Self {
            address,
            size,
            guest_address,
            mapped: true,
            allocated: true,
            external_mappings: BTreeMap::new(),
        })
    }

    fn destroy(&mut self) -> Result<()> {
        let mappings = std::mem::take(&mut self.external_mappings);
        for (guest_address, length) in mappings {
            // SAFETY: Each exact range was successfully installed by
            // `map_external` and has not otherwise been removed.
            check("hv_vm_unmap external mapping", unsafe {
                hv_vm_unmap(guest_address, length)
            })?;
        }
        if self.mapped {
            // SAFETY: This exact guest range was mapped by `allocate`.
            check("hv_vm_unmap", unsafe {
                hv_vm_unmap(self.guest_address, self.size)
            })?;
            self.mapped = false;
        }
        if self.allocated {
            // SAFETY: This exact host allocation was returned by
            // `hv_vm_allocate` and is no longer mapped.
            check("hv_vm_deallocate", unsafe {
                hv_vm_deallocate(self.address, self.size)
            })?;
            self.allocated = false;
        }
        Ok(())
    }

    fn write(&mut self, guest_address: u64, bytes: &[u8]) -> Result<()> {
        let offset = self.checked_offset(guest_address, bytes.len(), "write")?;
        // SAFETY: The checked range lies within the live host allocation and
        // `bytes` is a distinct valid source slice.
        unsafe {
            ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.address.cast::<u8>().add(offset),
                bytes.len(),
            );
        }
        Ok(())
    }

    fn read(&self, guest_address: u64, bytes: &mut [u8]) -> Result<()> {
        let offset = self.checked_offset(guest_address, bytes.len(), "read")?;
        // SAFETY: The checked range lies within the live host allocation and
        // `bytes` is a distinct valid destination slice.
        unsafe {
            ptr::copy_nonoverlapping(
                self.address.cast::<u8>().add(offset),
                bytes.as_mut_ptr(),
                bytes.len(),
            );
        }
        Ok(())
    }

    fn checked_offset(&self, guest_address: u64, length: usize, operation: &str) -> Result<usize> {
        let offset = guest_address
            .checked_sub(self.guest_address)
            .with_context(|| format!("guest {operation} starts before RAM: {guest_address:#x}"))?;
        let offset: usize = offset
            .try_into()
            .with_context(|| format!("guest {operation} offset does not fit host address space"))?;
        let end = offset
            .checked_add(length)
            .with_context(|| format!("guest {operation} range overflows"))?;
        if end > self.size {
            bail!(
                "guest {operation} {guest_address:#x}..{:#x} exceeds RAM ending at {:#x}",
                guest_address + length as u64,
                self.guest_address + self.size as u64
            );
        }
        Ok(offset)
    }
}

impl GuestAddressSpace for GuestMemory {
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
        Self::read(self, address, bytes)
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
        Self::write(self, address, bytes)
    }

    #[cfg(feature = "venus")]
    fn host_address(&self, address: u64, length: usize) -> Result<usize> {
        let offset = self.checked_offset(address, length, "host-address lookup")?;
        Ok(self.address.cast::<u8>() as usize + offset)
    }

    #[cfg(feature = "venus")]
    fn map_external(&mut self, address: u64, host_address: usize, length: usize) -> Result<()> {
        const HVF_MAPPING_GRANULE: usize = 16 * 1024;
        if length == 0
            || !address.is_multiple_of(HVF_MAPPING_GRANULE as u64)
            || !host_address.is_multiple_of(HVF_MAPPING_GRANULE)
            || !length.is_multiple_of(HVF_MAPPING_GRANULE)
        {
            bail!(
                "external HVF mapping requires 16 KiB-aligned addresses and length: guest={address:#x}, host={host_address:#x}, length={length:#x}"
            );
        }
        let end = address
            .checked_add(length as u64)
            .context("external guest mapping overflows")?;
        if self
            .external_mappings
            .iter()
            .any(|(&start, &mapped_length)| {
                let mapped_end = start + mapped_length as u64;
                address < mapped_end && start < end
            })
        {
            bail!("external guest mapping overlaps an existing mapping");
        }
        // SAFETY: The renderer returned a page-aligned live host mapping and
        // the checked guest range does not overlap another external mapping.
        check("hv_vm_map external mapping", unsafe {
            hv_vm_map(
                host_address as *mut c_void,
                address,
                length,
                HV_MEMORY_READ | HV_MEMORY_WRITE,
            )
        })?;
        self.external_mappings.insert(address, length);
        Ok(())
    }

    #[cfg(feature = "venus")]
    fn unmap_external(&mut self, address: u64, length: usize) -> Result<()> {
        let Some(mapped_length) = self.external_mappings.get(&address).copied() else {
            bail!("external guest mapping at {address:#x} does not exist");
        };
        if mapped_length != length {
            bail!("external guest unmap length does not match its mapping");
        }
        // SAFETY: This exact range was successfully installed by
        // `map_external` and remains mapped.
        check("hv_vm_unmap external mapping", unsafe {
            hv_vm_unmap(address, length)
        })?;
        self.external_mappings.remove(&address);
        Ok(())
    }
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        for (&guest_address, &length) in &self.external_mappings {
            // SAFETY: Best-effort cleanup for exact live external mappings.
            let _ = unsafe { hv_vm_unmap(guest_address, length) };
        }
        self.external_mappings.clear();
        if self.mapped {
            // SAFETY: Best-effort cleanup of the mapping owned by this value.
            if unsafe { hv_vm_unmap(self.guest_address, self.size) } == HV_SUCCESS {
                self.mapped = false;
            }
        }
        if self.allocated && !self.mapped {
            // SAFETY: Best-effort cleanup of the allocation owned by this
            // value after successfully removing its mapping.
            let _ = unsafe { hv_vm_deallocate(self.address, self.size) };
        }
    }
}

struct VirtualCpu {
    id: u64,
    exit_state: *mut c_void,
    active: bool,
}

impl VirtualCpu {
    fn create() -> Result<Self> {
        let mut id = 0_u64;
        let mut exit_state = ptr::null_mut();
        // SAFETY: Both output pointers are valid. A null configuration asks
        // for the documented default vCPU configuration.
        check("hv_vcpu_create", unsafe {
            hv_vcpu_create(&raw mut id, &raw mut exit_state, ptr::null_mut())
        })?;
        Ok(Self {
            id,
            exit_state,
            active: true,
        })
    }

    fn destroy(&mut self) -> Result<()> {
        if self.active {
            // SAFETY: The vCPU was created and is destroyed on its owning
            // thread before the VM is destroyed.
            check("hv_vcpu_destroy", unsafe { hv_vcpu_destroy(self.id) })?;
            self.active = false;
        }
        Ok(())
    }

    fn get_reg(&self, register: u32) -> Result<u64> {
        debug_assert!(self.active);
        let mut value = 0;
        // SAFETY: The vCPU is active on its owning thread and `value` is valid
        // writable storage for the synchronous call.
        check("hv_vcpu_get_reg", unsafe {
            hv_vcpu_get_reg(self.id, register, &raw mut value)
        })?;
        Ok(value)
    }

    fn set_reg(&self, register: u32, value: u64) -> Result<()> {
        debug_assert!(self.active);
        // SAFETY: The vCPU is active on its owning thread and `register` is a
        // Hypervisor.framework ARM general-purpose register identifier.
        check("hv_vcpu_set_reg", unsafe {
            hv_vcpu_set_reg(self.id, register, value)
        })
    }

    fn set_sys_reg(&self, register: u16, value: u64) -> Result<()> {
        debug_assert!(self.active);
        // SAFETY: The vCPU is active on its owning thread and `register` is a
        // documented Hypervisor.framework ARM system-register identifier.
        check("hv_vcpu_set_sys_reg", unsafe {
            hv_vcpu_set_sys_reg(self.id, register, value)
        })
    }

    fn run(&self) -> Result<()> {
        debug_assert!(self.active);
        // SAFETY: The vCPU is active and run on the same thread that created
        // it. The VM, GIC, and guest memory outlive this call.
        check("hv_vcpu_run", unsafe { hv_vcpu_run(self.id) })
    }

    fn exit(&self) -> Result<VcpuExit> {
        if self.exit_state.is_null() {
            bail!("vCPU has no exit-state pointer")
        }
        // SAFETY: Hypervisor.framework owns this pointer for the vCPU's
        // lifetime and updates it before each successful `hv_vcpu_run` return.
        Ok(unsafe { *self.exit_state.cast::<VcpuExit>() })
    }
}

impl Drop for VirtualCpu {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Best-effort cleanup on the vCPU's owning thread.
            let _ = unsafe { hv_vcpu_destroy(self.id) };
        }
    }
}

fn check(operation: &str, result: i32) -> Result<()> {
    if result == HV_SUCCESS {
        return Ok(());
    }
    let unsigned = u32::from_ne_bytes(result.to_ne_bytes());
    Err(anyhow::anyhow!(
        "{operation} failed with Hypervisor.framework status 0x{unsigned:08x}"
    ))
    .with_context(|| match unsigned {
        0xfae9_4007 => "the process may be missing the virtualization entitlement",
        0xfae9_400f => "the requested operation is unsupported on this host",
        _ => "direct Hypervisor.framework operation failed",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_poweroff_requires_success_and_never_accepts_reset() {
        assert!(accepts_workload_poweroff(0x8400_0008, true, true));
        assert!(!accepts_workload_poweroff(0x8400_0008, true, false));
        assert!(!accepts_workload_poweroff(0x8400_0008, false, true));
        assert!(!accepts_workload_poweroff(0x8400_0009, true, true));
    }

    #[test]
    fn guest_ram_base_is_page_aligned() {
        assert_eq!(GUEST_RAM_BASE % 16_384, 0);
    }

    #[test]
    fn decodes_osdlr_write_trap() {
        let (register, target, is_read) = decode_sysreg(0x6228_07e6);
        assert_eq!(
            register,
            TrappedSystemRegister {
                op0: 2,
                op1: 0,
                crn: 1,
                crm: 3,
                op2: 4,
            }
        );
        assert_eq!(target, 31);
        assert!(!is_read);
    }

    #[test]
    fn uses_arm64_image_text_offset() {
        let mut header = [0_u8; 64];
        header[8..16].copy_from_slice(&0x80000_u64.to_le_bytes());
        assert_eq!(kernel_entry(&header).unwrap(), RAM_START + 0x80000);
    }

    #[test]
    fn maps_flat_mpidr_affinities_to_cpu_indexes() {
        assert_eq!(affinity_index(0, 4), Some(0));
        assert_eq!(affinity_index(3, 4), Some(3));
        assert_eq!(affinity_index(4, 4), None);
        assert_eq!(affinity_index(0x100, 4), None);
    }

    #[test]
    fn truncates_mmio_store_registers_to_the_access_width() {
        let value = 0xfeed_face_dead_beef;
        assert_eq!(truncate_mmio_write_value(value, 0 << 22), 0xef);
        assert_eq!(truncate_mmio_write_value(value, 1 << 22), 0xbeef);
        assert_eq!(truncate_mmio_write_value(value, 2 << 22), 0xdead_beef);
        assert_eq!(truncate_mmio_write_value(value, 3 << 22), value);
    }
}
