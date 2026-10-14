/// Incremental serial detection: packet boundaries and unrelated guest chatter
/// cannot hide the first terminal init failure. Optional service warnings are
/// deliberately excluded.
#[derive(Default)]
pub(crate) struct GuestFailureMonitor {
    line: Vec<u8>,
    pub(crate) failure: Option<String>,
    pub(crate) panicked: bool,
}

impl GuestFailureMonitor {
    pub(crate) fn push(&mut self, byte: u8) {
        if byte != b'\n' {
            if self.line.len() < 4096 {
                self.line.push(byte);
            }
            return;
        }
        let line = String::from_utf8_lossy(&self.line);
        let line = line.trim();
        self.panicked |= line.contains("Kernel panic - not syncing:");
        let fatal = self.panicked
            || [
                "LIMEN_RUNTIME_INIT_FAILED",
                "LIMEN_RUNTIME_SHUTDOWN_FAILED",
                "LIMEN_RUNTIME_POWEROFF_RETURNED",
                "LIMEN_GRAPHICS_PROFILE_REJECTED",
                "LIMEN_LINUX_SHELL_FAILED",
                "LIMEN_GRAPHICS_CACHE_FAILED",
                "LIMEN_FEX_CACHE_FAILED",
                "LIMEN_FEX_ORDERING_FAILED",
                "LIMEN_MEMORY_FAILED",
                "LIMEN_MEMORY_GUARD_FAILED",
                "LIMEN_PROTON_GAME_FAILED",
                "LIMEN_PROTON_LEGACY_FAILED",
                "LIMEN_PROTON_FAILED",
                "LIMEN_PROTON_WINDOW_FAILED",
                "LIMEN_PROTON_BENCHMARK_FAILED",
                "LIMEN_PROTON_D3D11_FAILED",
                "LIMEN_PROTON_D3D11_I386_FAILED",
                "LIMEN_PROTON_D3D12_FAILED",
                "LIMEN_PROTON_D3D9_I386_FAILED",
                "LIMEN_VULKAN_WINDOW_FAILED",
                "LIMEN_DEVICE_SMOKE_FAILED",
                "LIMEN_INTERNET_SMOKE_FAILED",
                "LIMEN_VKD3D_PREFIX_REJECTED",
                "LIMEN_WINE_NTSYNC_FAILED",
                "LIMEN_DXMT_WSI_FAILED",
                "LIMEN_DESKTOP_FAILED",
            ]
            .iter()
            .any(|prefix| {
                line == *prefix
                    || line
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with(':'))
            });
        if fatal && self.failure.is_none() {
            self.failure = Some(line.to_owned());
        }
        self.line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_rejection_is_terminal_and_chatter_cannot_replace_it() {
        let mut monitor = GuestFailureMonitor::default();
        let reason =
            "LIMEN_GRAPHICS_PROFILE_REJECTED:opengl-zink-kosmickrisp:zink-artifact-provenance";
        for byte in format!("{reason}\r\nmore output\nLIMEN_RUNTIME_INIT_FAILED:exit=2\n").bytes() {
            monitor.push(byte);
        }
        assert_eq!(monitor.failure.as_deref(), Some(reason));
        assert!(!monitor.panicked);
    }

    #[test]
    fn panic_after_a_rejection_is_still_detected() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"LIMEN_RUNTIME_INIT_FAILED:exit=2\n[ 1.2] Kernel panic - not syncing: Attempted to kill init!\n" {
            monitor.push(*byte);
        }
        assert!(monitor.panicked);
        assert_eq!(
            monitor.failure.as_deref(),
            Some("LIMEN_RUNTIME_INIT_FAILED:exit=2")
        );
    }

    #[test]
    fn optional_services_and_clean_poweroff_are_not_failures() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"LIMEN_SHARE_FAILED:missing\nLIMEN_DBUS_SYSTEM_FAILED\nLIMEN_RUNTIME_POWEROFF_REQUESTED\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
    }

    #[test]
    fn memory_setup_failure_is_terminal_but_recovery_notice_is_not() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"LIMEN_MEMORY_NOTICE:{\"program\":\"game.exe\"}\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
        for byte in b"LIMEN_MEMORY_FAILED:psi-unavailable\n" {
            monitor.push(*byte);
        }
        assert_eq!(
            monitor.failure.as_deref(),
            Some("LIMEN_MEMORY_FAILED:psi-unavailable")
        );
    }
}
