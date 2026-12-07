//! What actually ran a game: the guest's mapped-module observation of each
//! presenting process, the renderer worker's driver, and guest/host load.
use crate::telemetry::{LoadSummary, LoadedRoute, SessionRecord};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeSet, VecDeque};
use std::time::Duration;

/// One presenting process's mapped graphics stack, as the guest published it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuestLoaded {
    program: String,
    api: String,
    apis: Vec<String>,
    translator: String,
    transport: String,
    gl: Option<String>,
}

/// The game's CPU and memory and the guest's, from `/proc`, since launch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuestLoad {
    game_cpu_ms: Option<u64>,
    game_memory_peak_kb: Option<u64>,
    guest_memory_total_kb: Option<u64>,
    guest_memory_peak_kb: Option<u64>,
    guest_cpu_busy_ms: Option<u64>,
    guest_cpu_total_ms: Option<u64>,
    guest_cpus: Option<u32>,
}

impl GuestLoaded {
    pub fn program(&self) -> &str {
        &self.program
    }
}

pub(crate) fn validate(loaded: &[GuestLoaded], load: Option<&GuestLoad>) -> Result<()> {
    ensure!(loaded.len() <= 16, "too many loaded graphics records");
    for entry in loaded {
        ensure!(
            !entry.program.is_empty()
                && entry.program.len() <= 120
                && entry
                    .program
                    .chars()
                    .all(|c| c.is_alphanumeric() || " _.()+-".contains(c))
                && crate::telemetry::API_TOKENS.contains(&entry.api.as_str())
                && entry.apis.len() <= 8
                && entry
                    .apis
                    .iter()
                    .all(|a| crate::telemetry::API_TOKENS.contains(&a.as_str()))
                && matches!(
                    entry.translator.as_str(),
                    "dxvk"
                        | "vkd3d-proton"
                        | "wine-vkd3d"
                        | "dxmt"
                        | "wined3d"
                        | "opengl"
                        | "none"
                        | "other"
                )
                && matches!(
                    entry.transport.as_str(),
                    "venus" | "neptune" | "virgl" | "lavapipe" | "none"
                )
                && entry
                    .gl
                    .as_deref()
                    .is_none_or(|gl| matches!(gl, "zink" | "virgl")),
            "invalid loaded graphics record"
        );
    }
    if let Some(load) = load {
        const LIMIT: u64 = 1 << 50;
        ensure!(
            [
                load.game_cpu_ms,
                load.game_memory_peak_kb,
                load.guest_memory_total_kb,
                load.guest_memory_peak_kb,
                load.guest_cpu_busy_ms,
                load.guest_cpu_total_ms,
            ]
            .into_iter()
            .flatten()
            .all(|v| v < LIMIT)
                && load.guest_cpus.is_none_or(|n| n <= 1024),
            "invalid guest load"
        );
    }
    Ok(())
}

/// A renderer worker's `LIMEN_RENDERER_SETTINGS` line, without its paths
/// and environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RendererWorker {
    pub pid: i32,
    pub program: String,
    pub driver_id: u32,
    pub driver: &'static str,
    pub driver_info: String,
    pub seen: Duration,
}

pub(crate) fn renderer_worker(line: &str, seen: Duration) -> Option<RendererWorker> {
    let json = &line[line.find("LIMEN_RENDERER_SETTINGS:")? + "LIMEN_RENDERER_SETTINGS:".len()..];
    let value: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let context = value.get("context")?.as_str()?;
    // "limen-lane=<lane>:<process>" from the guest's Venus context name.
    let program = context
        .strip_prefix("limen-lane=")
        .and_then(|rest| rest.split_once(':'))
        .map_or(context, |(_, program)| program);
    let name = value.get("driver_name")?.as_str()?;
    Some(RendererWorker {
        pid: i32::try_from(value.get("pid")?.as_i64()?).ok()?,
        program: program.chars().take(120).collect(),
        driver_id: u32::try_from(value.get("driver_id")?.as_u64()?).ok()?,
        driver: match name {
            "KosmicKrisp" => "kosmickrisp",
            "MoltenVK" => "moltenvk",
            _ => "other",
        },
        driver_info: value
            .get("driver_info")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect(),
        seen,
    })
}

/// Process names match exactly, or by Linux's 15-byte `comm` prefix.
pub(crate) fn same_program(a: &str, b: &str) -> bool {
    let short = |long: &str, short: &str| {
        short.len() == 15
            && long.len() > 15
            && long.is_char_boundary(15)
            && long[..15].eq_ignore_ascii_case(short)
    };
    !a.is_empty() && (a.eq_ignore_ascii_case(b) || short(a, b) || short(b, a))
}

/// Workers serving any of `programs` that reported after `since`.
pub(crate) fn game_workers<'a>(
    workers: &'a VecDeque<RendererWorker>,
    programs: &[&str],
    since: Duration,
) -> Vec<&'a RendererWorker> {
    workers
        .iter()
        .filter(|w| w.seen >= since && programs.iter().any(|p| same_program(p, &w.program)))
        .collect()
}

