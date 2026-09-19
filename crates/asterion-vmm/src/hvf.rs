#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    fs,
    io::{self, Write},
    ptr,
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
        VIRTIO_CONSOLE_SIZE, VIRTIO_CONSOLE_SPI_OFFSET, VIRTIO_CONSOLE_START,
    },
    virtio::{BlockDevice, ConsoleDevice, GuestAddressSpace},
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
    fn hv_gic_get_redistributor_base_alignment(alignment: *mut usize) -> i32;
    fn hv_gic_config_create() -> *mut c_void;
    fn hv_gic_config_set_distributor_base(config: *mut c_void, address: u64) -> i32;
    fn hv_gic_config_set_redistributor_base(config: *mut c_void, address: u64) -> i32;
    fn hv_gic_create(config: *mut c_void) -> i32;
    fn hv_gic_set_spi(intid: u32, level: bool) -> i32;
    fn os_release(object: *mut c_void);
    fn hv_vcpu_create(vcpu: *mut u64, exit: *mut *mut c_void, config: *mut c_void) -> i32;
    fn hv_vcpu_destroy(vcpu: u64) -> i32;
    fn hv_vcpu_get_reg(vcpu: u64, reg: u32, value: *mut u64) -> i32;
    fn hv_vcpu_set_reg(vcpu: u64, reg: u32, value: u64) -> i32;
    fn hv_vcpu_set_sys_reg(vcpu: u64, reg: u16, value: u64) -> i32;
    fn hv_vcpu_run(vcpu: u64) -> i32;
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

pub(super) fn boot(request: &DirectBootRequest) -> Result<BootReport> {
    let memory_bytes: usize = request
        .memory_bytes
        .try_into()
        .context("guest memory does not fit the host address space")?;
    let kernel = fs::read(&request.kernel)
        .with_context(|| format!("could not read kernel {}", request.kernel.display()))?;
    let initrd = fs::read(&request.initrd)
        .with_context(|| format!("could not read initrd {}", request.initrd.display()))?;
    let gic = GicLayout::query()?;
    let kernel_start = kernel_entry(&kernel)?;
    let initrd_end = checked_end(INITRD_START, initrd.len(), "initrd")?;
    let dtb = machine::build_device_tree(&DeviceTree {
        memory_size: request.memory_bytes,
        command_line: &request.command_line,
        initrd: Some((INITRD_START, initrd_end)),
        gicd_size: gic.distributor_size as u64,
        gicr_size: gic.redistributor_size as u64,
        has_block_device: request.disk.is_some(),
        has_console_device: request.control != ControlMode::Disabled,
    })?;
    validate_boot_layout(
        memory_bytes,
        kernel_start,
        kernel.len(),
        initrd.len(),
        dtb.len(),
    )?;

    let mut vm = VirtualMachine::create()?;
    vm.create_gic(&gic)?;
    let mut memory = GuestMemory::allocate(memory_bytes, GUEST_RAM_BASE)?;
    memory.write(kernel_start, &kernel)?;
    memory.write(INITRD_START, &initrd)?;
    memory.write(DTB_START, &dtb)?;
    let mut block = request.disk.as_deref().map(BlockDevice::open).transpose()?;
    let mut console = (request.control != ControlMode::Disabled).then(ConsoleDevice::new);
    let mut control = DirectControl::new(request.control);

    let mut vcpu = VirtualCpu::create()?;
    vcpu.set_sys_reg(HV_SYS_REG_MPIDR_EL1, 0)?;
    vcpu.set_sys_reg(HV_SYS_REG_ACTLR_EL1, 1 << 1)?;
    vcpu.set_reg(HV_REG_CPSR, PSTATE_EL1H_DAIF_MASKED)?;
    vcpu.set_reg(HV_REG_PC, kernel_start)?;
    vcpu.set_reg(0, DTB_START)?;
    vcpu.set_reg(1, 0)?;
    vcpu.set_reg(2, 0)?;
    vcpu.set_reg(3, 0)?;

    eprintln!(
        "starting direct guest: 1 vCPU, {} MiB; kernel={kernel_start:#x}, initrd={INITRD_START:#x}, dtb={DTB_START:#x}",
        memory_bytes / (1024 * 1024),
    );
    let mut serial = SerialOutput::new(&request.success_marker);
    let completion = run_guest(
        &vcpu,
        &mut memory,
        &mut block,
        &mut console,
        &mut control,
        &mut serial,
    )?;
    let report = BootReport {
        vcpu_id: vcpu.id,
        completion,
        serial_bytes: serial.bytes.len(),
    };

    vcpu.destroy()?;
    memory.destroy()?;
    vm.destroy()?;
    Ok(report)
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
        if GICR_START + redistributor_size as u64 > UART_START {
            bail!("GIC redistributor overlaps the UART region");
        }
        Ok(Self {
            distributor_size,
            redistributor_size,
            distributor_alignment,
            redistributor_alignment,
        })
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
}

impl SerialOutput {
    fn new(marker: &str) -> Self {
        Self {
            bytes: Vec::new(),
            marker: marker.as_bytes().to_vec(),
        }
    }

