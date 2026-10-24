//! Filesystem-capacity checks for first-use/runtime preparation.

use anyhow::{Context, Result, bail};
use rustix::fs::statvfs;
use std::path::Path;

pub(crate) const DOWNLOAD_MARGIN_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const INSTALL_MARGIN_BYTES: u64 = 512 * 1024 * 1024;
pub(crate) const MACHINE_MARGIN_BYTES: u64 = 512 * 1024 * 1024;

pub(crate) fn available_bytes(path: &Path) -> Result<u64> {
    let existing = path
        .ancestors()
        .find(|candidate| candidate.exists())
        .context("capacity target has no existing filesystem ancestor")?;
    let stats = statvfs(existing)
        .with_context(|| format!("could not inspect free space at {}", existing.display()))?;
    let fragment = if stats.f_frsize == 0 {
        stats.f_bsize
    } else {
        stats.f_frsize
    };
    stats
        .f_bavail
        .checked_mul(fragment)
        .context("filesystem free-space value overflowed u64")
}

pub(crate) fn require_available_bytes(path: &Path, required: u64, phase: &str) -> Result<()> {
    let available = available_bytes(path)?;
    require_capacity(available, required, phase, path)
}

fn require_capacity(available: u64, required: u64, phase: &str, _path: &Path) -> Result<()> {
    if available >= required {
        return Ok(());
    }
    bail!(
        "There isn’t enough free space on your Mac to {phase}. Limen needs about {}, but only {} is available. Free up some space and try again.",
        human_bytes(required),
        human_bytes(available),
    )
}

/// Decimal units, matching how Finder reports sizes.
pub(crate) fn human_bytes(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;
    if bytes >= GB {
        let whole = bytes / GB;
        let tenth = (bytes % GB).saturating_mul(10) / GB;
        format!("{whole}.{tenth} GB")
    } else {
        format!("{} MB", bytes.div_ceil(MB))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn capacity_failure_names_phase_and_amounts() {
        let error = require_capacity(
            2 * 1024 * 1024 * 1024,
            5 * 1024 * 1024 * 1024,
            "create the personal Limen machine",
            Path::new("/example"),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("create the personal Limen machine"));
        assert!(message.contains("5.3 GB"));
        assert!(message.contains("2.1 GB"));
        assert!(!message.contains("/example"));
    }

    #[test]
    fn capacity_success_accepts_exact_boundary() {
        require_capacity(4096, 4096, "test", Path::new("/example")).unwrap();
    }

    #[test]
    fn available_space_is_reported_for_real_and_not_yet_created_paths() {
        let directory = tempdir().unwrap();
        assert!(available_bytes(directory.path()).unwrap() > 0);
        assert!(
            available_bytes(&directory.path().join("future/cache/runtime-downloads")).unwrap() > 0
        );
    }
}