pub(crate) fn worker_pids(workers: &[&RendererWorker]) -> BTreeSet<i32> {
    workers.iter().map(|w| w.pid).collect()
}

/// Fill the record's loaded route and load from the observations so far.
pub(crate) fn apply(
    record: &mut SessionRecord,
    selected: Option<&str>,
    loaded: &[GuestLoaded],
    workers: &[&RendererWorker],
    host: Option<LoadSummary>,
    guest: Option<&GuestLoad>,
) {
    let entry = selected
        .and_then(|program| {
            loaded
                .iter()
                .rev()
                .find(|l| same_program(&l.program, program))
        })
        .or_else(|| (loaded.len() == 1).then(|| &loaded[0]));
    for l in loaded {
        record.route.actual.insert(
            format!("loaded:{}", l.program),
            format!(
                "{}|{}|{}|{}|{}",
                l.api,
                l.apis.join(","),
                l.translator,
                l.transport,
                l.gl.as_deref().unwrap_or_default()
            ),
        );
    }
    for w in workers {
        record.route.actual.insert(
            format!("renderer:{}", w.program),
            format!("{}|{}|{}", w.driver, w.driver_id, w.driver_info),
        );
    }
    if let Some(entry) = entry {
        let worker = workers
            .iter()
            .rev()
            .find(|w| same_program(&w.program, &entry.program));
        record.route.loaded = Some(LoadedRoute {
            program: entry.program.clone(),
            api: entry.api.clone(),
            translator: entry.translator.clone(),
            transport: entry.transport.clone(),
            gl: entry.gl.clone(),
            host_driver_id: worker.map(|w| w.driver_id),
            host_driver: worker.map(|w| w.driver.to_owned()),
            host_driver_info: worker.map(|w| w.driver_info.clone()),
        });
        record
            .unavailable
            .retain(|v| v != "actual loaded graphics route");
        let needs_driver = matches!(entry.transport.as_str(), "venus");
        record
            .unavailable
            .retain(|v| v != "renderer driver identity");
        if needs_driver && worker.is_none() {
            record.unavailable.push("renderer driver identity".into());
        }
    }
    let mut load = host.unwrap_or_default();
    if let Some(guest) = guest {
        let mib = |kb: Option<u64>| kb.and_then(|kb| u32::try_from(kb / 1024).ok());
        load.game_cpu_percent = guest
            .game_cpu_ms
            .filter(|_| record.duration_ms >= 1000)
            .and_then(|ms| u32::try_from(ms * 100 / record.duration_ms).ok());
        load.guest_cpu_percent = guest
            .guest_cpu_busy_ms
            .zip(guest.guest_cpu_total_ms.filter(|t| *t > 0))
            .and_then(|(busy, total)| u32::try_from(busy * 100 / total).ok());
        load.guest_cpus = guest.guest_cpus;
        load.game_memory_mb = mib(guest.game_memory_peak_kb);
        load.guest_memory_mb = mib(guest.guest_memory_peak_kb);
        load.guest_memory_total_mb = mib(guest.guest_memory_total_kb);
    }
    if load != LoadSummary::default() {
        record.load = Some(load);
        record
            .unavailable
            .retain(|v| v != "CPU/GPU/memory counters");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_line_keeps_driver_and_program_without_paths() {
        let line = r#"LIMEN_RENDERER_SETTINGS:{"pid":77283,"context":"limen-lane=kosmickrisp:Skyhaven.x64.exe","device":"Apple M4","driver_id":28,"driver_name":"KosmicKrisp","driver_info":"Mesa 26.3.0-devel (git-f5cb8ee032)","library":"/Users/limen/Limen.app/Contents/Frameworks/libvulkan.1.dylib","driver":"/Users/limen/k.dylib","outside":[],"env":{"VK_DRIVER_FILES":"/Users/limen"},"driver_sha256":"ab"}"#;
        let worker = renderer_worker(line, Duration::from_secs(5)).unwrap();
        assert_eq!(worker.pid, 77283);
        assert_eq!(worker.program, "Skyhaven.x64.exe");
        assert_eq!((worker.driver, worker.driver_id), ("kosmickrisp", 28));
        assert_eq!(worker.driver_info, "Mesa 26.3.0-devel (git-f5cb8ee032)");
        let mvk = line
            .replace("KosmicKrisp", "MoltenVK")
            .replace("limen-lane=kosmickrisp:", "");
        assert_eq!(
            renderer_worker(&mvk, Duration::ZERO).unwrap().driver,
            "moltenvk"
        );
        assert!(renderer_worker("LIMEN_RENDERER_SETTINGS:{", Duration::ZERO).is_none());
    }

    fn loaded(program: &str, api: &str, translator: &str) -> GuestLoaded {
        GuestLoaded {
            program: program.into(),
            api: api.into(),
            apis: vec![api.into()],
            translator: translator.into(),
            transport: "venus".into(),
            gl: None,
        }
    }

    #[test]
    fn dx11_and_dx12_runs_of_one_game_report_different_routes() {
        let json = serde_json::json!({"schema_version":1,"finalized":false,"session_id":"0".repeat(32),"started_unix_seconds":1,"duration_ms":60_000,
            "identity":{"steam_app_id":230_410,"executable_name":"Launcher.exe","executable_sha256":null,"process_role":"game"},
            "route":{"requested":{"stack":"composed","api-d3d11":"dxvk-kosmickrisp","api-d3d12":"vkd3d-proton-kosmickrisp"},"actual":{},"spoofs":{},"lean":null,"graphics_pipeline_library":null},
            "versions":{},"outcomes":[{"class":"clean-exit","elapsed_ms":1,"evidence":""}],"windows_exception":null,"performance":{},"wsi":null,
            "unavailable":["actual loaded graphics route","CPU/GPU/memory counters"]});
        let worker = RendererWorker {
            pid: 9,
            program: "Skyhaven.x64.exe".into(),
            driver_id: 28,
            driver: "kosmickrisp",
            driver_info: "Mesa".into(),
            seen: Duration::ZERO,
        };
        let guest = GuestLoad {
            game_cpu_ms: Some(90_000),
            game_memory_peak_kb: Some(4 << 20),
            guest_memory_total_kb: Some(16 << 20),
            guest_memory_peak_kb: Some(12 << 20),
            guest_cpu_busy_ms: Some(30_000),
            guest_cpu_total_ms: Some(120_000),
            guest_cpus: Some(4),
        };
        let mut routes = Vec::new();
        for (api, translator) in [("d3d12", "vkd3d-proton"), ("d3d11", "dxvk")] {
            let mut record: SessionRecord = serde_json::from_value(json.clone()).unwrap();
            let entries = [
                loaded("Launcher.exe", "d3d11", "dxvk"),
                loaded("Skyhaven.x64.exe", api, translator),
            ];
            apply(
                &mut record,
                Some("Skyhaven.x64.exe"),
                &entries,
                &[&worker],
                None,
                Some(&guest),
            );
            assert!(record.unavailable.is_empty(), "{:?}", record.unavailable);
            let event = record.upload_event().unwrap();
            assert_eq!(event.actual_api.as_deref(), Some(api));
            assert_eq!(event.host_driver.as_deref(), Some("kosmickrisp"));
            assert_eq!(event.route_mismatch, Some(false));
            let load = event.load.clone().unwrap();
            assert_eq!(load.game_cpu_percent, Some(150));
            assert_eq!(load.guest_cpu_percent, Some(25));
            assert_eq!(
                (load.game_memory_mb, load.guest_memory_mb),
                (Some(4096), Some(12288))
            );
            assert!(!serde_json::to_string(&event).unwrap().contains("Skyhaven"));
            routes.push((event.requested_route, event.actual_route));
        }
        assert_eq!(
            routes,
            [
                (
                    Some("vkd3d-proton-kosmickrisp".into()),
                    Some("vkd3d-proton-kosmickrisp".into())
                ),
                (
                    Some("dxvk-kosmickrisp".into()),
                    Some("dxvk-kosmickrisp".into())
                ),
            ]
        );
    }

    #[test]
    fn venus_without_a_worker_line_says_the_driver_is_unknown() {
        let mut record: SessionRecord = serde_json::from_value(serde_json::json!({"schema_version":1,"finalized":false,"session_id":"0".repeat(32),"started_unix_seconds":1,"duration_ms":1,
            "identity":{"steam_app_id":380_840,"executable_name":"teeworlds.exe","executable_sha256":null,"process_role":"game"},
            "route":{"requested":{},"actual":{},"spoofs":{},"lean":null,"graphics_pipeline_library":null},
            "versions":{},"outcomes":[],"windows_exception":null,"performance":{},"wsi":null,"unavailable":[]})).unwrap();
        let mut gl = loaded("teeworlds.exe", "opengl", "opengl");
        gl.gl = Some("zink".into());
        apply(&mut record, Some("teeworlds.exe"), &[gl], &[], None, None);
        assert_eq!(record.unavailable, ["renderer driver identity"]);
        assert_eq!(record.route.loaded.as_ref().unwrap().route_id(), None);
        assert!(record.load.is_none());
    }

    #[test]
    fn guest_records_are_bounded_tokens() {
        let mut entry = loaded("Game.exe", "d3d11", "dxvk");
        assert!(validate(std::slice::from_ref(&entry), None).is_ok());
        entry.program = "../x".into();
        assert!(validate(std::slice::from_ref(&entry), None).is_err());
        let mut entry = loaded("Game.exe", "d3d11", "dxvk");
        entry.translator = "/opt/x".into();
        assert!(validate(&[entry], None).is_err());
        let load = GuestLoad {
            guest_cpus: Some(5000),
            ..GuestLoad::default()
        };
        assert!(validate(&[], Some(&load)).is_err());
    }
}
