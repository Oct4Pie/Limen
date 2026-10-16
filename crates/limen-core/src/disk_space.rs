//! Host storage policy shared by the VMM and the native session window.

use serde::{Deserialize, Serialize};

pub const DISK_SPACE_PREFIX: &str = "LIMEN_DISK_SPACE:";
pub const DISK_SPACE_WARNING_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Automatic retries need some breathing room; Resume can retry sooner.
pub const DISK_SPACE_RETRY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpaceReport {
    pub available_bytes: Option<u64>,
    pub paused: bool,
}

impl DiskSpaceReport {
    #[must_use]
    pub fn notice(self) -> Option<String> {
        if self.paused {
            return Some("Your Mac is out of space — free space to continue.\nDisk I/O is paused. Keep Limen open, free Mac space, then Resume.".into());
        }
        self.available_bytes
            .filter(|bytes| *bytes < DISK_SPACE_WARNING_BYTES)
            .map(|bytes| format!(
                "Your Mac is low on space ({} MiB free). Free Mac space soon; Linux disk I/O will pause if it fills up.",
                bytes / (1024 * 1024)
            ))
    }

    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        serde_json::from_str(line.strip_prefix(DISK_SPACE_PREFIX)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_boundary_and_pause_priority() {
        assert!(
            DiskSpaceReport {
                available_bytes: Some(DISK_SPACE_WARNING_BYTES),
                paused: false
            }
            .notice()
            .is_none()
        );
        assert!(
            DiskSpaceReport {
                available_bytes: Some(DISK_SPACE_WARNING_BYTES - 1),
                paused: false
            }
            .notice()
            .unwrap()
            .contains("low on space")
        );
        assert!(
            DiskSpaceReport {
                available_bytes: Some(u64::MAX),
                paused: true
            }
            .notice()
            .unwrap()
            .contains("Resume")
        );
        assert!(
            DiskSpaceReport {
                available_bytes: None,
                paused: true
            }
            .notice()
            .is_some()
        );
        assert!(DiskSpaceReport::from_log_line("LIMEN_DISK_SPACE:garbage").is_none());
    }
}
