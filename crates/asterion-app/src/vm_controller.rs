//! Process ownership for one Asterion VMM child.
//!
//! The native UI talks to this module, never directly to `Command` or a guest
//! disk. It keeps VMM process exit distinct from guest readiness and makes a
//! forced termination an explicit recovery operation rather than an implicit
//! side effect of closing a Settings window.

use crate::{
    bundle_resources::BundleResources,
    disk_store::DiskStore,
    vm_service::{
        PreparedDirectBoot, VmLaunchPlan, prepare_default_direct_boot, prepare_steam_direct_boot,
    },
};
use anyhow::{Context, Result, bail};
use asterion_core::{
    AppPreferences, FailureStage, GraphicsStack, RuntimeCapabilities, SteamLibraryReport,
    VmLifecycle, VmLifecycleEvent, VmLifecycleState,
};
use std::{
    collections::VecDeque,
    io::Read,
    process::{Child, ExitStatus, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
};

const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
const MAX_RETAINED_LOG_LINES: usize = 512;

unsafe extern "C" {
    fn kill(process_id: i32, signal: i32) -> i32;
}

const SIGTERM: i32 = 15;

/// Which VMM output stream produced one controller-owned log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmLogStream {
    StandardOutput,
    StandardError,
}

/// One bounded line emitted by the VMM child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmLogLine {
    pub stream: VmLogStream,
    pub line: String,
}

/// A process observation that a Home or Diagnostics view can render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmProcessObservation {
    Running,
    Exited(ExitStatus),
}

/// The sole owner of Asterion's direct-VMM child process.
#[derive(Debug, Default)]
pub struct VmController {
    lifecycle: VmLifecycle,
    child: Option<Child>,
    logs: VecDeque<VmLogLine>,
    log_receiver: Option<Receiver<VmLogLine>>,
    capabilities: Option<RuntimeCapabilities>,
    steam_library: Option<SteamLibraryReport>,
}

impl VmController {
    /// Create a controller with no guest process or mutable-disk operation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the state the app must show rather than inferring one from a PID.
    #[must_use]
    pub fn lifecycle(&self) -> &VmLifecycleState {
        self.lifecycle.state()
    }

    /// Return the retained tail of VMM output for the Diagnostics view.
    #[must_use]
    pub fn logs(&self) -> &VecDeque<VmLogLine> {
        &self.logs
    }

    /// Return the last bounded Steam inventory the active guest reported.
    ///
    /// Absence means the guest did not advertise or complete the optional
    /// report; it never means Steam is unavailable or signed out.
    #[must_use]
    pub fn steam_library(&self) -> Option<&SteamLibraryReport> {
        self.steam_library.as_ref()
    }

    /// Return the last bounded capability projection emitted by the active
    /// guest. Absence is not a negative capability result.
    #[must_use]
    pub fn capabilities(&self) -> Option<&RuntimeCapabilities> {
        self.capabilities.as_ref()
    }

    /// Prepare the app-owned disk and start one VMM child without blocking UI.
    ///
    /// # Errors
    ///
    /// Returns an error after recording the correct disk or VMM failure stage.
    /// It refuses a second start while a live child remains owned by this
    /// controller and never changes a disk after the child is started.
    pub fn prepare_and_start(
        &mut self,
        resources: &BundleResources,
        disks: &DiskStore,
        preferences: &AppPreferences,
        stack: &GraphicsStack,
    ) -> Result<PreparedDirectBoot> {
        self.prepare_and_start_with(resources, disks, preferences, stack, false)
    }

    /// Prepare and start a fresh desktop session that opens the native Steam
    /// client.  This is used only after the Library has resolved a reported,
    /// eligible title stack; the VMM remains unaware of title preferences.
    ///
    /// # Errors
    ///
    /// Returns the same lifecycle, disk, or VMM-start errors as a normal
    /// desktop start.
    pub fn prepare_and_start_steam(
        &mut self,
        resources: &BundleResources,
        disks: &DiskStore,
        preferences: &AppPreferences,
        stack: &GraphicsStack,
    ) -> Result<PreparedDirectBoot> {
        self.prepare_and_start_with(resources, disks, preferences, stack, true)
    }

