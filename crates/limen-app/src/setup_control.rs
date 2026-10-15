//! Bounded progress and cancellation for first-use runtime preparation.
//!
//! Only the preparation worker spawns/owns these child processes. The `AppKit`
//! thread reads one latest status and requests cancellation without blocking.

use anyhow::{Context, Result, bail};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_CAPTURE_BYTES: u64 = 4 * 1024 * 1024;

/// Resolve a setup click against the current main-thread state, not the state
/// from an earlier drawing/accessibility snapshot. In particular, a late Cancel
/// after completion must never become a second Start and replace a live relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    Ignore,
    Cancel,
    Resume,
}

impl SetupAction {
    #[must_use]
    #[allow(clippy::fn_params_excessive_bools)] // Independent AppKit snapshot flags; all combinations tested.
    pub const fn resolve(
        visible: bool,
        preparing: bool,
        owns_process: bool,
        terminating: bool,
    ) -> Self {
        if !visible || owns_process || terminating {
            Self::Ignore
        } else if preparing {
            Self::Cancel
        } else {
            Self::Resume
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SetupProgress {
    #[default]
    Checking,
    Downloading {
        received: u64,
        total: u64,
    },
    Verifying,
    Installing,
    CreatingMachine,
    MigratingMachine {
        source: u8,
        target: u8,
    },
    Cancelling,
}

impl SetupProgress {
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Checking => "Checking the Limen environment...".to_owned(),
            Self::Downloading { received, total } => format!(
                "Downloading Limen Runtime: {} of {} MiB...",
                received / (1024 * 1024),
                total.div_ceil(1024 * 1024),
            ),
            Self::Verifying => "Verifying Limen Runtime...".to_owned(),
            Self::Installing => "Installing Limen Runtime...".to_owned(),
            Self::CreatingMachine => "Creating your private environment...".to_owned(),
            Self::MigratingMachine { source, target } => format!(
                "Updating Runtime {source} → {target} on a copy; keeping your previous Runtime {source} environment for rollback..."
            ),
            Self::Cancelling => "Cancelling setup...".to_owned(),
        }
    }
}

#[derive(Debug, Default)]
struct SetupState {
    cancelled: AtomicBool,
    progress: Mutex<SetupProgress>,
}

/// Cloneable control shared by exactly one preparation worker and its UI owner.
#[derive(Debug, Clone, Default)]
pub struct SetupControl(Arc<SetupState>);

impl SetupControl {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.set_progress(SetupProgress::Cancelling);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn progress(&self) -> SetupProgress {
        self.0
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_progress(&self, progress: SetupProgress) {
        // Once cancelled, a late worker update must not replace the UI notice.
        let mut status = self
            .0
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *status = if self.is_cancelled() {
            SetupProgress::Cancelling
        } else {
            progress
        };
    }

    pub fn check_cancelled(&self) -> Result<()> {
        if self.is_cancelled() {
            bail!("Limen setup was cancelled");
        }
        Ok(())
    }

    /// Execute a preparation utility, polling only on the worker thread.
    ///
    /// Temporary output files avoid pipe deadlock. Captured output is bounded;
    /// these are non-verbose curl/tar invocations, not general shell commands.
    /// The optional progress path reports actual downloaded bytes, never an
    /// invented time-based percentage.
    ///
    /// # Errors
    /// Returns an error on spawn/wait/capture failure, excess output, or user
    /// cancellation. An owned child is killed and reaped on every early return.
    pub fn run(&self, command: &mut Command, download: Option<(&Path, u64)>) -> Result<Output> {
        self.run_filtered(command, download, |_| false)
    }

    pub(crate) fn run_filtered(
        &self,
        command: &mut Command,
        download: Option<(&Path, u64)>,
        ignore_stderr: fn(&str) -> bool,
    ) -> Result<Output> {
        self.check_cancelled()?;
        let mut stdout = tempfile::tempfile().context("could not allocate setup stdout")?;
        let mut stderr = tempfile::tempfile().context("could not allocate setup stderr")?;
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout.try_clone()?))
            .stderr(Stdio::from(stderr.try_clone()?))
            .spawn()
            .context("could not start Limen setup utility")?;
        let mut owned = SetupChild(Some(child));
        let status = loop {
            self.check_cancelled()?;
            if let Some((path, total)) = download {
                let received = fs::metadata(path).map_or(0, |metadata| metadata.len());
                self.set_progress(SetupProgress::Downloading {
                    received: received.min(total),
                    total,
                });
            }
            if let Some(status) = owned
                .0
                .as_mut()
                .context("setup child was released before completion")?
                .try_wait()?
            {
                owned.0.take();
                break status;
            }
            thread::sleep(PROCESS_POLL_INTERVAL);
        };
        stdout.seek(SeekFrom::Start(0))?;
        stderr.seek(SeekFrom::Start(0))?;
        let mut out = Vec::new();
        stdout.take(MAX_CAPTURE_BYTES + 1).read_to_end(&mut out)?;
        let err = filtered_capture(stderr, ignore_stderr)?;
        if out.len() as u64 > MAX_CAPTURE_BYTES {
            bail!("Limen setup utility produced excessive diagnostic output");
        }
        Ok(Output {
            status,
            stdout: out,
            stderr: err,
        })
    }
}

