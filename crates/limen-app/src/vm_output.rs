//! Bounded ingestion of one VMM child's stdout/stderr streams.
//!
//! Diagnostic noise may be dropped under pressure. Lifecycle and structured
//! report lines are never intentionally dropped: their pump blocks until the
//! controller makes room.

use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Optional raw evidence capture, capped independently of controller buffering.
/// Recording errors disable the recorder without breaking the guest's pipes.
pub(crate) struct EvidenceReader<R> {
    inner: R,
    file: Option<std::fs::File>,
    remaining: usize,
}

impl<R> EvidenceReader<R> {
    pub(crate) fn from_environment(inner: R, key: &str) -> std::io::Result<Self> {
        let file = std::env::var_os(key)
            .map(|path| {
                std::fs::File::options()
                    .write(true)
                    .create_new(true)
                    .open(path)
            })
            .transpose()?;
        Ok(Self {
            inner,
            file,
            remaining: 64 * 1024 * 1024,
        })
    }
}

impl<R: Read> Read for EvidenceReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        if let Some(file) = self.file.as_mut() {
            let recorded = count.min(self.remaining);
            if let Err(error) = file.write_all(&buffer[..recorded]) {
                eprintln!("VMM evidence recording failed: {error}");
                self.file = None;
            } else {
                self.remaining -= recorded;
                if count > recorded {
                    eprintln!("VMM evidence recording reached its 64 MiB limit");
                    self.file = None;
                }
            }
        }
        Ok(count)
    }
}

const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
// Capability reports carry the exact Vulkan feature/extension/limit relation
// used by catalogue eligibility. Keep ordinary diagnostics at 16 KiB, but
// admit one explicitly recognized structured report up to a still-bounded size.
// Runtime 5's eight backend contracts currently serialize to about 87 KiB.
const MAX_CAPABILITY_REPORT_BYTES: usize = 128 * 1024;
pub(crate) const MAX_RETAINED_LOG_LINES: usize = 512;
const MAX_PENDING_LOG_LINES: usize = 256;
const MAX_LOG_LINES_PER_DRAIN: usize = 128;
const POST_EXIT_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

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

#[derive(Debug)]
pub(crate) struct VmOutputIngress {
    receiver: Receiver<VmLogLine>,
    dropped_lines: Arc<AtomicUsize>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl VmOutputIngress {
    #[cfg(test)]
    pub(crate) fn new(
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
    ) -> Self {
        Self::with_log(stdout, stderr, None)
    }

    pub(crate) fn with_log(
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
        log: Option<crate::session_log::SessionLog>,
    ) -> Self {
        let (sender, receiver) = sync_channel(MAX_PENDING_LOG_LINES);
        let dropped_lines = Arc::new(AtomicUsize::new(0));
        let stdout_worker = pump_log_stream(
            stdout,
            VmLogStream::StandardOutput,
            sender.clone(),
            Arc::clone(&dropped_lines),
            log.clone(),
        );
        let stderr_worker = pump_log_stream(
            stderr,
            VmLogStream::StandardError,
            sender,
            Arc::clone(&dropped_lines),
            log,
        );
        Self {
            receiver,
            dropped_lines,
            workers: vec![stdout_worker, stderr_worker],
        }
    }

    pub(crate) fn drain_bounded(&self) -> Vec<VmLogLine> {
        let mut lines = Vec::with_capacity(MAX_LOG_LINES_PER_DRAIN + 1);
        let dropped = self.dropped_lines.swap(0, Ordering::Relaxed);
        if dropped != 0 {
            lines.push(VmLogLine {
                stream: VmLogStream::StandardError,
                line: format!("[dropped {dropped} non-control VMM log lines]"),
            });
        }
        for _ in 0..MAX_LOG_LINES_PER_DRAIN {
            let Ok(line) = self.receiver.try_recv() else {
                break;
            };
            lines.push(line);
        }
        lines
    }

    /// Drain final output after the owning child has been reaped.
    ///
    /// Draining while pumps finish prevents a control/report sender from being
    /// stranded behind a full diagnostic queue. The wait is bounded because a
    /// descendant process could retain a copied stdout/stderr descriptor.
    pub(crate) fn drain_after_process_exit(&mut self) -> Vec<VmLogLine> {
        let deadline = Instant::now() + POST_EXIT_DRAIN_TIMEOUT;
        let mut lines = Vec::new();
        loop {
            lines.extend(self.drain_available());
            if self.pumps_finished() {
                self.join_finished_pumps();
                lines.extend(self.drain_available());
                return lines;
            }
            if Instant::now() >= deadline {
                lines.push(VmLogLine {
                    stream: VmLogStream::StandardError,
                    line: "[VMM log pumps did not finish after child exit]".to_owned(),
                });
                return lines;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn drain_available(&self) -> Vec<VmLogLine> {
        let mut lines = Vec::new();
        let dropped = self.dropped_lines.swap(0, Ordering::Relaxed);
        if dropped != 0 {
            lines.push(VmLogLine {
                stream: VmLogStream::StandardError,
                line: format!("[dropped {dropped} non-control VMM log lines]"),
            });
        }
        while let Ok(line) = self.receiver.try_recv() {
            lines.push(line);
        }
        lines
    }

    fn pumps_finished(&self) -> bool {
        self.workers.iter().all(thread::JoinHandle::is_finished)
    }

    fn join_finished_pumps(&mut self) {
        for worker in self.workers.drain(..) {
            debug_assert!(worker.is_finished());
            let _ = worker.join();
        }
    }
}

impl Drop for VmOutputIngress {
    fn drop(&mut self) {
        for worker in self.workers.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
        // A still-running worker is detached. VmmProcess normally drops this
        // ingress only after child teardown, but a descendant may still hold a
        // copied pipe; controller teardown must not block indefinitely on it.
    }
}

fn pump_log_stream(
    mut stream: impl Read + Send + 'static,
    log_stream: VmLogStream,
    sender: SyncSender<VmLogLine>,
    dropped_lines: Arc<AtomicUsize>,
    log: Option<crate::session_log::SessionLog>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut log = log;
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
                    if let Some(session_log) = &log
                        && let Err(error) = session_log.line(
                            match log_stream {
                                VmLogStream::StandardOutput => "stdout",
                                VmLogStream::StandardError => "stderr",
                            },
                            &line,
                        )
                    {
                        let _ = sender.send(VmLogLine {
                            stream: VmLogStream::StandardError,
                            line: format!("Session log write failed: {error}"),
                        });
                        log = None;
                    }
                    if !send_log_line(
                        &sender,
                        &dropped_lines,
                        VmLogLine {
                            stream: log_stream,
                            line,
                        },
                    ) {
                        return;
                    }
                    pending.clear();
                    discarding_oversized_line = false;
                } else if !discarding_oversized_line {
                    let line_limit = log_line_byte_limit(&pending);
                    if pending.len() == line_limit {
                        pending.clear();
                        discarding_oversized_line = true;
                    } else {
                        pending.push(*byte);
                    }
                }
            }
        }
        if !pending.is_empty() && !discarding_oversized_line {
            if let Some(log) = &log {
                let _ = log.line(
                    match log_stream {
                        VmLogStream::StandardOutput => "stdout",
                        VmLogStream::StandardError => "stderr",
                    },
                    &String::from_utf8_lossy(&pending),
                );
            }
            let _ = send_log_line(
                &sender,
                &dropped_lines,
                VmLogLine {
                    stream: log_stream,
                    line: String::from_utf8_lossy(&pending)
                        .trim_end_matches('\r')
                        .to_owned(),
                },
            );
        }
    })
}