    fn prepare_and_start_with(
        &mut self,
        resources: &BundleResources,
        disks: &DiskStore,
        preferences: &AppPreferences,
        stack: &GraphicsStack,
        launch_steam: bool,
    ) -> Result<PreparedDirectBoot> {
        self.ensure_stopped()?;
        self.lifecycle.apply(VmLifecycleEvent::StartRequested)?;
        let prepared = match if launch_steam {
            prepare_steam_direct_boot(resources, disks, preferences, stack)
        } else {
            prepare_default_direct_boot(resources, disks, preferences, stack)
        } {
            Ok(prepared) => prepared,
            Err(error) => return Err(self.fail(FailureStage::Disk, &error)),
        };
        self.lifecycle.apply(VmLifecycleEvent::DiskPrepared)?;
        self.start_plan(&prepared.launch)?;
        Ok(prepared)
    }

    /// Start a prevalidated VMM child after a controller has prepared its disk.
    ///
    /// This public seam keeps subprocess behaviour testable without creating a
    /// VM. It is valid only in the `Booting` lifecycle state.
    ///
    /// # Errors
    ///
    /// Returns an error when the lifecycle does not already own a prepared
    /// disk, the command cannot start, or another child is still live.
    pub fn start_plan(&mut self, plan: &VmLaunchPlan) -> Result<()> {
        if self.child.is_some() {
            bail!("Asterion already owns a running VMM child");
        }
        if !matches!(self.lifecycle.state(), VmLifecycleState::Booting) {
            bail!("a VMM child may start only after disk preparation");
        }
        let mut command = plan.command();
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match command
            .spawn()
            .with_context(|| format!("could not start VMM {}", plan.executable.display()))
        {
            Ok(child) => child,
            Err(error) => return Err(self.fail(FailureStage::Vm, &error)),
        };
        let stdout = child
            .stdout
            .take()
            .context("VMM child stdout was not captured")?;
        let stderr = child
            .stderr
            .take()
            .context("VMM child stderr was not captured")?;
        let (sender, receiver) = channel();
        pump_log_stream(stdout, VmLogStream::StandardOutput, sender.clone());
        pump_log_stream(stderr, VmLogStream::StandardError, sender);
        self.child = Some(child);
        self.log_receiver = Some(receiver);
        self.capabilities = None;
        self.steam_library = None;
        Ok(())
    }

    /// Observe whether the VMM is still alive without blocking the app thread.
    ///
    /// A zero exit is a clean VMM stop; a nonzero exit is a visible VMM
    /// failure. Neither is treated as proof that the guest desktop became
    /// ready.
    ///
    /// # Errors
    ///
    /// Returns an error if process observation itself fails.
    pub fn poll(&mut self) -> Result<VmProcessObservation> {
        self.drain_logs()?;
        let Some(child) = self.child.as_mut() else {
            bail!("Asterion has no VMM child to observe");
        };
        let status = child.try_wait().context("could not observe VMM process")?;
        let Some(status) = status else {
            return Ok(VmProcessObservation::Running);
        };
        self.child = None;
        self.log_receiver = None;
        if status.success() {
            self.transition_to_stopped()?;
        } else {
            self.lifecycle.apply(VmLifecycleEvent::Failed {
                stage: FailureStage::Vm,
                message: format!("VMM exited unsuccessfully: {status}"),
            })?;
        }
        Ok(VmProcessObservation::Exited(status))
    }

