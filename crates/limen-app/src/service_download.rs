//! Bounded service reads through the same hardened, cancellable curl runner.
use anyhow::{Result, ensure};
use std::{path::Path, time::Duration};
pub(crate) fn base() -> Option<&'static str> {
    crate::telemetry_upload::summary_endpoint().and_then(|s| s.strip_suffix("/v1/events"))
}
pub(crate) fn fetch(
    directory: &Path,
    path: &str,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<tempfile::NamedTempFile> {
    fetch_from(directory, path, None, max, allowed)
}
/// Bytes from `from` to the end of a service object (an appended tail).
pub(crate) fn fetch_tail(
    directory: &Path,
    path: &str,
    from: u64,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<tempfile::NamedTempFile> {
    fetch_from(directory, path, Some(from), max, allowed)
}
fn fetch_from(
    directory: &Path,
    path: &str,
    from: Option<u64>,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<tempfile::NamedTempFile> {
    // The rate limit keeps games responsive; large pieces get matching time.
    let seconds = (max / (2 * 1024 * 1024)).max(180);
    let base = base().ok_or_else(|| anyhow::anyhow!("service unavailable"))?;
    let endpoint = format!("{base}{path}");
    crate::telemetry_store::validate_endpoint(&endpoint)?;
    crate::private_storage::private_dir(directory)?;
    let file = tempfile::NamedTempFile::new_in(directory)?;
    let mut command = limen_host_tools::env::command("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--proto",
            crate::telemetry_upload::curl_protocol(&endpoint),
            "--connect-timeout",
            "5",
            "--max-time",
            &seconds.to_string(),
            "--max-redirs",
            "0",
            "--limit-rate",
            "4m",
            "--max-filesize",
            &max.to_string(),
            "--output",
        ])
        .arg(file.path())
        .args(["--write-out", "%{http_code}"]);
    if let Some(from) = from {
        command.args(["--range", &format!("{from}-")]);
    }
    command.arg(endpoint);
    let status = crate::telemetry_store::run_curl(
        &mut command,
        &[],
        allowed,
        Duration::from_secs(seconds + 1),
    )?;
    ensure!(
        status == if from.is_some() { 206 } else { 200 } && file.as_file().metadata()?.len() <= max,
        "service download rejected"
    );
    Ok(file)
}
