//! Steam cover art for the Library, cached on this Mac.
//!
//! Covers come from Steam's public store image host by app id. A miss is
//! remembered for a week so a demo without art is not asked for again.
use anyhow::{Result, ensure};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime};

const HOST: &str = "https://shared.steamstatic.com/store_item_assets/steam/apps";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(7 * 86_400);

/// What a cached cover is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtKind {
    /// Portrait library cover (2:3).
    Cover,
    /// Wide store header, used when a game has no cover.
    Header,
}

fn directory(root: &Path) -> PathBuf {
    root.join("cache").join("library-art")
}

fn path(root: &Path, appid: u32, kind: ArtKind) -> PathBuf {
    directory(root).join(match kind {
        ArtKind::Cover => format!("{appid}.jpg"),
        ArtKind::Header => format!("{appid}-header.jpg"),
    })
}

fn miss_marker(root: &Path, appid: u32) -> PathBuf {
    directory(root).join(format!("{appid}.missing"))
}

/// A cached picture for this app, cover first.
#[must_use]
pub fn cached(root: &Path, appid: u32) -> Option<(PathBuf, ArtKind)> {
    [ArtKind::Cover, ArtKind::Header]
        .into_iter()
        .map(|kind| (path(root, appid, kind), kind))
        .find(|(path, _)| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|m| m.file_type().is_file() && m.len() > 0 && m.len() <= MAX_BYTES)
        })
}

/// Whether a download should be tried now.
#[must_use]
pub fn wanted(root: &Path, appid: u32) -> bool {
    if cached(root, appid).is_some() {
        return false;
    }
    std::fs::metadata(miss_marker(root, appid))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_none_or(|age| age > RETRY_AFTER)
}

fn image_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn download(root: &Path, appid: u32, kind: ArtKind) -> Result<()> {
    let name = match kind {
        ArtKind::Cover => "library_600x900.jpg",
        ArtKind::Header => "header.jpg",
    };
    let dir = directory(root);
    crate::private_storage::private_dir(&dir)?;
    let file = tempfile::NamedTempFile::new_in(&dir)?;
    let mut command = limen_host_tools::env::command("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "20",
            "--max-redirs",
            "0",
            "--max-filesize",
            &MAX_BYTES.to_string(),
            "--output",
        ])
        .arg(file.path())
        .args(["--write-out", "%{http_code}"])
        .arg(format!("{HOST}/{appid}/{name}"));
    let status =
        crate::telemetry_store::run_curl(&mut command, &[], &|| true, Duration::from_secs(21))?;
    ensure!(status == 200, "no {name} for {appid}");
    let bytes = std::fs::read(file.path())?;
    ensure!(
        image_bytes(&bytes) && bytes.len() as u64 <= MAX_BYTES,
        "not an image"
    );
    file.persist(path(root, appid, kind))?;
    Ok(())
}

/// Fetch one app's picture: the cover, else the header, else remember the miss.
/// Returns whether a picture is now cached.
fn fetch(root: &Path, appid: u32) -> bool {
    if download(root, appid, ArtKind::Cover).is_ok()
        || download(root, appid, ArtKind::Header).is_ok()
    {
        return true;
    }
    let _ = std::fs::write(miss_marker(root, appid), b"");
    false
}

/// A background downloader. Send app ids; each comes back with whether a
/// picture is now cached.
pub struct ArtFetcher {
    requests: Sender<u32>,
    pub finished: Receiver<(u32, bool)>,
}

impl ArtFetcher {
    #[must_use]
    pub fn start(root: PathBuf) -> Option<Self> {
        let (requests, incoming) = channel::<u32>();
        let (done, finished) = channel();
        std::thread::Builder::new()
            .name("limen-library-art".into())
            .spawn(move || {
                for appid in incoming {
                    let ok = cached(&root, appid).is_some()
                        || (wanted(&root, appid) && fetch(&root, appid));
                    if done.send((appid, ok)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { requests, finished })
    }

    pub fn request(&self, appid: u32) {
        let _ = self.requests.send(appid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_prefers_cover_and_remembers_misses() {
        let root = tempfile::tempdir().unwrap();
        assert!(wanted(root.path(), 10));
        std::fs::create_dir_all(directory(root.path())).unwrap();
        std::fs::write(miss_marker(root.path(), 10), b"").unwrap();
        assert!(!wanted(root.path(), 10));
        std::fs::write(path(root.path(), 20, ArtKind::Header), b"\xFF\xD8\xFFx").unwrap();
        assert_eq!(cached(root.path(), 20).unwrap().1, ArtKind::Header);
        std::fs::write(path(root.path(), 20, ArtKind::Cover), b"\xFF\xD8\xFFx").unwrap();
        assert_eq!(cached(root.path(), 20).unwrap().1, ArtKind::Cover);
        assert!(!wanted(root.path(), 20));
        assert!(image_bytes(b"\x89PNG\r\n\x1a\nrest"));
        assert!(!image_bytes(b"<html>"));
    }
}
