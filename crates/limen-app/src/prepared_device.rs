//! Whether this Mac's guest device can replay a package's captured device.
//!
//! A recording replays only on a device that supports every extension and
//! feature the capture enabled (the guest replayer refuses otherwise:
//! `LIMEN_FOSSILIZE_PROFILE_ERROR unsupported-…`). M5 Max captures enable
//! `depthBounds`, which M1–M3 lack, so a package must be checked before it is
//! downloaded. The device's support comes from the guest's capability report
//! for the `venus-kosmickrisp` route, saved in the newest session log.
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DeviceSupport {
    features: BTreeSet<String>,
    extensions: BTreeSet<String>,
}

/// Presentation extensions come from the window system, not the device the
/// replayer creates, and the capability probe doesn't list them.
fn presentation(extension: &str) -> bool {
    [
        "VK_KHR_present_",
        "VK_KHR_swapchain",
        "VK_EXT_swapchain_",
        "VK_KHR_surface",
    ]
    .iter()
    .any(|p| extension.starts_with(p))
}

impl DeviceSupport {
    pub(crate) fn new(
        features: impl IntoIterator<Item = String>,
        extensions: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            features: features.into_iter().collect(),
            extensions: extensions.into_iter().collect(),
        }
    }

    /// The newest session's report for the `venus-kosmickrisp` route.
    pub(crate) fn current(root: &Path) -> Option<Self> {
        let mut sessions: Vec<PathBuf> = fs::read_dir(root.join("Logs"))
            .ok()?
            .take(4096)
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("session-"))
            })
            .collect();
        sessions.sort();
        sessions.iter().rev().find_map(|session| {
            let bytes = fs::read(session.join("capabilities.json"))
                .ok()
                .filter(|b| b.len() <= 4 * 1024 * 1024)?;
            let report: limen_core::RuntimeCapabilities = serde_json::from_slice(&bytes).ok()?;
            let vulkan = report
                .backends
                .get(&limen_core::GraphicsBackend::VenusKosmicKrisp)?
                .vulkan
                .clone()?;
            (!vulkan.features.is_empty()).then(|| Self::new(vulkan.features, vulkan.extensions))
        })
    }

    /// Every extension and enabled feature of the captured device is supported.
    /// A feature structure the probe reports nothing about is skipped: the
    /// probe covers fewer structures than games enable, and a wrong guess
    /// only costs a refused replay, as before this check.
    pub(crate) fn supports(&self, profile: &[u8]) -> bool {
        let Ok(profile) = serde_json::from_slice::<serde_json::Value>(profile) else {
            return false;
        };
        let device = &profile["device"];
        let enabled = |fields: &serde_json::Value| -> Vec<(String, bool)> {
            fields
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0) != 0))
                        .collect()
                })
                .unwrap_or_default()
        };
        let extensions_ok = device["extensions"].as_array().is_some_and(|list| {
            list.iter().all(|e| {
                e.as_str()
                    .is_some_and(|e| presentation(e) || self.extensions.contains(e))
            })
        });
        let core_ok = enabled(&device["core_features"])
            .iter()
            .all(|(name, on)| !on || self.features.contains(name));
        let chain_ok = device["feature_chain"].as_array().is_some_and(|chain| {
            chain.iter().all(|entry| {
                let fields = enabled(&entry["fields"]);
                let probed = fields.iter().any(|(name, _)| self.features.contains(name));
                !probed
                    || fields
                        .iter()
                        .all(|(name, on)| !on || self.features.contains(name))
            })
        });
        extensions_ok && core_ok && chain_ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(core: &[&str], chain: &[(&str, &[&str])], extensions: &[&str]) -> Vec<u8> {
        let core: serde_json::Map<_, _> = ["robustBufferAccess", "depthBounds", "depthClamp"]
            .iter()
            .map(|n| ((*n).to_owned(), u64::from(core.contains(n)).into()))
            .collect();
        let chain: Vec<_> = chain
            .iter()
            .map(|(name, fields)| {
                serde_json::json!({"name": name, "fields": fields.iter().map(|f| ((*f).to_owned(), serde_json::Value::from(1))).collect::<serde_json::Map<_, _>>()})
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({"device": {"extensions": extensions, "core_features": core, "feature_chain": chain}})).unwrap()
    }

    fn chip(depth_bounds: bool) -> DeviceSupport {
        let mut features = vec!["robustBufferAccess", "depthClamp", "dynamicRendering"];
        if depth_bounds {
            features.push("depthBounds");
        }
        DeviceSupport::new(
            features.into_iter().map(String::from),
            [
                "VK_EXT_custom_border_color",
                "VK_KHR_shader_untyped_pointers",
            ]
            .into_iter()
            .map(String::from),
        )
    }

    #[test]
    fn m5_capture_needs_depth_bounds_m2_capture_runs_everywhere() {
        let chain: &[(&str, &[&str])] = &[
            ("VkPhysicalDeviceVulkan13Features", &["dynamicRendering"]),
            // Not covered by the probe: skipped.
            (
                "VkPhysicalDeviceShaderUntypedPointersFeaturesKHR",
                &["shaderUntypedPointers"],
            ),
            ("VkPhysicalDevicePresentWaitFeaturesKHR", &["presentWait"]),
        ];
        let extensions = ["VK_EXT_custom_border_color", "VK_KHR_present_wait"];
        let m5 = profile(&["robustBufferAccess", "depthBounds"], chain, &extensions);
        let m2 = profile(&["robustBufferAccess", "depthClamp"], chain, &extensions);
        let (m5_max, m3_max, m2_air) = (chip(true), chip(false), chip(false));
        assert!(m5_max.supports(&m5));
        assert!(!m3_max.supports(&m5));
        assert!(!m2_air.supports(&m5));
        assert!(m5_max.supports(&m2) && m3_max.supports(&m2) && m2_air.supports(&m2));
    }

    #[test]
    fn missing_extension_or_probed_feature_is_refused() {
        let m3 = chip(false);
        assert!(!m3.supports(&profile(&[], &[], &["VK_EXT_mesh_shader"])));
        let chain: &[(&str, &[&str])] = &[(
            "VkPhysicalDeviceVulkan13Features",
            &["dynamicRendering", "maintenance4"],
        )];
        assert!(
            DeviceSupport::new(["dynamicRendering", "maintenance4"].map(String::from), [])
                .supports(&profile(&[], chain, &[]))
        );
        // dynamicRendering shows the probe covers this structure.
        assert!(!m3.supports(&profile(&[], chain, &[])));
        assert!(!m3.supports(b"not json"));
    }

    #[test]
    fn real_m5_capture_needs_depth_bounds() {
        let report: limen_core::RuntimeCapabilities =
            serde_json::from_str(include_str!("../tests/fixtures/capabilities-apple10.json"))
                .unwrap();
        let vulkan = report.backends[&limen_core::GraphicsBackend::VenusKosmicKrisp]
            .vulkan
            .clone()
            .unwrap();
        let profile = include_bytes!("../tests/fixtures/profile-d3d12-apple10.json");
        let m5 = DeviceSupport::new(vulkan.features.clone(), vulkan.extensions.clone());
        assert!(m5.supports(profile));
        let m3 = DeviceSupport::new(
            vulkan.features.into_iter().filter(|f| f != "depthBounds"),
            vulkan.extensions,
        );
        assert!(!m3.supports(profile));
    }

    #[test]
    fn reads_the_newest_session_report() {
        let root = tempfile::tempdir().unwrap();
        assert!(DeviceSupport::current(root.path()).is_none());
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/runtime5-capabilities.json"))
                .unwrap();
        for (name, keep) in [("session-01", true), ("session-02", false)] {
            let dir = root.path().join("Logs").join(name);
            fs::create_dir_all(&dir).unwrap();
            let mut report = fixture.clone();
            if !keep {
                report["backends"]["venus-kosmickrisp"]["vulkan"]["features"] =
                    serde_json::json!(["onlyThis"]);
            }
            fs::write(
                dir.join("capabilities.json"),
                serde_json::to_vec(&report).unwrap(),
            )
            .unwrap();
        }
        let support = DeviceSupport::current(root.path()).unwrap();
        assert!(support.features.contains("onlyThis"));
    }
}
