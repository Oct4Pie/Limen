//! Runtime 4 -> 5 updates an independent disk, never the original snapshot.
//!
//! Only runtime-owned paths are copied from the verified seed. Home directories,
//! /var (including Steam and Proton state), accounts, machine identity and host
//! preferences are outside this policy. A generation record selects the new disk
//! after verification; the old disk remains available for rollback.

use crate::{
    disk_store::{DiskStore, PreparedDisk},
    setup_control::{SetupControl, SetupProgress},
};
use anyhow::{Context, Result, bail};
use limen_disk_lease::{DiskAccess, DiskReuseState, DiskSession};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{NamedTempFile, tempdir_in};

const ROOTS: &[&str] = &[
    "/opt/limen",
    "/usr/local/bin",
    "/usr/local/sbin",
    "/usr/local/lib/limen",
    "/usr/local/share/limen",
    "/usr/sbin/limen-runtime-init",
    "/usr/share/fex-emu",
    "/usr/lib/aarch64-linux-gnu/fex-emu",
    "/usr/share/wine",
    "/usr/bin/FEX",
    "/usr/bin/FEXBash",
    "/usr/bin/FEXGetConfig",
    "/usr/bin/FEXOfflineCompiler",
    "/usr/bin/FEXServer",
    "/usr/bin/FEXServerManager",
    "/usr/bin/FEXpidof",
    "/usr/lib/aarch64-linux-gnu/libvulkan_virtio.so",
    "/usr/lib/aarch64-linux-gnu/libplank.so.1.0.0",
    "/usr/share/doc/libplank1/limen-build",
    "/usr/share/vulkan/icd.d/virtio_icd.json",
    "/etc/limen",
    "/etc/xdg/labwc",
    "/etc/xdg/waybar",
    "/etc/xdg/pcmanfm-qt/limen",
    "/etc/xdg/tint2/limen.tint2rc",
    "/etc/xdg/openbox/limen-menu.xml",
    "/etc/asound.conf",
    // The desktop audio server must reach existing machines on seed refresh,
    // too. Debian's package database is user-owned; copy only this audio
    // payload, never all of /usr or the host's package-management state.
    "/etc/pipewire",
    "/etc/wireplumber",
    "/etc/security/limits.d/90-limen-audio.conf",
    "/etc/alsa/conf.d/50-pipewire.conf",
    "/etc/alsa/conf.d/99-pipewire-default.conf",
    "/usr/share/alsa/alsa.conf.d/50-pipewire.conf",
    "/usr/share/alsa/alsa.conf.d/99-pipewire-default.conf",
    "/usr/share/pipewire",
    "/usr/share/wireplumber",
    "/usr/lib/aarch64-linux-gnu/pipewire-0.3",
    "/usr/lib/aarch64-linux-gnu/spa-0.2",
    "/usr/lib/aarch64-linux-gnu/wireplumber-0.5",
    "/usr/lib/aarch64-linux-gnu/libwireplumber-0.5.so.0",
    "/usr/lib/aarch64-linux-gnu/libwireplumber-0.5.so.0.508.0",
    "/usr/lib/aarch64-linux-gnu/alsa-lib/libasound_module_pcm_pipewire.so",
    "/usr/lib/aarch64-linux-gnu/alsa-lib/libasound_module_ctl_pipewire.so",
    "/usr/bin/pipewire",
    "/usr/bin/pipewire-pulse",
    "/usr/bin/wireplumber",
    "/usr/bin/wpctl",
    "/usr/bin/pw-cli",
    "/usr/bin/pw-dump",
    "/usr/bin/pw-cat",
    "/usr/bin/pw-play",
    "/usr/bin/pw-top",
    "/usr/bin/pactl",
    "/usr/bin/pacat",
    "/usr/bin/paplay",
    "/usr/lib/aarch64-linux-gnu/libconfig++.so.11",
    "/usr/lib/aarch64-linux-gnu/libconfig++.so.11.1.0",
    "/usr/lib/aarch64-linux-gnu/libffado.so.2",
    "/usr/lib/aarch64-linux-gnu/libffado.so.2.4.9",
    "/usr/lib/aarch64-linux-gnu/libiec61883.so.0",
    "/usr/lib/aarch64-linux-gnu/libiec61883.so.0.1.1",
    "/usr/lib/aarch64-linux-gnu/libopenfec.so.1",
    "/usr/lib/aarch64-linux-gnu/libopenfec.so.1.4.2",
    "/usr/lib/aarch64-linux-gnu/libraw1394.so.11",
    "/usr/lib/aarch64-linux-gnu/libraw1394.so.11.1.0",
    "/usr/lib/aarch64-linux-gnu/libroc.so.0.4",
    "/usr/lib/aarch64-linux-gnu/libspeexdsp.so.1",
    "/usr/lib/aarch64-linux-gnu/libspeexdsp.so.1.5.2",
    "/usr/lib/aarch64-linux-gnu/libuv.so.1",
    "/usr/lib/aarch64-linux-gnu/libuv.so.1.0.0",
    "/usr/lib/aarch64-linux-gnu/libxml++-2.6.so.2",
    "/usr/lib/aarch64-linux-gnu/libxml++-2.6.so.2.0.7",
    "/usr/lib/aarch64-linux-gnu/pulseaudio/libpulsedsp.so",
    "/etc/skel/.config/picom",
    "/etc/skel/.config/pcmanfm/limen",
    "/etc/skel/.config/mimeapps.list",
    "/usr/share/backgrounds/limen",
    "/usr/share/themes/Limen",
    "/usr/share/themes/Limen-Retina",
    "/usr/share/applications/limen-settings.desktop",
    "/usr/share/applications/limen-steam.desktop",
    "/usr/share/applications/limen-browser.desktop",
    "/usr/share/applications/limen-files.desktop",
    "/usr/share/applications/limen-downloads.desktop",
    "/usr/share/applications/limen-terminal.desktop",
    "/usr/share/applications/limen-exe.desktop",
    // Runtimes 4 and 5 used the project's earlier name for the same paths.
    "/opt/asterion",
    "/usr/local/lib/asterion",
    "/usr/local/share/asterion",
    "/usr/sbin/asterion-runtime-init",
    "/usr/share/doc/libplank1/asterion-build",
    "/etc/asterion",
    "/etc/xdg/pcmanfm-qt/asterion",
    "/etc/xdg/tint2/asterion.tint2rc",
    "/etc/xdg/openbox/asterion-menu.xml",
    "/etc/skel/.config/pcmanfm/asterion",
    "/usr/share/backgrounds/asterion",
    "/usr/share/themes/Asterion",
    "/usr/share/themes/Asterion-Retina",
    "/usr/share/applications/asterion-settings.desktop",
    "/usr/share/applications/asterion-steam.desktop",
    "/usr/share/applications/asterion-browser.desktop",
    "/usr/share/applications/asterion-files.desktop",
    "/usr/share/applications/asterion-downloads.desktop",
    "/usr/share/applications/asterion-terminal.desktop",
    "/usr/share/applications/asterion-exe.desktop",
];

