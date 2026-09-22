#[cfg(target_os = "macos")]
mod macos_settings;
#[cfg(target_os = "macos")]
mod presentation_host;

#[cfg(target_os = "macos")]
fn main() {
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--xpc-surface-round-trip"))
    {
        match asterion_xpc::round_trip_test_surface() {
            Ok(()) => {
                println!("Asterion VMM XPC service round-tripped an IOSurface capability");
                return;
            }
            Err(error) => {
                eprintln!("Asterion VMM XPC surface transport is unavailable: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--xpc-service-ping")) {
        match asterion_xpc::ping_vmm_service() {
            Ok(pid) => {
                println!("Asterion VMM XPC service is reachable (pid {pid})");
                return;
            }
            Err(error) => {
                eprintln!("Asterion VMM XPC service is unavailable: {error}");
                std::process::exit(1);
            }
        }
    }
    if let Err(error) = macos_settings::run() {
        eprintln!("Asterion could not start: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Asterion.app requires macOS");
    std::process::exit(1);
}
