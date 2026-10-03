#![cfg(target_os = "macos")]

use asterion_app::{
    disk_store::DiskStore,
    runtime_migration::{MigrationTools, migrate_4_to_5},
    setup_control::SetupControl,
};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{TempDir, tempdir_in};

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
            "opt/asterion/zink",
            "opt/asterion/proton",
            "usr/sbin",
            "home/limen",
            "var/lib/asterion/proton-prefix/pfx/drive_c/users/steamuser",
        ] {
            fs::create_dir_all(tree.join(path)).unwrap();
        }
        fs::write(tree.join("opt/asterion/proton/proton"), id).unwrap();
        fs::write(tree.join("opt/asterion/zink/driver"), id).unwrap();
        fs::write(tree.join("usr/sbin/asterion-runtime-init"), id).unwrap();
        if id == "new" {
            fs::create_dir_all(tree.join("usr/local/bin")).unwrap();
            fs::write(tree.join("usr/local/bin/asterion-test"), "new utility").unwrap();
        }
        fs::write(tree.join("home/limen/save"), "personal save").unwrap();
        fs::write(
            tree.join("var/lib/asterion/proton-prefix/pfx/drive_c/users/steamuser/prefix-marker"),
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
    assert_eq!(
        cat(&tools, &migrated, "/opt/asterion/proton/proton"),
        b"new"
    );
    assert_eq!(cat(&tools, &migrated, "/home/limen/save"), b"personal save");
    assert_eq!(
        cat(&tools, &migrated, "/home/limen/.settings"),
        b"custom settings"
    );
    assert_eq!(
        cat(
            &tools,
            &migrated,
            "/var/lib/asterion/proton-prefix/pfx/drive_c/users/steamuser/prefix-marker"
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
