//! Problem events sent as soon as a crash, hang, failure or graphics
//! incompatibility is detected, ahead of the session summary. Fixed codes
//! only: no text, paths, logs or account data. Each is saved locally first,
//! then queued with the consent-gated community events, which retry for
//! seven days. The ID is derived from the session (or app run) and the
//! problem, so one problem is never counted twice.
use crate::telemetry::{Outcome, SessionRecord};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IncidentClass {
    GameCrash,
    LaunchFailure,
    Hang,
    RendererFailure,
    CompileWorkerCrash,
    OutOfMemory,
    VmFailure,
    AppCrash,
    GraphicsIncompatibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IncidentDetail {
    ExitStatus,
    WindowsException,
    NoFirstFrame,
    RouteRejected,
    NoFrames,
    DeviceLost,
    RingError,
    SessionFailed,
    MetalError,
    WorkerFailed,
    GuestMemory,
    HostMemory,
    UncleanPoweroff,
    Limen,
    LimenPanic,
    Vmm,
    Renderer,
    Compiler,
    Helper,
    MissingVulkanFeature,
    MissingVulkanExtension,
    FeatureLevel,
    ShaderFallback,
}

impl IncidentDetail {
    /// The class each detail belongs to (mirrors `INCIDENT_DETAILS` in
    /// services/telemetry/src/incidents.ts). `RouteRejected` is the one
    /// detail used by two classes.
    #[must_use]
    pub fn fits(self, class: IncidentClass) -> bool {
        use IncidentClass as C;
        match self {
            Self::ExitStatus | Self::WindowsException => class == C::GameCrash,
            Self::NoFirstFrame => class == C::LaunchFailure,
            Self::RouteRejected => matches!(class, C::LaunchFailure | C::GraphicsIncompatibility),
            Self::NoFrames => class == C::Hang,
            Self::DeviceLost | Self::RingError | Self::SessionFailed | Self::MetalError => {
                class == C::RendererFailure
            }
            Self::WorkerFailed => class == C::CompileWorkerCrash,
            Self::GuestMemory | Self::HostMemory => class == C::OutOfMemory,
            Self::UncleanPoweroff => class == C::VmFailure,
            Self::Limen
            | Self::LimenPanic
            | Self::Vmm
            | Self::Renderer
            | Self::Compiler
            | Self::Helper => class == C::AppCrash,
            Self::MissingVulkanFeature
            | Self::MissingVulkanExtension
            | Self::FeatureLevel
            | Self::ShaderFallback => class == C::GraphicsIncompatibility,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IncidentEvent {
    pub schema_version: u32,
    pub incident_id: String,
    pub class: IncidentClass,
    pub detail: IncidentDetail,
    pub steam_app_id: Option<u32>,
    pub windows_exception: Option<String>,
    pub route: Option<String>,
    pub app_version: Option<String>,
    pub runtime_version: Option<String>,
    pub seconds_into_session: Option<u64>,
    pub mac_class: Option<crate::community_insights::MacClass>,
}

/// 32 hex digits from a random scope (session or app-run ID, or a crash
/// report's own name hashed) and the problem. Reveals neither.
#[must_use]
pub fn incident_id(scope: &str, class: IncidentClass, detail: IncidentDetail) -> String {
    let mut hash = Sha256::new();
    hash.update(b"limen-incident-v1\0");
    hash.update(scope.as_bytes());
    hash.update(format!("\0{class:?}\0{detail:?}").as_bytes());
    hash.finalize()
        .iter()
        .take(16)
        .fold(String::with_capacity(32), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

impl IncidentEvent {
    /// A problem in a game session; the session ID scopes deduplication.
    #[must_use]
    pub fn for_session(
        record: &SessionRecord,
        class: IncidentClass,
        detail: IncidentDetail,
    ) -> Self {
        Self {
            schema_version: 1,
            incident_id: incident_id(&record.session_id, class, detail),
            class,
            detail,
            steam_app_id: record
                .identity
                .steam_app_id
                .filter(|id| *id != 0 && *id != 480),
            windows_exception: (class == IncidentClass::GameCrash)
                .then(|| record.windows_exception.clone())
                .flatten()
                .filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|s| s.to_ascii_lowercase()),
            route: record.incident_route(),
            app_version: record.incident_version("limen"),
            runtime_version: record.incident_version("runtime"),
            seconds_into_session: Some((record.duration_ms / 1000).min(31 * 86400)),
            mac_class: crate::community_insights::mac_class(),
        }
    }

    /// A problem outside any game session (VM, app or helper crash).
    #[must_use]
    pub fn unattributed(
        scope: &str,
        class: IncidentClass,
        detail: IncidentDetail,
        runtime_version: Option<&str>,
    ) -> Self {
        let version = |v: &str| {
            (!v.is_empty()
                && v.len() <= 96
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b)))
            .then(|| v.to_owned())
        };
        Self {
            schema_version: 1,
            incident_id: incident_id(scope, class, detail),
            class,
            detail,
            steam_app_id: None,
            windows_exception: None,
            route: None,
            app_version: version(env!("CARGO_PKG_VERSION")),
            runtime_version: runtime_version.and_then(version),
            seconds_into_session: None,
            mac_class: crate::community_insights::mac_class(),
        }
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        self.schema_version == 1
            && self.incident_id.len() == 32
            && self
                .incident_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && self.detail.fits(self.class)
            && (self.windows_exception.is_none() || self.class == IncidentClass::GameCrash)
            && self.steam_app_id.is_none_or(|id| id != 0 && id != 480)
    }
}

/// The incident a newly recorded session outcome stands for, given the
/// evidence that produced it. `None` for outcomes that are not problems.
#[must_use]
pub fn for_outcome(class: Outcome, evidence: Evidence) -> Option<(IncidentClass, IncidentDetail)> {
    use IncidentClass as C;
    use IncidentDetail as D;
    Some(match (class, evidence) {
        (Outcome::GameCrash, Evidence::WindowsException) => (C::GameCrash, D::WindowsException),
        (Outcome::GameCrash, _) => (C::GameCrash, D::ExitStatus),
        (Outcome::LaunchFailure, Evidence::RouteRejected) => (C::LaunchFailure, D::RouteRejected),
        (Outcome::LaunchFailure, _) => (C::LaunchFailure, D::NoFirstFrame),
        (Outcome::Hang, _) => (C::Hang, D::NoFrames),
        (Outcome::RendererFailure, Evidence::DeviceLost) => (C::RendererFailure, D::DeviceLost),
        (Outcome::RendererFailure, Evidence::RingError) => (C::RendererFailure, D::RingError),
        (Outcome::RendererFailure, Evidence::MetalError) => (C::RendererFailure, D::MetalError),
        (Outcome::RendererFailure, _) => (C::RendererFailure, D::SessionFailed),
        (Outcome::CompileWorkerCrash, _) => (C::CompileWorkerCrash, D::WorkerFailed),
        (Outcome::OutOfMemory, Evidence::HostMemory) => (C::OutOfMemory, D::HostMemory),
        (Outcome::OutOfMemory, _) => (C::OutOfMemory, D::GuestMemory),
        (Outcome::VmFailure, _) => (C::VmFailure, D::UncleanPoweroff),
        (Outcome::CleanExit | Outcome::Interrupted, _) => return None,
    })
}

/// What produced an outcome, where the class alone is ambiguous.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    None,
    WindowsException,
    RouteRejected,
    DeviceLost,
    RingError,
    MetalError,
    HostMemory,
}

/// A host log line that signals a problem, with the class it maps to. Lines
/// are matched on fixed markers only; nothing from the line is kept.
#[must_use]
pub fn classify_log(line: &str) -> Option<(IncidentClass, IncidentDetail)> {
    use IncidentClass as C;
    use IncidentDetail as D;
    if line.contains("VK_ERROR_DEVICE_LOST") {
        Some((C::RendererFailure, D::DeviceLost))
    } else if line.contains("fatal ring command stream error") {
        Some((C::RendererFailure, D::RingError))
    } else if line.starts_with("LIMEN_GRAPHICS_SESSION_FAILED:") {
        Some((C::RendererFailure, D::SessionFailed))
    } else if line.contains("MTLCommandBufferErrorDomain")
        || line.contains("Metal command buffer failed")
    {
        Some((C::RendererFailure, D::MetalError))
    } else if line.contains("LIMEN_KK_MSC worker_failed ") {
        Some((C::CompileWorkerCrash, D::WorkerFailed))
    } else if line.starts_with("LIMEN_MEMORY_NOTICE:") {
        Some((C::OutOfMemory, D::GuestMemory))
    } else if line.starts_with("LIMEN_GRAPHICS_PROFILE_REJECTED:")
        || line.starts_with("LIMEN_GRAPHICS_ROUTE_REJECTED:")
    {
        Some((C::GraphicsIncompatibility, D::RouteRejected))
    } else if let Some(rest) = line.strip_prefix("LIMEN_GRAPHICS_INCOMPATIBLE:") {
        match rest.split_whitespace().next() {
            Some("vulkan-feature") => Some((C::GraphicsIncompatibility, D::MissingVulkanFeature)),
            Some("vulkan-extension") => {
                Some((C::GraphicsIncompatibility, D::MissingVulkanExtension))
            }
            Some("feature-level") => Some((C::GraphicsIncompatibility, D::FeatureLevel)),
            Some("shader-fallback") => Some((C::GraphicsIncompatibility, D::ShaderFallback)),
            _ => None,
        }
    } else {
        None
    }
}

/// Graphics incompatibilities in a game's Proton log (the bounded crash log
/// every Steam launch writes). DXVK and VKD3D-Proton report these at the
/// `err` level that minimal logging keeps. Matched on fixed phrases only.
#[must_use]
pub fn classify_translator_log(text: &str) -> Vec<IncidentDetail> {
    let mut found = Vec::new();
    let mut add = |detail| {
        if !found.contains(&detail) {
            found.push(detail);
        }
    };
    // Error level only: games probe feature levels and optional extensions,
    // and translators log those refusals as warnings (a game may ask for
    // 12_2 and 12_1 before 12_0 on every start).
    for line in text
        .lines()
        .filter(|l| l.starts_with("err:") || l.contains(":err:"))
    {
        let required =
            line.contains("This is required") || line.contains("is required for correct operation");
        if line.contains("Minimum required feature level") && line.contains("not supported") {
            add(IncidentDetail::FeatureLevel);
        } else if line.contains("Required ")
            && line.contains(" extension ")
            && line.contains("is not supported")
            || line.contains("Device does not support required feature")
                && line.contains("(extension:")
        {
            add(IncidentDetail::MissingVulkanExtension);
        } else if line.contains("not supported") && required
            || line.contains("Device does not support required feature")
            || line.contains("Device does not support Vulkan ")
            || line.contains("DXVK: No adapters found")
        {
            add(IncidentDetail::MissingVulkanFeature);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_scoped_and_hide_the_scope() {
        let a = incident_id(
            "0".repeat(32).as_str(),
            IncidentClass::Hang,
            IncidentDetail::NoFrames,
        );
        assert_eq!(
            a,
            incident_id(
                &"0".repeat(32),
                IncidentClass::Hang,
                IncidentDetail::NoFrames
            )
        );
        assert_ne!(
            a,
            incident_id(
                &"1".repeat(32),
                IncidentClass::Hang,
                IncidentDetail::NoFrames
            )
        );
        assert_ne!(
            a,
            incident_id(
                &"0".repeat(32),
                IncidentClass::RendererFailure,
                IncidentDetail::DeviceLost
            )
        );
        assert_eq!(a.len(), 32);
        assert!(!a.contains(&"0".repeat(8)));
    }

    #[test]
    fn every_outcome_problem_maps_to_a_fitting_detail_and_shape_is_fixed() {
        for class in [
            Outcome::GameCrash,
            Outcome::LaunchFailure,
            Outcome::Hang,
            Outcome::RendererFailure,
            Outcome::CompileWorkerCrash,
            Outcome::OutOfMemory,
            Outcome::VmFailure,
        ] {
            for evidence in [
                Evidence::None,
                Evidence::WindowsException,
                Evidence::RouteRejected,
                Evidence::DeviceLost,
            ] {
                let (c, d) = for_outcome(class, evidence).unwrap();
                assert!(d.fits(c), "{class:?} {evidence:?}");
            }
        }
        assert!(for_outcome(Outcome::CleanExit, Evidence::None).is_none());
        let event = IncidentEvent::unattributed(
            "run",
            IncidentClass::AppCrash,
            IncidentDetail::Vmm,
            Some("5"),
        );
        assert!(event.valid());
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["class"], "app-crash");
        assert_eq!(json["detail"], "vmm");
        assert!(serde_json::from_value::<IncidentEvent>(serde_json::json!({"note":"x"})).is_err());
        let wrong = IncidentEvent {
            detail: IncidentDetail::NoFrames,
            ..event
        };
        assert!(!wrong.valid());
    }

    #[test]
    fn translator_errors_map_to_incompatibility_details() {
        let log = "\
0130:err:vkd3d-proton:vkd3d_check_extensions: Required device extension VK_EXT_foo is not supported.
0130:err:vkd3d-proton:d3d12_device_init: Null descriptor in VK_EXT_robustness2 is not supported by this implementation. This is required for correct operation.
err:   D3D11InternalCreateDevice: Minimum required feature level D3D_FEATURE_LEVEL_11_1 not supported
warn:  vkd3d_get_image_allocation_info: Padding allocation requirements.
err:   D3D11InternalCreateDevice: Failed to create D3D11 device: DXVK: No adapters found. Please check your device filter settings
";
        assert_eq!(
            classify_translator_log(log),
            [
                IncidentDetail::MissingVulkanExtension,
                IncidentDetail::MissingVulkanFeature,
                IncidentDetail::FeatureLevel,
            ]
        );
        // Skyhaven's normal start: probes logged as warnings.
        assert!(
            classify_translator_log(
                "580.586:0454:0458:warn:vkd3d-proton:d3d12_device_create: Feature level 0xc200 is not supported.
579.414:0454:0458:warn:vkd3d-proton:vkd3d_check_extensions: Optional user instance extension \"VK_KHR_surface_maintenance1\" is not supported.
warn:  OpenXR: Unable to get required Vulkan instance extensions size
info:  Graphics pipeline libraries not supported"
            )
            .is_empty()
        );
        assert!(
            classify_translator_log(
                "err:vkd3d-proton:d3d12_pipeline_state_validate_blend_state: Enabling blending on RT 0 with format DXGI_FORMAT_R8_UINT, but using integer format is not supported."
            )
            .is_empty()
        );
    }

    #[test]
    fn log_markers_classify_without_keeping_text() {
        assert_eq!(
            classify_log("vkr: VK_ERROR_DEVICE_LOST in queue submit"),
            Some((IncidentClass::RendererFailure, IncidentDetail::DeviceLost))
        );
        assert_eq!(
            classify_log("LIMEN_GRAPHICS_INCOMPATIBLE: vulkan-extension VK_EXT_foo"),
            Some((
                IncidentClass::GraphicsIncompatibility,
                IncidentDetail::MissingVulkanExtension
            ))
        );
        assert_eq!(
            classify_log("LIMEN_GRAPHICS_INCOMPATIBLE: something-else"),
            None
        );
        assert_eq!(classify_log("ordinary line"), None);
    }
}
