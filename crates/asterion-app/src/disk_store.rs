//! Safe ownership of the app's one mutable default guest disk.
//!
//! This module deliberately knows nothing about a running VM. Callers must
//! serialize lifecycle transitions before preparing a disk; this service only
//! creates the first clone or returns an existing regular file unchanged.

use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;

/// Result of preparing the one app-owned default machine disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedDisk {
    Created(PathBuf),
    Existing(PathBuf),
}

/// Mutable-disk location owned by the native app controller.
#[derive(Debug, Clone)]
pub struct DiskStore {
    root: PathBuf,
}

impl DiskStore {
    /// Create a store below an absolute Application Support root.
    ///
    /// # Errors
    ///
    /// Returns an error for a relative root, which would risk placing mutable
    /// state beside a bundle or in an arbitrary working directory.
    pub fn new(root: PathBuf) -> Result<Self> {
        if !root.is_absolute() {
            bail!(
                "Application Support root must be absolute: {}",
                root.display()
            );
        }
        Ok(Self { root })
    }

    #[must_use]
    pub fn default_disk_path(&self) -> PathBuf {
        self.root.join("machines/default/runtime.ext4")
    }

    /// Clone the immutable seed once, or leave a prior user disk untouched.
    ///
    /// The fast path requests an APFS copy-on-write clone through macOS `cp`.
    /// If cloning is unavailable, it falls back to a regular private copy; in
    /// either case `persist_noclobber` prevents a concurrent first launch from
    /// replacing an existing disk.
    ///
    /// # Errors
    ///
    /// Returns an error without altering an existing destination disk when the
    /// seed is invalid, the destination is not a regular file, or cloning/copy
    /// cannot complete.
    pub fn prepare_default_disk(&self, seed: &Path) -> Result<PreparedDisk> {
        validate_disk(seed, "immutable guest seed")?;
        let destination = self.default_disk_path();
        if let Some(existing) = existing_disk(&destination)? {
            return Ok(PreparedDisk::Existing(existing));
        }
        let parent = destination
            .parent()
            .context("the app-owned default disk path has no parent")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create disk directory {}", parent.display()))?;
        let temporary = NamedTempFile::new_in(parent).with_context(|| {
            format!(
                "could not allocate a temporary disk in {}",
                parent.display()
            )
        })?;
        clone_or_copy(seed, temporary.path())?;
        validate_disk(temporary.path(), "prepared guest disk")?;
        match temporary.persist_noclobber(&destination) {
            Ok(_) => Ok(PreparedDisk::Created(destination)),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = existing_disk(&destination)?.context(
                    "another launch created an invalid default disk while this clone was prepared",
                )?;
                Ok(PreparedDisk::Existing(existing))
            }
            Err(error) => Err(error.error).with_context(|| {
                format!(
                    "could not atomically install prepared guest disk at {}",
                    destination.display()
                )
            }),
        }
    }
}

fn existing_disk(path: &Path) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            bail!(
                "refusing symlink as app-owned guest disk: {}",
                path.display()
            );
        }
        Ok(metadata) if metadata.is_file() => {
            validate_disk(path, "existing guest disk")?;
            Ok(Some(path.to_owned()))
        }
        Ok(_) => bail!(
            "app-owned guest disk is not a regular file: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(error).with_context(|| format!("could not inspect disk {}", path.display()))
        }
    }
}

fn validate_disk(path: &Path, label: &str) -> Result<()> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("could not read {label} at {}", path.display()))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() % 512 != 0 {
        bail!(
            "{label} is not a non-empty sector-aligned regular file: {}",
            path.display()
        );
    }
    Ok(())
}

fn clone_or_copy(source: &Path, destination: &Path) -> Result<()> {
    let output = Command::new("/bin/cp")
        .arg("-c")
        .arg(source)
        .arg(destination)
        .output()
        .context("could not request an APFS copy-on-write guest-disk clone")?;
    if output.status.success() {
        return Ok(());
    }
    fs::copy(source, destination).with_context(|| {
        format!(
            "APFS clone failed ({}) and regular guest-disk copy also failed",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_disk(path: &Path, marker: u8) {
        fs::write(path, vec![marker; 512]).unwrap();
    }

    #[test]
    fn creates_once_then_preserves_the_existing_user_disk() {
        let directory = tempdir().unwrap();
        let seed = directory.path().join("seed.ext4");
        write_disk(&seed, 7);
        let store = DiskStore::new(directory.path().join("Application Support")).unwrap();
        let disk = store.default_disk_path();
        assert_eq!(
            store.prepare_default_disk(&seed).unwrap(),
            PreparedDisk::Created(disk.clone())
        );
        assert_eq!(fs::read(&disk).unwrap(), vec![7; 512]);
        write_disk(&disk, 9);
        assert_eq!(
            store.prepare_default_disk(&seed).unwrap(),
            PreparedDisk::Existing(disk.clone())
        );
        assert_eq!(fs::read(&disk).unwrap(), vec![9; 512]);
        assert_eq!(fs::read(seed).unwrap(), vec![7; 512]);
    }

    #[test]
    fn refuses_a_symlink_in_place_of_the_user_disk() {
        use std::os::unix::fs::symlink;

        let directory = tempdir().unwrap();
        let seed = directory.path().join("seed.ext4");
        write_disk(&seed, 7);
        let store = DiskStore::new(directory.path().join("Application Support")).unwrap();
        let disk = store.default_disk_path();
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        symlink(&seed, &disk).unwrap();
        assert!(store.prepare_default_disk(&seed).is_err());
    }
}
