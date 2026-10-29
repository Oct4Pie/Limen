//! Bounded guest crash handoff and best-effort copied-diagnostic retention.
use serde::Deserialize;
use std::{fs, io::Read, path::Path, time::SystemTime};

pub const BODY: &str = "You can try playing it again. If this keeps happening, try a different graphics option in the game's settings.";

/// Request only a guest-held launch recipe; no host-provided command or path.
/// # Errors
/// Returns invalid identities or a failed settings write.
pub fn request_retry(disk: &Path, id: &str) -> anyhow::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    anyhow::ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid crash identity"
    );
    let directory = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(&mut temporary, &serde_json::json!({"id": id}))?;
    temporary.flush()?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    temporary.persist(directory.join("crash-retry.json"))?;
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crash {
    pub version: u32,
    pub id: String,
    pub title_id: String,
    pub created_ns: u64,
    pub log: String,
}

impl Crash {
    /// Ignore malformed guest input and links; never follow a supplied path.
    #[must_use]
    pub fn read(path: &Path) -> Option<Self> {
        let file = fs::File::from(
            rustix::fs::open(
                path,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::NONBLOCK,
                rustix::fs::Mode::empty(),
            )
            .ok()?,
        );
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut raw = Vec::new();
        file.take(128 * 1024 + 1).read_to_end(&mut raw).ok()?;
        if raw.len() > 128 * 1024 {
            return None;
        }
        let crash: Self = serde_json::from_slice(&raw).ok()?;
        (crash.version == 1
            && crash.id.len() == 32
            && crash
                .id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && path.file_stem()?.to_str()? == crash.id
            && crate::game_settings::valid_title(&crash.title_id)
            && crash.log.len() <= 65536)
            .then_some(crash)
    }
}

/// Keep headroom for a new 64 MiB dump. Only copied diagnostic directories
/// are candidates; prefix originals, settings and launch records live elsewhere.
/// Failure is logged and deliberately has no effect on launching a game.
pub fn prune_diagnostics(root: &Path) {
    if let Err(error) = prune(root, 160 * 1024 * 1024) {
        eprintln!("LIMEN_DIAGNOSTICS_PRUNE_SKIPPED:{error}");
    }
}

fn tree_bytes(root: &Path) -> std::io::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let meta = entry.path().symlink_metadata()?;
        if meta.is_dir() {
            bytes += tree_bytes(&entry.path())?;
        } else if meta.is_file() {
            bytes += meta.len();
        }
    }
    Ok(bytes)
}

fn prune(root: &Path, limit: u64) -> std::io::Result<()> {
    if !root.exists() {
        return Ok(());
    }
    crate::storage_retention::real_path(root).map_err(std::io::Error::other)?;
    let mut total = tree_bytes(root)?;
    let mut records = Vec::new();
    for (folder, prefix) in [("cores", "core-"), ("windows-crashes", "crash-")] {
        let directory = root.join(folder);
        if !directory.exists() {
            continue;
        }
        crate::storage_retention::real_path(&directory).map_err(std::io::Error::other)?;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let meta = entry.path().symlink_metadata()?;
            if meta.is_dir() && entry.file_name().to_string_lossy().starts_with(prefix) {
                // Never prune a collector which is still writing its record.
                if entry.path().join("metadata.json").is_file()
                    || entry.path().join("status.txt").is_file()
                    || meta
                        .modified()
                        .ok()
                        .and_then(|at| at.elapsed().ok())
                        .is_some_and(|age| age.as_secs() > 300)
                {
                    records.push((
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        entry.path(),
                    ));
                }
            }
        }
    }
    records.sort();
    for (_, path) in records {
        if total <= limit {
            break;
        }
        let bytes = tree_bytes(&path)?;
        fs::remove_dir_all(path)?;
        total = total.saturating_sub(bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oldest_copied_diagnostics_go_first() {
        let root = tempfile::tempdir().unwrap();
        for name in ["core-1", "core-2"] {
            let dir = root.path().join("cores").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("metadata.json"), b"{}").unwrap();
            fs::write(dir.join("native.core"), [0; 8]).unwrap();
        }
        fs::write(root.path().join("keep.log"), b"log").unwrap();
        prune(root.path(), 13).unwrap();
        assert!(!root.path().join("cores/core-1").exists());
        assert!(root.path().join("cores/core-2").exists());
        assert!(root.path().join("keep.log").exists());
    }
    #[test]
    fn crash_record_is_data_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123456789abcdef0123456789abcdef.json");
        fs::write(&path, br#"{"version":1,"id":"0123456789abcdef0123456789abcdef","title_id":"steam-440","created_ns":1,"log":"fatal"}"#).unwrap();
        assert!(Crash::read(&path).is_some());
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Crash::read(&link).is_none());
    }
}
