//! Read-only locations inside a standard `Asterion.app` bundle.
//!
//! Mutable files deliberately do not appear here. The controller combines this
//! immutable layout with [`crate::disk_store::DiskStore`] for a user-owned VM.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// Immutable resources shipped in `Asterion.app/Contents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleResources {
    contents: PathBuf,
}

/// Immutable host-side graphics artifacts selected only by a catalogue stack.
///
/// These paths are never read from preferences. The controller converts this
/// bundle-owned data into a child-VMM launch environment at process creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicsLaunchArtifacts {
    /// The library `VirGL` opens to acquire Vulkan entry points. This is the
    /// driver for `MoltenVK`, and the pinned loader for `KosmicKrisp`.
    pub vulkan_driver: PathBuf,
    /// An explicit ICD manifest for loader-based lanes. A direct-driver lane
    /// deliberately has no manifest, so it cannot inherit a global selection.
    pub vulkan_driver_files: Option<PathBuf>,
    pub virgl_render_server: PathBuf,
    pub dxmt_library: PathBuf,
}

impl BundleResources {
    /// Resolve a standard app bundle from one executable under `Contents/MacOS`.
    ///
    /// # Errors
    ///
    /// Returns an error when the executable is not in the standard app-bundle
    /// layout or a required immutable resource is missing.
    pub fn from_executable(executable: &Path) -> Result<Self> {
        let macos = executable
            .parent()
            .context("app executable has no containing directory")?;
        if macos.file_name().is_none_or(|name| name != "MacOS") {
            bail!(
                "Asterion executable is not under Contents/MacOS: {}",
                executable.display()
            );
        }
        let contents = macos
            .parent()
            .context("Asterion MacOS directory has no Contents parent")?;
        if contents.file_name().is_none_or(|name| name != "Contents") {
            bail!(
                "Asterion executable is not in a standard app bundle: {}",
                executable.display()
            );
        }
        let resources = Self {
            contents: contents.to_owned(),
        };
        for (label, path) in [
            ("graphics catalogue", resources.graphics_catalogue()),
            ("ARM64 kernel", resources.kernel()),
            ("guest initrd", resources.initrd()),
            ("immutable guest seed", resources.guest_seed()),
            ("VMM executable", resources.vmm()),
            ("VMM XPC service", resources.vmm_xpc_service()),
            ("VirGL render server", resources.virgl_render_server()),
            ("MoltenVK library", resources.moltenvk_library()),
            ("KosmicKrisp library", resources.kosmickrisp_library()),
            ("KosmicKrisp Vulkan loader", resources.kosmickrisp_loader()),
            (
                "KosmicKrisp ICD manifest",
                resources.kosmickrisp_icd_manifest(),
            ),
            ("DXMT library", resources.dxmt_library()),
        ] {
            ensure_regular_file(&path, label)?;
        }
        Ok(resources)
    }

    #[must_use]
    pub fn graphics_catalogue(&self) -> PathBuf {
        self.contents
            .join("Resources/config/graphics-catalogue.toml")
    }

    #[must_use]
    pub fn kernel(&self) -> PathBuf {
        self.contents.join("Resources/runtime/kernel/Image")
    }

    #[must_use]
    pub fn initrd(&self) -> PathBuf {
        self.contents
            .join("Resources/runtime/initrd/initramfs-asterion")
    }

    #[must_use]
    pub fn guest_seed(&self) -> PathBuf {
        self.contents
            .join("Resources/runtime/guest-seed/runtime-root.ext4")
    }

    #[must_use]
    pub fn vmm(&self) -> PathBuf {
        self.contents.join("MacOS/asterion-vmm")
    }

    /// The declared, app-private XPC service that will own the VMM process.
    #[must_use]
    pub fn vmm_xpc_service(&self) -> PathBuf {
        self.contents
            .join("XPCServices/AsterionVMMService.xpc/Contents/MacOS/asterion-vmm-service")
    }

    #[must_use]
    pub fn virgl_render_server(&self) -> PathBuf {
        self.contents.join("MacOS/virgl_render_server")
    }

    #[must_use]
    pub fn moltenvk_library(&self) -> PathBuf {
        self.contents.join("Frameworks/libMoltenVK.dylib")
    }

    #[must_use]
    pub fn kosmickrisp_library(&self) -> PathBuf {
        self.contents.join("Frameworks/libvulkan_kosmickrisp.dylib")
    }

    #[must_use]
    pub fn kosmickrisp_loader(&self) -> PathBuf {
        self.contents.join("Frameworks/libvulkan.1.dylib")
    }

