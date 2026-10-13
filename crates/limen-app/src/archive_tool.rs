//! Run the system tar with the app's signed decompressor on its search path.
//!
//! macOS bsdtar launches `zstd` as a child for `.tar.zst` archives. Finder does
//! not inherit a Homebrew PATH, so a build that works from Terminal can fail
//! before the first guest boot. The bundled `Contents/MacOS/zstd` is found first;
//! development tests can still use their normal PATH.

use anyhow::{Context, Result};
use std::{env, iter, process::Command};

pub(crate) fn tar_command() -> Result<Command> {
    let executable = env::current_exe().context("could not locate Limen's host tools")?;
    let executable_dir = executable
        .parent()
        .context("Limen executable has no containing directory")?;
    let inherited = env::var_os("PATH").unwrap_or_default();
    let search_path = env::join_paths(
        iter::once(executable_dir.to_path_buf()).chain(env::split_paths(&inherited)),
    )
    .context("could not form the runtime extractor search path")?;
    let mut command = Command::new("/usr/bin/tar");
    command.env("PATH", search_path);
    Ok(command)
}
