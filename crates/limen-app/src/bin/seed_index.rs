//! Build-time tool: write the file index for a sealed runtime seed image.
//!
//! `limen-seed-index --image runtime-root.ext4 --seed-archive
//! runtime-root.ext4.tar.zst --debugfs PATH --e2fsck PATH --output FILE`
//!
//! The index lets an installed app update a runtime in place without
//! unpacking the seed; see `limen_app::runtime_migration::write_seed_index`.
//! `zstd` is taken from this executable's own directory, then the system
//! directories, as in the app.
//!
//! `limen-seed-index --print-ownership-policy` prints the policy an index
//! made by this build records, so a cached index made for other paths is
//! made again.

use anyhow::{Context, Result, bail};
use limen_app::{
    runtime_migration::{MigrationTools, ownership_policy, write_seed_index},
    setup_control::SetupControl,
};
use std::{collections::BTreeMap, path::PathBuf};

fn main() -> Result<()> {
    if std::env::args_os().skip(1).eq(["--print-ownership-policy"]) {
        println!("{}", ownership_policy());
        return Ok(());
    }
    let mut values: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut arguments = std::env::args_os().skip(1);
    while let Some(flag) = arguments.next() {
        let flag = flag.to_string_lossy().into_owned();
        if ![
            "--image",
            "--seed-archive",
            "--debugfs",
            "--e2fsck",
            "--output",
        ]
        .contains(&flag.as_str())
        {
            bail!("unknown argument {flag}");
        }
        let value = arguments
            .next()
            .with_context(|| format!("{flag} needs a path"))?;
        if values.insert(flag.clone(), PathBuf::from(value)).is_some() {
            bail!("{flag} given twice");
        }
    }
    let path = |flag: &str| {
        values
            .get(flag)
            .cloned()
            .with_context(|| format!("missing {flag}"))
    };
    let tools = MigrationTools {
        debugfs: path("--debugfs")?,
        e2fsck: path("--e2fsck")?,
    };
    let output = path("--output")?;
    let (entries, checked) = write_seed_index(
        &tools,
        &path("--image")?,
        &path("--seed-archive")?,
        &output,
        &SetupControl::default(),
    )?;
    println!(
        "seed index: {entries} entries, {checked} files verified out of the compressed seed, {} bytes at {}",
        std::fs::metadata(&output)?.len(),
        output.display()
    );
    Ok(())
}
