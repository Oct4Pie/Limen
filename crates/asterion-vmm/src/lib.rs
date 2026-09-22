//! Typed direct-HVF launch service shared by the CLI and `Asterion.app`.
//!
//! The caller owns policy, disk selection, preferences, and lifecycle. This
//! crate owns only virtual hardware and the direct native ARM64 VM boundary.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use asterion_core::DisplayPreferences;

#[cfg(target_os = "macos")]
mod angle_copy;
#[cfg(target_os = "macos")]
mod hvf;
#[cfg(target_os = "macos")]
mod iosurface;
#[cfg(target_os = "macos")]
mod machine;
#[cfg(target_os = "macos")]
mod png;
#[cfg(target_os = "macos")]
mod presentation;
#[cfg(all(target_os = "macos", feature = "venus"))]
mod virgl;
#[cfg(target_os = "macos")]
mod virtio;

/// Optional guest-agent control channel policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlMode {
    Disabled,
    /// Keep the guest-control channel available for a long-running app-owned
    /// VM. The host completes the capability handshake but does not end the
    /// boot; a later explicit host stop requests guest shutdown.
    Enabled,
    Probe,
    ProbeAndShutdown,
}

/// Immutable direct-HVF launch contract consumed by both CLI and app adapters.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct DirectBootRequest {
    pub kernel: PathBuf,
    pub initrd: PathBuf,
    pub disk: Option<PathBuf>,
    pub control: ControlMode,
    pub gpu: bool,
    pub graphics: bool,
    pub display: Option<DisplayPreferences>,
    pub input: bool,
    pub network: bool,
    pub internet: bool,
    pub audio: bool,
    pub command_line: String,
    pub memory_bytes: u64,
    pub cpus: usize,
    pub success_marker: String,
    pub wait_for_poweroff: bool,
}

impl DirectBootRequest {
    /// Validate inputs that must be rejected before a VM or disk is touched.
    ///
    /// # Errors
    ///
    /// Returns an error for missing/non-regular artifacts, unsafe device
    /// combinations, or invalid VM/display bounds.
    pub fn validate(&self) -> Result<()> {
        validate_regular_file(&self.kernel, "kernel")?;
        validate_regular_file(&self.initrd, "initrd")?;
        if let Some(disk) = &self.disk {
            validate_disk(disk)?;
        }
        if self.cpus == 0 {
            bail!("vCPU count must be at least one");
        }
        if self.memory_bytes == 0 {
            bail!("guest memory must be greater than zero");
        }
        if self.success_marker.trim().is_empty() {
            bail!("success marker must not be empty");
        }
        if self.graphics && !self.gpu {
            bail!("graphics acceleration requires the virtio GPU device");
        }
        if self.display.is_some() && !self.gpu {
            bail!("native display presentation requires the virtio GPU device");
        }
        if self.network && self.internet {
            bail!("deterministic network and Internet NAT cannot both be enabled");
        }
        if let Some(display) = &self.display {
            display.validate()?;
        }
        Ok(())
    }
}

/// Observable outcome of a clean direct-HVF boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootReport {
    pub vcpu_id: u64,
    pub completion: &'static str,
    pub serial_bytes: usize,
}

/// Boot the typed request through the direct Hypervisor.framework backend.
///
/// # Errors
///
/// Returns validation, Hypervisor.framework, device, guest boot, or completion
/// errors. It does not substitute a different VMM or graphics path.
pub fn boot_direct(request: &DirectBootRequest) -> Result<BootReport> {
    request.validate()?;
    #[cfg(target_os = "macos")]
    {
        let report = hvf::boot(request)?;
        Ok(BootReport {
            vcpu_id: report.vcpu_id,
            completion: report.completion,
            serial_bytes: report.serial_bytes,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = request;
        bail!("the direct Hypervisor.framework backend only runs on macOS")
    }
}

/// Small no-disk Hypervisor.framework readiness report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub maximum_vcpus: u32,
    pub ipa_granule_bytes: usize,
    pub memory_bytes: usize,
    pub guest_ram_base: u64,
    pub vcpu_id: u64,
    pub exit_state_available: bool,
}

///
/// # Errors
///
/// Returns an error when the requested allocation or direct
/// `Hypervisor.framework` readiness check fails.
pub fn probe_direct(memory_bytes: usize) -> Result<ProbeReport> {
    #[cfg(target_os = "macos")]
    {
        let report = hvf::probe(memory_bytes)?;
        Ok(ProbeReport {
            maximum_vcpus: report.maximum_vcpus,
            ipa_granule_bytes: report.ipa_granule_bytes,
            memory_bytes: report.memory_bytes,
            guest_ram_base: report.guest_ram_base,
            vcpu_id: report.vcpu_id,
            exit_state_available: report.exit_state_available,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = memory_bytes;
        bail!("the direct Hypervisor.framework backend only runs on macOS")
    }
}

#[cfg(all(target_os = "macos", feature = "venus"))]
/// Exercise the pinned native `VirGL` renderer without booting a guest.
///
/// # Errors
///
/// Returns an error if the renderer, its ANGLE context, or a queried capset
/// cannot be initialized.
pub fn venus_host_smoke() -> Result<()> {
    virgl::host_smoke()
}

#[cfg(all(target_os = "macos", feature = "venus"))]
/// Exercise the live 4 KiB external mapping lifecycle without booting a guest.
///
/// # Errors
///
/// Returns an error when the external mapping cannot be created, protected,
/// unmapped, or released by `Hypervisor.framework`.
pub fn mapping_probe() -> Result<()> {
    hvf::mapping_probe()
}

fn validate_regular_file(path: &std::path::Path, label: &str) -> Result<()> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("could not read {label} at {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{label} is not a regular file: {}", path.display());
    }
    Ok(())
}

fn validate_disk(path: &std::path::Path) -> Result<()> {
    validate_regular_file(path, "disk")?;
    let bytes = std::fs::metadata(path)?.len();
    if bytes == 0 || bytes % 512 != 0 {
        bail!(
            "raw disk size must be a non-zero multiple of 512 bytes: {} has {bytes} bytes",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn request(root: &std::path::Path) -> DirectBootRequest {
        let kernel = root.join("Image");
        let initrd = root.join("initrd");
        std::fs::write(&kernel, b"kernel").unwrap();
        std::fs::write(&initrd, b"initrd").unwrap();
        DirectBootRequest {
            kernel,
            initrd,
            disk: None,
            control: ControlMode::Disabled,
            gpu: true,
            graphics: true,
            display: Some(DisplayPreferences::default()),
            input: true,
            network: false,
            internet: true,
            audio: true,
            command_line: "console=ttyAMA0".to_owned(),
            memory_bytes: 1024 * 1024 * 1024,
            cpus: 4,
            success_marker: "READY".to_owned(),
            wait_for_poweroff: true,
        }
    }

    #[test]
    fn request_rejects_conflicting_networks_and_invalid_display_dependencies() {
        let directory = tempdir().unwrap();
        let mut request = request(directory.path());
        request.network = true;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("cannot both")
        );
        request.network = false;
        request.gpu = false;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("requires the virtio GPU")
        );
    }
}
