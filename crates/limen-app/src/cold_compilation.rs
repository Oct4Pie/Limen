//! Warframe's explicit preparation and draw-omission experiments.
use crate::settings_model::GraphicsOptionSetting;
use anyhow::{Context, Result, ensure};
use limen_core::{
    BackgroundShaderMode, ColdDrawMode, ColdDrawPolicy, PreferencesStore, TitleGraphicsOverrides,
    TitlePreferences,
};
use std::{fs, io::Write, path::Path};

#[must_use]
pub fn environment(disk: &Path) -> [(std::ffi::OsString, std::ffi::OsString); 2] {
    let settings = crate::vm_service::guest_settings_dir(disk);
    [
        ("LIMEN_KK_DRAW_POLICY_FILE", POLICY_FILE),
        ("LIMEN_KK_GPL_POLICY_FILE", GPL_POLICY_FILE),
    ]
    .map(|(key, file)| (key.into(), settings.join(file).into_os_string()))
}

pub const POLICY_FILE: &str = "cold-scene-effects.txt";
pub const GPL_POLICY_FILE: &str = "shader-preparation.txt";
pub const OPTION_IDS: [&str; 5] = [
    "cold-scene-effects",
    "cold-scene-wait",
    "cold-scene-protect",
    "background-shader-preparation",
    "cold-scene-occlusion",
];
const WAITS: [u8; 8] = [0, 1, 2, 5, 10, 16, 33, 100];

pub fn settings(
    title: Option<&str>,
    policy: ColdDrawPolicy,
    background: BackgroundShaderMode,
) -> Vec<GraphicsOptionSetting> {
    let row = |id: &str, label: &str, description: &str, values: Vec<String>, selected_index| {
        GraphicsOptionSetting {
            id: id.into(),
            label: label.into(),
            description: description.into(),
            values,
            selected_index,
            supported: title == Some("steam-230410"),
            restart_required: id == "cold-scene-occlusion",
        }
    };
    vec![
        row(
            OPTION_IDS[3],
            "Background shader preparation",
            "Experimental; may increase pauses. Restart the game after changing.",
            ["Off", "On", "Auto"].map(str::to_owned).to_vec(),
            match background {
                BackgroundShaderMode::Off => 0,
                BackgroundShaderMode::On => 1,
                BackgroundShaderMode::Auto => 2,
            },
        ),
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
        row(
            OPTION_IDS[4],
            "Skip visibility-tested effects",
            "Reduce cold-scene pauses. Objects may briefly disappear while effects prepare.",
            ["Off", "On"].map(str::to_owned).to_vec(),
            usize::from(policy.skip_occlusion),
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
        "background-shader-preparation" if index <= 2 => {
            title.graphics.background_shaders = index != 0;
            title.graphics.background_shader_mode = Some(match index {
                1 => BackgroundShaderMode::On,
                2 => BackgroundShaderMode::Auto,
                _ => BackgroundShaderMode::Off,
            });
        }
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
        "cold-scene-occlusion" if index <= 1 => {
            title.graphics.cold_draws.skip_occlusion = index == 1;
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
    let title = store.load_title("steam-230410")?;
    let policy = title
        .as_ref()
        .map(|t| t.graphics.cold_draws)
        .unwrap_or_default();
    let background = title
        .map(|t| t.graphics.shader_preparation())
        .unwrap_or_default();
    let dir = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    writeln!(
        file,
        "Warframe.x64.exe {} {} {} {}",
        policy.mode.driver_value(),
        policy.wait_ms,
        if policy.repeated_targets_only { 2 } else { 0 },
        u8::from(policy.skip_occlusion)
    )?;
    file.as_file().sync_all()?;
    file.persist(dir.join(POLICY_FILE)).map_err(|e| e.error)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    writeln!(
        file,
        "Warframe.x64.exe {}",
        if background == BackgroundShaderMode::Off {
            "off"
        } else {
            "on"
        }
    )?;
    file.as_file().sync_all()?;
    file.persist(dir.join(GPL_POLICY_FILE))
        .map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auto_preparation_preserves_legacy_on_and_is_title_local() {
        let legacy: TitleGraphicsOverrides =
            serde_json::from_str(r#"{"background_shaders":true}"#).unwrap();
        assert_eq!(legacy.shader_preparation(), BackgroundShaderMode::On);
        let temp = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temp.path().to_owned()).unwrap();
        save(&store, "steam-230410", OPTION_IDS[3], 2).unwrap();
        let title = store.load_title("steam-230410").unwrap().unwrap();
        assert_eq!(
            title.graphics.shader_preparation(),
            BackgroundShaderMode::Auto
        );
        assert!(save(&store, "steam-480", OPTION_IDS[3], 2).is_err());
        let disk = temp.path().join("machines/default/runtime.ext4");
        publish(temp.path(), &disk).unwrap();
        assert_eq!(
            fs::read_to_string(crate::vm_service::guest_settings_dir(&disk).join(GPL_POLICY_FILE))
                .unwrap(),
            "Warframe.x64.exe on\n"
        );
    }
    #[test]
    fn warframe_opt_in_is_persisted_published_and_reset_without_other_games() {
        let temp = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temp.path().to_owned()).unwrap();
        assert!(save(&store, "steam-480", OPTION_IDS[0], 1).is_err());
        assert!(save(&store, "steam-230410", OPTION_IDS[0], 3).is_err());
        save(&store, "steam-230410", OPTION_IDS[0], 2).unwrap();
        save(&store, "steam-230410", OPTION_IDS[2], 1).unwrap();
        save(&store, "steam-230410", OPTION_IDS[3], 1).unwrap();
        save(&store, "steam-230410", OPTION_IDS[4], 1).unwrap();
        assert!(save(&store, "steam-480", OPTION_IDS[4], 1).is_err());
        let disk = temp.path().join("machines/default/runtime.ext4");
        publish(temp.path(), &disk).unwrap();
        let path = crate::vm_service::guest_settings_dir(&disk).join(POLICY_FILE);
        let gpl_path = crate::vm_service::guest_settings_dir(&disk).join(GPL_POLICY_FILE);
        let launch_environment = environment(&disk);
        assert_eq!(launch_environment[1].0, "LIMEN_KK_GPL_POLICY_FILE");
        assert_eq!(launch_environment[1].1, gpl_path.as_os_str());
        assert_eq!(
            fs::read_to_string(&gpl_path).unwrap(),
            "Warframe.x64.exe on\n"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "Warframe.x64.exe bounded 10 2 1\n"
        );
        assert_eq!(
            settings(
                Some("steam-230410"),
                ColdDrawPolicy::default(),
                BackgroundShaderMode::Off
            )[1]
            .selected_index,
            0
        );
        store.remove_title("steam-230410").unwrap();
        publish(temp.path(), &disk).unwrap();
        assert_eq!(
            fs::read_to_string(&gpl_path).unwrap(),
            "Warframe.x64.exe off\n"
        );
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "Warframe.x64.exe off 10 0 0\n"
        );
        assert!(store.load_title("steam-480").unwrap().is_none());
    }
}
