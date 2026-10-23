//! Private telemetry persistence, strict upload consent, and preview-only reports.
use crate::telemetry::*;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MAX_JSON: u64 = 256 * 1024;
const QUEUE_AGE_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_PENDING: usize = 256;

#[derive(Debug, Clone)]
pub struct TelemetryStore {
    root: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueuedEvent {
    queued_unix_seconds: u64,
    event: UploadEvent,
}

impl TelemetryStore {
    /// Does not create directories or contact a server.
    pub fn open(data_root: &Path) -> Result<Self> {
        ensure!(data_root.is_absolute(), "telemetry root must be absolute");
        crate::storage_retention::real_path(data_root)?;
        Ok(Self {
            root: data_root.to_owned(),
        })
    }
    #[must_use]
    pub fn sessions_path(&self) -> PathBuf {
        self.root.join("Sessions")
    }
    fn consent_path(&self) -> PathBuf {
        self.root.join("telemetry-consent.json")
    }
    fn queue_path(&self) -> PathBuf {
        self.root.join("TelemetryPending")
    }
    pub fn consent(&self) -> Result<ConsentRecord> {
        let path = self.consent_path();
        if !path.try_exists()? {
            return Ok(ConsentRecord::default());
        }
        let record: ConsentRecord = read_json(&path)?;
        ensure!(
            record.schema_version == SCHEMA_VERSION,
            "unsupported telemetry consent format"
        );
        // A changed disclosure requires another decision rather than silently
        // expanding an earlier permission.
        if record.privacy_version != PRIVACY_VERSION {
            return Ok(ConsentRecord::default());
        }
        Ok(record)
    }
    pub fn require_decision(&self) -> Result<ConsentRecord> {
        let record = self.consent()?;
        if record.choice == ConsentChoice::Undecided {
            return Err(ConsentRequired.into());
        }
        Ok(record)
    }
    /// The caller must obtain an explicit Yes or No from the player.
    /// Revocation deletes unsent automatic summaries; local session history
    /// is retained.
    pub fn set_consent(&self, choice: ConsentChoice, now: u64) -> Result<()> {
        ensure!(
            choice != ConsentChoice::Undecided,
            "consent needs an explicit choice"
        );
        private_dir(&self.root)?;
        atomic_json(
            &self.consent_path(),
            &ConsentRecord {
                schema_version: SCHEMA_VERSION,
                privacy_version: PRIVACY_VERSION,
                choice,
                decided_unix_seconds: now,
            },
        )?;
        if choice == ConsentChoice::Declined {
            self.clear_pending()?;
        }
        Ok(())
    }
    /// Persist a completed or hang-checkpointed record, and queue only a
    /// finalized known-title session collected after consent was granted.
    pub fn save_session(&self, record: &SessionRecord, final_record: bool, now: u64) -> Result<()> {
        ensure!(valid_id(&record.session_id), "invalid session identity");
        ensure!(
            record.schema_version == SCHEMA_VERSION,
            "unsupported session schema"
        );
        private_dir(&self.sessions_path())?;
        let mut saved_record = record.clone();
        saved_record.finalized = final_record;
        atomic_json_with_durability(
            &self
                .sessions_path()
                .join(format!("{}.json", record.session_id)),
            &saved_record,
            final_record,
        )?;
        let consent = self.consent()?;
        if final_record
            && consent.choice == ConsentChoice::Granted
            && record.started_unix_seconds >= consent.decided_unix_seconds
            && let Some(event) = record.upload_event()
        {
            private_dir(&self.queue_path())?;
            atomic_json(
                &self
                    .queue_path()
                    .join(format!("{}.json", record.session_id)),
                &QueuedEvent {
                    queued_unix_seconds: now,
                    event,
                },
            )?;
            self.prune_pending(now)?;
        }
        Ok(())
    }
    pub fn sessions(&self) -> Result<Vec<SessionRecord>> {
        let mut result = Vec::new();
        for path in json_files(&self.sessions_path())? {
            let record: SessionRecord = read_json(&path)?;
            ensure!(
                record.schema_version == SCHEMA_VERSION,
                "unsupported session record"
            );
            result.push(record);
        }
        result.sort_by_key(|record| std::cmp::Reverse(record.started_unix_seconds));
        Ok(result)
    }
    pub fn clear_pending(&self) -> Result<()> {
        for path in json_files(&self.queue_path())? {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    fn prune_pending(&self, now: u64) -> Result<()> {
        let mut retained = Vec::new();
        for path in json_files(&self.queue_path())? {
            let event: QueuedEvent = read_json(&path)?;
            if now.saturating_sub(event.queued_unix_seconds) > QUEUE_AGE_SECONDS
                || event.queued_unix_seconds > now.saturating_add(300)
            {
                fs::remove_file(path)?;
            } else {
                retained.push((event.queued_unix_seconds, path));
            }
        }
        retained.sort();
        let drop_count = retained.len().saturating_sub(MAX_PENDING);
        for (_, path) in retained.into_iter().take(drop_count) {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    /// Upload through the bounded system HTTPS transport. The native app calls
    /// this on its worker only after a deployment endpoint has been approved.
    pub fn upload_pending_https(&self, endpoint: &str, now: u64) -> Result<usize> {
        self.upload_pending(endpoint, &HttpsSummaryTransport, now)
    }

    /// Call from a background worker at session end or an explicit retry.
    /// Without current consent this returns before validating the endpoint or
    /// invoking the transport (including DNS). No historical backfill.
    pub fn upload_pending(
        &self,
        endpoint: &str,
        transport: &impl SummaryTransport,
        now: u64,
    ) -> Result<usize> {
        if self.consent()?.choice != ConsentChoice::Granted {
            return Ok(0);
        }
        validate_endpoint(endpoint)?;
        self.prune_pending(now)?;
        let mut sent = 0;
        let paths = json_files(&self.queue_path())?;
        for chunk in paths.chunks(32) {
            // Re-read permission before every batch, including retries.
            if self.consent()?.choice != ConsentChoice::Granted {
                break;
            }
            let events = chunk
                .iter()
                .map(|path| read_json::<QueuedEvent>(path).map(|q| q.event))
                .collect::<Result<Vec<_>>>()?;
            if events.is_empty() {
                continue;
            }
            let body = serde_json::to_vec(
                &serde_json::json!({"schema_version": SCHEMA_VERSION, "events": events}),
            )?;
            transport.post(endpoint, &body)?;
            for path in chunk {
                fs::remove_file(path)?;
                sent += 1;
            }
        }
        Ok(sent)
    }
}

/// The shipped default is no endpoint. HTTPS and an explicit consent check are
/// required by TelemetryStore before a transport sees any data.
pub trait SummaryTransport {
    fn post(&self, endpoint: &str, body: &[u8]) -> Result<()>;
}

/// macOS ships curl; keep its config, redirects, cookies and credentials out.
/// Call only on a worker thread. It makes at most one bounded attempt; queue
/// retention/retry is controlled above rather than by a hidden curl loop.
struct HttpsSummaryTransport;
impl SummaryTransport for HttpsSummaryTransport {
    fn post(&self, endpoint: &str, body: &[u8]) -> Result<()> {
        validate_endpoint(endpoint)?;
        ensure!(body.len() <= 1024 * 1024, "telemetry batch too large");
        let mut child = Command::new("/usr/bin/curl")
            .args([
                "--disable",
                "--silent",
                "--show-error",
                "--fail",
                "--proto",
                "=https",
                "--connect-timeout",
                "5",
                "--max-time",
                "15",
                "--max-redirs",
                "0",
                "--request",
                "POST",
                "--header",
                "Content-Type: application/json",
                "--data-binary",
                "@-",
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
                endpoint,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let result = child
            .stdin
            .take()
            .context("upload pipe missing")?
            .write_all(body);
        let output = child.wait_with_output()?;
        result?;
        let http_status = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| s.parse::<u16>().ok());
        ensure!(
            output.status.success()
                && http_status.is_some_and(|status| (200..300).contains(&status)),
            "telemetry upload failed; retained for a later retry"
        );
        Ok(())
    }
}

fn validate_endpoint(endpoint: &str) -> Result<()> {
    let Some(rest) = endpoint.strip_prefix("https://") else {
        bail!("telemetry endpoint must use HTTPS");
    };
    ensure!(
        !rest.is_empty()
            && rest.len() <= 512
            && !rest.contains(['@', '?', '#', '\\'])
            && !rest.chars().any(char::is_whitespace),
        "invalid telemetry endpoint"
    );
    let host = rest.split('/').next().unwrap_or_default();
    ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)),
        "invalid telemetry host"
    );
    Ok(())
}

pub(crate) fn valid_id(id: &str) -> bool {
    (32..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(crate) fn private_dir(path: &Path) -> Result<()> {
    crate::storage_retention::real_path(path)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "telemetry path is not a directory"
    );
    Ok(())
}
pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    atomic_json_with_durability(path, value, true)
}
fn atomic_json_with_durability(path: &Path, value: &impl Serialize, durable: bool) -> Result<()> {
    crate::storage_retention::real_path(path)?;
    let parent = path.parent().context("telemetry path has no parent")?;
    private_dir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    // Active five-second checkpoints may lose their last update on power loss.
    // Avoid forcing filesystem synchronization during gameplay; explicit consent,
    // completed records and upload queue changes remain durable.
    if durable {
        file.as_file().sync_data()?;
    }
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    crate::storage_retention::real_path(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_JSON,
        "invalid or oversized telemetry file"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn json_files(root: &Path) -> Result<Vec<PathBuf>> {
    crate::storage_retention::real_path(root)?;
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.path().extension().is_some_and(|v| v == "json")
            && entry
                .path()
                .file_stem()
                .and_then(|v| v.to_str())
                .is_some_and(valid_id)
        {
            result.push(entry.path());
        }
    }
    result.sort();
    Ok(result)
}

/// Immutable exact JSON preview. The caller displays contents(), then saves or
/// sends these exact bytes only after a separate user action. No send method.
pub struct ReportPreview {
    json: String,
}
impl ReportPreview {
    pub fn create(
        record: &SessionRecord,
        log_tails: &[(String, String)],
        description: &str,
        personal_values: &[String],
    ) -> Result<Self> {
        ensure!(log_tails.len() <= 8, "too many report log tails");
        let logs = log_tails
            .iter()
            .enumerate()
            .map(|(index, (_, text))| {
                // File paths/names are deliberately not copied into the report.
                (
                    format!("log-{}", index + 1),
                    scrub_text(&tail(text, 64 * 1024), personal_values),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let summary = serde_json::to_value(record)?;
        let mut value = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "summary": summary,
            "description": scrub_text(&description.chars().take(8192).collect::<String>(), personal_values),
            "logs": logs,
        });
        scrub_json(&mut value, personal_values);
        let json = serde_json::to_string_pretty(&value)?;
        Ok(Self { json })
    }
    #[must_use]
    pub fn contents(&self) -> &str {
        &self.json
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        crate::storage_retention::real_path(path)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(self.json.as_bytes())?;
        file.sync_data()?;
        Ok(())
    }
}

fn tail(text: &str, bytes: usize) -> String {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}
fn scrub_json(value: &mut serde_json::Value, personal_values: &[String]) {
    match value {
        serde_json::Value::String(s) => *s = scrub_text(s, personal_values),
        serde_json::Value::Array(values) => {
            for value in values {
                scrub_json(value, personal_values);
            }
        }
        serde_json::Value::Object(values) => {
            for value in values.values_mut() {
                scrub_json(value, personal_values);
            }
        }
        _ => {}
    }
}
#[must_use]
pub fn scrub_text(text: &str, personal_values: &[String]) -> String {
    let mut output = String::new();
    let mut private_block = false;
    for line in text.lines() {
        if !output.is_empty() {
            output.push('\n');
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") && lower.contains("private key-----") {
            private_block = true;
        }
        let in_private_block = private_block;
        if lower.contains("-----end ") && lower.contains("private key-----") {
            private_block = false;
        }
        if in_private_block
            || [
                "password",
                "passwd",
                "token",
                "secret",
                "authorization",
                "cookie",
                "steamid",
                "steam_id",
                "accountname",
                "account_name",
                "serialnumber",
                "serial_number",
                "private key",
                "username",
                "user_name",
                "loginusers",
                "ipaddress",
                "ip_address",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            output.push_str("[private diagnostic omitted]");
            continue;
        }
        let mut safe = line.to_owned();
        for value in personal_values.iter().filter(|v| !v.is_empty()) {
            let needle = value.to_ascii_lowercase();
            let mut position = 0;
            while let Some(found) = safe[position..].to_ascii_lowercase().find(&needle) {
                let start = position + found;
                safe.replace_range(start..start + value.len(), "[private]");
                position = start + "[private]".len();
            }
        }
        // Paths with spaces are redacted through end-of-line rather than
        // guessing where a user's home path stops.
        let folded = safe.to_ascii_lowercase();
        if let Some(at) = ["/users/", "/home/", "c:\\users\\", "z:\\home\\"]
            .iter()
            .filter_map(|needle| folded.find(needle))
            .min()
        {
            safe.truncate(at);
            safe.push_str("[home path omitted]");
        }
        let mut scrubbed = String::new();
        let mut candidate = String::new();
        let flush = |candidate: &mut String, output: &mut String| {
            let ip = candidate.parse::<std::net::IpAddr>().is_ok()
                || candidate.rsplit_once(':').is_some_and(|(host, port)| {
                    host.parse::<std::net::IpAddr>().is_ok() && port.parse::<u16>().is_ok()
                });
            let steam_id = candidate.len() == 17
                && candidate.starts_with("7656119")
                && candidate.bytes().all(|b| b.is_ascii_digit());
            output.push_str(if ip || steam_id {
                "[private]"
            } else {
                candidate
            });
            candidate.clear();
        };
        for ch in safe.chars() {
            if ch.is_ascii_hexdigit() || ch == '.' || ch == ':' {
                candidate.push(ch);
            } else {
                flush(&mut candidate, &mut scrubbed);
                scrubbed.push(ch);
            }
        }
        flush(&mut candidate, &mut scrubbed);
        output.push_str(&scrubbed);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    fn record() -> SessionRecord {
        SessionRecord {
            schema_version: 1,
            finalized: false,
            session_id: "0123456789abcdef0123456789abcdef".into(),
            started_unix_seconds: 100,
            duration_ms: 9000,
            identity: SessionIdentity {
                steam_app_id: Some(230410),
                executable_name: Some("/home/limen/alice/Warframe.exe".into()),
                executable_sha256: None,
                process_role: "game".into(),
            },
            route: RouteSummary::default(),
            versions: Default::default(),
            outcomes: vec![OutcomeEvent {
                class: Outcome::CleanExit,
                elapsed_ms: 9000,
                evidence: "exit=0".into(),
            }],
            windows_exception: None,
            performance: Performance::default(),
            wsi: None,
            unavailable: vec!["frame timestamps".into()],
        }
    }
    struct Fake {
        calls: Cell<usize>,
        fail: bool,
    }
    impl SummaryTransport for Fake {
        fn post(&self, _endpoint: &str, body: &[u8]) -> Result<()> {
            self.calls.set(self.calls.get() + 1);
            let text = String::from_utf8_lossy(body);
            assert!(
                !text.contains("alice")
                    && !text.contains("Warframe.exe")
                    && !text.contains("started_unix")
            );
            if self.fail {
                bail!("offline");
            }
            Ok(())
        }
    }
    #[test]
    fn undecided_and_declined_never_invoke_transport_or_retroactively_upload() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        assert!(
            store
                .require_decision()
                .unwrap_err()
                .is::<ConsentRequired>()
        );
        let transport = Fake {
            calls: Cell::new(0),
            fail: false,
        };
        assert_eq!(store.upload_pending("invalid", &transport, 100).unwrap(), 0);
        store.save_session(&record(), true, 101).unwrap();
        store.set_consent(ConsentChoice::Declined, 102).unwrap();
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 102)
                .unwrap(),
            0
        );
        store.set_consent(ConsentChoice::Granted, 103).unwrap();
        store.save_session(&record(), true, 104).unwrap();
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 104)
                .unwrap(),
            0
        );
        assert_eq!(transport.calls.get(), 0);
    }
    #[test]
    fn retry_expiry_revocation_and_anonymous_allowlist() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 99).unwrap();
        store.save_session(&record(), true, 101).unwrap();
        let failing = Fake {
            calls: Cell::new(0),
            fail: true,
        };
        assert!(
            store
                .upload_pending("https://example.invalid/events", &failing, 102)
                .is_err()
        );
        let success = Fake {
            calls: Cell::new(0),
            fail: false,
        };
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &success, 103)
                .unwrap(),
            1
        );
        store.save_session(&record(), true, 104).unwrap();
        assert_eq!(
            store
                .upload_pending(
                    "https://example.invalid/events",
                    &success,
                    105 + QUEUE_AGE_SECONDS
                )
                .unwrap(),
            0
        );
        store.save_session(&record(), true, 106).unwrap();
        store.set_consent(ConsentChoice::Declined, 107).unwrap();
        assert!(json_files(&store.queue_path()).unwrap().is_empty());
        assert_eq!(store.sessions().unwrap().len(), 1);
    }
    #[test]
    fn report_preview_scrubs_paths_names_accounts_addresses_and_credentials() {
        let preview = ReportPreview::create(&record(), &[("secret/path.log".into(),
            concat!("name ALICE\nSteamID=76561198012345678\nremote=192.168.1.4:80\nremote=[::1]\nserial_number=xyz\npassword=hunter2\nfile /Users/limen/My Games/test\n-----BEGIN ", "RSA PRIVATE KEY-----\nabcSECRETxyz\n-----END RSA PRIVATE KEY-----\n").into())],
            "My account Alice", &["Alice".into(), "alice".into()]).unwrap();
        for secret in [
            "Alice",
            "alice",
            "ALICE",
            "76561198012345678",
            "192.168.1.4",
            "::1",
            "xyz",
            "hunter2",
            "/Users/",
            "/home/",
            "secret/path",
            "abcSECRET",
        ] {
            assert!(!preview.contents().contains(secret), "{secret}");
        }
    }
    #[test]
    fn endpoint_and_symlink_refusals_are_non_destructive() {
        for bad in [
            "http://host/",
            "https://user@host/",
            "https://host/?token=x",
            "https://host/\n",
        ] {
            assert!(validate_endpoint(bad).is_err());
        }
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("alias");
        std::os::unix::fs::symlink(directory.path(), &link).unwrap();
        assert!(TelemetryStore::open(&link).is_err());
    }
}
