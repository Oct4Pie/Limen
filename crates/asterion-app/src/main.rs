#[cfg(target_os = "macos")]
mod macos_settings;
#[cfg(target_os = "macos")]
mod presentation_host;
#[cfg(target_os = "macos")]
mod settings_form;
#[cfg(target_os = "macos")]
mod setup_view;

#[cfg(target_os = "macos")]
fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--offscreen-ui-check")) {
        let result = (|| -> anyhow::Result<()> {
            let arguments: Vec<_> = std::env::args_os().skip(2).collect();
            anyhow::ensure!(arguments.len() == 1, "provide a test bundle executable");
            macos_settings::check_offscreen(std::path::Path::new(&arguments[0]))
        })();
        if let Err(error) = result {
            eprintln!("Offscreen UI check failed: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--prepare-runtime-in-test-root"))
    {
        if let Err(error) = asterion_app::test_runtime_setup::prepare(std::env::args_os().skip(2)) {
            eprintln!("Isolated runtime preparation failed: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--xpc-surface-round-trip"))
    {
        match asterion_xpc::round_trip_test_surface() {
            Ok(()) => {
                println!("Limen VMM XPC service round-tripped an IOSurface capability");
                return;
            }
            Err(error) => {
                eprintln!("Limen VMM XPC surface transport is unavailable: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--xpc-presentation-cross-process"))
    {
        match xpc_presentation_cross_process_smoke() {
            Ok(()) => {
                println!("Limen VMM acquired an app-registered IOSurface across processes");
                return;
            }
            Err(error) => {
                eprintln!("Limen cross-process presentation transport failed: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--xpc-service-ping")) {
        match asterion_xpc::ping_vmm_service() {
            Ok(pid) => {
                println!("Limen VMM XPC service is reachable (pid {pid})");
                return;
            }
            Err(error) => {
                eprintln!("Limen VMM XPC service is unavailable: {error}");
                std::process::exit(1);
            }
        }
    }
    if let Err(error) = macos_settings::run() {
        eprintln!("Limen could not start: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
fn xpc_presentation_cross_process_smoke() -> Result<(), String> {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 32;
    const SESSION: &str = "xpc-cross-process-smoke";

    let client = asterion_xpc::PresentationClient::connect()?;
    let surfaces = (0..3)
        .map(|_| asterion_xpc::PresentationSurface::new_bgra(WIDTH, HEIGHT))
        .collect::<Result<Vec<_>, _>>()?;
    client.register_session(SESSION, &surfaces)?;
    eprintln!("Home smoke presentation broker pid: {}", client.peer_pid());
    let relay = asterion_xpc::PresentationRelay::new(client.clone())?;

    let result = (|| -> Result<(), String> {
        let executable = std::env::current_exe()
            .map_err(|error| format!("could not locate Limen executable: {error}"))?;
        let vmm = executable
            .parent()
            .ok_or_else(|| "Limen executable has no MacOS directory".to_owned())?
            .join("asterion-vmm");
        let mut command = std::process::Command::new(&vmm);
        command.args([
            "xpc-presentation-probe",
            "--session",
            SESSION,
            "--width",
            "64",
            "--height",
            "32",
        ]);
        let inheritance = relay.prepare_child(&mut command)?;
        let status = command
            .status()
            .map_err(|error| format!("could not launch {}: {error}", vmm.display()));
        let restore = inheritance.restore();
        let status = status?;
        restore?;
        if !status.success() {
            return Err(format!(
                "bundled VMM presentation probe exited with {status}"
            ));
        }
        Ok(())
    })();

    let unregister = client.unregister_session(SESSION);
    result?;
    unregister?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Limen.app requires macOS");
    std::process::exit(1);
}
