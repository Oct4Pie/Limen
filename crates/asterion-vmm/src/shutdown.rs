use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShutdownTrigger {
    HostSignal,
    WindowClose,
    GraphicsFailure,
}

impl ShutdownTrigger {
    const fn description(self) -> &'static str {
        match self {
            Self::HostSignal => "host shutdown request",
            Self::WindowClose => "display window close",
            Self::GraphicsFailure => "graphics failure",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShutdownPhase {
    Running,
    GuestRequestPending {
        trigger: ShutdownTrigger,
        deadline: Instant,
    },
    GuestNotified {
        trigger: ShutdownTrigger,
        deadline: Instant,
    },
    GuestPoweredOff,
}

/// Owns host-originated VM shutdown semantics.
///
/// Presentation and signal handlers only report intent. This coordinator decides
/// when the guest must be asked to power off, when presentation work should
/// stop, and when a graceful attempt has exceeded its bounded recovery window.
pub(crate) struct ShutdownCoordinator {
    phase: ShutdownPhase,
    escalation_timeout: Duration,
    terminal_failure: Option<String>,
    stop_presentation: bool,
}

impl ShutdownCoordinator {
    pub(crate) fn new(escalation_timeout: Duration) -> Self {
        Self {
            phase: ShutdownPhase::Running,
            escalation_timeout,
            terminal_failure: None,
            stop_presentation: false,
        }
    }

    pub(crate) fn request_host_shutdown(&mut self, now: Instant) -> bool {
        self.request(ShutdownTrigger::HostSignal, now)
    }

    pub(crate) fn request_window_close(&mut self, now: Instant) -> bool {
        self.stop_presentation = true;
        self.request(ShutdownTrigger::WindowClose, now)
    }

    pub(crate) fn request_graphics_failure(&mut self, error: String, now: Instant) -> bool {
        self.stop_presentation = true;
        if self.terminal_failure.is_none() {
            self.terminal_failure = Some(error);
        }
        self.request(ShutdownTrigger::GraphicsFailure, now)
    }

    fn request(&mut self, trigger: ShutdownTrigger, now: Instant) -> bool {
        if !matches!(self.phase, ShutdownPhase::Running) {
            return false;
        }
        self.phase = ShutdownPhase::GuestRequestPending {
            trigger,
            deadline: now + self.escalation_timeout,
        };
        true
    }

    pub(crate) const fn should_pump_presentation(&self) -> bool {
        !self.stop_presentation
    }

    pub(crate) const fn guest_shutdown_pending(&self) -> bool {
        matches!(self.phase, ShutdownPhase::GuestRequestPending { .. })
    }

    pub(crate) fn guest_shutdown_accepted(&mut self) {
        if let ShutdownPhase::GuestRequestPending { trigger, deadline } = self.phase {
            self.phase = ShutdownPhase::GuestNotified { trigger, deadline };
        }
    }

    pub(crate) fn guest_powered_off(&mut self) {
        self.phase = ShutdownPhase::GuestPoweredOff;
    }

    pub(crate) fn escalation_error(&self, now: Instant) -> Option<String> {
        let (trigger, deadline) = match self.phase {
            ShutdownPhase::GuestRequestPending { trigger, deadline }
            | ShutdownPhase::GuestNotified { trigger, deadline } => (trigger, deadline),
            ShutdownPhase::Running | ShutdownPhase::GuestPoweredOff => return None,
        };
        if now < deadline {
            return None;
        }

        let suffix = self
            .terminal_failure
            .as_deref()
            .map_or_else(String::new, |failure| format!(": {failure}"));
        Some(format!(
            "guest did not power off within {} seconds after {}{suffix}",
            self.escalation_timeout.as_secs(),
            trigger.description(),
        ))
    }

    pub(crate) fn terminal_failure(&self) -> Option<&str> {
        self.terminal_failure.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn host_shutdown_moves_through_one_guest_request_path() {
        let started = Instant::now();
        let mut shutdown = ShutdownCoordinator::new(TIMEOUT);

        assert!(shutdown.request_host_shutdown(started));
        assert!(shutdown.guest_shutdown_pending());
        assert!(
            shutdown
                .escalation_error(started + Duration::from_secs(1))
                .is_none()
        );

        shutdown.guest_shutdown_accepted();
        assert!(!shutdown.guest_shutdown_pending());
        assert!(
            shutdown
                .escalation_error(started + Duration::from_secs(2))
                .is_some()
        );

        shutdown.guest_powered_off();
        assert!(
            shutdown
                .escalation_error(started + Duration::from_secs(30))
                .is_none()
        );
    }

    #[test]
    fn window_close_stops_presentation_and_is_idempotent() {
        let started = Instant::now();
        let mut shutdown = ShutdownCoordinator::new(TIMEOUT);

        assert!(shutdown.should_pump_presentation());
        assert!(shutdown.request_window_close(started));
        assert!(!shutdown.should_pump_presentation());
        assert!(!shutdown.request_window_close(started + Duration::from_millis(1)));
    }

    #[test]
    fn graphics_failure_survives_a_clean_guest_poweroff() {
        let started = Instant::now();
        let mut shutdown = ShutdownCoordinator::new(TIMEOUT);

        assert!(shutdown.request_graphics_failure("renderer disconnected".into(), started));
        shutdown.guest_shutdown_accepted();
        shutdown.guest_powered_off();

        assert_eq!(shutdown.terminal_failure(), Some("renderer disconnected"));
    }

    #[test]
    fn later_failures_do_not_hide_the_original_graphics_failure() {
        let started = Instant::now();
        let mut shutdown = ShutdownCoordinator::new(TIMEOUT);

        shutdown.request_graphics_failure("first failure".into(), started);
        shutdown.request_graphics_failure(
            "secondary failure".into(),
            started + Duration::from_millis(1),
        );

        assert_eq!(shutdown.terminal_failure(), Some("first failure"));
    }
}
