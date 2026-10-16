#![cfg(target_os = "macos")]

use limen_app::{
    disk_store::DiskStore,
    runtime_migration::{MigrationTools, migrate_4_to_5, refresh_5},
    setup_control::SetupControl,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{TempDir, tempdir_in};

#[test]
#[ignore = "requires an approved stopped validation reference and disposable test root; correctness only"]
fn refreshes_a_128gib_clone_without_touching_the_reference() {
    use limen_disk_lease::{DiskAccess, DiskReuseState, DiskSession};
    let source = required("LIMEN_MIGRATION_LARGE_SOURCE")
        .canonicalize()
        .unwrap();
    let approved = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../build/results/validation-machine")
        .canonicalize()
        .unwrap();
    assert!(source.starts_with(approved));
    let lease = DiskSession::acquire(&source, DiskAccess::ReadOnly).unwrap();
    assert_eq!(lease.reuse_state().unwrap(), DiskReuseState::Reusable);
    let before = fs::metadata(&source).unwrap();
    assert_eq!(before.len(), 128 * 1024 * 1024 * 1024);
    let (work, disks, archive, tools) = fixture();
    let original = disks.default_disk_path();
    fs::remove_file(&original).unwrap();
    assert!(
        Command::new("/bin/cp")
            .arg("-c")
            .arg(&source)
            .arg(&original)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        disks.default_machine_record_path(),
        b"{\"format_version\":1,\"source_runtime_version\":\"5\"}\n",
    )
    .unwrap();
    let profile = cat(&tools, &original, "/home/limen/.profile");
    let hash = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
    let control = SetupControl::with_log(&work.path().join("setup-logs")).unwrap();
    refresh_5(&disks, &archive, &hash, &tools, &control).unwrap();
    let updated = disks.default_disk_path();
    assert_ne!(updated, original);
    assert_eq!(fs::metadata(&updated).unwrap().len(), before.len());
    assert_eq!(cat(&tools, &updated, "/home/limen/.profile"), profile);
    assert_eq!(cat(&tools, &updated, "/opt/limen/proton/proton"), b"new");
    lease.validate_identity().unwrap();
    let after = fs::metadata(&source).unwrap();
    assert_eq!(before.len(), after.len());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    fs::copy(
        control.log_path().unwrap().join("output.log"),
        required("LIMEN_MIGRATION_TEST_ROOT").join("large-upgrade-phases.log"),
    )
    .unwrap();
}

#[test]
#[ignore = "requires pinned native ext4 tools and disposable build/results root"]
#[allow(clippy::too_many_lines)] // One scenario follows warm, rollback and successive rc updates.
fn same_version_refresh_preserves_steam_state_and_rollback_and_skips_warm_start() {
    let (work, disks, archive, tools) = fixture();
    fs::write(
        disks.default_machine_record_path(),
        b"{\"format_version\":1,\"source_runtime_version\":\"5\"}",
    )
    .unwrap();
    let original = disks.default_disk_path();
    let before = fs::read(&original).unwrap();
    let hash = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
    assert!(
        refresh_5(
            &disks,
            &archive,
            &"0".repeat(64),
            &tools,
            &SetupControl::default()
        )
        .is_err()
    );
    assert_eq!(disks.default_disk_path(), original);
    let control = SetupControl::with_log(&work.path().join("setup-logs")).unwrap();
    refresh_5(&disks, &archive, &hash, &tools, &control).unwrap();
    let log = fs::read_to_string(control.log_path().unwrap().join("output.log")).unwrap();
    let mut previous = 0;
    for phase in [
        "Verify update archive",
        "Check original filesystem (fsck)",
        "Verify original disk",
        "Extract runtime seed",
        "Clone game disk",
        "Inspect new runtime files",
        "Apply runtime files",
        "Check updated filesystem (fsck)",
        "Verify installed runtime files",
        "Verify updated disk",
        "Switch to checked disk",
    ] {
        let at = log
            .find(&format!("Phase: {phase}"))
            .unwrap_or_else(|| panic!("missing phase {phase}: {log}"));
        assert!(at >= previous, "out-of-order phase {phase}");
        previous = at;
    }
    assert!(log.contains("Runtime update completed"));
    let refreshed = disks.default_disk_path();
    assert_ne!(refreshed, original);
    assert_eq!(fs::read(&original).unwrap(), before);
    assert_eq!(
        cat(&tools, &refreshed, "/home/limen/save"),
        b"personal save"
    );
    assert_eq!(
        cat(
            &tools,
            &refreshed,
            "/var/lib/limen/proton-prefix/pfx/drive_c/users/steamuser/prefix-marker"
        ),
        b"prefix survives"
    );
    assert_eq!(cat(&tools, &refreshed, "/opt/limen/proton/proton"), b"new");
    for index in [0, 31, 32, 255, 256, 299] {
        assert_eq!(
            cat(&tools, &refreshed, &format!("/opt/limen/batch/{index}")),
            format!("new-{index}").as_bytes()
        );
    }
    for path in [
        "/usr/bin/pipewire",
        "/usr/lib/aarch64-linux-gnu/alsa-lib/libasound_module_pcm_pipewire.so",
        "/usr/share/pipewire/pipewire.conf",
        "/etc/pipewire/pipewire.conf.d/90-limen.conf",
    ] {
        assert_eq!(cat(&tools, &refreshed, path), b"new audio payload");
    }
    let record = fs::read(disks.default_machine_record_path()).unwrap();
    refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
    assert_eq!(
        fs::read(disks.default_machine_record_path()).unwrap(),
        record
    );
    fs::copy(
        original.with_extension("machine.json"),
        disks.default_machine_record_path(),
    )
    .unwrap();
    assert_eq!(disks.default_disk_path(), original);
    refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
    assert_eq!(disks.default_disk_path(), refreshed);
    // A later rc refresh must preserve the selected generation and its state,
    // rather than reusing the first update's fixed destination.
    let next_payload = work.path().join("next-proton");
    fs::write(&next_payload, "next rc payload").unwrap();
    let seed = work.path().join("runtime-root.ext4");
    for request in [
        "rm /opt/limen/proton/proton".to_owned(),
        format!("write {} /opt/limen/proton/proton", next_payload.display()),
    ] {
        assert!(
            Command::new(&tools.debugfs)
                .args(["-w", "-R"])
                .arg(request)
                .arg(&seed)
                .status()
                .unwrap()
                .success()
        );
    }
    assert!(
        Command::new("/usr/bin/tar")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(work.path())
            .arg("runtime-root.ext4")
            .status()
            .unwrap()
            .success()
    );
    let next_hash = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
    refresh_5(
        &disks,
        &archive,
        &next_hash,
        &tools,
        &SetupControl::default(),
    )
    .unwrap();
    let next = disks.default_disk_path();
    assert_ne!(next, refreshed);
    assert_eq!(
        cat(&tools, &next, "/opt/limen/proton/proton"),
        b"next rc payload"
    );
    assert_eq!(cat(&tools, &refreshed, "/opt/limen/proton/proton"), b"new");
    assert_eq!(cat(&tools, &next, "/home/limen/save"), b"personal save");
    // Cancellation keeps the current selection even when another seed is requested.
    let control = SetupControl::default();
    control.cancel();
    assert!(refresh_5(&disks, &archive, &hash, &tools, &control).is_err());
    assert_eq!(disks.default_disk_path(), next);
    assert_eq!(
        fs::read(work.path().join("support/preferences.toml")).unwrap(),
        b"saved explicit settings"
    );
}

fn required(name: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(
        || panic!("{name} must name an owned test path"),
        PathBuf::from,
    )
}

fn fixture() -> (TempDir, DiskStore, PathBuf, MigrationTools) {
    let root = required("LIMEN_MIGRATION_TEST_ROOT");
    fs::create_dir_all(&root).unwrap();
    let work = tempdir_in(root).unwrap();
    let tools = MigrationTools {
        debugfs: required("LIMEN_MIGRATION_DEBUGFS"),
        e2fsck: required("LIMEN_MIGRATION_E2FSCK"),
    };
    let mke2fs = required("LIMEN_MIGRATION_MKE2FS");
    let disks = DiskStore::new(work.path().join("support")).unwrap();
    fs::create_dir_all(disks.default_disk_path().parent().unwrap()).unwrap();
    for (id, disk) in [
        ("old", disks.default_disk_path()),
        ("new", work.path().join("runtime-root.ext4")),
    ] {
        let tree = work.path().join(id);
        for path in [
            "opt/limen/zink",
            "opt/limen/proton",
            "usr/sbin",
            "home/limen",
            "var/lib/limen/proton-prefix/pfx/drive_c/users/steamuser",
        ] {
            fs::create_dir_all(tree.join(path)).unwrap();
        }
        fs::write(tree.join("opt/limen/proton/proton"), id).unwrap();
        fs::write(tree.join("opt/limen/zink/driver"), id).unwrap();
        fs::write(tree.join("usr/sbin/limen-runtime-init"), id).unwrap();
        fs::create_dir_all(tree.join("opt/limen/batch")).unwrap();
        for index in 0..300 {
            fs::write(
                tree.join(format!("opt/limen/batch/{index}")),
                format!("{id}-{index}"),
            )
            .unwrap();
        }
        if id == "new" {
            fs::create_dir_all(tree.join("usr/local/bin")).unwrap();
            fs::write(tree.join("usr/local/bin/limen-test"), "new utility").unwrap();
            for path in [
                "usr/bin/pipewire",
                "usr/lib/aarch64-linux-gnu/alsa-lib/libasound_module_pcm_pipewire.so",
                "usr/share/pipewire/pipewire.conf",
                "etc/pipewire/pipewire.conf.d/90-limen.conf",
            ] {
                let file = tree.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "new audio payload").unwrap();
            }
        }
        fs::write(tree.join("home/limen/save"), "personal save").unwrap();
        fs::write(
            tree.join("var/lib/limen/proton-prefix/pfx/drive_c/users/steamuser/prefix-marker"),
            "prefix survives",
        )
        .unwrap();
        fs::write(tree.join("home/limen/.settings"), "custom settings").unwrap();
        symlink("save", tree.join("home/limen/save-link")).unwrap();
        let file = fs::File::create(&disk).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();
        drop(file);
        let output = Command::new(&mke2fs)
            .args(["-q", "-F", "-t", "ext4", "-b", "4096", "-d"])
            .arg(&tree)
            .arg(&disk)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(
        disks.default_machine_record_path(),
        b"{\"format_version\":1,\"source_runtime_version\":\"4\"}\n",
    )
    .unwrap();
    fs::write(
        work.path().join("support/preferences.toml"),
        "saved explicit settings",
    )
    .unwrap();
    let archive = work.path().join("seed.tar");
    assert!(
        Command::new("/usr/bin/tar")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(work.path())
            .arg("runtime-root.ext4")
            .status()
            .unwrap()
            .success()
    );
    (work, disks, archive, tools)
}

fn cat(tools: &MigrationTools, disk: &Path, path: &str) -> Vec<u8> {
    let output = Command::new(&tools.debugfs)
        .arg("-R")
        .arg(format!("cat {path}"))
        .arg(disk)
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
#[ignore = "requires pinned native ext4 tools and disposable build/results root"]
fn migration_preserves_original_state_and_resumes_record_publication() {
    let (work, disks, archive, tools) = fixture();
    let original = disks.default_disk_path();
    let before = fs::read(&original).unwrap();
    migrate_4_to_5(&disks, &archive, &tools, &SetupControl::default()).unwrap();
    assert_eq!(fs::read(&original).unwrap(), before);
    let migrated = disks.default_disk_path();
    assert_ne!(migrated, original);
    assert_eq!(
        disks.recorded_runtime_version().unwrap().as_deref(),
        Some("5")
    );
    assert_eq!(
        disks.retained_runtime_version().unwrap().as_deref(),
        Some("4")
    );
    assert_eq!(cat(&tools, &migrated, "/opt/limen/proton/proton"), b"new");
    assert_eq!(cat(&tools, &migrated, "/home/limen/save"), b"personal save");
    assert_eq!(
        cat(&tools, &migrated, "/home/limen/.settings"),
        b"custom settings"
    );
    assert_eq!(
        cat(
            &tools,
            &migrated,
            "/var/lib/limen/proton-prefix/pfx/drive_c/users/steamuser/prefix-marker"
        ),
        b"prefix survives"
    );
    assert_eq!(
        fs::read(work.path().join("support/preferences.toml")).unwrap(),
        b"saved explicit settings"
    );
    let parent = original.parent().unwrap();
    fs::copy(
        parent.join("runtime-4.machine.json"),
        disks.default_machine_record_path(),
    )
    .unwrap();
    assert_eq!(disks.default_disk_path(), original);
    migrate_4_to_5(&disks, &archive, &tools, &SetupControl::default()).unwrap();
    assert_eq!(disks.default_disk_path(), migrated);
    // A source modified after rollback must not reuse the prepared copy.
    fs::copy(
        parent.join("runtime-4.machine.json"),
        disks.default_machine_record_path(),
    )
    .unwrap();
    let marker = work.path().join("new-marker");
    fs::write(&marker, "changed since snapshot").unwrap();
    assert!(
        Command::new(&tools.debugfs)
            .args(["-w", "-R"])
            .arg(format!("write {} /home/limen/later-save", marker.display()))
            .arg(&original)
            .status()
            .unwrap()
            .success()
    );
    assert!(migrate_4_to_5(&disks, &archive, &tools, &SetupControl::default()).is_err());
    assert_eq!(
        disks.recorded_runtime_version().unwrap().as_deref(),
        Some("4")
    );
}

#[test]
#[ignore = "requires pinned native ext4 tools and disposable build/results root"]
fn cancelled_migration_does_not_publish_or_change_the_original() {
    let (_work, disks, archive, tools) = fixture();
    let disk = disks.default_disk_path();
    let before = fs::read(&disk).unwrap();
    let control = SetupControl::default();
    control.cancel();
    assert!(migrate_4_to_5(&disks, &archive, &tools, &control).is_err());
    assert_eq!(fs::read(&disk).unwrap(), before);
    assert_eq!(
        disks.recorded_runtime_version().unwrap().as_deref(),
        Some("4")
    );
    assert!(!disk.parent().unwrap().join("runtime-5.ext4").exists());
}

#[test]
#[ignore = "requires pinned native ext4 tools and disposable build/results root"]
fn migration_rejects_prepared_symlink_and_unsafe_guest_ancestor() {
    let (_work, disks, archive, tools) = fixture();
    let original = disks.default_disk_path();
    let destination = original.parent().unwrap().join("runtime-5.ext4");
    symlink("missing.ext4", &destination).unwrap();
    assert!(migrate_4_to_5(&disks, &archive, &tools, &SetupControl::default()).is_err());
    fs::remove_file(&destination).unwrap();
    // /usr/local isn't part of this small fixture. A redirected ancestor
    // must never allow writes into a user's home directory.
    let output = Command::new(&tools.debugfs)
        .args(["-w", "-R", "symlink /usr/local /home/limen"])
        .arg(&original)
        .output()
        .unwrap();
    assert!(output.status.success());
    let before = fs::read(&original).unwrap();
    assert!(migrate_4_to_5(&disks, &archive, &tools, &SetupControl::default()).is_err());
    assert_eq!(fs::read(&original).unwrap(), before);
    assert_eq!(
        disks.recorded_runtime_version().unwrap().as_deref(),
        Some("4")
    );
    assert!(!destination.exists());
}
