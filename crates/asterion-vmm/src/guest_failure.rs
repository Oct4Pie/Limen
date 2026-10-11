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
                "ASTERION_RUNTIME_INIT_FAILED",
                "ASTERION_RUNTIME_SHUTDOWN_FAILED",
                "ASTERION_RUNTIME_POWEROFF_RETURNED",
                "ASTERION_GRAPHICS_PROFILE_REJECTED",
                "ASTERION_LINUX_SHELL_FAILED",
                "ASTERION_GRAPHICS_CACHE_FAILED",
                "ASTERION_FEX_CACHE_FAILED",
                "ASTERION_FEX_ORDERING_FAILED",
                "ASTERION_PROTON_GAME_FAILED",
                "ASTERION_PROTON_LEGACY_FAILED",
                "ASTERION_PROTON_FAILED",
                "ASTERION_PROTON_WINDOW_FAILED",
                "ASTERION_PROTON_BENCHMARK_FAILED",
                "ASTERION_PROTON_D3D11_FAILED",
                "ASTERION_PROTON_D3D11_I386_FAILED",
                "ASTERION_PROTON_D3D12_FAILED",
                "ASTERION_PROTON_D3D9_I386_FAILED",
                "ASTERION_VULKAN_WINDOW_FAILED",
                "ASTERION_DEVICE_SMOKE_FAILED",
                "ASTERION_INTERNET_SMOKE_FAILED",
                "ASTERION_VKD3D_PREFIX_REJECTED",
                "ASTERION_WINE_NTSYNC_FAILED",
                "ASTERION_DXMT_WSI_FAILED",
                "ASTERION_DESKTOP_FAILED",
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
            "ASTERION_GRAPHICS_PROFILE_REJECTED:opengl-zink-kosmickrisp:zink-artifact-provenance";
        for byte in
            format!("{reason}\r\nmore output\nASTERION_RUNTIME_INIT_FAILED:exit=2\n").bytes()
        {
            monitor.push(byte);
        }
        assert_eq!(monitor.failure.as_deref(), Some(reason));
        assert!(!monitor.panicked);
    }

    #[test]
    fn panic_after_a_rejection_is_still_detected() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"ASTERION_RUNTIME_INIT_FAILED:exit=2\n[ 1.2] Kernel panic - not syncing: Attempted to kill init!\n" {
            monitor.push(*byte);
        }
        assert!(monitor.panicked);
        assert_eq!(
            monitor.failure.as_deref(),
            Some("ASTERION_RUNTIME_INIT_FAILED:exit=2")
        );
    }

    #[test]
    fn optional_services_and_clean_poweroff_are_not_failures() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"ASTERION_SHARE_FAILED:missing\nASTERION_DBUS_SYSTEM_FAILED\nASTERION_RUNTIME_POWEROFF_REQUESTED\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
    }
}
