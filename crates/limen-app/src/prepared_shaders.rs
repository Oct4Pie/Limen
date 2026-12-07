//! Signed prepared shaders. The UI and Play never wait on this worker.
use anyhow::{Context, Result, ensure};
use limen_core::shader_package::{self, IndexEntry, PackageKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub privacy_version: u32,
    pub download: bool,
    /// Limen Settings choice for games without their own Library choice.
    #[serde(default = "share_by_default")]
    pub share_default: bool,
    /// Per-game Library choices; a game absent here uses `share_default`.
    pub sharing: BTreeMap<u32, bool>,
    /// The player answered the first-start sharing question or chose in
    /// Settings. Nothing is uploaded before that.
    #[serde(default)]
    pub share_decided: bool,
}
const fn share_by_default() -> bool {
    true
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            privacy_version: crate::telemetry::PRIVACY_VERSION,
            download: true,
            share_default: share_by_default(),
            sharing: BTreeMap::new(),
            share_decided: false,
        }
    }
}
impl Preferences {
    /// Whether this game's prepared shaders may be uploaded.
    #[must_use]
    pub fn shares(&self, app: u32) -> bool {
        self.share_decided
            && self
                .sharing
                .get(&app)
                .copied()
                .unwrap_or(self.share_default)
    }
    /// Records the player's answer for every game without its own choice.
    pub fn decide(&mut self, share: bool) {
        self.share_default = share;
        self.share_decided = true;
    }
}
/// # Errors
/// Refuses unreadable or ambiguous local preferences rather than enabling shares.
pub fn preferences(root: &Path) -> Result<Preferences> {
    let path = root.join("shader-preferences.json");
    if !path.try_exists()? {
        return Ok(Preferences::default());
    }
    crate::storage_retention::real_path(&path)?;
    ensure!(
        fs::symlink_metadata(&path)?.is_file() && fs::metadata(&path)?.len() <= 64 * 1024,
        "invalid shader preferences"
    );
    let mut p: Preferences = serde_json::from_slice(&fs::read(path)?)?;
    // Choices are kept across notice versions: an explicit Off must never
    // turn back on because the notice changed.
    p.privacy_version = crate::telemetry::PRIVACY_VERSION;
    // A saved Off predates the first-start question and was a choice.
    p.share_decided |= !p.share_default;
    Ok(p)
}
/// # Errors
/// Returns an error if preferences or their guest handoff cannot be saved.
pub fn save(root: &Path, p: &Preferences) -> Result<()> {
    crate::telemetry_store::atomic_json(&root.join("shader-preferences.json"), p)?;
    crate::telemetry_store::atomic_json(&input(root).join("preferences.json"), p)
}
pub(crate) fn input(root: &Path) -> PathBuf {
    root.join("machines/default/prepared-shaders")
}
fn read_handoff(root: &Path, relative: &Path, limit: u64) -> Result<Vec<u8>> {
    let parent = root.parent().context("missing handoff root")?;
    let trusted = limen_core::beneath::open_root(parent)?;
    let relative = Path::new(root.file_name().context("invalid handoff root")?).join(relative);
    let directory = limen_core::beneath::open_dirs(
        &trusted,
        relative.parent().context("invalid handoff name")?,
    )?;
    Ok(limen_core::beneath::read_file(
        &directory,
        relative.file_name().context("invalid handoff name")?,
        limit,
    )?)
}
fn shared(root: &Path) -> PathBuf {
    root.join("machines/default/dependency-downloads/prepared-shaders")
}
fn unlink_share(root: &Path, name: &std::ffi::OsStr) -> Result<()> {
    let parent = shared(root);
    let trusted = limen_core::beneath::open_root(parent.parent().context("missing share root")?)?;
    let directory =
        limen_core::beneath::open_dirs(&trusted, Path::new("prepared-shaders/uploads"))?;
    ensure!(
        limen_core::beneath::is_component(name),
        "invalid share name"
    );
    rustix::fs::unlinkat(&directory, name, rustix::fs::AtFlags::empty())?;
    Ok(())
}
static CHANGED: AtomicBool = AtomicBool::new(false);
#[must_use]
pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}
pub(crate) fn cache(root: &Path) -> PathBuf {
    root.join("cache").join("prepared-shaders")
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Builds {
    schema_version: u32,
    games: BTreeMap<u32, String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    pub(crate) package: String,
    pub(crate) key: PackageKey,
    pub(crate) progress: u8,
    pub(crate) ready: bool,
}
/// One package per game and route: a game may run on two routes (DX11 and
/// DX12), and each needs its own package.
pub(crate) fn state_path(root: &Path, game: u32, route: &str) -> PathBuf {
    cache(root).join(format!("{game}-{route}.json"))
}
pub(crate) fn state(root: &Path, game: u32, route: &str) -> Option<State> {
    let read = |path: PathBuf| -> Option<State> {
        let bytes = fs::read(path).ok().filter(|b| b.len() <= 8192)?;
        serde_json::from_slice::<State>(&bytes)
            .ok()
            .filter(|s| s.key.route == route)
    };
    // Older apps kept one state per game.
    read(state_path(root, game, route)).or_else(|| read(cache(root).join(format!("{game}.json"))))
}
/// Library status for a title: preparing while any route's package is,
/// then partly ready if any replay failed.
#[must_use]
pub fn status(root: &Path, title: &str) -> Option<String> {
    let id = title.strip_prefix("steam-")?.parse::<u32>().ok()?;
    let states: Vec<State> = ROUTES.iter().filter_map(|r| state(root, id, r)).collect();
    if states.is_empty() || !preferences(root).ok()?.download {
        return None;
    }
    let identity = codegen()?;
    let runtime = RuntimeIdentity::read(&cache(root).join("runtime.json"))?;
    let builds: Builds = serde_json::from_slice(
        &read_handoff(&shared(root), Path::new("builds.json"), 256 * 1024).ok()?,
    )
    .ok()?;
    states
        .iter()
        .filter(|s| matches(root, &s.key, &builds, &runtime, &identity))
        .map(|s| route_status(root, s))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, text)| text)
}
fn route_status(root: &Path, s: &State) -> (u8, String) {
    let name = PathBuf::from("results").join(format!("{}.json", s.package));
    let outcome = read_handoff(&shared(root), &name, 4096)
        .ok()
        .filter(|b| b.len() <= 4096)
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    match outcome
        .as_ref()
        .and_then(|v| v.get("status"))
        .and_then(serde_json::Value::as_str)
    {
        Some("ready") => (2, "Shaders ready".into()),
        Some("failed") => (1, "Shaders partly ready".into()),
        _ if s.ready => (0, "Preparing shaders… 90%".into()),
        _ => (0, format!("Preparing shaders… {}%", s.progress)),
    }
}
/// What a package's `runtime_sha256` may name. Older keys name the whole
/// runtime package; current keys name the route's shader runtime identity,
/// which only the graphics components that shape shaders change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeIdentity {
    pub package_sha256: String,
    /// Route → identity, from `guest-graphics-provenance.json`.
    #[serde(default)]
    pub shader: BTreeMap<String, String>,
}
impl RuntimeIdentity {
    /// The bundle's identity. A bundle without a valid shader runtime record
    /// matches only packages keyed on its exact runtime package.
    #[must_use]
    pub fn new(package_sha256: String, provenance: &Path) -> Self {
        let shader = fs::read(provenance)
            .ok()
            .filter(|b| b.len() <= 4 * 1024 * 1024)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| Self::shader_routes(v.get("shader_runtime")?))
            .unwrap_or_default();
        Self {
            package_sha256,
            shader,
        }
    }
    fn shader_routes(value: &serde_json::Value) -> Option<BTreeMap<String, String>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record {
            schema_version: u32,
            routes: BTreeMap<String, String>,
        }
        let record: Record = serde_json::from_value(value.clone()).ok()?;
        (record.schema_version == 1
            && record.routes.len() == ROUTES.len()
            && record.routes.iter().all(|(route, id)| {
                ROUTES.contains(&route.as_str())
                    && id.len() == 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }))
        .then_some(record.routes)
    }
    /// Reads the worker's record; a bare string is the older package-only form.
    fn read(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok().filter(|b| b.len() <= 64 * 1024)?;
        serde_json::from_slice(&bytes).ok().or_else(|| {
            Some(Self {
                package_sha256: serde_json::from_slice(&bytes).ok()?,
                shader: BTreeMap::new(),
            })
        })
    }
    /// The route's shader identity, for tagging shared recordings.
    #[must_use]
    pub fn shader_for(&self, route: &str) -> Option<&str> {
        self.shader.get(route).map(String::as_str)
    }
    fn accepts(&self, key: &PackageKey) -> bool {
        key.runtime_sha256 == self.package_sha256
            || self.shader_for(&key.route) == Some(key.runtime_sha256.as_str())
    }
}
const ROUTES: [&str; 3] = [
    "dxvk-kosmickrisp",
    "vkd3d-proton-kosmickrisp",
    "venus-kosmickrisp",
];
#[derive(Deserialize)]
pub(crate) struct Codegen {
    codegen_identity: String,
    converter_sha256: String,
}
fn codegen() -> Option<Codegen> {
    serde_json::from_slice(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/shader-codegen.json"
    )))
    .ok()
}
fn route_matches(root: &Path, key: &PackageKey) -> bool {
    let file = root.join("machines/default/guest-settings/graphics-title-routes.json");
    let Some(bytes) = fs::read(file).ok().filter(|b| b.len() <= 4 * 1024 * 1024) else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let title = doc.get("titles").and_then(|v| {
        v.get(key.steam_app_id.to_string())
            .or_else(|| v.get(format!("steam-{}", key.steam_app_id)))
    });
    let Some(profiles) = (if let Some(title) = title {
        title.get("profiles")
    } else {
        doc.get("profiles")
    }) else {
        return false;
    };
    let apis: &[&str] = match key.route.as_str() {
        "dxvk-kosmickrisp" => &["D3D8", "D3D9", "D3D10", "D3D11"],
        "vkd3d-proton-kosmickrisp" => &["D3D12"],
        "venus-kosmickrisp" => &["VULKAN"],
        _ => return false,
    };
    apis.iter().all(|api| {
        profiles
            .get(format!("LIMEN_API_{api}_PROFILE"))
            .and_then(serde_json::Value::as_str)
            == Some(&key.route)
    })
}
pub(crate) fn matches(
    root: &Path,
    key: &PackageKey,
    builds: &Builds,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
) -> bool {
    runtime.accepts(key)
        && key.codegen_identity == identity.codegen_identity
        && key.converter_sha256 == identity.converter_sha256
        && builds.games.get(&key.steam_app_id) == Some(&key.build_id)
        && route_matches(root, key)
}
fn name_key(name: &str) -> String {
    let hash = name.bytes().fold(14_695_981_039_346_656_037u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211)
    });
    format!("app-{hash:016x}")
}
/// The captured program's name selects the AIR cache directory.
pub(crate) fn application_name(profile: &[u8]) -> Result<String> {
    let profile: serde_json::Value = serde_json::from_slice(profile)?;
    let name = profile
        .get("application")
        .and_then(|v| v.get("name"))
        .and_then(serde_json::Value::as_str)
        .context("missing shader application")?;
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && name.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
        "invalid shader application"
    );
    Ok(name.to_owned())
}
pub(crate) fn air_root(root: &Path, name: &str) -> Result<PathBuf> {
    let parent = root.join("machines/default/shader-caches/mesa");
    let stem = name_key(name);
    crate::private_storage::private_dir(&parent)?;
    let size = |path: &Path| -> u64 {
        fs::read_dir(path.join("mesa_shader_cache"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| fs::read_dir(d.path()).ok())
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|m| m.len())
            .sum()
    };
    let mut chosen = parent.join(&stem);
    let mut bytes = size(&chosen);
    for entry in fs::read_dir(&parent)?.take(1024) {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&(stem.clone() + "-fast-")) && entry.file_type()?.is_dir() {
            let n = size(&entry.path());
            if n > bytes {
                chosen = entry.path();
                bytes = n;
            }
        }
    }
    Ok(chosen)
}
fn install(
    root: &Path,
    path: &Path,
    entry: &IndexEntry,
    public_key: &str,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    let mut file = fs::File::open(path)?;
    let (manifest, offsets) = shader_package::verify_package(&mut file, &entry.key, public_key)?;
    ensure!(
        manifest.pipeline_count > 0 && manifest.pipeline_count == entry.pipeline_count,
        "prepared shader pipeline count mismatch"
    );
    let profile_name = format!(
        "recordings/{}/profile.json",
        entry.key.device_profile_sha256
    );
    let index = manifest
        .files
        .iter()
        .position(|f| f.path == profile_name)
        .context("missing device profile")?;
    file.seek(SeekFrom::Start(offsets[index]))?;
    let mut profile = Vec::new();
    file.by_ref()
        .take(manifest.files[index].size.min(1024 * 1024 + 1))
        .read_to_end(&mut profile)?;
    ensure!(
        profile.len() <= 1024 * 1024
            && format!("{:x}", Sha256::digest(&profile)) == entry.key.device_profile_sha256,
        "device profile mismatch"
    );
    let air = air_root(root, &application_name(&profile)?)?;
    let package = input(root).join("packages").join(&entry.sha256);
    for (member, offset) in manifest.files.iter().zip(offsets) {
        ensure!(allowed(), "prepared shader operation cancelled");
        let target = if let Some(relative) = member.path.strip_prefix("air/") {
            air.join(relative)
        } else {
            package.join(&member.path)
        };
        let parent = target.parent().context("invalid shader member")?;
        crate::private_storage::private_dir(parent)?;
        crate::storage_retention::real_path(&target)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut out = tempfile::NamedTempFile::new_in(parent)?;
        ensure!(
            std::io::copy(&mut file.by_ref().take(member.size), out.as_file_mut())? == member.size,
            "shader member truncated"
        );
        if let Err(error) = out.persist_noclobber(&target) {
            ensure!(
                error.error.kind() == std::io::ErrorKind::AlreadyExists,
                "shader installation failed"
            );
        }
    }
    // Recordings stay in this private job queue, never in the launch-barrier
    // recording directory. Only the native guest replayer consumes them.
    crate::telemetry_store::atomic_json(
        &input(root)
            .join("jobs")
            .join(format!("{}.json", entry.sha256)),
        &serde_json::json!({"schema_version":1,"package":entry.sha256,"steam_app_id":entry.key.steam_app_id,"build_id":entry.key.build_id,"route":entry.key.route,"profile":entry.key.device_profile_sha256}),
    )?;
    Ok(())
}
#[allow(clippy::too_many_lines)] // Authenticate index, select, stream, authenticate, then install.
fn cycle(
    root: &Path,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
    stopped: &AtomicBool,
) -> Result<()> {
    let pref = preferences(root)?;
    save(root, &pref)?;
    if let Err(error) = upload_shares(root, stopped, Some(runtime)) {
        eprintln!("Shader sharing: {error:#}");
    }
    if !pref.download {
        return Ok(());
    }
    let allowed =
        || !stopped.load(Ordering::Acquire) && preferences(root).is_ok_and(|p| p.download);
    let builds: Builds = serde_json::from_slice(&read_handoff(
        &shared(root),
        Path::new("builds.json"),
        256 * 1024,
    )?)?;
    ensure!(
        builds.schema_version == 1 && builds.games.len() <= 2000,
        "invalid installed game builds"
    );
    let directory = cache(root);
    crate::private_storage::private_dir(&directory)?;
    let index_path = directory.join("index.json");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let attempt = directory.join("attempt.json");
    let last = fs::read(&attempt)
        .ok()
        .and_then(|b| serde_json::from_slice::<u64>(&b).ok())
        .unwrap_or(0);
    let pieced_path = directory.join("index2.json");
    if now.saturating_sub(last) >= 3600 {
        crate::telemetry_store::atomic_json(&attempt, &now)?;
        // The piece index lets updates fetch only what is new; a service
        // without it keeps serving whole packages.
        if let Ok(file) = crate::service_download::fetch(
            &directory,
            "/v1/shaders/index2",
            2 * 1024 * 1024,
            &allowed,
        ) && shader_package::verify_pieced_index(
            &fs::read(file.path())?,
            shader_package::PUBLIC_KEY,
        )
        .is_ok()
        {
            file.persist(&pieced_path)?;
        } else {
            let file = crate::service_download::fetch(
                &directory,
                "/v1/shaders/index",
                2 * 1024 * 1024,
                &allowed,
            )?;
            shader_package::verify_index(&fs::read(file.path())?, shader_package::PUBLIC_KEY)?;
            file.persist(&index_path)?;
        }
    }
    if let Ok(pieced) = fs::read(&pieced_path)
        .map_err(anyhow::Error::from)
        .and_then(|b| shader_package::verify_pieced_index(&b, shader_package::PUBLIC_KEY))
    {
        return crate::prepared_pieces::run(
            root, &directory, &pieced, &builds, runtime, identity, &allowed,
        );
    }
    let index = shader_package::verify_index(&fs::read(index_path)?, shader_package::PUBLIC_KEY)?;
    // One best package per game and route. Do not alternate forever between
    // two curator captures with distinct device profiles for the same title.
    let mut selected: BTreeMap<(u32, &str), &IndexEntry> = BTreeMap::new();
    for entry in index
        .packages
        .iter()
        .filter(|e| matches(root, &e.key, &builds, runtime, identity))
    {
        let slot = (entry.key.steam_app_id, entry.key.route.as_str());
        if selected.get(&slot).is_none_or(|old| {
            (entry.pipeline_count, &entry.sha256) > (old.pipeline_count, &old.sha256)
        }) {
            selected.insert(slot, entry);
        }
    }
    for entry in selected.values() {
        if state(root, entry.key.steam_app_id, &entry.key.route)
            .is_some_and(|s| s.package == entry.sha256 && s.ready)
        {
            continue;
        }
        crate::storage_capacity::require_available_bytes(
            root,
            entry
                .size
                .saturating_mul(3)
                .saturating_add(512 * 1024 * 1024),
            "prepare shaders",
        )?;
        let mut state = State {
            package: entry.sha256.clone(),
            key: entry.key.clone(),
            progress: 0,
            ready: false,
        };
        crate::telemetry_store::atomic_json(
            &state_path(root, entry.key.steam_app_id, &entry.key.route),
            &state,
        )?;
        let file = crate::service_download::fetch(
            &directory,
            &format!("/v1/shaders/packages/{}", entry.sha256),
            entry.size,
            &allowed,
        )?;
        ensure!(
            file.as_file().metadata()?.len() == entry.size,
            "shader package size mismatch"
        );
        let mut hash = Sha256::new();
        std::io::copy(&mut file.reopen()?, &mut hash)?;
        ensure!(
            format!("{:x}", hash.finalize()) == entry.sha256,
            "shader package hash mismatch"
        );
        state.progress = 60;
        crate::telemetry_store::atomic_json(
            &state_path(root, entry.key.steam_app_id, &entry.key.route),
            &state,
        )?;
        install(
            root,
            file.path(),
            entry,
            shader_package::PUBLIC_KEY,
            &allowed,
        )?;
        state.progress = 90;
        state.ready = true;
        crate::telemetry_store::atomic_json(
            &state_path(root, entry.key.steam_app_id, &entry.key.route),
            &state,
        )?;
    }
    Ok(())
}

