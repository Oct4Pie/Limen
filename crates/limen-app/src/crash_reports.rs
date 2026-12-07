//! Limen's own macOS crash reports (`.ips`) become app-crash incidents at
//! the next start or while the app runs. Only the process kind is used: the
//! report's name is hashed into the incident ID and nothing else is read
//! past its one-line header.
use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
use crate::telemetry_store::TelemetryStore;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Reports considered per scan; macOS keeps a few hundred at most.
const MAX_REPORTS: usize = 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScanState {
    scanned_unix_seconds: u64,
}

#[derive(Deserialize)]
struct Header {
    app_name: String,
    bug_type: String,
    #[serde(default, rename = "bundleID")]
    bundle_id: Option<String>,
}

/// The incident detail for one of Limen's executables, by process name. The
/// VMM child (`limen-vmm`, `limen-vmm-cgl`) is reported from its exit status
/// as it happens (`VmController`), so its reports are not counted again.
#[must_use]
pub fn detail_for(app_name: &str) -> Option<IncidentDetail> {
    Some(match app_name {
        "Limen" => IncidentDetail::Limen,
        "limen-vmm-service" => IncidentDetail::Vmm,
        "virgl_render_server" | "virgl_render_server-cgl" => IncidentDetail::Renderer,
        "limen-msc-compile-worker" => IncidentDetail::Compiler,
        "limen-app-helper" => IncidentDetail::Helper,
        _ => return None,
    })
}

fn reports_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Logs/DiagnosticReports"))
}

/// Report Limen crash reports written since the last scan. The first scan of
/// an app-state root only records the time, so older crashes from other
/// builds are never sent. Returns the incidents first recorded now.
/// # Errors
/// Returns an error when the scan state cannot be saved.
pub fn scan(store: &TelemetryStore, now: u64) -> Result<Vec<IncidentEvent>> {
    match reports_dir() {
        Some(dir) => scan_dir(store, &dir, now),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn scan_dir(store: &TelemetryStore, dir: &Path, now: u64) -> Result<Vec<IncidentEvent>> {
    let state_path = store
        .data_root()
        .join("app-health")
        .join("crash-reports.json");
    let previous = std::fs::read(&state_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ScanState>(&bytes).ok());
    crate::private_storage::private_dir(&store.data_root().join("app-health"))?;
    crate::telemetry_store::atomic_json(
        &state_path,
        &ScanState {
            scanned_unix_seconds: now,
        },
    )?;
    let Some(previous) = previous else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(found);
    };
    for entry in entries.flatten().take(MAX_REPORTS) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if !Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ips"))
            || !metadata.is_file()
            || modified < previous.scanned_unix_seconds
            || modified > now.saturating_add(60)
        {
            continue;
        }
        let Some(detail) = header_detail(&entry.path()) else {
            continue;
        };
        let event = IncidentEvent::unattributed(
            &format!("ips:{name}"),
            IncidentClass::AppCrash,
            detail,
            None,
        );
        if store.record_incident(&event, now)? {
            found.push(event);
        }
    }
    Ok(found)
}

fn header_detail(path: &Path) -> Option<IncidentDetail> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file.take(4096)).read_line(&mut line).ok()?;
    let header: Header = serde_json::from_str(line.trim()).ok()?;
    // 309 is a crash; hangs, resource and jetsam reports use other types.
    if header.bug_type != "309"
        || header
            .bundle_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && !id.starts_with("dev.limen."))
    {
        return None;
    }
    detail_for(&header.app_name)
}

/// Main-thread panic markers from earlier runs (see `app_health`) as
/// incidents. Returns the incidents first recorded now.
/// # Errors
/// Returns an error when an incident cannot be saved.
pub fn report_panics(store: &TelemetryStore, now: u64) -> Result<Vec<IncidentEvent>> {
    let directory = store.data_root().join("app-health");
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Ok(found);
    };
    let current = crate::app_health::current_run();
    for entry in entries.flatten().take(MAX_REPORTS) {
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || Some(id) == current {
            continue;
        }
        let versions =
            std::collections::BTreeMap::from([("limen-run-id".to_owned(), id.to_owned())]);
        if !crate::app_health::recorded(store.data_root(), &versions) {
            continue;
        }
        let event = IncidentEvent::unattributed(
            &format!("panic:{id}"),
            IncidentClass::AppCrash,
            IncidentDetail::LimenPanic,
            None,
        );
        if store.record_incident(&event, now)? {
            found.push(event);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, app: &str, bug: &str) {
        std::fs::write(
            dir.join(name),
            format!("{{\"app_name\":\"{app}\",\"bug_type\":\"{bug}\",\"bundleID\":\"dev.limen.vm\",\"name\":\"{app}\"}}\n{{\"procPath\":\"/Users/limen/Limen.app\"}}"),
        )
        .unwrap();
    }

    #[test]
    fn first_scan_only_marks_time_then_new_limen_crashes_count_once() {
        let root = tempfile::tempdir().unwrap();
        let reports = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(root.path()).unwrap();
        write(reports.path(), "limen-vmm-old.ips", "limen-vmm", "309");
        std::fs::File::options()
            .write(true)
            .open(reports.path().join("limen-vmm-old.ips"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(100))
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(
            scan_dir(&store, reports.path(), now - 50)
                .unwrap()
                .is_empty()
        );
        write(reports.path(), "limen-vmm-1.ips", "limen-vmm", "309");
        write(
            reports.path(),
            "limen-vmm-service-1.ips",
            "limen-vmm-service",
            "309",
        );
        write(
            reports.path(),
            "virgl_render_server-1.ips",
            "virgl_render_server",
            "309",
        );
        write(reports.path(), "Limen-hang.ips", "Limen", "288");
        write(reports.path(), "Other-1.ips", "Other", "309");
        let found = scan_dir(&store, reports.path(), now).unwrap();
        let mut details: Vec<_> = found.iter().map(|e| e.detail).collect();
        details.sort();
        assert_eq!(details, [IncidentDetail::Vmm, IncidentDetail::Renderer]);
        assert!(found.iter().all(|e| e.valid() && e.steam_app_id.is_none()));
        assert!(scan_dir(&store, reports.path(), now).unwrap().is_empty());
        let json = serde_json::to_string(&store.incidents().unwrap()).unwrap();
        assert!(!json.contains("someone") && !json.contains("ips"));
    }
}
