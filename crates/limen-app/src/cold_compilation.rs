//! Warframe's explicit draw-omission experiment. No global player setting.
use crate::settings_model::GraphicsOptionSetting;
use anyhow::{Context, Result, ensure};
use limen_core::{
    ColdDrawMode, ColdDrawPolicy, PreferencesStore, TitleGraphicsOverrides, TitlePreferences,
};
use std::{fs, io::Write, path::Path};

pub const POLICY_FILE: &str = "cold-scene-effects.txt";
pub const OPTION_IDS: [&str; 3] = [
    "cold-scene-effects",
    "cold-scene-wait",
    "cold-scene-protect",
];
const WAITS: [u8; 8] = [0, 1, 2, 5, 10, 16, 33, 100];

pub fn settings(title: Option<&str>, policy: ColdDrawPolicy) -> Vec<GraphicsOptionSetting> {
    let row = |id: &str, label: &str, description: &str, values: Vec<String>, selected_index| {
        GraphicsOptionSetting {
            id: id.into(),
            label: label.into(),
            description: description.into(),
            values,
            selected_index,
            supported: title == Some("steam-230410"),
            restart_required: false,
        }
    };
    vec![
        row(
            OPTION_IDS[0],
            "Cold-scene effects",
            "Effects may be briefly missing.",
            ["Off", "Skip until ready", "Wait briefly, then skip"]
                .map(str::to_owned)
                .to_vec(),
            match policy.mode {
                ColdDrawMode::Off => 0,
                ColdDrawMode::SkipUntilReady => 1,
                ColdDrawMode::Bounded => 2,
            },
        ),
        row(
            OPTION_IDS[1],
            "Wait limit",
            "Only applies when waiting briefly before skipping.",
            WAITS.iter().map(|n| format!("{n} ms")).collect(),
            WAITS.iter().position(|n| *n == policy.wait_ms).unwrap_or(4),
        ),
        row(
            OPTION_IDS[2],
            "Protect one-off effects",
            "Wait for effects whose targets haven't appeared in two frames.",
            ["Off", "On"].map(str::to_owned).to_vec(),
            usize::from(policy.repeated_targets_only),
        ),
    ]
}

/// # Errors
/// Rejects other games, invalid values and damaged preferences before saving.
pub fn save(store: &PreferencesStore, title_id: &str, option: &str, index: usize) -> Result<()> {
    ensure!(
        title_id == "steam-230410",
        "This experiment is available for Warframe only."
    );
    let mut title = store.load_title(title_id)?.unwrap_or(TitlePreferences {
        schema_version: 1,
        title_id: title_id.into(),
        graphics: TitleGraphicsOverrides::default(),
    });
    ensure!(
        title.title_id == title_id,
        "title preference identity mismatch"
    );
    match option {
        "cold-scene-effects" => {
            title.graphics.cold_draws.mode = match index {
                0 => ColdDrawMode::Off,
                1 => ColdDrawMode::SkipUntilReady,
                2 => ColdDrawMode::Bounded,
                _ => anyhow::bail!("Choose a cold-scene effects option."),
            }
        }
        "cold-scene-wait" => {
            title.graphics.cold_draws.wait_ms =
                *WAITS.get(index).context("Choose a wait limit.")?;
        }
        "cold-scene-protect" if index <= 1 => {
            title.graphics.cold_draws.repeated_targets_only = index == 1;
        }
        _ => anyhow::bail!("Choose a cold-scene effects option."),
    }
    store.save_title(&title)?;
    Ok(())
}

/// Publish a data-only policy consumed at the next Warframe device creation.
/// # Errors
/// Returns preference, validation or atomic-publication failures.
pub fn publish(root: &Path, disk: &Path) -> Result<()> {
    let store = PreferencesStore::new(root.to_owned())?;
    let policy = store
        .load_title("steam-230410")?
        .map(|t| t.graphics.cold_draws)
        .unwrap_or_default();
    let dir = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    writeln!(
        file,
        "Warframe.x64.exe {} {} {}",
        policy.mode.driver_value(),
        policy.wait_ms,
        if policy.repeated_targets_only { 2 } else { 0 }
    )?;
    file.as_file().sync_all()?;
    file.persist(dir.join(POLICY_FILE)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warframe_opt_in_is_persisted_published_and_reset_without_other_games() {
        let temp = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temp.path().to_owned()).unwrap();
        assert!(save(&store, "steam-480", OPTION_IDS[0], 1).is_err());
        assert!(save(&store, "steam-230410", OPTION_IDS[0], 3).is_err());
        save(&store, "steam-230410", OPTION_IDS[0], 2).unwrap();
        save(&store, "steam-230410", OPTION_IDS[2], 1).unwrap();
        let disk = temp.path().join("machines/default/runtime.ext4");
        publish(temp.path(), &disk).unwrap();
        let path = crate::vm_service::guest_settings_dir(&disk).join(POLICY_FILE);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "Warframe.x64.exe bounded 10 2\n"
        );
        assert_eq!(
            settings(Some("steam-230410"), ColdDrawPolicy::default())[0].selected_index,
            0
        );
        store.remove_title("steam-230410").unwrap();
        publish(temp.path(), &disk).unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "Warframe.x64.exe off 10 0\n"
        );
        assert!(store.load_title("steam-480").unwrap().is_none());
    }
}
