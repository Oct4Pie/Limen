//! Read signed release feeds without installing or executing downloaded code.
use anyhow::{Context, Result, bail};
use limen_core::updates::{UpdateChannel, UpdateFeed, release_tag, verify_feed};
use serde::Deserialize;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig {
    pub repository: String,
    pub public_key: String,
    pub key_id: String,
    pub current_version: String,
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let file = tempfile::NamedTempFile::new()?;
    let status = Command::new("/usr/bin/curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            "30",
            "--max-filesize",
        ])
        .arg(limit.to_string())
        .arg("--user-agent")
        .arg("Limen-Update-Check")
        .arg("--output")
        .arg(file.path())
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() || file.as_file().metadata()?.len() > limit {
        bail!("update feed download failed");
    }
    Ok(fs::read(file.path())?)
}

/// All network locations are derived from signed-in-app configuration and tags.
/// The release-list response only discovers candidates; it cannot authorize one.
///
/// # Errors
/// Returns an error on network, trust, configuration or feed validation failures.
pub fn check(config_path: &Path, channel: UpdateChannel) -> Result<Option<UpdateFeed>> {
    let config: UpdateConfig = serde_json::from_slice(&fs::read(config_path)?)?;
    if config.repository.split('/').count() != 2
        || !config
            .repository
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        bail!("invalid update repository");
    }
    let mut releases = Vec::new();
    for page in 1..=10 {
        let response = fetch(
            &format!(
                "https://api.github.com/repos/{}/releases?per_page=100&page={page}",
                config.repository
            ),
            1024 * 1024,
        )?;
        let document: serde_json::Value = serde_json::from_slice(&response)?;
        let rows = document.as_array().context("invalid release list")?;
        releases.extend(rows.iter().cloned());
        if rows.len() < 100 {
            break;
        }
        if page == 10 {
            bail!("release catalogue exceeds the update check limit");
        }
    }
    let mut candidates = releases
        .iter()
        .filter(|row| row["draft"] == false)
        .filter_map(|row| {
            let tag = row["tag_name"].as_str()?;
            let (version, actual) = release_tag(tag).ok()?;
            channel
                .accepts(actual)
                .then_some((version, tag.to_owned(), actual))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let Some((version, tag, actual)) = candidates.first() else {
        return Ok(None);
    };
    let installed = release_tag(&format!("v{}", config.current_version))
        .map_err(anyhow::Error::msg)?
        .0;
    if version <= &installed {
        return Ok(None);
    }
    let base = format!(
        "https://github.com/{}/releases/download/{tag}/{}",
        config.repository,
        actual.name()
    );
    let bytes = fetch(&format!("{base}.json"), 65536)?;
    let signature = String::from_utf8(fetch(&format!("{base}.json.sig"), 4096)?)?;
    let feed = verify_feed(
        &bytes,
        &signature,
        &config.public_key,
        &config.key_id,
        &config.repository,
        channel,
        &config.current_version,
        now,
    )
    .map_err(anyhow::Error::msg)?;
    if let Some(offer) = &feed
        && &offer.tag != tag
    {
        bail!("feed does not match discovered release");
    }
    Ok(feed)
}
