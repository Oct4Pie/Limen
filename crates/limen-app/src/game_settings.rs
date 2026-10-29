//! Small data-only launch requests on the Settings and Control shares.
//! Guest filenames never become host paths; replies are scoped to a launch nonce.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedTitle {
    pub title_id: String,
    pub name: String,
    pub apis: Vec<String>,
    #[serde(default)]
    pub process_apis: Vec<Vec<String>>,
}

#[must_use]
pub fn valid_title(id: &str) -> bool {
    crate::vm_service::steam_app_id(id).is_ok() || crate::title_routes::valid_executable_id(id)
}

fn read_small<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_file() && metadata.len() <= 16384,
        "invalid launch record"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// # Errors
/// Returns malformed observation data or filesystem errors.
pub fn observations(disk: &Path) -> Result<Vec<ObservedTitle>> {
    let dir = crate::vm_service::guest_control_dir(disk).join("titles");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    ensure!(
        fs::symlink_metadata(&dir)?.file_type().is_dir(),
        "invalid title report directory"
    );
    let mut titles = Vec::new();
    for entry in fs::read_dir(dir)?.take(2048) {
        let entry = entry?;
        let Ok(title) = read_small::<ObservedTitle>(&entry.path()) else {
            continue;
        };
        if valid_title(&title.title_id)
            && title.name.len() <= 120
            && !title.name.chars().any(char::is_control)
            && title.apis.len() <= 7
            && title.apis.iter().all(|s| {
                matches!(
                    s.as_str(),
                    "d3d8" | "d3d9" | "d3d10" | "d3d11" | "d3d12" | "opengl" | "vulkan"
                )
            })
            && title.process_apis.len() <= 16
            && title
                .process_apis
                .iter()
                .all(|group| group.len() <= 7 && group.iter().all(|api| api_family(api).is_some()))
        {
            titles.push(title);
        }
    }
    Ok(titles)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutePrompt {
    pub title_id: String,
    pub requested: String,
    pub alternative: String,
    #[serde(default = "default_api")]
    pub api: String,
}

fn default_api() -> String {
    "d3d11".into()
}

#[must_use]
pub fn api_family(name: &str) -> Option<limen_core::GraphicsApiFamily> {
    crate::settings_model::API_FAMILIES
        .into_iter()
        .find(|api| format!("{api:?}").eq_ignore_ascii_case(name))
}

/// Shared D3D10/11 DLL family required by an observed mixed-API title.
/// This recommends a choice; it never applies one or claims it works.
#[must_use]
pub fn coherent_shared_stack(apis: &[String], p10: &str, p11: &str, p12: &str) -> Option<String> {
    let uses = |api| apis.iter().any(|s| s == api);
    if uses("d3d12") {
        if let Some(lane) = p12.strip_prefix("vkd3d-proton-") {
            Some(format!("dxvk-{lane}"))
        } else {
            p12.strip_prefix("wine-vkd3d-").map(|lane| {
                if lane == "lavapipe" {
                    "wined3d-llvmpipe".into()
                } else {
                    format!("wined3d-zink-{lane}")
                }
            })
        }
    } else if uses("d3d10") && uses("d3d11") {
        Some(if p11 == "dxmt" { p10 } else { p11 }.into())
    } else {
        None
    }
}

pub struct PendingPrompt {
    pub token: String,
    pub request: RoutePrompt,
    pub response: PathBuf,
}

/// Unioned title APIs don't imply a shared process (a launcher may use D3D12).
#[must_use]
pub fn conflicting_shared_stack(
    groups: &[Vec<String>],
    api: limen_core::GraphicsApiFamily,
    current: &str,
    p10: &str,
    p11: &str,
    p12: &str,
) -> Option<String> {
    if !matches!(
        api,
        limen_core::GraphicsApiFamily::D3d10 | limen_core::GraphicsApiFamily::D3d11
    ) {
        return None;
    }
    let name = format!("{api:?}").to_ascii_lowercase();
    groups
        .iter()
        .filter(|group| group.contains(&name))
        .find_map(|group| {
            coherent_shared_stack(group, p10, p11, p12).filter(|required| required != current)
        })
}

/// A failed route is a reason to ask, never evidence that another route works.
#[must_use]
pub fn failed_on_route(
    sessions: &[crate::telemetry::SessionRecord],
    title: &str,
    stack: &str,
    api: limen_core::GraphicsApiFamily,
) -> bool {
    let appid = crate::vm_service::steam_app_id(title).ok();
    let family = if stack.starts_with("dxvk") || stack.starts_with("vkd3d-proton") {
        "dxvk"
    } else if stack == "dxmt" {
        "dxmt"
    } else if stack.starts_with("wined3d") || stack.starts_with("wine-vkd3d") || stack == "llvmpipe"
    {
        "wined3d"
    } else {
        "unknown"
    };
    let device = if stack.contains("kosmickrisp") {
        "kosmickrisp"
    } else if stack.contains("moltenvk") {
        "moltenvk"
    } else if stack.ends_with("-lavapipe") {
        "lavapipe"
    } else {
        ""
    };
    sessions
        .iter()
        .filter(|s| {
            appid.is_some() && s.identity.steam_app_id == appid
                || s.route
                    .requested
                    .get("title_id")
                    .is_some_and(|id| id == title)
        })
        .find(|s| {
            s.route
                .actual
                .get("stack")
                .is_some_and(|actual| actual == stack)
                || s.route.actual.values().any(|actual| {
                    if !actual.starts_with(&format!("{family}|{device}|")) {
                        return false;
                    }
                    let reason = actual.rsplit('|').next().unwrap_or_default();
                    match api {
                        limen_core::GraphicsApiFamily::D3d11 => {
                            reason == "d3d11-selection" || reason.starts_with("mixed-apis")
                        }
                        limen_core::GraphicsApiFamily::D3d10 => {
                            reason == "d3d10-selection" || reason.starts_with("mixed-apis")
                        }
                        limen_core::GraphicsApiFamily::D3d12 => reason == "d3d12-dxgi-rule",
                        _ => false,
                    }
                })
        })
        .is_some_and(|s| {
            s.finalized
                && s.outcomes.iter().any(|e| {
                    matches!(
                        e.class,
                        crate::telemetry::Outcome::LaunchFailure
                            | crate::telemetry::Outcome::GameCrash
                            | crate::telemetry::Outcome::Hang
                            | crate::telemetry::Outcome::RendererFailure
                    )
                })
        })
}

/// # Errors
/// Returns a history read error. Only actually observed routes enter this map.
pub fn failed_routes(
    root: &Path,
    catalogue: &limen_core::GraphicsCatalogue,
) -> Result<std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>>> {
    let sessions = crate::telemetry_store::TelemetryStore::open(root)?.sessions()?;
    let mut failed = std::collections::BTreeMap::new();
    for title in sessions
        .iter()
        .filter_map(|s| {
            s.identity
                .steam_app_id
                .map(|id| format!("steam-{id}"))
                .or_else(|| {
                    s.route
                        .requested
                        .get("title_id")
                        .filter(|id| valid_title(id))
                        .cloned()
                })
        })
        .collect::<std::collections::BTreeSet<_>>()
    {
        let id = title;
        let mut apis = std::collections::BTreeMap::new();
        for api in crate::settings_model::API_FAMILIES {
            let routes: Vec<_> = catalogue
                .stacks
                .iter()
                .filter(|s| {
                    s.requirements.api_families.contains(&api)
                        && failed_on_route(&sessions, &id, &s.id, api)
                })
                .map(|s| s.graphics_profile.clone())
                .collect();
            if !routes.is_empty() {
                apis.insert(format!("{api:?}").to_uppercase(), routes);
            }
        }
        if !apis.is_empty() {
            failed.insert(id, apis);
        }
    }
    Ok(failed)
}

/// One-launch choices expire and are consumed once in the guest. They don't
/// turn an unchecked Remember box into a persistent title override.
/// # Errors
/// Returns a preference-share write error.
pub fn queue_once(
    disk: &Path,
    title: &str,
    api: limen_core::GraphicsApiFamily,
    profile: &str,
) -> Result<()> {
    ensure!(valid_title(title), "invalid title");
    let dir = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    let token = file
        .path()
        .file_name()
        .context("missing nonce")?
        .to_string_lossy()
        .into_owned();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs();
    let value = serde_json::json!({"token":token,"expires":now + 120,"profile":profile,"api":format!("{api:?}").to_uppercase()});
    std::io::Write::write_all(&mut file, &serde_json::to_vec(&value)?)?;
    file.persist(dir.join(format!("route-once-{title}.json")))?;
    Ok(())
}

/// # Errors
/// Rejects malformed, old, oversized or unscoped requests.
pub fn pending(disk: &Path) -> Result<Option<PendingPrompt>> {
    let directory = crate::vm_service::guest_control_dir(disk).join("route-prompts");
    if !directory.exists() {
        return Ok(None);
    }
    ensure!(
        fs::symlink_metadata(&directory)?.file_type().is_dir(),
        "invalid prompt directory"
    );
    let mut entries = fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
    entries
        .sort_by_key(|entry| std::cmp::Reverse(entry.metadata().and_then(|m| m.modified()).ok()));
    for entry in entries.into_iter().take(256) {
        let name = entry.file_name();
        let Some(token) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let response =
            crate::vm_service::guest_settings_dir(disk).join(format!("route-answer-{token}"));
        if response.exists() {
            continue;
        }
        let metadata = entry.metadata()?;
        if SystemTime::now()
            .duration_since(metadata.modified()?)
            .unwrap_or(Duration::MAX)
            > Duration::from_secs(120)
        {
            continue;
        }
        let Ok(request) = read_small::<RoutePrompt>(&entry.path()) else {
            continue;
        };
        ensure!(valid_title(&request.title_id), "invalid prompt title");
        ensure!(
            request.requested.len() <= 80 && request.alternative.len() <= 80,
            "invalid prompt route"
        );
        return Ok(Some(PendingPrompt {
            token: token.into(),
            request,
            response,
        }));
    }
    Ok(None)
}

impl PendingPrompt {
    /// # Errors
    /// Returns a filesystem error; never writes a partial answer.
    pub fn answer(&self, switch: bool) -> Result<()> {
        self.answer_profile(switch, "")
    }

    /// # Errors
    /// Returns a share write failure; profile comes only from the catalogue.
    pub fn answer_profile(&self, switch: bool, profile: &str) -> Result<()> {
        let dir = self.response.parent().context("answer has no directory")?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let response = if switch && !profile.is_empty() {
            format!("S\n{profile}")
        } else if switch {
            "S".into()
        } else {
            "K".into()
        };
        std::io::Write::write_all(&mut file, response.as_bytes())?;
        file.persist(&self.response)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_api_recommendations_keep_the_selected_d3d12_family_and_driver() {
        use limen_core::GraphicsApiFamily::D3d11;
        let separate = vec![vec!["d3d11".into()], vec!["d3d12".into()]];
        assert!(
            conflicting_shared_stack(
                &separate,
                D3d11,
                "dxmt",
                "dxvk-kosmickrisp",
                "dxmt",
                "vkd3d-proton-kosmickrisp"
            )
            .is_none()
        );
        let mixed = vec![vec!["d3d11".into(), "d3d12".into()]];
        assert_eq!(
            conflicting_shared_stack(
                &mixed,
                D3d11,
                "dxmt",
                "dxvk-kosmickrisp",
                "dxmt",
                "vkd3d-proton-kosmickrisp"
            )
            .as_deref(),
            Some("dxvk-kosmickrisp")
        );
        let apis = vec!["d3d11".into(), "d3d12".into()];
        assert_eq!(
            coherent_shared_stack(&apis, "dxvk-kosmickrisp", "dxmt", "wine-vkd3d-kosmickrisp")
                .as_deref(),
            Some("wined3d-zink-kosmickrisp")
        );
        assert_eq!(
            coherent_shared_stack(
                &apis,
                "dxvk-kosmickrisp",
                "dxvk-kosmickrisp",
                "vkd3d-proton-moltenvk"
            )
            .as_deref(),
            Some("dxvk-moltenvk")
        );
        assert_eq!(
            coherent_shared_stack(&apis, "dxvk-kosmickrisp", "dxmt", "wine-vkd3d-lavapipe")
                .as_deref(),
            Some("wined3d-llvmpipe")
        );
    }
    #[test]
    fn a_requested_route_never_counts_as_a_failed_actual_route() {
        use crate::telemetry::{
            Outcome, OutcomeEvent, Performance, RouteSummary, SessionIdentity, SessionRecord,
        };
        use limen_core::GraphicsApiFamily;
        use std::collections::BTreeMap;
        let mut record = SessionRecord {
            schema_version: 1,
            finalized: true,
            session_id: "12345678123456781234567812345678".into(),
            started_unix_seconds: 1,
            duration_ms: 1,
            identity: SessionIdentity {
                steam_app_id: Some(480),
                executable_name: Some("game.exe".into()),
                executable_sha256: None,
                process_role: "game".into(),
            },
            route: RouteSummary {
                requested: BTreeMap::from([("stack".into(), "dxmt".into())]),
                ..Default::default()
            },
            versions: BTreeMap::new(),
            outcomes: vec![OutcomeEvent {
                class: Outcome::GameCrash,
                elapsed_ms: 1,
                evidence: "exception".into(),
            }],
            windows_exception: None,
            performance: Performance::default(),
            wsi: None,
            unavailable: Vec::new(),
        };
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxmt",
            GraphicsApiFamily::D3d11
        ));
        record.route.actual.insert(
            "process:game.exe".into(),
            "dxvk|kosmickrisp|d3d12-dxgi-rule".into(),
        );
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxmt",
            GraphicsApiFamily::D3d11
        ));
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxvk-kosmickrisp",
            GraphicsApiFamily::D3d11
        ));
        assert!(failed_on_route(
            &[record.clone()],
            "steam-480",
            "vkd3d-proton-kosmickrisp",
            GraphicsApiFamily::D3d12
        ));
        for (actual, stack, api) in [
            (
                "wined3d|kosmickrisp|d3d12-dxgi-rule",
                "wine-vkd3d-kosmickrisp",
                GraphicsApiFamily::D3d12,
            ),
            (
                "wined3d|lavapipe|d3d12-dxgi-rule",
                "wine-vkd3d-lavapipe",
                GraphicsApiFamily::D3d12,
            ),
            (
                "dxvk|lavapipe|d3d11-selection",
                "dxvk-lavapipe",
                GraphicsApiFamily::D3d11,
            ),
        ] {
            record
                .route
                .actual
                .insert("process:game.exe".into(), actual.into());
            assert!(failed_on_route(&[record.clone()], "steam-480", stack, api));
            assert!(!failed_on_route(
                &[record.clone()],
                "steam-480",
                "dxvk-moltenvk",
                api
            ));
        }
        record.outcomes[0].class = Outcome::CleanExit;
        assert!(!failed_on_route(
            &[record],
            "steam-480",
            "vkd3d-proton-kosmickrisp",
            GraphicsApiFamily::D3d12
        ));
    }
    #[test]
    fn prompt_answers_are_nonce_scoped_and_never_implicit() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        fs::create_dir_all(crate::vm_service::guest_settings_dir(&disk)).unwrap();
        let queue = crate::vm_service::guest_control_dir(&disk).join("route-prompts");
        fs::create_dir_all(&queue).unwrap();
        let token = "12345678123456781234567812345678";
        fs::write(
            queue.join(format!("{token}.json")),
            br#"{"title_id":"steam-480","requested":"dxmt","alternative":"dxvk-kosmickrisp"}"#,
        )
        .unwrap();
        let prompt = pending(&disk).unwrap().unwrap();
        assert!(!prompt.response.exists());
        prompt.answer(false).unwrap();
        assert_eq!(fs::read(&prompt.response).unwrap(), b"K");
        assert!(pending(&disk).unwrap().is_none());
        fs::remove_file(&prompt.response).unwrap();
        pending(&disk).unwrap().unwrap().answer(true).unwrap();
        assert_eq!(fs::read(&prompt.response).unwrap(), b"S");
        assert!(!valid_title("../../preferences"));
    }
}