/// Explicit curator installation into a separately named test root. Production
/// downloads use the same verifier and installer, with the signed index key.
/// # Errors
/// Refuses personal roots, mismatched builds/routes/components or bad packages.
pub fn install_package(root: &Path, path: &Path, runtime: &RuntimeIdentity) -> Result<()> {
    ensure!(
        root.is_absolute() && root.is_dir() && !root.join(".limen-personal-state").exists(),
        "curator installation requires a disposable application-support root"
    );
    let identity = codegen().context("this app has no prepared shader identity")?;
    let mut source = fs::File::open(path)?;
    let size = source.metadata()?.len();
    ensure!(
        size <= shader_package::MAX_PACKAGE,
        "shader package too large"
    );
    let mut header = [0u8; 12];
    source.read_exact(&mut header)?;
    ensure!(
        &header[..8] == shader_package::MAGIC,
        "invalid shader package"
    );
    let length = usize::try_from(u32::from_le_bytes(header[8..].try_into()?))?;
    ensure!(
        length <= shader_package::MAX_MANIFEST * 2,
        "shader package manifest too large"
    );
    let mut bytes = vec![0u8; length];
    source.read_exact(&mut bytes)?;
    let manifest: shader_package::PackageManifest = serde_json::from_slice(
        &shader_package::verify_document(&bytes, shader_package::PUBLIC_KEY)?,
    )?;
    source.rewind()?;
    let mut hash = Sha256::new();
    std::io::copy(&mut source, &mut hash)?;
    let entry = IndexEntry {
        key: manifest.key,
        size,
        sha256: format!("{:x}", hash.finalize()),
        pipeline_count: manifest.pipeline_count,
    };
    let builds: Builds = serde_json::from_slice(&read_handoff(
        &shared(root),
        Path::new("builds.json"),
        256 * 1024,
    )?)?;
    ensure!(
        matches(root, &entry.key, &builds, runtime, &identity),
        "shader package doesn't match this game build, route or runtime"
    );
    install(root, path, &entry, shader_package::PUBLIC_KEY, &|| true)?;
    crate::telemetry_store::atomic_json(
        &state_path(root, entry.key.steam_app_id, &entry.key.route),
        &State {
            package: entry.sha256,
            key: entry.key,
            progress: 90,
            ready: true,
        },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Share {
    schema_version: u32,
    steam_app_id: u32,
    build_id: String,
    route: String,
    profile_sha256: String,
    files: Vec<shader_package::PackageFile>,
}
fn uncompressed_recording(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.starts_with(b"\x81FOSSILIZEDB\0\0\0\x06"),
        "invalid shared recording"
    );
    let mut at = 16usize;
    let mut keys = std::collections::BTreeSet::new();
    let mut applications = 0;
    while at < bytes.len() {
        let header = bytes
            .get(at..at + 56)
            .context("truncated shared recording")?;
        ensure!(
            header[..40].iter().all(u8::is_ascii_hexdigit),
            "invalid recording entry"
        );
        let tag = u128::from_str_radix(std::str::from_utf8(&header[..24])?, 16)?;
        let word = |offset| {
            u32::from_le_bytes(header[offset..offset + 4].try_into().expect("fixed header"))
        };
        ensure!(
            tag < 11
                && word(44) == 1
                && word(48) == 0
                && word(40) == word(52)
                && keys.len() < 250_000
                && keys.insert(header[..40].to_vec()),
            "shared recording must be uncompressed, bounded and unique"
        );
        applications += usize::from(tag == 0);
        at = at
            .checked_add(56)
            .and_then(|n| n.checked_add(word(40) as usize))
            .context("recording overflow")?;
        ensure!(at <= bytes.len(), "truncated shared recording payload");
    }
    ensure!(
        applications == 1,
        "shared recording must have one captured device"
    );
    Ok(())
}
fn share_metadata(bytes: &[u8]) -> Result<Share> {
    ensure!(
        bytes.len() >= 12 && bytes.len() <= 64 * 1024 * 1024 && &bytes[..8] == b"LMNSUPL1",
        "invalid shader share"
    );
    let length = usize::try_from(u32::from_le_bytes(bytes[8..12].try_into()?))?;
    ensure!(
        length <= 16384 && 12 + length <= bytes.len(),
        "invalid shader share metadata"
    );
    let metadata: Share = serde_json::from_slice(&bytes[12..12 + length])?;
    ensure!(
        metadata.schema_version == 1
            && metadata.steam_app_id > 0
            && metadata.steam_app_id != 480
            && metadata.files.len() == 3,
        "invalid shader share identity"
    );
    ensure!(
        !metadata.build_id.is_empty()
            && metadata.build_id.len() <= 24
            && metadata.build_id.bytes().all(|c| c.is_ascii_digit())
            && matches!(
                metadata.route.as_str(),
                "dxvk-kosmickrisp" | "vkd3d-proton-kosmickrisp" | "venus-kosmickrisp"
            ),
        "invalid shader share build/route"
    );
    let mut offset = 12 + length;
    for (member, name) in
        metadata
            .files
            .iter()
            .zip(["profile.json", "complete.json", "recording.foz"])
    {
        ensure!(
            member.path == name && member.size > 0 && member.size <= 64 * 1024 * 1024,
            "invalid shader share member"
        );
        let end = offset
            .checked_add(usize::try_from(member.size)?)
            .context("shader share overflow")?;
        ensure!(
            end <= bytes.len()
                && format!("{:x}", Sha256::digest(&bytes[offset..end])) == member.sha256,
            "shader share hash mismatch"
        );
        if name == "profile.json" {
            ensure!(
                member.sha256 == metadata.profile_sha256,
                "shader share profile mismatch"
            );
        }
        if name == "recording.foz" {
            uncompressed_recording(&bytes[offset..end])?;
        }
        offset = end;
    }
    ensure!(offset == bytes.len(), "shader share trailing bytes");
    Ok(metadata)
}
/// One bounded upload of a shared recording, tagged with the sender's shader
/// runtime identity for its route when known.
fn share_command(endpoint: &str, tag: Option<&str>) -> std::process::Command {
    let mut command = limen_host_tools::env::command("/usr/bin/curl");
    command.args([
        "--disable",
        "--silent",
        "--fail",
        "--proto",
        crate::telemetry_upload::curl_protocol(endpoint),
        "--connect-timeout",
        "5",
        "--max-time",
        "120",
        "--max-redirs",
        "0",
        "--request",
        "POST",
        "--header",
        "Content-Type: application/octet-stream",
        "--data-binary",
        "@-",
        "--write-out",
        "%{http_code}",
        "--output",
        "/dev/null",
    ]);
    // The curator keeps recordings whose translator matches the runtime
    // it prepares for; untagged ones are left out by default.
    if let Some(id) = tag {
        command
            .arg("--header")
            .arg(format!("X-Limen-Shader-Runtime: {id}"));
    }
    command.arg(endpoint);
    command
}
fn upload_shares(
    root: &Path,
    stopped: &AtomicBool,
    runtime: Option<&RuntimeIdentity>,
) -> Result<()> {
    let directory = shared(root).join("uploads");
    if crate::telemetry_store::uploads_disabled(root) || !directory.try_exists()? {
        return Ok(());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let attempt = cache(root).join("share-attempt.json");
    let last = fs::read(&attempt)
        .ok()
        .and_then(|b| serde_json::from_slice::<u64>(&b).ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < 60 {
        return Ok(());
    }
    for item in fs::read_dir(directory)?.take(32) {
        let item = item?;
        let path = item.path();
        if !item.file_type()?.is_file() || path.extension().is_none_or(|s| s != "upload") {
            continue;
        }
        crate::storage_retention::real_path(&path)?;
        ensure!(
            item.metadata()?.len() <= 64 * 1024 * 1024,
            "shader share too large"
        );
        let bytes = read_handoff(
            &shared(root),
            &PathBuf::from("uploads").join(item.file_name()),
            64 * 1024 * 1024,
        )?;
        let metadata = share_metadata(&bytes)?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        ensure!(
            path.file_stem().is_some_and(|s| s == hash.as_str()),
            "shader share filename mismatch"
        );
        let allowed = || {
            !stopped.load(Ordering::Acquire)
                && preferences(root).is_ok_and(|p| p.shares(metadata.steam_app_id))
        };
        if stopped.load(Ordering::Acquire) {
            break;
        }
        let pref = preferences(root)?;
        if !pref.shares(metadata.steam_app_id) {
            // A "no" discards what was waiting; before any answer it waits.
            if pref.share_decided {
                unlink_share(root, &item.file_name())?;
            }
            continue;
        }
        let receipt = cache(root).join("shared").join(format!("{hash}.json"));
        if receipt.try_exists()? {
            unlink_share(root, &item.file_name())?;
            continue;
        }
        crate::shader_hygiene::scan(bytes.as_slice())?;
        crate::telemetry_store::atomic_json(&attempt, &now)?;
        let endpoint = format!(
            "{}/v1/shaders/uploads",
            crate::service_download::base().context("service unavailable")?
        );
        let mut command = share_command(
            &endpoint,
            runtime.and_then(|r| r.shader_for(&metadata.route)),
        );
        ensure!(
            crate::telemetry_store::run_curl(
                &mut command,
                &bytes,
                &allowed,
                Duration::from_secs(121)
            )? == 201,
            "shader share retained for retry"
        );
        crate::telemetry_store::atomic_json(&receipt, &now)?;
        unlink_share(root, &item.file_name())?;
        break;
    }
    Ok(())
}
#[derive(Default)]
struct Control {
    stop: AtomicBool,
    finished: AtomicBool,
}
static WORKERS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Control>>>> = OnceLock::new();
pub fn start(root: PathBuf, runtime: RuntimeIdentity) {
    let Some(identity) = codegen() else { return };
    if crate::service_download::base().is_none() {
        return;
    }
    let control = Arc::new(Control::default());
    let Ok(mut workers) = WORKERS.get_or_init(Mutex::default).lock() else {
        return;
    };
    if workers.contains_key(&root) {
        return;
    }
    workers.insert(root.clone(), control.clone());
    drop(workers);
    let failed_control = control.clone();
    let spawned = std::thread::Builder::new()
        .name("limen-prepared-shaders".into())
        .spawn(move || {
            let _ =
                crate::telemetry_store::atomic_json(&cache(&root).join("runtime.json"), &runtime);
            let mut previous = Vec::new();
            let mut last_error = String::new();
            while !control.stop.load(Ordering::Acquire) {
                // Report each new failure once; offline retries stay quiet.
                match cycle(&root, &runtime, &identity, &control.stop) {
                    Ok(()) => last_error.clear(),
                    // Quitting cancels transfers; that isn't a failure.
                    Err(_) if control.stop.load(Ordering::Acquire) => {}
                    Err(error) => {
                        let message = format!("{error:#}");
                        if message != last_error {
                            eprintln!("Prepared shaders: {message}");
                            last_error = message;
                        }
                    }
                }
                let current: Vec<_> = fs::read_dir(cache(&root))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let id = e.path().file_stem()?.to_str()?.parse::<u32>().ok()?;
                        Some((id, status(&root, &format!("steam-{id}"))))
                    })
                    .collect();
                if current != previous {
                    CHANGED.store(true, Ordering::Release);
                    previous = current;
                }
                for _ in 0..50 {
                    if control.stop.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            control.finished.store(true, Ordering::Release);
        });
    if spawned.is_err() {
        failed_control.finished.store(true, Ordering::Release);
    }
}
#[must_use]
pub fn shutdown_complete(root: &Path) -> bool {
    WORKERS
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|m| m.get(root).cloned())
        .is_none_or(|c| {
            c.stop.store(true, Ordering::Release);
            c.finished.load(Ordering::Acquire)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn share_fixture() -> Vec<u8> {
        let mut recording = b"\x81FOSSILIZEDB\0\0\0\x06".to_vec();
        recording.extend([b'0'; 40]);
        for value in [2u32, 1, 0, 2] {
            recording.extend(value.to_le_bytes());
        }
        recording.extend(b"{}");
        let bodies = [b"{}".to_vec(), b"{}".to_vec(), recording];
        let files:Vec<_>=bodies.iter().zip(["profile.json","complete.json","recording.foz"]).map(|(b,name)|serde_json::json!({"path":name,"size":b.len(),"sha256":format!("{:x}",Sha256::digest(b))})).collect();
        let header=serde_json::to_vec(&serde_json::json!({"schema_version":1,"steam_app_id":570,"build_id":"123","route":"dxvk-kosmickrisp","profile_sha256":files[0]["sha256"],"files":files})).unwrap();
        let mut bytes = b"LMNSUPL1".to_vec();
        bytes.extend(u32::try_from(header.len()).unwrap().to_le_bytes());
        bytes.extend(header);
        for b in bodies {
            bytes.extend(b);
        }
        bytes
    }
    #[test]
    fn sharing_follows_settings_unless_the_game_overrides_it() {
        let root = tempfile::tempdir().unwrap();
        let directory = shared(root.path()).join("uploads");
        fs::create_dir_all(&directory).unwrap();
        let bytes = share_fixture();
        assert_eq!(share_metadata(&bytes).unwrap().steam_app_id, 570);
        let path = directory.join(format!("{:x}.upload", Sha256::digest(&bytes)));
        fs::write(&path, bytes).unwrap();
        let stopped = AtomicBool::new(false);
        let mut p = Preferences::default();
        // Before the first-start answer nothing is sent and nothing is lost.
        assert!(p.share_default && !p.shares(570));
        save(root.path(), &p).unwrap();
        upload_shares(root.path(), &stopped, None).unwrap();
        assert!(path.exists());
        p.decide(true);
        p.sharing.insert(570, false);
        assert!(!p.shares(570) && p.shares(730));
        p.decide(false);
        p.sharing.insert(570, true);
        p.privacy_version -= 1;
        save(root.path(), &p).unwrap();
        let loaded = preferences(root.path()).unwrap();
        assert!(loaded.shares(570) && !loaded.shares(730));
        assert_eq!(loaded.privacy_version, crate::telemetry::PRIVACY_VERSION);
        stopped.store(true, Ordering::Release);
        upload_shares(root.path(), &stopped, None).unwrap();
        assert!(path.exists());
        assert!(!cache(root.path()).join("share-attempt.json").exists());
        // A "no" discards the waiting recording instead of keeping it.
        stopped.store(false, Ordering::Release);
        p.sharing.clear();
        save(root.path(), &p).unwrap();
        upload_shares(root.path(), &stopped, None).unwrap();
        assert!(!path.exists());
        assert!(!cache(root.path()).join("share-attempt.json").exists());
        let mut compressed = b"\x81FOSSILIZEDB\0\0\0\x06".to_vec();
        compressed.extend([b'0'; 40]);
        for n in [0u32, 2, 0, 0] {
            compressed.extend(n.to_le_bytes());
        }
        assert!(uncompressed_recording(&compressed).is_err());
    }
    #[test]
    fn shares_carry_the_route_identity_when_known() {
        let args = |tag| {
            share_command("https://example.invalid/v1/shaders/uploads", tag)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let tag = "7".repeat(64);
        let tagged = args(Some(&tag));
        assert!(tagged.contains(&format!("X-Limen-Shader-Runtime: {tag}")));
        assert_eq!(
            tagged.last().map(String::as_str),
            Some("https://example.invalid/v1/shaders/uploads")
        );
        assert!(!args(None).iter().any(|a| a.starts_with("X-Limen")));
    }
    #[test]
    fn no_uploads_marker_keeps_shares_local() {
        let root = tempfile::tempdir().unwrap();
        let directory = shared(root.path()).join("uploads");
        fs::create_dir_all(&directory).unwrap();
        let bytes = share_fixture();
        let path = directory.join(format!("{:x}.upload", Sha256::digest(&bytes)));
        fs::write(&path, bytes).unwrap();
        let mut p = Preferences::default();
        p.decide(true);
        save(root.path(), &p).unwrap();
        fs::write(
            root.path().join(crate::telemetry_store::NO_UPLOADS_MARKER),
            b"",
        )
        .unwrap();
        upload_shares(root.path(), &AtomicBool::new(false), None).unwrap();
        assert!(path.exists());
        assert!(!cache(root.path()).join("share-attempt.json").exists());
    }
    fn entry() -> IndexEntry {
        serde_json::from_str(include_str!(
            "../tests/fixtures/shader-installer-entry.json"
        ))
        .unwrap()
    }
    fn profiles(root: &Path, title: Option<serde_json::Value>) {
        let defaults = serde_json::json!({"LIMEN_API_D3D8_PROFILE":"dxvk-kosmickrisp","LIMEN_API_D3D9_PROFILE":"dxvk-kosmickrisp","LIMEN_API_D3D10_PROFILE":"dxvk-kosmickrisp","LIMEN_API_D3D11_PROFILE":"dxvk-kosmickrisp"});
        crate::telemetry_store::atomic_json(&root.join("machines/default/guest-settings/graphics-title-routes.json"),&serde_json::json!({"profiles":defaults,"titles":title.map_or_else(||serde_json::json!({}),|t|serde_json::json!({"570":t}))})).unwrap();
    }
    #[test]
    fn sharing_defaults_on_after_an_answer_and_a_new_notice_keeps_explicit_off() {
        let root = tempfile::tempdir().unwrap();
        let mut p = preferences(root.path()).unwrap();
        assert!(p.download && p.share_default && !p.share_decided && p.sharing.is_empty());
        p.decide(true);
        p.download = false;
        p.sharing.insert(570, false);
        p.privacy_version = crate::telemetry::PRIVACY_VERSION - 1;
        save(root.path(), &p).unwrap();
        let p = preferences(root.path()).unwrap();
        assert!(!p.download && !p.shares(570) && p.shares(730));
        let path = root.path().join("shader-preferences.json");
        fs::write(
            &path,
            br#"{"privacy_version":6,"download":true,"sharing":{"730":true}}"#,
        )
        .unwrap();
        let old = preferences(root.path()).unwrap();
        assert!(old.share_default && !old.share_decided && !old.shares(730));
        fs::write(
            &path,
            br#"{"privacy_version":7,"download":true,"share_default":false,"sharing":{}}"#,
        )
        .unwrap();
        let off = preferences(root.path()).unwrap();
        assert!(off.share_decided && !off.shares(570));
        assert!(shutdown_complete(root.path()));
    }
    #[test]
    fn game_build_runtime_codegen_converter_and_numeric_title_override_all_gate_packages() {
        let root = tempfile::tempdir().unwrap();
        profiles(root.path(), None);
        let mut e = entry();
        let builds = Builds {
            schema_version: 1,
            games: BTreeMap::from([(570, "123".into())]),
        };
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let legacy = RuntimeIdentity {
            package_sha256: "1".repeat(64),
            shader: BTreeMap::new(),
        };
        let other = RuntimeIdentity {
            package_sha256: "2".repeat(64),
            shader: BTreeMap::new(),
        };
        assert!(matches(root.path(), &e.key, &builds, &legacy, &identity));
        assert!(!matches(root.path(), &e.key, &builds, &other, &identity));
        e.key.codegen_identity = "c".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.codegen_identity = "a".repeat(64);
        e.key.converter_sha256 = "d".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.converter_sha256 = "b".repeat(64);
        e.key.build_id = "124".into();
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.build_id = "123".into();
        profiles(
            root.path(),
            Some(serde_json::json!({"error":"saved route rejected"})),
        );
        assert!(!route_matches(root.path(), &e.key));
        profiles(
            root.path(),
            Some(serde_json::json!({"profiles":{"LIMEN_API_D3D11_PROFILE":"dxvk-moltenvk"}})),
        );
        assert!(!route_matches(root.path(), &e.key));
    }
    #[test]
    fn shader_runtime_identity_matches_its_route_and_keeps_package_keys() {
        let root = tempfile::tempdir().unwrap();
        profiles(root.path(), None);
        let builds = Builds {
            schema_version: 1,
            games: BTreeMap::from([(570, "123".into())]),
        };
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let routes = serde_json::json!({
            "dxvk-kosmickrisp": "7".repeat(64),
            "vkd3d-proton-kosmickrisp": "8".repeat(64),
            "venus-kosmickrisp": "9".repeat(64),
        });
        let provenance = root.path().join("guest-graphics-provenance.json");
        let write = |value: serde_json::Value| {
            fs::write(
                &provenance,
                serde_json::to_vec(&serde_json::json!({"components":{},"shader_runtime":value}))
                    .unwrap(),
            )
            .unwrap();
        };
        write(serde_json::json!({"schema_version":1,"routes":routes}));
        // A rebuilt runtime package with the same graphics components.
        let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
        let mut e = entry();
        e.key.runtime_sha256 = "7".repeat(64);
        assert!(matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Another route's identity never stands in.
        e.key.runtime_sha256 = "8".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Older keys still match the exact runtime package.
        e.key.runtime_sha256 = "5".repeat(64);
        assert!(matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Codegen still gates an identity match.
        e.key.runtime_sha256 = "7".repeat(64);
        e.key.codegen_identity = "c".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        e.key.codegen_identity = "a".repeat(64);
        // Malformed or partial records fall back to package-only matching.
        for bad in [
            serde_json::json!({"schema_version":2,"routes":routes}),
            serde_json::json!({"schema_version":1,"routes":{"dxvk-kosmickrisp":"7".repeat(64)}}),
            serde_json::json!({"schema_version":1,"routes":routes,"extra":1}),
            serde_json::json!({"schema_version":1,"routes":{"dxvk-kosmickrisp":"short","vkd3d-proton-kosmickrisp":"8".repeat(64),"venus-kosmickrisp":"9".repeat(64)}}),
        ] {
            write(bad);
            let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
            assert!(runtime.shader.is_empty());
            assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        }
        // The worker's record round-trips; the older bare string still reads.
        let path = root.path().join("runtime.json");
        write(serde_json::json!({"schema_version":1,"routes":routes}));
        let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
        crate::telemetry_store::atomic_json(&path, &runtime).unwrap();
        assert_eq!(RuntimeIdentity::read(&path), Some(runtime));
        fs::write(&path, format!("\"{}\"", "5".repeat(64))).unwrap();
        let old = RuntimeIdentity::read(&path).unwrap();
        assert!(old.package_sha256 == "5".repeat(64) && old.shader.is_empty());
    }
    #[test]
    fn installs_verified_bytes_outside_launch_barrier_and_rejects_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("fixture.package");
        fs::write(
            &package,
            include_bytes!("../tests/fixtures/shader-installer.package"),
        )
        .unwrap();
        let e = entry();
        let public = include_str!("../tests/fixtures/shader-installer.pub");
        assert!(install(root.path(), &package, &e, public, &|| false).is_err());
        assert!(!input(root.path()).join("jobs").exists());
        install(root.path(), &package, &e, public, &|| true).unwrap();
        assert!(
            input(root.path())
                .join("jobs")
                .join(format!("{}.json", e.sha256))
                .is_file()
        );
        assert!(
            !root
                .path()
                .join("machines/default/guest-control/shaders")
                .exists()
        );
        assert!(
            air_root(root.path(), "fixture-game.exe")
                .unwrap()
                .join(format!("mesa_shader_cache/ab/{}", "c".repeat(62)))
                .is_file()
        );
        let other = tempfile::tempdir().unwrap();
        let mut bytes = include_bytes!("../tests/fixtures/shader-installer.package").to_vec();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&package, bytes).unwrap();
        assert!(install(other.path(), &package, &e, public, &|| true).is_err());
        assert!(!input(other.path()).exists());
    }
    #[test]
    fn guest_handoffs_reject_symlinks_growing_or_oversized_files() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let handoff = shared(root.path());
        fs::create_dir_all(&handoff).unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"private").unwrap();
        symlink(&outside, handoff.join("builds.json")).unwrap();
        assert!(read_handoff(&handoff, Path::new("builds.json"), 1024).is_err());
        fs::remove_file(handoff.join("builds.json")).unwrap();
        fs::write(handoff.join("builds.json"), vec![0; 4096]).unwrap();
        assert!(read_handoff(&handoff, Path::new("builds.json"), 1024).is_err());
    }
}
