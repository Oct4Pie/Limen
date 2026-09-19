#![allow(unsafe_code)]

use std::{ffi::c_void, ptr};

use anyhow::{Context, Result, bail};

const GUEST_RAM_BASE: u64 = 0x4000_0000;
const HV_SUCCESS: i32 = 0;
const HV_MEMORY_READ: u64 = 1 << 0;
const HV_MEMORY_WRITE: u64 = 1 << 1;
const HV_MEMORY_EXEC: u64 = 1 << 2;

#[link(name = "Hypervisor", kind = "framework")]
unsafe extern "C" {
    fn hv_vm_get_max_vcpu_count(max_vcpu_count: *mut u32) -> i32;
    fn hv_vm_create(config: *mut c_void) -> i32;
    fn hv_vm_destroy() -> i32;
    fn hv_vm_allocate(address: *mut *mut c_void, size: usize, flags: u64) -> i32;
    fn hv_vm_deallocate(address: *mut c_void, size: usize) -> i32;
    fn hv_vm_map(address: *mut c_void, ipa: u64, size: usize, flags: u64) -> i32;
    fn hv_vm_unmap(ipa: u64, size: usize) -> i32;
    fn hv_vcpu_create(vcpu: *mut u64, exit: *mut *mut c_void, config: *mut c_void) -> i32;
    fn hv_vcpu_destroy(vcpu: u64) -> i32;
}

#[derive(Debug)]
pub(super) struct ProbeReport {
    pub(super) maximum_vcpus: u32,
    pub(super) memory_bytes: usize,
    pub(super) guest_ram_base: u64,
    pub(super) vcpu_id: u64,
    pub(super) exit_state_available: bool,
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
}