fn log_line_byte_limit(pending: &[u8]) -> usize {
    const REPORT_PREFIXES: [&[u8]; 2] = [b"LIMEN_CAPABILITIES_REPORT:", b"LIMEN_WINDOW_REPORT:"];
    if REPORT_PREFIXES
        .iter()
        .any(|prefix| pending.starts_with(prefix) || prefix.starts_with(pending))
    {
        MAX_CAPABILITY_REPORT_BYTES
    } else {
        MAX_LOG_LINE_BYTES
    }
}

fn send_log_line(
    sender: &SyncSender<VmLogLine>,
    dropped_lines: &AtomicUsize,
    line: VmLogLine,
) -> bool {
    if is_control_log_line(&line.line) {
        return sender.send(line).is_ok();
    }
    match sender.try_send(line) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            dropped_lines.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn is_control_log_line(line: &str) -> bool {
    line == "LIMEN_LINUX_SHELL_READY"
        || line == limen_core::CLEAN_GUEST_POWEROFF_MARKER
        || line.starts_with(limen_core::DISK_SPACE_PREFIX)
        || line.starts_with("LIMEN_LINUX_SHELL_FAILED:")
        || line.starts_with("LIMEN_SSH_")
        || line.starts_with("LIMEN_CONSOLE_")
        || line.starts_with("LIMEN_STEAM_LIBRARY_REPORT:")
        || line.starts_with("LIMEN_CAPABILITIES_REPORT:")
        || line.starts_with("LIMEN_WINDOW_REPORT:")
        || line.starts_with("direct guest backend unavailable:")
        || line.starts_with(limen_core::GRAPHICS_FAILURE_PREFIX)
        || line.starts_with(limen_core::GRAPHICS_CONTEXT_FAILURE_PREFIX)
        || line.contains(limen_core::PIPELINE_EVENT_PREFIX)
        || line.contains(limen_core::RENDERER_ACTIVITY_PREFIX)
}

#[cfg(test)]
mod tests {
    #[test]
    fn persistence_precedes_dropping_diagnostic_queue_noise() {
        let root = tempfile::tempdir().unwrap();
        let log = crate::session_log::SessionLog::create(root.path()).unwrap();
        let noise = "renderer worker noise\n".repeat(1000);
        let mut output = super::VmOutputIngress::with_log(
            std::io::Cursor::new(noise),
            std::io::empty(),
            Some(log.clone()),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !output.pumps_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(output.pumps_finished());
        let lines = output.drain_after_process_exit();
        assert!(lines.iter().any(|line| line.line.contains("dropped")));
        let saved = std::fs::read_to_string(log.path().join("output.log")).unwrap();
        assert_eq!(saved.matches("renderer worker noise").count(), 1000);
    }
    use super::*;

    #[test]
    fn graphics_failure_is_never_classified_as_discardable_noise() {
        assert!(is_control_log_line("LIMEN_DISK_SPACE:{}"));
        assert!(is_control_log_line("LIMEN_GRAPHICS_SESSION_FAILED:{}"));
        assert!(is_control_log_line(limen_core::CLEAN_GUEST_POWEROFF_MARKER));
        assert!(is_control_log_line(
            limen_core::GRAPHICS_CONTEXT_FAILURE_PREFIX
        ));
    }
    use std::{
        fmt::Write as _,
        io::Cursor,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn evidence_limit_does_not_truncate_controller_input() {
        let path = std::env::temp_dir().join(format!("limen-evidence-{}", std::process::id()));
        let file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut reader = EvidenceReader {
            inner: Cursor::new(b"first-second"),
            file: Some(file),
            remaining: 5,
        };
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"first-second");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bounded_ingress_drops_noise_but_preserves_control_evidence() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        source.push_str("LIMEN_LINUX_SHELL_READY\n");
        let ingress = VmOutputIngress::new(Cursor::new(source), Cursor::new(Vec::<u8>::new()));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen_control = false;
        let mut seen_drop = false;
        while Instant::now() < deadline && !seen_control {
            for line in ingress.drain_bounded() {
                seen_control |= line.line == "LIMEN_LINUX_SHELL_READY";
                seen_drop |= line.line.starts_with("[dropped ");
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(seen_control);
        assert!(seen_drop);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !ingress.pumps_finished() {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(ingress.pumps_finished());
    }

    #[test]
    fn oversized_capability_report_is_rejected_without_losing_the_next_control_line() {
        let source = format!(
            "LIMEN_CAPABILITIES_REPORT:{}\nLIMEN_LINUX_SHELL_READY\n",
            "x".repeat(MAX_CAPABILITY_REPORT_BYTES)
        );
        let mut ingress = VmOutputIngress::new(Cursor::new(source), Cursor::new(Vec::<u8>::new()));
        let lines = ingress.drain_after_process_exit();
        assert!(
            lines
                .iter()
                .any(|line| line.line == "[VMM log line truncated]")
        );
        assert!(
            lines
                .iter()
                .any(|line| line.line == "LIMEN_LINUX_SHELL_READY")
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.line.starts_with("LIMEN_CAPABILITIES_REPORT:"))
        );
    }

    #[test]
    fn capability_control_report_can_exceed_the_diagnostic_line_limit() {
        let payload = "x".repeat(MAX_LOG_LINE_BYTES + 1);
        let source = format!("LIMEN_CAPABILITIES_REPORT:{payload}\n");
        let mut ingress = VmOutputIngress::new(Cursor::new(source), Cursor::new(Vec::<u8>::new()));
        let lines = ingress.drain_after_process_exit();
        assert!(lines.iter().any(|line| {
            line.line.starts_with("LIMEN_CAPABILITIES_REPORT:")
                && line.line.len() > MAX_LOG_LINE_BYTES
        }));
    }

    #[test]
    fn window_report_survives_large_titles_and_diagnostic_queue_noise() {
        let payload = "x".repeat(MAX_LOG_LINE_BYTES + 1);
        let source = format!(
            "{}LIMEN_WINDOW_REPORT:{payload}\n",
            "renderer noise\n".repeat(2000)
        );
        let mut ingress = VmOutputIngress::new(Cursor::new(Vec::<u8>::new()), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(
            lines
                .iter()
                .any(|line| line.line.starts_with("LIMEN_WINDOW_REPORT:")
                    && line.line.len() > MAX_LOG_LINE_BYTES)
        );
    }

    #[test]
    fn post_exit_drain_preserves_renderer_failure_after_stderr_noise() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        let failure =
            "LIMEN_GRAPHICS_SESSION_FAILED:{\"stage\":\"renderer\",\"message\":\"worker died\"}";
        writeln!(source, "{failure}").unwrap();
        let mut ingress = VmOutputIngress::new(Cursor::new(Vec::<u8>::new()), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(lines.iter().any(|line| line.line == failure));
        assert!(ingress.pumps_finished());
    }

    #[test]
    fn post_exit_drain_preserves_final_control_line_behind_full_noise_queue() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        source.push_str("LIMEN_CAPABILITIES_REPORT:{}\n");
        let mut ingress = VmOutputIngress::new(Cursor::new(source), Cursor::new(Vec::<u8>::new()));

        let lines = ingress.drain_after_process_exit();

        assert!(
            lines
                .iter()
                .any(|line| line.line == "LIMEN_CAPABILITIES_REPORT:{}")
        );
        assert!(ingress.pumps_finished());
    }
}