fn filtered_capture(input: impl Read, ignore: fn(&str) -> bool) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(input);
    let mut result = Vec::new();
    loop {
        let mut line = Vec::new();
        // Bound each line before deciding whether it may be ignored, and keep
        // the original capture limit for every other diagnostic.
        let size = reader
            .by_ref()
            .take(MAX_CAPTURE_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(result);
        }
        if size as u64 > MAX_CAPTURE_BYTES {
            bail!("Limen setup utility produced excessive diagnostic output");
        }
        if !std::str::from_utf8(&line).is_ok_and(ignore) {
            result.extend(line);
        }
        if result.len() as u64 > MAX_CAPTURE_BYTES {
            bail!("Limen setup utility produced excessive diagnostic output");
        }
    }
}

struct SetupChild(Option<Child>);
impl Drop for SetupChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn filtered_capture_keeps_errors_and_bounds_unfiltered_and_single_line_output() {
        let warnings = "expected warning\n".repeat(MAX_CAPTURE_BYTES as usize) + "real error\n";
        assert_eq!(
            filtered_capture(warnings.as_bytes(), |s| s == "expected warning\n").unwrap(),
            b"real error\n"
        );
        assert!(filtered_capture(warnings.as_bytes(), |_| false).is_err());
        assert!(
            filtered_capture(
                vec![b'x'; MAX_CAPTURE_BYTES as usize + 1].as_slice(),
                |_| true
            )
            .is_err()
        );
    }

    #[test]
    fn late_or_hidden_setup_actions_cannot_restart_an_owned_vm() {
        for visible in [false, true] {
            for preparing in [false, true] {
                for owns_process in [false, true] {
                    for terminating in [false, true] {
                        let action =
                            SetupAction::resolve(visible, preparing, owns_process, terminating);
                        let expected = if !visible || owns_process || terminating {
                            SetupAction::Ignore
                        } else if preparing {
                            SetupAction::Cancel
                        } else {
                            SetupAction::Resume
                        };
                        assert_eq!(action, expected);
                    }
                }
            }
        }
        // The visible Cancel was observed before the worker completed; the
        // delayed event arrives after auto-boot has claimed the VMM/relay.
        assert_eq!(
            SetupAction::resolve(true, true, false, false),
            SetupAction::Cancel
        );
        assert_eq!(
            SetupAction::resolve(false, false, true, false),
            SetupAction::Ignore
        );
    }

    #[test]
    fn cancellation_is_shared_and_progress_cannot_overwrite_it() {
        let control = SetupControl::default();
        let worker = control.clone();
        control.cancel();
        worker.set_progress(SetupProgress::Verifying);
        assert!(worker.check_cancelled().is_err());
        assert_eq!(worker.progress(), SetupProgress::Cancelling);
    }

    #[test]
    fn command_output_and_status_are_preserved() {
        let control = SetupControl::default();
        let output = control
            .run(
                Command::new("/bin/sh").args(["-c", "printf ok; printf warning >&2; exit 7"]),
                None,
            )
            .unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"ok");
        assert_eq!(output.stderr, b"warning");
    }

    #[test]
    fn cancellation_reaps_the_owned_setup_child_promptly() {
        let control = SetupControl::default();
        let worker = control.clone();
        let started = Instant::now();
        let handle = thread::spawn(move || worker.run(Command::new("/bin/sleep").arg("20"), None));
        thread::sleep(Duration::from_millis(150));
        control.cancel();
        assert!(handle.join().unwrap().is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn pre_cancelled_command_never_runs() {
        let control = SetupControl::default();
        control.cancel();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("must-not-exist");
        assert!(
            control
                .run(Command::new("/usr/bin/touch").arg(&path), None)
                .is_err()
        );
        assert!(!path.exists());
    }
}
