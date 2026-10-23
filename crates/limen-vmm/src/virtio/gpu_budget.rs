//! Device-wide quotas for resources owned by the live virtio-gpu device.
//! A reservation moves into the resource/context owner and releases on drop;
//! mappings and attachments do not charge the same payload a second time.

use std::{cell::Cell, rc::Rc};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub bytes: u64,
    pub resources: usize,
    pub contexts: usize,
    pub backing_entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        // CPU fixtures and standalone device callers still have a finite limit.
        // The boot path replaces this before servicing any guest commands.
        Self {
            bytes: 512 * 1024 * 1024,
            resources: 16_384,
            contexts: 256,
            backing_entries: 262_144,
        }
    }
}

impl Limits {
    fn for_host(host_bytes: u64, guest_bytes: u64) -> Self {
        let reserve = (host_bytes / 4).max(2 * GIB);
        Self {
            bytes: host_bytes
                .saturating_sub(guest_bytes)
                .saturating_sub(reserve)
                .min(8 * GIB),
            ..Self::default()
        }
    }
}

/// Read physical capacity once at boot, never in the command service path.
#[allow(unsafe_code)]
pub(super) fn host_limits(guest_bytes: u64) -> std::io::Result<Limits> {
    let mut bytes = 0_u64;
    let mut length = std::mem::size_of_val(&bytes);
    // SAFETY: hw.memsize returns a u64 into this correctly sized live buffer.
    // The null new-value pointer makes this a read-only sysctl.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            std::ptr::from_mut(&mut bytes).cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length != std::mem::size_of_val(&bytes) || bytes == 0 {
        return Err(std::io::Error::other("invalid host physical memory size"));
    }
    Ok(Limits::for_host(bytes, guest_bytes))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Usage {
    bytes: u64,
    resources: usize,
    contexts: usize,
    backing_entries: usize,
}

#[derive(Debug)]
pub(super) struct Budget {
    limits: Limits,
    used: Rc<Cell<Usage>>,
}

#[derive(Debug)]
pub(super) struct Reservation {
    used: Rc<Cell<Usage>>,
    charge: Usage,
}

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            used: Rc::new(Cell::new(Usage::default())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.used.get() == Usage::default()
    }

    pub fn resource(&self, bytes: u64) -> Option<Reservation> {
        self.reserve(Usage {
            bytes,
            resources: 1,
            ..Usage::default()
        })
    }

    #[cfg(any(test, feature = "venus"))]
    pub fn context(&self) -> Option<Reservation> {
        self.reserve(Usage {
            contexts: 1,
            ..Usage::default()
        })
    }

    pub fn backing(&self, entries: usize) -> Option<Reservation> {
        self.reserve(Usage {
            backing_entries: entries,
            ..Usage::default()
        })
    }

    /// Account a renderer mapping larger than the requested blob size.
    #[cfg(any(test, feature = "venus"))]
    pub fn grow(&self, reservation: &mut Reservation, bytes: u64) -> bool {
        debug_assert!(Rc::ptr_eq(&self.used, &reservation.used));
        if bytes <= reservation.charge.bytes {
            return true;
        }
        let mut used = self.used.get();
        let Some(next) = used.bytes.checked_add(bytes - reservation.charge.bytes) else {
            return false;
        };
        if next > self.limits.bytes {
            return false;
        }
        used.bytes = next;
        self.used.set(used);
        reservation.charge.bytes = bytes;
        true
    }

    fn reserve(&self, charge: Usage) -> Option<Reservation> {
        let used = self.used.get();
        let next = Usage {
            bytes: used.bytes.checked_add(charge.bytes)?,
            resources: used.resources.checked_add(charge.resources)?,
            contexts: used.contexts.checked_add(charge.contexts)?,
            backing_entries: used.backing_entries.checked_add(charge.backing_entries)?,
        };
        if next.bytes > self.limits.bytes
            || next.resources > self.limits.resources
            || next.contexts > self.limits.contexts
            || next.backing_entries > self.limits.backing_entries
        {
            return None;
        }
        self.used.set(next);
        Some(Reservation {
            used: Rc::clone(&self.used),
            charge,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let used = self.used.get();
        self.used.set(Usage {
            bytes: used.bytes - self.charge.bytes,
            resources: used.resources - self.charge.resources,
            contexts: used.contexts - self.charge.contexts,
            backing_entries: used.backing_entries - self.charge.backing_entries,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small_budget() -> Budget {
        Budget::new(Limits {
            bytes: 100,
            resources: 2,
            contexts: 1,
            backing_entries: 4,
        })
    }

    #[test]
    fn mixed_resource_owners_share_bytes_and_release_only_on_drop() {
        let budget = small_budget();
        let surface = budget.resource(60).unwrap();
        let exported_blob = budget.resource(40).unwrap();
        assert!(budget.resource(1).is_none());
        // References to one owner, as with mapping/scanout/attachment aliases,
        // have no independent payload reservation.
        let _mapping_alias = &exported_blob;
        assert_eq!(budget.used.get().bytes, 100);
        drop(surface);
        let replacement = budget.resource(60).unwrap();
        assert!(budget.resource(0).is_none());
        drop(replacement);
        drop(exported_blob);
        assert!(budget.is_empty());
    }

    #[test]
    fn contexts_and_guest_backing_have_independent_aggregate_limits() {
        let budget = small_budget();
        let context = budget.context().unwrap();
        let backing = budget.backing(3).unwrap();
        assert!(budget.context().is_none());
        assert!(budget.backing(2).is_none());
        let tail = budget.backing(1).unwrap();
        drop(context);
        assert!(budget.context().is_some());
        drop(backing);
        assert!(budget.backing(3).is_some());
        drop(tail);
        assert!(budget.is_empty());
    }

    #[test]
    fn failed_creation_returns_reservations_and_overflow_cannot_wrap() {
        let budget = Budget::new(Limits {
            bytes: u64::MAX,
            ..Limits::default()
        });
        {
            let _uncommitted = budget.resource(u64::MAX).unwrap();
            assert!(budget.resource(1).is_none());
        }
        assert!(budget.is_empty());
        assert!(budget.resource(u64::MAX).is_some());
    }

    #[test]
    fn a_larger_renderer_mapping_must_fit_and_failed_growth_keeps_the_charge() {
        let budget = small_budget();
        let mut blob = budget.resource(60).unwrap();
        assert!(!budget.grow(&mut blob, 101));
        assert_eq!(budget.used.get().bytes, 60);
        assert!(budget.grow(&mut blob, 100));
        assert!(!budget.grow(&mut blob, u64::MAX));
        drop(blob);
        assert!(budget.is_empty());
    }

    #[test]
    fn physical_capacity_subtracts_guest_and_host_reserve_without_a_floor() {
        assert_eq!(Limits::for_host(16 * GIB, 8 * GIB).bytes, 4 * GIB);
        assert_eq!(Limits::for_host(8 * GIB, 7 * GIB).bytes, 0);
        assert_eq!(Limits::for_host(64 * GIB, 16 * GIB).bytes, 8 * GIB);
        assert_eq!(Limits::for_host(0, u64::MAX).bytes, 0);
    }
}
