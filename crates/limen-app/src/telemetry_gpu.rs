//! The Mac GPU's "Device Utilization %" from the `IOAccelerator`'s
//! `PerformanceStatistics`, as `ioreg -c IOAccelerator` shows it. Whole Mac,
//! all apps; a busy share, not clock or power.
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

type CfRef = *const c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(main: u32, matching: *mut c_void, existing: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CfRef,
        allocator: CfRef,
        options: u32,
    ) -> CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32) -> CfRef;
    fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFGetTypeID(object: CfRef) -> usize;
    fn CFNumberGetValue(number: CfRef, kind: isize, value: *mut c_void) -> bool;
    fn CFRelease(object: CfRef);
}

const UTF8: u32 = 0x0800_0100;
const SINT64: isize = 4;

struct Keys {
    statistics: usize,
    utilization: usize,
}

fn string(text: &std::ffi::CStr) -> CfRef {
    // SAFETY: a NUL-terminated literal; the string is kept for the process.
    unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) }
}

/// The first accelerator and the two keys, created once and kept.
fn accelerator() -> Option<(u32, &'static Keys)> {
    static STATE: OnceLock<Option<(u32, Keys)>> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        let mut iterator = 0_u32;
        // SAFETY: IOServiceMatching returns a dictionary that
        // IOServiceGetMatchingServices consumes.
        let status = unsafe {
            IOServiceGetMatchingServices(
                0,
                IOServiceMatching(c"IOAccelerator".as_ptr()),
                &raw mut iterator,
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: a valid iterator from the call above.
        let service = unsafe { IOIteratorNext(iterator) };
        // SAFETY: released once; the service keeps its own reference.
        unsafe { IOObjectRelease(iterator) };
        if service == 0 {
            return None;
        }
        Some((
            service,
            Keys {
                statistics: string(c"PerformanceStatistics") as usize,
                utilization: string(c"Device Utilization %") as usize,
            },
        ))
    });
    state.as_ref().map(|(service, keys)| (*service, keys))
}

/// None where the Mac doesn't publish the statistic.
pub(crate) fn busy_percent() -> Option<u32> {
    let (service, keys) = accelerator()?;
    // SAFETY: a live registry entry and a CFString key; the copy is released.
    let statistics = unsafe {
        IORegistryEntryCreateCFProperty(service, keys.statistics as CfRef, std::ptr::null(), 0)
    };
    if statistics.is_null() {
        return None;
    }
    let mut value = 0_i64;
    // SAFETY: the type is checked before use as a dictionary and a number.
    let found = unsafe {
        CFGetTypeID(statistics) == CFDictionaryGetTypeID() && {
            let number = CFDictionaryGetValue(statistics, keys.utilization as CfRef);
            !number.is_null()
                && CFGetTypeID(number) == CFNumberGetTypeID()
                && CFNumberGetValue(number, SINT64, (&raw mut value).cast())
        }
    };
    // SAFETY: created by the Copy/Create rule above.
    unsafe { CFRelease(statistics) };
    found
        .then(|| u32::try_from(value).ok())
        .flatten()
        .filter(|v| *v <= 100)
}

#[cfg(test)]
mod tests {
    #[test]
    fn apple_gpu_reports_a_busy_share() {
        let busy = super::busy_percent();
        assert!(busy.is_none_or(|v| v <= 100));
        if cfg!(target_arch = "aarch64") {
            assert!(busy.is_some());
        }
    }
}
