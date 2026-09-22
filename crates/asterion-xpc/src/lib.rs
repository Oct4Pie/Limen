//! The declared, app-bundled XPC channel used by Asterion Home and its VMM
//! service. The first implementation proves service activation; later stages
//! carry the typed boot and IOSurface-presentation contracts over this channel.

pub const VMM_SERVICE_NAME: &str = "dev.asterion.vm.vmm-service";
const VMM_SERVICE_NAME_C: &[u8] = b"dev.asterion.vm.vmm-service\0";

/// Confirm that the declared app-private VMM XPC service is reachable and
/// identify its service process. This does not start a VM or touch a guest disk.
///
/// # Errors
///
/// Returns the native XPC failure reason when the service cannot be contacted
/// or does not return the fixed bounded handshake response.
pub fn ping_vmm_service() -> Result<i32, String> {
    #[cfg(target_os = "macos")]
    {
        let mut pid = 0_i32;
        // SAFETY: The service name is a static NUL-terminated C string; the
        // output pointer is valid for one i32. The C bridge never retains it.
        let status = unsafe {
            asterion_xpc_ping_vmm_service(VMM_SERVICE_NAME_C.as_ptr().cast(), &raw mut pid)
        };
        if status == 0 {
            Ok(pid)
        } else {
            Err(format!("XPC service handshake failed with status {status}"))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Asterion's bundled XPC service is available only on macOS".to_owned())
    }
}

/// Verify that the declared service can import and re-export an `IOSurface`
/// capability through the app-private XPC connection.
///
/// This is a bridge smoke test only: it creates no VM, transfers no pixels to
/// CPU memory, and does not make the service a VMM owner.
///
/// # Errors
///
/// Returns the native XPC error when activation, surface capability transfer,
/// or the returned surface dimensions fail verification.
pub fn round_trip_test_surface() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: The service name is static and NUL-terminated. The C bridge
        // owns all temporary IOSurface and XPC object references.
        let status =
            unsafe { asterion_xpc_round_trip_surface(VMM_SERVICE_NAME_C.as_ptr().cast(), 64, 32) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!(
                "XPC IOSurface capability round trip failed with status {status}"
            ))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Asterion's bundled XPC service is available only on macOS".to_owned())
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn asterion_xpc_ping_vmm_service(service_name: *const std::ffi::c_char, pid: *mut i32) -> i32;
    fn asterion_xpc_round_trip_surface(
        service_name: *const std::ffi::c_char,
        width: u32,
        height: u32,
    ) -> i32;
    fn asterion_xpc_service_main() -> i32;
}

/// Run the launchd-managed service event loop.
///
/// # Errors
///
/// Returns only when the native XPC bootstrap rejects the service setup.
pub fn run_vmm_service() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: The C service owns its process-lifetime XPC event loop and
        // requires no Rust pointers or callbacks.
        let status = unsafe { asterion_xpc_service_main() };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("VMM XPC service exited with status {status}"))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Asterion's VMM XPC service requires macOS".to_owned())
    }
}