#[derive(Debug, Clone)]
pub struct MigrationTools {
    pub debugfs: PathBuf,
    pub e2fsck: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Directory,
    File { sha256: String, mode: u32 },
    Symlink(PathBuf),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format_version: u32,
    source_runtime_version: String,
    target_runtime_version: String,
    source_sha256: String,
    seed_archive_sha256: String,
    migrated_sha256: String,
    changed_files: Vec<String>,
}

fn quote(path: &Path) -> Result<String> {
    let text = path.to_str().context("migration path isn't UTF-8")?;
    if text
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        bail!("unsupported character in migration path");
    }
    Ok(format!("\"{text}\""))
}

pub(crate) fn digest(path: &Path, control: &SetupControl) -> Result<String> {
    hash_file(path, control, false)
}

fn hash_file(path: &Path, control: &SetupControl, progress: bool) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    // Inspection hashes many tiny files. Don't zero a MiB for each inode;
    // retain the large streaming buffer for archives and complete disk images.
    let capacity = usize::try_from(file.metadata()?.len().min(1024 * 1024))?.max(1);
    let mut bytes = vec![0; capacity];
    let mut completed = 0;
    loop {
        control.check_cancelled()?;
        let size = file.read(&mut bytes)?;
        if size == 0 {
            break;
        }
        hash.update(&bytes[..size]);
        completed += size as u64;
        if progress {
            control.advance(completed);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn hash_phase(path: &Path, control: &SetupControl, phase: &'static str) -> Result<String> {
    control.phase(phase, fs::metadata(path)?.len(), true);
    hash_file(path, control, true)
}

fn check(tools: &MigrationTools, disk: &Path, control: &SetupControl) -> Result<()> {
    let output = control.run(
        // Full consistency checking, without proposing optional rewrites
        // which a read-only check must decline (and our verdict rejects).
        Command::new(&tools.e2fsck)
            .args(["-f", "-n", "-E", "no_optimize_extents"])
            .arg(disk),
        None,
    )?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() || !text.contains("Pass 5:") || !text.contains(" blocks") {
        bail!(
            "migration requires a clean, fully checked filesystem: {}",
            disk.display()
        );
    }
    // A clean exit alone can hide skipped checks; use the same diagnostic
    // rejection list as the existing recovery/image contracts.
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/ext4_verdict.json"))?;
    let lower = text.to_lowercase();
    if contract["reject"]
        .as_array()
        .context("invalid filesystem check contract")?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .any(|s| lower.contains(s))
    {
        bail!(
            "filesystem diagnostics reject migration: {}",
            disk.display()
        );
    }
    Ok(())
}

// Guest names never become host names. APFS can conflate DriverStore and
// driverstore; flat digest names also let us inspect an already broken disk.
fn payload(tree: &Path, name: &str) -> PathBuf {
    tree.join(format!("{:x}", Sha256::digest(name.as_bytes())))
}

fn inspect_batch(
    tools: &MigrationTools,
    disk: &Path,
    requests: &[String],
    work: &Path,
    control: &SetupControl,
) -> Result<Vec<String>> {
    let mut results = Vec::new();
    // stat/dump replies are small, but each debugfs process opens the image
    // and reloads its metadata. Amortize that work over more inodes. Directory
    // listings can be large, so keep their existing capture bound unchanged.
    let batch_size = if requests.iter().any(|request| request.starts_with("ls ")) {
        32
    } else {
        256
    };
    for chunk in requests.chunks(batch_size) {
        let mut batch = NamedTempFile::new_in(work)?;
        for request in chunk {
            writeln!(batch, "{request}")?;
        }
        batch.flush()?;
        let output = control.run(
            Command::new(&tools.debugfs)
                .arg("-f")
                .arg(batch.path())
                .arg(disk)
                .env("LC_ALL", "C"),
            None,
        )?;
        if !output.status.success() {
            bail!("runtime image inspection failed");
        }
        let text = String::from_utf8(output.stdout)?;
        let sections: Vec<_> = text.split("debugfs: ").skip(1).collect();
        if sections.len() != chunk.len() {
            bail!("incomplete debugfs inspection");
        }
        for (section, request) in sections.iter().zip(chunk) {
            let (echo, body) = section
                .split_once('\n')
                .context("missing debugfs response")?;
            if echo != request {
                bail!("unexpected debugfs response");
            }
            results.push(body.to_owned());
        }
        // Missing paths are expected for optional roots/ancestors, all other
        // failures are real (debugfs often exits zero on command errors).
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            if !line.starts_with("debugfs ")
                && !line.contains("File not found by ext2_lookup")
                && !line.trim().is_empty()
            {
                bail!("runtime inspection: {line}");
            }
        }
    }
    Ok(results)
}

fn inspect_ancestors(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
) -> Result<BTreeMap<String, Entry>> {
    let mut output = BTreeMap::new();
    // Inspect all scaffolding ancestors before resolving owned roots. Never
    // traverse an image symlink, including one outside the ownership policy.
    let ancestors: std::collections::BTreeSet<_> = ROOTS
        .iter()
        .flat_map(|root| Path::new(root).ancestors().skip(1))
        .filter(|path| *path != Path::new("/"))
        .collect();
    let requests = ancestors
        .iter()
        .map(|p| Ok(format!("stat {}", quote(p)?)))
        .collect::<Result<Vec<_>>>()?;
    for (path, stat) in ancestors
        .iter()
        .zip(inspect_batch(tools, disk, &requests, tree, control)?)
    {
        if stat.contains("Inode:") {
            if !stat.contains("Type: directory") {
                bail!("migration ancestor isn't a directory: {}", path.display());
            }
            output.insert(path.to_string_lossy().into_owned(), Entry::Directory);
        }
    }
    Ok(output)
}

fn inspect(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
) -> Result<BTreeMap<String, Entry>> {
    fs::create_dir_all(tree)?;
    let mut output = inspect_ancestors(tools, disk, tree, control)?;
    let mut pending: Vec<String> = ROOTS.iter().map(|s| (*s).into()).collect();
    while !pending.is_empty() {
        control.advance(output.len() as u64);
        let requests = pending
            .iter()
            .map(|p| Ok(format!("stat {}", quote(Path::new(p))?)))
            .collect::<Result<Vec<_>>>()?;
        let stats = inspect_batch(tools, disk, &requests, tree, control)?;
        let mut directories = Vec::new();
        let mut files = Vec::new();
        for (name, stat) in pending.iter().zip(stats) {
            if !stat.contains("Inode:") {
                if ROOTS.contains(&name.as_str()) {
                    continue;
                }
                bail!("missing runtime inode {name}");
            }
            let entry = if stat.contains("Type: directory") {
                directories.push(name.clone());
                Entry::Directory
            } else if stat.contains("Type: symlink") || stat.contains("Type: symbolic link") {
                let target = if let Some(target) = stat
                    .lines()
                    .find_map(|s| s.trim().strip_prefix("Fast link dest: "))
                {
                    PathBuf::from(target.trim_matches('"'))
                } else {
                    let request = format!(
                        "dump {} {}",
                        quote(Path::new(name))?,
                        quote(&payload(tree, name))?
                    );
                    inspect_batch(tools, disk, &[request], tree, control)?;
                    PathBuf::from(fs::read_to_string(payload(tree, name))?)
                };
                Entry::Symlink(target)
            } else if stat.contains("Type: regular") {
                let mode = stat
                    .split("Mode:")
                    .nth(1)
                    .and_then(|s| s.split_whitespace().next())
                    .context("missing runtime mode")?;
                files.push((name.clone(), u32::from_str_radix(mode, 8)?));
                continue;
            } else {
                bail!("unsupported runtime inode {name}");
            };
            output.insert(name.clone(), entry);
        }
        let requests = files
            .iter()
            .map(|(name, _)| {
                Ok(format!(
                    "dump {} {}",
                    quote(Path::new(name))?,
                    quote(&payload(tree, name))?
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        inspect_batch(tools, disk, &requests, tree, control)?;
        for (name, mode) in files {
            output.insert(
                name.clone(),
                Entry::File {
                    sha256: digest(&payload(tree, &name), control)?,
                    mode,
                },
            );
        }
        let requests = directories
            .iter()
            .map(|name| Ok(format!("ls -p {}", quote(Path::new(name))?)))
            .collect::<Result<Vec<_>>>()?;
        pending.clear();
        for (directory, listing) in directories
            .iter()
            .zip(inspect_batch(tools, disk, &requests, tree, control)?)
        {
            for line in listing.lines().filter(|s| !s.is_empty()) {
                let fields: Vec<_> = line.split('/').collect();
                if fields.len() != 8 {
                    bail!("unsupported runtime directory entry: {line}");
                }
                let name = fields[5];
                if name == "." || name == ".." || fields[1] == "0" {
                    continue;
                }
                if name.is_empty() {
                    bail!("empty runtime filename");
                }
                let path = format!("{directory}/{name}");
                quote(Path::new(&path))?;
                pending.push(path);
            }
        }
    }
    Ok(output)
}

fn owned(name: &str) -> bool {
    ROOTS.iter().any(|root| {
        name == *root
            || name
                .strip_prefix(root)
                .is_some_and(|tail| tail.starts_with('/'))
    })
}

fn apply(
    tools: &MigrationTools,
    disk: &Path,
    source: &Path,
    old: &BTreeMap<String, Entry>,
    new: &BTreeMap<String, Entry>,
    control: &SetupControl,
) -> Result<Vec<String>> {
    let mut commands = String::new();
    let mut changed = Vec::new();
    // A runtime file can become a symlink or the reverse between releases;
    // the write below removes the old inode first. Directory changes would
    // need a recursive removal, so they still stop for inspection.
    for (name, entry) in new {
        if old.get(name).is_some_and(|previous| {
            matches!(previous, Entry::Directory) != matches!(entry, Entry::Directory)
        }) {
            bail!("runtime inode type changed at {name}; migration requires inspection");
        }
    }
    let mut removed: Vec<_> = old
        .iter()
        .filter(|(name, _)| owned(name) && !new.contains_key(*name))
        .collect();
    removed.sort_by_key(|(name, _)| std::cmp::Reverse(name.matches('/').count()));
    for (name, entry) in removed {
        writeln!(
            commands,
            "{} {}",
            if *entry == Entry::Directory {
                "rmdir"
            } else {
                "rm"
            },
            quote(Path::new(name))?
        )?;
        changed.push(name.clone());
    }
    let directories: Vec<_> = new
        .iter()
        .filter(|(name, entry)| {
            **entry == Entry::Directory && (!owned(name) || old.get(*name) != Some(*entry))
        })
        .map(|(name, _)| name)
        .collect();
    let requests = directories
        .iter()
        .map(|name| Ok(format!("stat {}", quote(Path::new(name))?)))
        .collect::<Result<Vec<_>>>()?;
    let stats = inspect_batch(tools, disk, &requests, source, control)?;
    let directory_stats: BTreeMap<_, _> = directories.into_iter().zip(stats).collect();
    for (name, entry) in new {
        // Extraction creates scaffolding parents; only directory creation is
        // allowed there. It must never replace a pre-existing symlink/file.
        if !owned(name) && *entry != Entry::Directory {
            bail!("unowned runtime path {name}");
        }
        let guest = quote(Path::new(name))?;
        if matches!(entry, Entry::Directory) {
            if owned(name) && old.get(name) == Some(entry) {
                continue;
            }
            // Verify every scaffolding ancestor inside the image, rather than
            // trusting host directories produced by rdump.
            let stat = &directory_stats[name];
            if stat.contains("Inode:") && !stat.contains("Type: directory") {
                bail!("migration ancestor isn't a directory: {name}");
            }
            if !stat.contains("Inode:") {
                writeln!(commands, "mkdir {guest}")?;
            }
            continue;
        }
        if old.get(name) == Some(entry) {
            continue;
        }
        if old
            .get(name)
            .is_some_and(|value| matches!(value, Entry::Directory))
        {
            bail!("runtime inode type changed at {name}; migration requires inspection");
        }
        changed.push(name.clone());
        if old.contains_key(name) {
            writeln!(commands, "rm {guest}")?;
        }
        match entry {
            Entry::File { mode, .. } => {
                writeln!(
                    commands,
                    "write {} {guest}\nset_inode_field {guest} mode 0{:o}\nset_inode_field {guest} uid 0\nset_inode_field {guest} gid 0",
                    quote(&payload(source, name))?,
                    0o100_000 | mode
                )?;
            }
            Entry::Symlink(target) => {
                writeln!(commands, "symlink {guest} {}", quote(target)?)?;
            }
            Entry::Directory => unreachable!(),
        }
    }
    apply_commands(tools, disk, source, &commands, control)?;
    // debugfs can report individual failures with exit zero. In-image
    // comparison below checks every file, link and deletion, not exit alone.
    Ok(changed)
}

fn apply_commands(
    tools: &MigrationTools,
    disk: &Path,
    source: &Path,
    commands: &str,
    control: &SetupControl,
) -> Result<()> {
    control.phase(
        "Apply runtime files",
        commands.lines().count() as u64,
        false,
    );
    let mut completed = 0;
    let mut pending = String::new();
    for command in commands.split_inclusive('\n') {
        if pending.len() + command.len() > 16 * 1024 {
            write_batch(tools, disk, source, &pending, control)?;
            completed += pending.lines().count() as u64;
            control.advance(completed);
            pending.clear();
        }
        pending.push_str(command);
    }
    if !pending.is_empty() {
        write_batch(tools, disk, source, &pending, control)?;
        completed += pending.lines().count() as u64;
        control.advance(completed);
    }
    Ok(())
}

fn write_batch(
    tools: &MigrationTools,
    disk: &Path,
    work: &Path,
    text: &str,
    control: &SetupControl,
) -> Result<()> {
    let mut batch = NamedTempFile::new_in(work)?;
    batch.write_all(text.as_bytes())?;
    batch.flush()?;
    let output = control.run(
        Command::new(&tools.debugfs)
            .args(["-w", "-f"])
            .arg(batch.path())
            .arg(disk),
        None,
    )?;
    if !output.status.success() {
        bail!("runtime update failed");
    }
    Ok(())
}

fn exists_without_following(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Migrate the app-owned Runtime-4 snapshot using explicitly validated tools.
///
/// # Errors
/// Failure or cancellation preserves the selected original disk. A prepared
/// disk left after publication interruption is reusable only with a matching
/// source/seed/result receipt. No incomplete migration gets a Runtime-5 record.
pub fn migrate_4_to_5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    update_runtime5(disks, archive, tools, control, None)
}

/// Refresh Runtime 5 from a verified seed, retaining the selected disk for rollback.
/// The expected hash comes from the installed package's verified manifest.
///
/// # Errors
/// Rejects changed seeds, live/quarantined disks and incomplete prepared copies.
pub fn refresh_5(
    disks: &DiskStore,
    archive: &Path,
    expected_seed_sha256: &str,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    if disks.recorded_runtime_version()?.as_deref() != Some("5") {
        bail!("runtime refresh requires a recorded Runtime-5 machine");
    }
    control.check_cancelled()?;
    if disks.recorded_seed_sha256()?.as_deref() == Some(expected_seed_sha256) {
        return Ok(PreparedDisk::Existing(disks.default_disk_path()));
    }
    if hash_phase(archive, control, "Verify update archive")? != expected_seed_sha256 {
        bail!("runtime refresh seed doesn't match the verified package");
    }
    update_runtime5(disks, archive, tools, control, Some(expected_seed_sha256))
}

#[allow(clippy::too_many_lines)]
fn update_runtime5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
    refresh_seed: Option<&str>,
) -> Result<PreparedDisk> {
    let source_version = if refresh_seed.is_some() { "5" } else { "4" };
    if disks.recorded_runtime_version()?.as_deref() != Some(source_version) {
        bail!("Runtime 4 -> 5 migration requires a recorded Runtime-4 machine");
    }
    for tool in [&tools.debugfs, &tools.e2fsck] {
        let metadata = fs::symlink_metadata(tool)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("invalid native migration tool");
        }
    }
    let original = disks.default_disk_path();
    let lease = DiskSession::acquire(&original, DiskAccess::ReadOnly)?;
    if lease.reuse_state()? != DiskReuseState::Reusable {
        bail!("recover the quarantined disk before migrating");
    }
    let progress = SetupProgress::MigratingMachine {
        source: if refresh_seed.is_some() { 5 } else { 4 },
        target: 5,
    };
    control.set_progress(progress.clone());
    control.phase("Check original filesystem (fsck)", 0, false);
    check(tools, &original, control)?;
    let parent = original.parent().context("machine has no directory")?;
    let source_sha256 = hash_phase(&original, control, "Verify original disk")?;
    let seed_archive_sha256 = hash_phase(archive, control, "Verify seed archive")?;
    if refresh_seed.is_some_and(|hash| hash != seed_archive_sha256) {
        bail!("refresh seed changed during preparation");
    }
    let filename = if refresh_seed.is_some() {
        let generation = format!(
            "{:x}",
            Sha256::digest(format!("{source_sha256}:{seed_archive_sha256}").as_bytes())
        );
        format!("runtime-5-{generation}.ext4")
    } else {
        "runtime-5.ext4".into()
    };
    let destination = parent.join(&filename);
    let receipt_path = destination.with_extension("migration.json");
    if exists_without_following(&destination)? {
        for path in [&destination, &receipt_path] {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                bail!("prepared migration path isn't a regular file");
            }
        }
        let receipt: Receipt = serde_json::from_slice(
            &fs::read(&receipt_path).context("prepared migration has no receipt")?,
        )?;
        if receipt.format_version != 1
            || receipt.source_runtime_version != source_version
            || receipt.target_runtime_version != "5"
            || receipt.source_sha256 != source_sha256
            || receipt.seed_archive_sha256 != seed_archive_sha256
            || receipt.migrated_sha256 != hash_phase(&destination, control, "Verify prepared disk")?
        {
            bail!(
                "prepared migration doesn't match this source and seed; original remains selected"
            );
        }
        control.phase("Check prepared filesystem (fsck)", 0, false);
        check(tools, &destination, control)?;
    } else {
        let work = tempdir_in(parent)?;
        let seed_store = DiskStore::new(work.path().join("seed"))?;
        let seed = seed_store.prepare_default_disk_with_control(archive, "5", control)?;
        let seed = match seed {
            PreparedDisk::Created(path) | PreparedDisk::Existing(path) => path,
        };
        control.phase("Check seed filesystem (fsck)", 0, false);
        check(tools, &seed, control)?;
        let candidate = work.path().join("candidate.ext4");
        control.phase("Clone game disk", 1, false);
        clone_or_copy_controlled(&original, &candidate, control)?;
        control.advance(1);
        let new_tree = work.path().join("new");
        let old_tree = work.path().join("old");
        control.phase("Inspect new runtime files", 0, false);
        let new = inspect(tools, &seed, &new_tree, control)?;
        control.phase("Inspect existing runtime files", 0, false);
        let old = inspect(tools, &candidate, &old_tree, control)?;
        if !new.contains_key("/usr/sbin/limen-runtime-init") || !new.contains_key("/opt/limen/zink")
        {
            bail!("Runtime-5 seed lacks required runtime update content");
        }
        let changed_files = apply(tools, &candidate, &new_tree, &old, &new, control)?;
        control.phase("Check updated filesystem (fsck)", 0, false);
        check(tools, &candidate, control)?;
        let verified_tree = work.path().join("verified");
        control.phase("Verify installed runtime files", 0, false);
        let verified = inspect(tools, &candidate, &verified_tree, control)?;
        for name in old
            .keys()
            .filter(|name| owned(name) && !new.contains_key(*name))
        {
            if verified.contains_key(name) {
                bail!("runtime update left removed path {name}");
            }
        }
        for (name, entry) in &new {
            if verified.get(name) != Some(entry) {
                bail!("runtime update verification failed at {name}");
            }
        }
        let receipt = Receipt {
            format_version: 1,
            source_runtime_version: source_version.into(),
            target_runtime_version: "5".into(),
            source_sha256,
            seed_archive_sha256: seed_archive_sha256.clone(),
            migrated_sha256: hash_phase(&candidate, control, "Verify updated disk")?,
            changed_files,
        };
        fs::File::open(&candidate)?.sync_all()?;
        write_json(&receipt_path, &receipt)?;
        control.check_cancelled()?;
        lease.validate_identity()?;
        fs::hard_link(&candidate, &destination)
            .context("could not publish prepared Runtime-5 copy")?;
        fs::File::open(parent)?.sync_all()?;
    }
    control.check_cancelled()?;
    lease.validate_identity()?;
    control.phase("Switch to checked disk", 1, false);
    if refresh_seed.is_some() {
        disks.select_refreshed_runtime5(&original, &filename, &seed_archive_sha256)?;
    } else {
        disks.select_migrated_runtime5(&seed_archive_sha256)?;
    }
    lease.finish_clean()?;
    control.advance(1);
    control.log("Runtime update completed; previous disk retained for rollback");
    Ok(PreparedDisk::Existing(destination))
}

fn clone_or_copy_controlled(
    source: &Path,
    destination: &Path,
    control: &SetupControl,
) -> Result<()> {
    let output = control.run(
        Command::new("/bin/cp")
            .arg("-c")
            .arg(source)
            .arg(destination),
        None,
    )?;
    if output.status.success() {
        return Ok(());
    }
    control.log("APFS clone unavailable; copying the disk");
    let total = fs::metadata(source)?.len();
    control.phase("Copy game disk", total, true);
    let output = control.run_tracking_file(
        Command::new("/bin/cp").arg(source).arg(destination),
        destination,
        total,
    )?;
    if !output.status.success() {
        bail!(
            "game disk copy failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("record has no directory")?;
    let mut file = NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streamed_hash_covers_empty_small_and_multiple_buffer_files() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("payload");
        for size in [0, 1, 4096, 1024 * 1024 + 17] {
            let mut bytes = vec![0x41; size];
            if let Some(last) = bytes.last_mut() {
                *last = 0x7f;
            }
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                digest(&path, &SetupControl::default()).unwrap(),
                format!("{:x}", Sha256::digest(&bytes))
            );
        }
    }
    #[test]
    fn refresh_removes_dropped_inodes_and_case_rename_without_host_collisions() {
        let bin = Path::new("/opt/homebrew/opt/e2fsprogs/sbin");
        if !bin.join("mke2fs").exists() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let disk = work.path().join("fixture.ext4");
        fs::File::create(&disk)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new(bin.join("mke2fs"))
                .args(["-q", "-t", "ext4", "-F"])
                .arg(&disk)
                .status()
                .unwrap()
                .success()
        );
        let tools = MigrationTools {
            debugfs: bin.join("debugfs"),
            e2fsck: bin.join("e2fsck"),
        };
        let control = SetupControl::default();
        let content = work.path().join("content");
        fs::write(&content, b"payload").unwrap();
        let commands = work.path().join("commands");
        fs::write(&commands, format!("mkdir /opt\nmkdir /opt/limen\nmkdir /opt/limen/DriverStore\nmkdir /opt/limen/driverstore\nwrite {} /opt/limen/DriverStore/old\nwrite {} /opt/limen/driverstore/current\nsymlink /opt/limen/dropped-link /home/limen/user\nmkdir /home\nwrite {} /home/limen/keep\nwrite {} /opt/limen/to-link\nsymlink /opt/limen/to-file /opt/limen/driverstore/current\n", content.display(), content.display(), content.display(), content.display())).unwrap();
        assert!(
            Command::new(&tools.debugfs)
                .args(["-w", "-f"])
                .arg(&commands)
                .arg(&disk)
                .output()
                .unwrap()
                .status
                .success()
        );
        let old_tree = work.path().join("old");
        write_batch(
            &tools,
            &disk,
            work.path(),
            &format!("symlink /opt/limen/long-link /home/{}\n", "x".repeat(100)),
            &control,
        )
        .unwrap();
        let old = inspect(&tools, &disk, &old_tree, &control).unwrap();
        assert!(old.contains_key("/opt/limen/DriverStore/old"));
        assert!(old.contains_key("/opt/limen/driverstore/current"));
        let mut new = old.clone();
        new.retain(|name, _| !name.contains("DriverStore") && !name.ends_with("dropped-link"));
        // A true case-only rename also creates a destination that didn't
        // exist in the original image (and a new file payload).
        let renamed = "/opt/limen/driverstore/Renamed";
        let target = "/opt/limen/driverstore/renamed";
        write_batch(
            &tools,
            &disk,
            &old_tree,
            &format!(
                "write {} {}\n",
                quote(&content).unwrap(),
                quote(Path::new(renamed)).unwrap()
            ),
            &control,
        )
        .unwrap();
        let old = inspect(&tools, &disk, &work.path().join("before"), &control).unwrap();
        let renamed_entry = old[renamed].clone();
        fs::copy(
            payload(&work.path().join("before"), renamed),
            payload(&old_tree, target),
        )
        .unwrap();
        new.insert(target.into(), renamed_entry);
        // Releases swap runtime files and symlinks in both directions.
        new.insert(
            "/opt/limen/to-link".into(),
            Entry::Symlink("/opt/limen/driverstore/current".into()),
        );
        new.insert(
            "/opt/limen/to-file".into(),
            old["/opt/limen/driverstore/current"].clone(),
        );
        fs::write(payload(&old_tree, "/opt/limen/to-file"), b"payload").unwrap();
        let changed = apply(&tools, &disk, &old_tree, &old, &new, &control).unwrap();
        assert!(changed.contains(&"/opt/limen/DriverStore".to_owned()));
        let verified = inspect(&tools, &disk, &work.path().join("verified"), &control).unwrap();
        assert_eq!(new, verified);
        let output = Command::new(&tools.debugfs)
            .args(["-R", "stat /home/limen/keep"])
            .arg(&disk)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("Inode:"));
        check(&tools, &disk, &control).unwrap();
        write_batch(&tools, &disk, &old_tree, "symlink /usr /home\n", &control).unwrap();
        let error = inspect(&tools, &disk, &work.path().join("unsafe"), &control).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("ancestor isn't a directory: /usr")
        );
    }
    #[test]
    fn ownership_policy_excludes_persistent_state() {
        for name in [
            "/home/limen",
            "/var/lib/limen/proton-prefix",
            "/etc/passwd",
            "/etc/machine-id",
            "/opt/limen-extra/data",
        ] {
            assert!(!owned(name));
        }
        assert!(owned("/opt/limen/proton/proton"));
        assert!(owned("/usr/sbin/limen-runtime-init"));
    }
    #[test]
    fn command_paths_reject_debugfs_injection() {
        for text in ["/file\nrm /home", "/a\"b", "/a\\b"] {
            assert!(quote(Path::new(text)).is_err());
        }
        assert_eq!(quote(Path::new("/with space")).unwrap(), "\"/with space\"");
    }
    #[test]
    fn refresh_progress_names_the_actual_versions() {
        let text = SetupProgress::MigratingMachine {
            source: 5,
            target: 5,
        }
        .message();
        assert!(text.contains("5 → 5"));
        assert!(!text.contains("Runtime 4"));
    }
}