    /// Record a guest readiness observation from the future control/log bridge.
    ///
    /// This does not guess readiness merely because the VMM process exists.
    ///
    /// # Errors
    ///
    /// Returns an error unless the VMM is currently booting.
    pub fn report_desktop_ready(&mut self) -> Result<()> {
        self.lifecycle.apply(VmLifecycleEvent::DesktopReady)?;
        Ok(())
    }

    /// Ask the long-running VMM to request a normal guest-agent shutdown.
    ///
    /// `SIGTERM` is not treated as process termination by an app-owned VMM:
    /// its signal handler queues the authenticated guest-control shutdown and
    /// waits for the guest's regular power-off. `force_stop` remains the
    /// recovery path when that conversation cannot complete.
    ///
    /// # Errors
    ///
    /// Returns an error if no VMM is running or the signal cannot be delivered.
    pub fn request_graceful_stop(&mut self) -> Result<()> {
        if !matches!(
            self.lifecycle.state(),
            VmLifecycleState::DesktopReady | VmLifecycleState::GameRunning { .. }
        ) {
            bail!(
                "Asterion can request a clean shutdown only after the guest desktop is ready; use recovery if boot is stuck"
            );
        }
        let Some(child) = self.child.as_ref() else {
            bail!("Asterion has no VMM child to stop");
        };
        let process_id: i32 = child
            .id()
            .try_into()
            .context("VMM process ID does not fit the host signal API")?;
        self.lifecycle.apply(VmLifecycleEvent::StopRequested)?;
        // SAFETY: `process_id` comes from the live child this controller owns.
        // The VMM installs a SIGTERM handler that requests guest shutdown;
        // this is not the recovery kill path.
        if unsafe { kill(process_id, SIGTERM) } != 0 {
            let error = anyhow::Error::from(std::io::Error::last_os_error());
            return Err(self.fail(FailureStage::Vm, &error));
        }
        eprintln!("Asterion requested graceful guest shutdown for VMM process {process_id}");
        Ok(())
    }

    /// Force-stop a VMM that cannot be shut down through the guest control path.
    ///
    /// This is a recovery primitive for an explicit user action. The ordinary
    /// UI must use the guest's eventual control shutdown protocol instead.
    ///
    /// # Errors
    ///
    /// Returns an error if no child exists or it cannot be terminated/reaped.
    pub fn force_stop(&mut self) -> Result<()> {
        let Some(mut child) = self.child.take() else {
            bail!("Asterion has no VMM child to force-stop");
        };
        self.log_receiver = None;
        self.lifecycle.apply(VmLifecycleEvent::StopRequested)?;
        child.kill().context("could not terminate VMM process")?;
        let status = child
            .wait()
            .context("could not reap terminated VMM process")?;
        self.lifecycle.apply(VmLifecycleEvent::Stopped)?;
        eprintln!("Asterion force-stopped VMM process: {status}");
        Ok(())
    }

    fn ensure_stopped(&mut self) -> Result<()> {
        if matches!(self.lifecycle.state(), VmLifecycleState::Failed { .. }) {
            self.lifecycle.apply(VmLifecycleEvent::Recover)?;
        }
        if !matches!(self.lifecycle.state(), VmLifecycleState::Stopped) {
            bail!("Asterion is already active: {:?}", self.lifecycle.state());
        }
        Ok(())
    }

    fn transition_to_stopped(&mut self) -> Result<()> {
        if !matches!(self.lifecycle.state(), VmLifecycleState::Stopping) {
            self.lifecycle.apply(VmLifecycleEvent::StopRequested)?;
        }
        self.lifecycle.apply(VmLifecycleEvent::Stopped)?;
        Ok(())
    }

