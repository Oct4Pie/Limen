use crate::{BackendCandidate, CandidateStatus, GameProfile, GraphicsBackend, RuntimeCapabilities};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionReport {
    pub profile_id: String,
    pub selected: Option<GraphicsBackend>,
    pub selected_status: Option<CandidateStatus>,
    pub decisions: Vec<CandidateDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CandidateDecision {
    pub backend: GraphicsBackend,
    pub accepted: bool,
    pub reasons: Vec<String>,
}

#[must_use]
pub fn select_backend(
    profile: &GameProfile,
    capabilities: &RuntimeCapabilities,
) -> SelectionReport {
    let mut decisions = Vec::new();
    let mut selected = None;
    let mut selected_status = None;

    if capabilities.schema_version != 1 {
        return SelectionReport {
            profile_id: profile.id.clone(),
            selected: None,
            selected_status: None,
            decisions: profile
                .graphics
                .iter()
                .map(|candidate| CandidateDecision {
                    backend: candidate.backend,
                    accepted: false,
                    reasons: vec![format!(
                        "capability schema {} is unsupported; expected 1",
                        capabilities.schema_version
                    )],
                })
                .collect(),
        };
    }

    if capabilities.runtime_bundle.as_deref() != Some(profile.runtime.bundle.as_str()) {
        let observed = capabilities
            .runtime_bundle
            .as_deref()
            .unwrap_or("<unknown>");
        return SelectionReport {
            profile_id: profile.id.clone(),
            selected: None,
            selected_status: None,
            decisions: profile
                .graphics
                .iter()
                .map(|candidate| CandidateDecision {
                    backend: candidate.backend,
                    accepted: false,
                    reasons: vec![format!(
                        "profile requires runtime bundle {:?}, but probe reported {observed:?}",
                        profile.runtime.bundle
                    )],
                })
                .collect(),
        };
    }

    for candidate in &profile.graphics {
        let decision = evaluate(candidate, capabilities);
        if selected.is_none() && decision.accepted {
            selected = Some(candidate.backend);
            selected_status = Some(candidate.status);
        }
        decisions.push(decision);
    }

    SelectionReport {
        profile_id: profile.id.clone(),
        selected,
        selected_status,
        decisions,
    }
}

fn evaluate(candidate: &BackendCandidate, capabilities: &RuntimeCapabilities) -> CandidateDecision {
    let Some(observed) = capabilities.backends.get(&candidate.backend) else {
        return rejected(
            candidate,
            "backend was not reported by the capability probe",
        );
    };
    if !observed.available {
        return rejected(candidate, "backend is installed but unavailable");
    }

    if let Some(translator) = candidate.translator
        && !observed.translators.contains(&translator)
    {
        return rejected(
            candidate,
            &format!("backend does not report API translator {translator}"),
        );
    }

    let requirements = &candidate.requirements;
    let needs_vulkan = requirements.minimum_vulkan_api.is_some()
        || !requirements.vulkan_features.is_empty()
        || !requirements.vulkan_extensions.is_empty()
        || !requirements.minimum_vulkan_limits.is_empty();
    if needs_vulkan && observed.vulkan.is_none() {
        return rejected(
            candidate,
            "profile requires Vulkan capabilities, but none were reported",
        );
    }

    let mut reasons = Vec::new();
    if let Some(vulkan) = &observed.vulkan {
        if let Some(minimum) = requirements.minimum_vulkan_api
            && vulkan.api_version < minimum
        {
            reasons.push(format!(
                "requires Vulkan {minimum} or newer; observed {}",
                vulkan.api_version
            ));
        }
        reasons.extend(missing(
            "Vulkan feature",
            &requirements.vulkan_features,
            &vulkan.features,
        ));
        reasons.extend(missing(
            "Vulkan extension",
            &requirements.vulkan_extensions,
            &vulkan.extensions,
        ));
        reasons.extend(missing_or_insufficient_limits(
            &requirements.minimum_vulkan_limits,
            &vulkan.limits,
        ));
    }
    reasons.extend(missing(
        "backend feature",
        &requirements.backend_features,
        &observed.features,
    ));

    CandidateDecision {
        backend: candidate.backend,
        accepted: reasons.is_empty(),
        reasons: if reasons.is_empty() {
            vec!["all declared requirements are available".to_owned()]
        } else {
            reasons
        },
    }
}

fn rejected(candidate: &BackendCandidate, reason: &str) -> CandidateDecision {
    CandidateDecision {
        backend: candidate.backend,
        accepted: false,
        reasons: vec![reason.to_owned()],
    }
}

fn missing(kind: &str, required: &[String], observed: &[String]) -> Vec<String> {
    let observed = observed.iter().map(String::as_str).collect::<BTreeSet<_>>();
    required
        .iter()
        .filter(|item| !observed.contains(item.as_str()))
        .map(|item| format!("missing {kind} {item}"))
        .collect()
}

fn missing_or_insufficient_limits(
    required: &std::collections::BTreeMap<String, u64>,
    observed: &std::collections::BTreeMap<String, u64>,
) -> Vec<String> {
    required
        .iter()
        .filter_map(|(name, minimum)| match observed.get(name) {
            Some(observed) if observed >= minimum => None,
            Some(observed) => Some(format!(
                "Vulkan limit {name} requires at least {minimum}; observed {observed}"
            )),
            None => Some(format!(
                "missing Vulkan limit {name} (requires at least {minimum})"
            )),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ApiTranslator, BackendCapabilities, BackendRequirements, GameIdentity, LaunchConfiguration,
        RuntimeConfiguration, ValidationPlan, VulkanCapabilities, VulkanVersion,
    };
    use std::collections::BTreeMap;

    fn profile() -> GameProfile {
        GameProfile {
            schema_version: 1,
            id: "test-game".to_owned(),
            game: GameIdentity {
                name: "Test Game".to_owned(),
                store: "test".to_owned(),
                app_id: None,
                executable: "game.exe".to_owned(),
                branch: None,
            },
            runtime: RuntimeConfiguration {
                bundle: "baseline-2026-09".to_owned(),
                proton: "test-proton".to_owned(),
                fex: "test-fex".to_owned(),
            },
            graphics: vec![
                BackendCandidate {
                    backend: GraphicsBackend::NeptuneDxmt,
                    status: CandidateStatus::Testing,
                    translator: Some(ApiTranslator::Dxmt),
                    requirements: BackendRequirements {
                        backend_features: vec!["d3d11".to_owned()],
                        ..BackendRequirements::default()
                    },
                },
                BackendCandidate {
                    backend: GraphicsBackend::VenusMoltenVk,
                    status: CandidateStatus::Supported,
                    translator: Some(ApiTranslator::Dxvk),
                    requirements: BackendRequirements {
                        minimum_vulkan_api: Some(VulkanVersion::new(1, 3, 0)),
                        vulkan_features: vec!["timelineSemaphore".to_owned()],
                        ..BackendRequirements::default()
                    },
                },
            ],
            launch: LaunchConfiguration::default(),
            validation: ValidationPlan {
                scenario: "fixed replay".to_owned(),
                duration_seconds: 60,
                resolution: "1920x1080".to_owned(),
                settings: "medium".to_owned(),
            },
        }
    }

    fn capabilities() -> RuntimeCapabilities {
        RuntimeCapabilities {
            schema_version: 1,
            runtime_bundle: Some("baseline-2026-09".to_owned()),
            guest: None,
            backends: BTreeMap::from([
                (
                    GraphicsBackend::NeptuneDxmt,
                    BackendCapabilities {
                        available: true,
                        implementation_version: None,
                        translators: vec![ApiTranslator::Dxmt],
                        vulkan: None,
                        features: vec!["d3d11".to_owned()],
                        diagnostics: Vec::new(),
                    },
                ),
                (
                    GraphicsBackend::VenusMoltenVk,
                    BackendCapabilities {
                        available: true,
                        implementation_version: None,
                        translators: vec![ApiTranslator::Dxvk],
                        vulkan: Some(VulkanCapabilities {
                            api_version: VulkanVersion::new(1, 3, 0),
                            device_name: None,
                            device_type: None,
                            driver_name: None,
                            driver_info: None,
                            features: vec!["timelineSemaphore".to_owned()],
                            extensions: Vec::new(),
                            limits: BTreeMap::from([(
                                "maxPerStageDescriptorSamplers".to_owned(),
                                16,
                            )]),
                        }),
                        features: Vec::new(),
                        diagnostics: Vec::new(),
                    },
                ),
            ]),
        }
    }

    #[test]
    fn selects_first_compatible_candidate() {
        let report = select_backend(&profile(), &capabilities());
        assert_eq!(report.selected, Some(GraphicsBackend::NeptuneDxmt));
    }

    #[test]
    fn falls_back_and_explains_rejection() {
        let mut capabilities = capabilities();
        capabilities
            .backends
            .get_mut(&GraphicsBackend::NeptuneDxmt)
            .unwrap()
            .features
            .clear();

        let report = select_backend(&profile(), &capabilities);
        assert_eq!(report.selected, Some(GraphicsBackend::VenusMoltenVk));
        assert_eq!(
            report.decisions[0].reasons,
            ["missing backend feature d3d11"]
        );
    }

    #[test]
    fn refuses_a_different_runtime_bundle() {
        let mut capabilities = capabilities();
        capabilities.runtime_bundle = Some("unreviewed-latest".to_owned());
        let report = select_backend(&profile(), &capabilities);
        assert_eq!(report.selected, None);
        assert!(report.decisions[0].reasons[0].contains("runtime bundle"));
    }

    #[test]
    fn refuses_an_unreported_planned_backend() {
        let mut profile = profile();
        profile.graphics = vec![BackendCandidate {
            backend: GraphicsBackend::VenusKosmicKrisp,
            status: CandidateStatus::Experimental,
            translator: Some(ApiTranslator::Dxvk),
            requirements: BackendRequirements::default(),
        }];

        let report = select_backend(&profile, &capabilities());
        assert_eq!(report.selected, None);
        assert_eq!(
            report.decisions[0].reasons,
            ["backend was not reported by the capability probe"]
        );
    }

    #[test]
    fn refuses_an_unavailable_planned_backend_before_selecting_a_fallback() {
        let mut profile = profile();
        profile.graphics = vec![BackendCandidate {
            backend: GraphicsBackend::VenusKosmicKrisp,
            status: CandidateStatus::Experimental,
            translator: Some(ApiTranslator::Dxvk),
            requirements: BackendRequirements::default(),
        }];
        let mut capabilities = capabilities();
        capabilities.backends.insert(
            GraphicsBackend::VenusKosmicKrisp,
            BackendCapabilities {
                available: false,
                implementation_version: Some("not-installed".to_owned()),
                translators: vec![ApiTranslator::Dxvk],
                vulkan: None,
                features: Vec::new(),
                diagnostics: vec!["KosmicKrisp is not installed".to_owned()],
            },
        );

        let report = select_backend(&profile, &capabilities);
        assert_eq!(report.selected, None);
        assert_eq!(
            report.decisions[0].reasons,
            ["backend is installed but unavailable"]
        );
    }

    #[test]
    fn refuses_a_translator_not_verified_for_the_backend() {
        let mut profile = profile();
        profile.graphics = vec![BackendCandidate {
            backend: GraphicsBackend::VenusMoltenVk,
            status: CandidateStatus::Testing,
            translator: Some(ApiTranslator::Vkd3dProton),
            requirements: BackendRequirements::default(),
        }];

        let report = select_backend(&profile, &capabilities());
        assert_eq!(report.selected, None);
        assert_eq!(
            report.decisions[0].reasons,
            ["backend does not report API translator vkd3d-proton"]
        );
    }

    #[test]
    fn rejects_a_vulkan_lane_below_a_title_limit() {
        let mut profile = profile();
        profile.graphics = vec![BackendCandidate {
            backend: GraphicsBackend::VenusMoltenVk,
            status: CandidateStatus::Testing,
            translator: Some(ApiTranslator::Dxvk),
            requirements: BackendRequirements {
                minimum_vulkan_limits: BTreeMap::from([(
                    "maxPerStageDescriptorSamplers".to_owned(),
                    17,
                )]),
                ..BackendRequirements::default()
            },
        }];

        let report = select_backend(&profile, &capabilities());
        assert_eq!(report.selected, None);
        assert_eq!(
            report.decisions[0].reasons,
            ["Vulkan limit maxPerStageDescriptorSamplers requires at least 17; observed 16"]
        );
    }

    #[test]
    fn rejects_a_vulkan_lane_when_a_declared_limit_was_not_probed() {
        let mut profile = profile();
        profile.graphics = vec![BackendCandidate {
            backend: GraphicsBackend::VenusMoltenVk,
            status: CandidateStatus::Testing,
            translator: Some(ApiTranslator::Dxvk),
            requirements: BackendRequirements {
                minimum_vulkan_limits: BTreeMap::from([(
                    "maxDescriptorSetStorageBuffers".to_owned(),
                    1,
                )]),
                ..BackendRequirements::default()
            },
        }];

        let report = select_backend(&profile, &capabilities());
        assert_eq!(report.selected, None);
        assert_eq!(
            report.decisions[0].reasons,
            ["missing Vulkan limit maxDescriptorSetStorageBuffers (requires at least 1)"]
        );
    }
}
