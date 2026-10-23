//! Complete atomic launch policies in the existing read-only Settings share.
use anyhow::{Context, Result, bail};
use limen_core::{
    AppPreferences, GraphicsCatalogue, GraphicsOptionValue, PreferencesStore,
    resolve_graphics_preferences,
};
use serde::Serialize;
use std::{collections::BTreeMap, fs, io::Write, path::Path};

pub const TITLE_ROUTES_FILE: &str = "graphics-title-routes.json";

#[derive(Serialize)]
struct Snapshot {
    schema_version: u8,
    generation: u64,
    lane: String,
    profiles: BTreeMap<String, String>,
    route_states: BTreeMap<String, crate::vm_service::ApiRouteState>,
    compatibility_options: BTreeMap<String, GraphicsOptionValue>,
    titles: BTreeMap<String, TitleRoute>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum TitleRoute {
    Profiles {
        profiles: BTreeMap<String, String>,
        route_states: BTreeMap<String, crate::vm_service::ApiRouteState>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        compatibility_options: BTreeMap<String, GraphicsOptionValue>,
    },
    Rejected {
        error: String,
    },
}

fn profiles(
    catalogue: &GraphicsCatalogue,
    preferences: &AppPreferences,
    lane: &str,
) -> BTreeMap<String, String> {
    crate::vm_service::api_profiles(catalogue, preferences, lane)
        .into_iter()
        .map(|(api, stack)| {
            (
                format!("LIMEN_API_{}_PROFILE", api.to_ascii_uppercase()),
                stack.map_or_else(String::new, |stack| stack.graphics_profile.clone()),
            )
        })
        .collect()
}

fn canonical_app_id(title: &str) -> Option<&str> {
    let id = title.strip_prefix("steam-")?;
    let number = id.parse::<u32>().ok()?;
    (number != 0 && number.to_string() == id).then_some(id)
}

fn title_route(
    store: &PreferencesStore,
    title_id: &str,
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    lane: &str,
) -> Result<Option<TitleRoute>> {
    let path = store.title_preferences_path(title_id)?;
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        anyhow::ensure!(
            metadata.file_type().is_file() && metadata.len() <= 64 * 1024,
            "title preferences must be a regular file no larger than 64 KiB"
        );
    }
    let Some(title) = store.load_title(title_id)? else {
        return Ok(None);
    };
    anyhow::ensure!(
        title.title_id == title_id,
        "title preference identity doesn't match its directory"
    );
    for option in title.graphics.option_values.keys() {
        if !matches!(
            option.as_str(),
            "reported-gpu" | "d3d12-shader-model-66" | "d3d12-claimed-feature-level"
        ) {
            bail!(
                "Steam launches don't support per-title host rendering option {option:?}. Set it globally."
            );
        }
    }
    if title.graphics.stack.is_none() && title.graphics.option_values.is_empty() {
        return Ok(None);
    }
    // The shared resolver validates the stored types and catalogue values.
    let resolved = resolve_graphics_preferences(catalogue, app, Some(&title))?;
    let mut effective = app.clone();
    if title.graphics.stack.is_some() {
        let stack = catalogue
            .stacks
            .iter()
            .find(|stack| stack.id == resolved.stack)
            .context("unknown title stack")?;
        anyhow::ensure!(stack.launchable, "title graphics stack isn't implemented");
        crate::vm_service::validate_desktop_stack(app, stack, catalogue)?;
        effective.graphics.launch_override = Some(resolved.stack);
    }
    // An option-only record keeps every global per-API route. Only explicit
    // title values travel; absent values continue to inherit session settings.
    Ok(Some(TitleRoute::Profiles {
        profiles: profiles(catalogue, &effective, lane),
        route_states: crate::vm_service::api_route_states(catalogue, &effective, lane),
        compatibility_options: title.graphics.option_values,
    }))
}