    fn drain_logs(&mut self) -> Result<()> {
        let Some(receiver) = &self.log_receiver else {
            return Ok(());
        };
        while let Ok(line) = receiver.try_recv() {
            if line.line == "ASTERION_LINUX_SHELL_READY"
                && matches!(self.lifecycle.state(), VmLifecycleState::Booting)
            {
                self.lifecycle.apply(VmLifecycleEvent::DesktopReady)?;
            }
            if line.line.starts_with("ASTERION_LINUX_SHELL_FAILED:") {
                self.lifecycle.apply(VmLifecycleEvent::Failed {
                    stage: FailureStage::Guest,
                    message: line.line.clone(),
                })?;
            }
            if let Some(report) = line
                .line
                .strip_prefix("ASTERION_STEAM_LIBRARY_REPORT:")
                .and_then(|source| serde_json::from_str::<SteamLibraryReport>(source).ok())
            {
                self.steam_library = Some(report);
            }
            if let Some(capabilities) = line
                .line
                .strip_prefix("ASTERION_CAPABILITIES_REPORT:")
                .and_then(|source| serde_json::from_str::<RuntimeCapabilities>(source).ok())
            {
                self.capabilities = Some(capabilities);
            }
            self.logs.push_back(line);
            if self.logs.len() > MAX_RETAINED_LOG_LINES {
                self.logs.pop_front();
            }
        }
        Ok(())
    }

    fn fail(&mut self, stage: FailureStage, error: &anyhow::Error) -> anyhow::Error {
        let message = format!("{error:#}");
        // A failure transition is accepted from every meaningful active state.
        // If the caller made an impossible request before StartRequested, keep
        // the original error rather than hiding it behind a lifecycle error.
        let _ = self.lifecycle.apply(VmLifecycleEvent::Failed {
            stage,
            message: message.clone(),
        });
        anyhow::anyhow!(message)
    }
}