    #[must_use]
    pub fn kosmickrisp_icd_manifest(&self) -> PathBuf {
        self.contents
            .join("Resources/kosmickrisp/icd.d/kosmickrisp_mesa_icd.aarch64.json")
    }

    #[must_use]
    pub fn dxmt_library(&self) -> PathBuf {
        self.contents.join("Frameworks/libdxmt-native.dylib")
    }

    /// Resolve the host artifacts for one catalogue-owned Vulkan lane.
    ///
    /// # Errors
    ///
    /// Returns an error for an unimplemented lane rather than allowing a
    /// caller to inherit a process-global driver choice.
    pub fn graphics_launch_artifacts(
        &self,
        host_vulkan_lane: &str,
    ) -> Result<GraphicsLaunchArtifacts> {
        let (vulkan_driver, vulkan_driver_files) = match host_vulkan_lane {
            // MoltenVK is a direct driver library; it must not inherit a
            // process-global loader configuration from another lane.
            "moltenvk" => (self.moltenvk_library(), None),
            // KosmicKrisp is an ICD. Opening it directly bypasses the loader
            // contract tested by the host smoke, so open Asterion's bundled
            // loader and constrain it to Asterion's bundled manifest instead.
            "kosmickrisp" => (
                self.kosmickrisp_loader(),
                Some(self.kosmickrisp_icd_manifest()),
            ),
            _ => bail!("unsupported bundled host Vulkan lane: {host_vulkan_lane}"),
        };
        ensure_regular_file(&vulkan_driver, "selected host Vulkan library")?;
        if let Some(manifest) = &vulkan_driver_files {
            ensure_regular_file(manifest, "selected host Vulkan ICD manifest")?;
        }
        Ok(GraphicsLaunchArtifacts {
            vulkan_driver,
            vulkan_driver_files,
            virgl_render_server: self.virgl_render_server(),
            dxmt_library: self.dxmt_library(),
        })
    }
}

fn ensure_regular_file(path: &Path, label: &str) -> Result<()> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("could not inspect bundled {label} at {}", path.display()))?;
    if !metadata.is_file() || metadata.len() == 0 {
        bail!(
            "bundled {label} is not a non-empty regular file: {}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_file(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"resource").unwrap();
    }

    #[test]
    fn resolves_only_a_complete_standard_bundle() {
        let directory = tempdir().unwrap();
        let executable = directory
            .path()
            .join("Asterion.app/Contents/MacOS/Asterion");
        let contents = executable.parent().unwrap().parent().unwrap();
        for path in [
            contents.join("Resources/config/graphics-catalogue.toml"),
            contents.join("Resources/runtime/kernel/Image"),
            contents.join("Resources/runtime/initrd/initramfs-asterion"),
            contents.join("Resources/runtime/guest-seed/runtime-root.ext4"),
            contents.join("MacOS/asterion-vmm"),
            contents.join("XPCServices/AsterionVMMService.xpc/Contents/MacOS/asterion-vmm-service"),
            contents.join("MacOS/virgl_render_server"),
            contents.join("Frameworks/libMoltenVK.dylib"),
            contents.join("Frameworks/libvulkan_kosmickrisp.dylib"),
            contents.join("Frameworks/libvulkan.1.dylib"),
            contents.join("Resources/kosmickrisp/icd.d/kosmickrisp_mesa_icd.aarch64.json"),
            contents.join("Frameworks/libdxmt-native.dylib"),
        ] {
            write_file(&path);
        }
        let resources = BundleResources::from_executable(&executable).unwrap();
        assert_eq!(
            resources.kernel(),
            contents.join("Resources/runtime/kernel/Image")
        );
        assert_eq!(
            resources.guest_seed(),
            contents.join("Resources/runtime/guest-seed/runtime-root.ext4")
        );
        assert_eq!(
            resources
                .graphics_launch_artifacts("kosmickrisp")
                .unwrap()
                .vulkan_driver,
            contents.join("Frameworks/libvulkan.1.dylib")
        );
        assert_eq!(
            resources
                .graphics_launch_artifacts("kosmickrisp")
                .unwrap()
                .vulkan_driver_files,
            Some(contents.join("Resources/kosmickrisp/icd.d/kosmickrisp_mesa_icd.aarch64.json"))
        );
        assert!(
            resources
                .graphics_launch_artifacts("unimplemented")
                .is_err()
        );
    }

    #[test]
    fn refuses_a_checkout_executable_path() {
        assert!(BundleResources::from_executable(Path::new("/tmp/Asterion")).is_err());
    }
}