    fn write(&mut self, byte: u8) -> Result<bool> {
        io::stdout().write_all(&[byte])?;
        io::stdout().flush()?;
        self.bytes.push(byte);
        Ok(self.bytes.ends_with(&self.marker))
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

fn run_guest(
    vcpu: &VirtualCpu,
    memory: &mut GuestMemory,
    block: &mut Option<BlockDevice>,
    console: &mut Option<ConsoleDevice>,
    control: &mut Option<DirectControl>,
    serial: &mut SerialOutput,
) -> Result<&'static str> {
    loop {
        vcpu.run()?;
        let exit = vcpu.exit()?;
        match exit.reason {
            HV_EXIT_REASON_EXCEPTION => {
                let syndrome = exit.exception.syndrome;
                let exception_class = (syndrome >> 26) & 0x3f;
                match exception_class {
                    ESR_EC_HVC_AARCH64 => {
                        if handle_hvc(vcpu)? {
                            if control
                                .as_ref()
                                .is_some_and(DirectControl::shutdown_accepted)
                            {
                                return Ok("control protocol completed and guest powered off");
                            }
                            bail!(
                                "guest requested system shutdown before completing the boot goal"
                            );
                        }
                    }
                    0x18 => handle_sysreg(vcpu, syndrome)?,
                    0x24 | 0x25 => {
                        if handle_mmio(vcpu, &exit.exception, memory, block, console, serial)?
                            && control.is_none()
                        {
                            return Ok("serial boot marker observed");
                        }
                    }
                    _ => {
                        let pc = vcpu.get_reg(HV_REG_PC)?;
                        bail!(
                            "unhandled vCPU exception: ec={exception_class:#x}, esr={syndrome:#x}, pc={pc:#x}, ipa={:#x}",
                            exit.exception.physical_address
                        );
                    }
                }
            }
            HV_EXIT_REASON_VTIMER_ACTIVATED => {}
            HV_EXIT_REASON_CANCELED => bail!("vCPU execution was canceled before the boot marker"),
            reason => bail!("unexpected Hypervisor.framework exit reason {reason}"),
        }

        if let (Some(control), Some(console)) = (control.as_mut(), console.as_mut())
            && control.poll(console, memory, serial.contains(CONTROL_READY_MARKER))?
        {
            return Ok("control protocol capability probe completed");
        }
        if let Some(console) = console.as_ref() {
            set_console_irq(console.interrupt_asserted())?;
        }
    }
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

fn handle_hvc(vcpu: &VirtualCpu) -> Result<bool> {
    const PSCI_VERSION: u64 = 0x8400_0000;
    const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
    const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;
    const PSCI_VERSION_0_2: u64 = 0x0000_0002;
    const PSCI_NOT_SUPPORTED: u64 = u64::MAX;

    let function = vcpu.get_reg(0)?;
    if matches!(function, PSCI_SYSTEM_OFF | PSCI_SYSTEM_RESET) {
        return Ok(true);
    }
    let result = match function {
        PSCI_VERSION => PSCI_VERSION_0_2,
        _ => PSCI_NOT_SUPPORTED,
    };
    vcpu.set_reg(0, result)?;
    Ok(false)
}

fn handle_mmio(
    vcpu: &VirtualCpu,
    exception: &VcpuExitException,
    memory: &mut GuestMemory,
    block: &mut Option<BlockDevice>,
    console: &mut Option<ConsoleDevice>,
    serial: &mut SerialOutput,
) -> Result<bool> {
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
    if !is_uart && !is_block && !is_console {
        let pc = vcpu.get_reg(HV_REG_PC)?;
        bail!("unhandled MMIO at {address:#x}, esr={syndrome:#x}, pc={pc:#x}");
    }

    let is_write = ((syndrome >> 6) & 1) != 0;
    let register = ((syndrome >> 16) & 0x1f) as u32;
    let size = 1_usize << ((syndrome >> 22) & 0x3);
    let mut marker_seen = false;
    if is_uart {
        let offset = address - UART_START;
        if is_write {
            let value = read_gpr(vcpu, register)?;
            if offset == 0 {
                marker_seen = serial.write(value.to_le_bytes()[0])?;
            }
        } else {
            let value = match offset {
                0x18 => (1 << 7) | (1 << 4),
                _ => 0,
            };
            write_gpr(vcpu, register, value)?;
        }
    } else if is_block {
        let block = block
            .as_mut()
            .expect("block address requires a block device");
        let offset = address - VIRTIO_BLOCK_START;
        if is_write {
            block.write(offset, size, read_gpr(vcpu, register)?, memory)?;
        } else {
            write_gpr(vcpu, register, block.read(offset, size)?)?;
        }
        set_block_irq(block.interrupt_asserted())?;
    } else {
        let console = console
            .as_mut()
            .expect("console address requires a console device");
        let offset = address - VIRTIO_CONSOLE_START;
        if is_write {
            console.write(offset, size, read_gpr(vcpu, register)?, memory)?;
        } else {
            write_gpr(vcpu, register, console.read(offset, size)?)?;
        }
        set_console_irq(console.interrupt_asserted())?;
    }
    if !matches!(size, 1 | 2 | 4 | 8) {
        bail!("invalid MMIO access size {size}");
    }

    let pc = vcpu.get_reg(HV_REG_PC)?;
    vcpu.set_reg(HV_REG_PC, pc + 4)?;
    Ok(marker_seen)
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
        })
    }

    fn destroy(&mut self) -> Result<()> {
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
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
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
}