fn pump_log_stream(
    mut stream: impl Read + Send + 'static,
    log_stream: VmLogStream,
    sender: std::sync::mpsc::Sender<VmLogLine>,
) {
    thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        let mut pending = Vec::new();
        let mut discarding_oversized_line = false;
        loop {
            let read = match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    let _ = sender.send(VmLogLine {
                        stream: VmLogStream::StandardError,
                        line: format!("VMM log capture failed: {error}"),
                    });
                    break;
                }
            };
            for byte in &chunk[..read] {
                if *byte == b'\n' {
                    let line = if discarding_oversized_line {
                        "[VMM log line truncated]".to_owned()
                    } else {
                        String::from_utf8_lossy(&pending)
                            .trim_end_matches('\r')
                            .to_owned()
                    };
                    let _ = sender.send(VmLogLine {
                        stream: log_stream,
                        line,
                    });
                    pending.clear();
                    discarding_oversized_line = false;
                } else if !discarding_oversized_line {
                    if pending.len() == MAX_LOG_LINE_BYTES {
                        pending.clear();
                        discarding_oversized_line = true;
                    } else {
                        pending.push(*byte);
                    }
                }
            }
        }
        if !pending.is_empty() && !discarding_oversized_line {
            let _ = sender.send(VmLogLine {
                stream: log_stream,
                line: String::from_utf8_lossy(&pending)
                    .trim_end_matches('\r')
                    .to_owned(),
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, thread, time::Duration};

    fn shell_plan(script: &str) -> VmLaunchPlan {
        VmLaunchPlan {
            executable: PathBuf::from("/bin/sh"),
            arguments: vec![OsString::from("-c"), OsString::from(script)],
            environment: BTreeMap::default(),
        }
    }

    fn booting_controller() -> VmController {
        let mut controller = VmController::new();
        controller
            .lifecycle
            .apply(VmLifecycleEvent::StartRequested)
            .unwrap();
        controller
            .lifecycle
            .apply(VmLifecycleEvent::DiskPrepared)
            .unwrap();
        controller
    }

    #[test]
    fn clean_child_exit_becomes_stopped_without_claiming_desktop_ready() {
        let mut controller = booting_controller();
        controller.start_plan(&shell_plan("exit 0")).unwrap();
        let observation = loop {
            match controller.poll().unwrap() {
                VmProcessObservation::Running => thread::sleep(Duration::from_millis(5)),
                observation @ VmProcessObservation::Exited(_) => break observation,
            }
        };
        assert!(matches!(observation, VmProcessObservation::Exited(status) if status.success()));
        assert_eq!(controller.lifecycle(), &VmLifecycleState::Stopped);
    }

    #[test]
    fn desktop_ready_requires_the_existing_guest_readiness_marker() {
        let mut controller = booting_controller();
        controller
            .start_plan(&shell_plan(
                "printf '%s\\n' ASTERION_LINUX_SHELL_READY; sleep 1; exit 0",
            ))
            .unwrap();
        for _ in 0..100 {
            let _ = controller.poll().unwrap();
            if matches!(controller.lifecycle(), VmLifecycleState::DesktopReady) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(controller.lifecycle(), &VmLifecycleState::DesktopReady);
        assert!(
            controller
                .logs()
                .iter()
                .any(|line| line.line == "ASTERION_LINUX_SHELL_READY")
        );
        controller.force_stop().unwrap();
    }

    #[test]
    fn records_only_a_well_formed_vmm_steam_library_report() {
        let mut controller = booting_controller();
        controller
            .start_plan(&shell_plan(&format!(
                "printf '%s\\n' 'ASTERION_STEAM_LIBRARY_REPORT:{{\"schema_version\":{},\"client\":{{\"state\":\"not-installed\"}},\"titles\":[],\"installed_bytes\":0}}'; sleep 1",
                asterion_core::STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
            )))
            .unwrap();
        for _ in 0..100 {
            let _ = controller.poll().unwrap();
            if controller.steam_library().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            controller.steam_library(),
            Some(&SteamLibraryReport::unavailable())
        );
        controller.force_stop().unwrap();
    }

    #[test]
    fn records_only_a_well_formed_bounded_capability_report() {
        let mut controller = booting_controller();
        controller
            .start_plan(&shell_plan(
                "printf '%s\\n' 'ASTERION_CAPABILITIES_REPORT:{\"schema_version\":1,\"runtime_bundle\":\"test\",\"backends\":{}}'; sleep 1",
            ))
            .unwrap();
        for _ in 0..100 {
            let _ = controller.poll().unwrap();
            if controller.capabilities().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            controller
                .capabilities()
                .and_then(|capabilities| capabilities.runtime_bundle.as_deref()),
            Some("test")
        );
        controller.force_stop().unwrap();
    }

    #[test]
    fn failed_child_exit_is_visible_as_vm_failure() {
        let mut controller = booting_controller();
        controller.start_plan(&shell_plan("exit 17")).unwrap();
        loop {
            if matches!(controller.poll().unwrap(), VmProcessObservation::Exited(_)) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            controller.lifecycle(),
            VmLifecycleState::Failed {
                stage: FailureStage::Vm,
                ..
            }
        ));
    }

    #[test]
    fn graceful_stop_requests_term_and_waits_for_a_clean_child_exit() {
        let mut controller = booting_controller();
        controller
            .start_plan(&shell_plan("trap 'exit 0' TERM; while :; do sleep 1; done"))
            .unwrap();
        controller.report_desktop_ready().unwrap();
        thread::sleep(Duration::from_millis(20));
        controller.request_graceful_stop().unwrap();
        assert_eq!(controller.lifecycle(), &VmLifecycleState::Stopping);
        for _ in 0..100 {
            if matches!(controller.poll().unwrap(), VmProcessObservation::Exited(_)) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(controller.lifecycle(), &VmLifecycleState::Stopped);
    }

    #[test]
    fn forced_stop_is_explicit_and_reaps_the_child() {
        let mut controller = booting_controller();
        controller.start_plan(&shell_plan("sleep 60")).unwrap();
        controller.force_stop().unwrap();
        assert_eq!(controller.lifecycle(), &VmLifecycleState::Stopped);
        assert!(controller.poll().is_err());
    }
}