fn title_overrides(
    store: &PreferencesStore,
    catalogue: &GraphicsCatalogue,
    app: &limen_core::AppPreferences,
    lane: &str,
) -> Result<BTreeMap<String, TitleRoute>> {
    let mut titles = BTreeMap::new();
    let games = store.titles_directory();
    if games.exists() {
        anyhow::ensure!(
            fs::symlink_metadata(&games)?.file_type().is_dir(),
            "title preference root isn't a regular directory"
        );
        for entry in fs::read_dir(games)? {
            let entry = entry?;
            let title = entry.file_name();
            let Some(title) = title.to_str() else {
                continue;
            };
            let Some(app_id) = canonical_app_id(title) else {
                continue;
            };
            let route = if entry.file_type()?.is_dir() {
                match title_route(store, title, catalogue, app, lane) {
                    Ok(Some(route)) => route,
                    Ok(None) => continue,
                    Err(error) => TitleRoute::Rejected {
                        error: format!("{error:#}"),
                    },
                }
            } else {
                TitleRoute::Rejected {
                    error: "title preference directory isn't a regular directory".into(),
                }
            };
            titles.insert(app_id.into(), route);
        }
    }
    Ok(titles)
}

/// Publish global routes plus all saved Steam overrides as one complete file.
/// Invalid title records reject that title's launch, never select another route.
///
/// # Errors
/// Returns an error on invalid global preferences or snapshot I/O failure.
pub fn publish(data_root: &Path, disk: &Path) -> Result<crate::vm_service::LiveRoutes> {
    use crate::vm_service::{GRAPHICS_ROUTES_FILE, LiveRoutes, guest_settings_dir};
    let store = PreferencesStore::new(data_root.to_owned())?;
    let app = store.load_app()?;
    let dir = guest_settings_dir(disk);
    let Ok(current) = fs::read_to_string(dir.join(GRAPHICS_ROUTES_FILE)) else {
        return Ok(LiveRoutes::NeedsRestart);
    };
    if !current
        .lines()
        .any(|line| line == format!("# desktop={:?}", app.graphics.desktop))
    {
        return Ok(LiveRoutes::NeedsRestart);
    }
    let lane = current
        .lines()
        .find_map(|line| line.strip_prefix("# lane="))
        .context("running routes have no Vulkan lane")?;
    let catalogue =
        GraphicsCatalogue::from_toml(include_str!("../../../config/graphics-catalogue.toml"))?;
    let resolved = resolve_graphics_preferences(&catalogue, &app, None)?;
    let stack = catalogue
        .stacks
        .iter()
        .find(|stack| stack.id == resolved.stack)
        .context("unknown global graphics stack")?;
    limen_core::resolve_session_host_vulkan_lane(&catalogue, &app, stack)?;
    crate::vm_service::validate_desktop_stack(&app, stack, &catalogue)?;
    let destination = dir.join(TITLE_ROUTES_FILE);
    let current_snapshot = match fs::read(&destination) {
        Ok(raw) => Some(raw),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let generation = current_snapshot
        .as_ref()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(raw).ok())
        .and_then(|value| value["generation"].as_u64())
        .unwrap_or(0);
    // Carry explicit defaults as well as overrides: a live change to actual/off
    // must clear a spoof inherited from the boot environment.
    let mut compatibility_options = BTreeMap::from([
        (
            "reported-gpu".to_owned(),
            GraphicsOptionValue::Choice("actual".into()),
        ),
        (
            "d3d12-shader-model-66".to_owned(),
            GraphicsOptionValue::Boolean(false),
        ),
        (
            "d3d12-claimed-feature-level".to_owned(),
            GraphicsOptionValue::Choice("actual".into()),
        ),
    ]);
    compatibility_options.extend(resolved.option_values.into_iter().filter(|(id, _)| {
        matches!(
            id.as_str(),
            "reported-gpu" | "d3d12-shader-model-66" | "d3d12-claimed-feature-level"
        )
    }));
    let mut snapshot = Snapshot {
        schema_version: 3,
        generation,
        lane: lane.to_owned(),
        profiles: profiles(&catalogue, &app, lane),
        route_states: crate::vm_service::api_route_states(&catalogue, &app, lane),
        compatibility_options,
        titles: BTreeMap::new(),
    };
    snapshot.titles = title_overrides(&store, &catalogue, &app, lane)?;
    if current_snapshot
        .as_ref()
        .is_some_and(|old| serde_json::to_vec_pretty(&snapshot).is_ok_and(|source| *old == source))
    {
        return Ok(LiveRoutes::Unchanged);
    }
    snapshot.generation = generation
        .checked_add(1)
        .context("graphics policy generation exhausted")?;
    let source = serde_json::to_vec_pretty(&snapshot)?;
    // All validation and fallible preparation precede the single publication.
    let directory = fs::File::open(&dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(&dir)?;
    temporary.write_all(&source)?;
    temporary
        .as_file()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .map_err(|error| error.error)?;
    if let Err(error) = directory.sync_all() {
        // Rename already delivered the complete generation. Do not report that
        // the running guest retained the old one after a durability warning.
        eprintln!("graphics policy published, but directory sync failed: {error}");
    }
    Ok(LiveRoutes::Applied)
}

/// Publish a Library edit and surface that selected title's rejection to Cocoa.
///
/// # Errors
/// Returns the rejected title's reason or a snapshot publication error.
pub fn publish_selected(
    data_root: &Path,
    disk: &Path,
    title_id: &str,
) -> Result<crate::vm_service::LiveRoutes> {
    let app_id = canonical_app_id(title_id)
        .context("Steam route delivery requires a canonical Steam title ID")?;
    let delivery = publish(data_root, disk)?;
    if delivery != crate::vm_service::LiveRoutes::NeedsRestart {
        let snapshot: serde_json::Value = serde_json::from_slice(&fs::read(
            crate::vm_service::guest_settings_dir(disk).join(TITLE_ROUTES_FILE),
        )?)?;
        if let Some(error) = snapshot["titles"][app_id]["error"].as_str() {
            bail!("The choice was saved but this title cannot launch: {error}");
        }
    }
    Ok(delivery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm_service::{GRAPHICS_ROUTES_FILE, LiveRoutes, guest_settings_dir};
    use limen_core::{DesktopProfile, TitleGraphicsOverrides, TitlePreferences};

    #[test]
    fn steam_snapshot_applies_override_and_live_revert_without_changing_global_routes() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(limen_core::GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4"); // Never opened or mounted.
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let global = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &global).unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-12210".into(),
                graphics: TitleGraphicsOverrides {
                    stack: Some("dxvk-kosmickrisp".into()),
                    ..TitleGraphicsOverrides::default()
                },
            })
            .unwrap();
        assert_eq!(publish(root.path(), &disk).unwrap(), LiveRoutes::Applied);
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"]["12210"]["profiles"]["LIMEN_API_D3D11_PROFILE"],
            "dxvk-kosmickrisp"
        );
        assert_eq!(
            snapshot["profiles"]["LIMEN_API_D3D11_PROFILE"],
            "dxvk-moltenvk"
        );
        assert_eq!(snapshot["schema_version"], 3);
        assert_eq!(snapshot["generation"], 1);
        assert_eq!(snapshot["lane"], "kosmickrisp");
        assert_eq!(
            snapshot["route_states"]["LIMEN_API_D3D11_PROFILE"]["state"],
            "selected"
        );
        // Older preferences inherited D3D8–10 from D3D11. A catalogue blocker
        // now travels as a denial and reason, not an empty value to default.
        for api in ["D3D8", "D3D9", "D3D10"] {
            let key = format!("LIMEN_API_{api}_PROFILE");
            assert_eq!(snapshot["profiles"][&key], "");
            assert_eq!(snapshot["route_states"][&key]["state"], "unsupported");
            assert!(
                snapshot["route_states"][&key]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("MoltenVK")
            );
        }
        assert_eq!(
            snapshot["route_states"]["LIMEN_API_OPENGL_PROFILE"]["state"],
            "inherited"
        );
        assert_eq!(publish(root.path(), &disk).unwrap(), LiveRoutes::Unchanged);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            global
        );
        store.remove_title("steam-12210").unwrap();
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert!(snapshot["titles"].as_object().unwrap().is_empty());
        assert_eq!(snapshot["generation"], 2);
        let mut changed = app;
        changed.graphics.desktop = DesktopProfile::VirglCgl;
        store.save_app(&changed).unwrap();
        assert_eq!(
            publish(root.path(), &disk).unwrap(),
            LiveRoutes::NeedsRestart
        );
    }

    #[test]
    fn steam_title_compatibility_options_do_not_require_a_stack_or_change_session_defaults() {
        use limen_core::{GraphicsApiFamily, GraphicsOptionValue};

        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        app.graphics.option_values.insert(
            "reported-gpu".into(),
            GraphicsOptionValue::Choice("amd-rx-6800".into()),
        );
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let global = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &global).unwrap();
        let mut title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-7".into(),
            graphics: TitleGraphicsOverrides {
                stack: None,
                option_values: BTreeMap::from([
                    (
                        "reported-gpu".into(),
                        GraphicsOptionValue::Choice("actual".into()),
                    ),
                    (
                        "d3d12-shader-model-66".into(),
                        GraphicsOptionValue::Boolean(false),
                    ),
                    (
                        "d3d12-claimed-feature-level".into(),
                        GraphicsOptionValue::Choice("12_1".into()),
                    ),
                ]),
            },
        };
        store.save_title(&title).unwrap();
        publish_selected(root.path(), &disk, "steam-7").unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(snapshot["schema_version"], 3);
        assert_eq!(
            snapshot["compatibility_options"]["reported-gpu"],
            "amd-rx-6800"
        );
        assert_eq!(
            snapshot["compatibility_options"]["d3d12-shader-model-66"],
            false
        );
        assert_eq!(
            snapshot["compatibility_options"]["d3d12-claimed-feature-level"],
            "actual"
        );
        let selected = &snapshot["titles"]["7"];
        assert_eq!(selected["profiles"], snapshot["profiles"]);
        assert_eq!(selected["compatibility_options"]["reported-gpu"], "actual");
        assert_eq!(
            selected["compatibility_options"]["d3d12-shader-model-66"],
            false
        );
        assert_eq!(
            selected["compatibility_options"]["d3d12-claimed-feature-level"],
            "12_1"
        );
        assert_eq!(store.load_app().unwrap(), app);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            global
        );

        // Per-title process options cannot smuggle a session renderer setting
        // through this launch-only delivery path.
        title.title_id = "steam-8".into();
        title
            .graphics
            .option_values
            .insert("drawable-count".into(), GraphicsOptionValue::Integer(3));
        store.save_title(&title).unwrap();
        assert!(publish_selected(root.path(), &disk, "steam-8").is_err());
        store.remove_title("steam-7").unwrap();
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(snapshot["schema_version"], 3);
        assert!(snapshot["titles"]["7"].is_null());
        assert!(snapshot["titles"]["8"]["error"].is_string());
    }

    #[test]
    fn invalid_or_failed_policy_preparation_keeps_the_complete_published_generation() {
        use limen_core::GraphicsApiFamily;

        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        assert_eq!(
            publish(root.path(), &disk).unwrap(),
            LiveRoutes::NeedsRestart
        );
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let boot = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &boot).unwrap();
        publish(root.path(), &disk).unwrap();
        let destination = share.join(TITLE_ROUTES_FILE);
        let previous = fs::read(&destination).unwrap();

        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::OpenGl, "wined3d-gl".into());
        store.save_app(&app).unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), previous);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            boot
        );

        app.graphics.api_stacks.remove(&GraphicsApiFamily::OpenGl);
        store.save_app(&app).unwrap();
        // A later title enumeration failure cannot publish globals separately.
        fs::write(store.titles_directory(), "not a directory").unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), previous);
        fs::remove_file(store.titles_directory()).unwrap();

        let mut exhausted: serde_json::Value = serde_json::from_slice(&previous).unwrap();
        exhausted["generation"] = u64::MAX.into();
        let exhausted = serde_json::to_vec_pretty(&exhausted).unwrap();
        fs::write(&destination, &exhausted).unwrap();
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-kosmickrisp".into());
        store.save_app(&app).unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), exhausted);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            boot
        );
    }

    #[test]
    fn malformed_title_is_a_rejection_record_and_cannot_replace_another_titles_route() {
        let root = tempfile::tempdir().unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        for name in [
            "steam-7",
            "steam-0007",
            "steam-0",
            "steam-4294967296",
            "portable-title",
        ] {
            let dir = root.path().join("games").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("preferences.toml"), "bad syntax").unwrap();
        }
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(snapshot["titles"].as_object().unwrap().len(), 1);
        assert!(snapshot["titles"]["7"]["error"].is_string());
        assert!(publish_selected(root.path(), &disk, "steam-7").is_err());
        assert_eq!(
            publish_selected(root.path(), &disk, "steam-8").unwrap(),
            LiveRoutes::Unchanged
        );
    }
}
