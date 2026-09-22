use crate::GraphicsCatalogue;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use thiserror::Error;

/// Versioned global defaults owned by `Asterion > Settings…`.
///
/// Per-title choices live in [`TitlePreferences`] so changing an app default
/// never mutates a game's prefix, cache namespace, or recorded result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppPreferences {
    pub schema_version: u32,
    #[serde(default)]
    pub vm: VmPreferences,
    #[serde(default)]
    pub display: DisplayPreferences,
    #[serde(default)]
    pub graphics: GraphicsPreferences,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            schema_version: 1,
            vm: VmPreferences::default(),
            display: DisplayPreferences::default(),
            graphics: GraphicsPreferences::default(),
        }
    }
}

impl AppPreferences {
    /// Parse global preferences from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or unsupported stored preferences.
    pub fn from_toml(source: &str) -> Result<Self, PreferencesError> {
        let preferences: Self = toml::from_str(source)?;
        preferences.validate()?;
        Ok(preferences)
    }

    /// Validate settings which do not need the installed graphics catalogue.
    ///
    /// # Errors
    ///
    /// Returns the first invalid global setting.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.schema_version != 1 {
            return Err(PreferencesError::UnsupportedAppSchema(self.schema_version));
        }
        self.vm.validate()?;
        self.display.validate()?;
        Ok(())
    }
}

/// VM defaults. Disk mutation is intentionally not a preference: the VM
/// service owns active-disk safety and exposes clone/resize actions separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmPreferences {
    pub cpus: u8,
    pub memory_mib: u32,
    pub networking: bool,
    pub audio: bool,
    pub input: bool,
    #[serde(default)]
    pub fex_cache_policy: FexCachePolicy,
}

impl Default for VmPreferences {
    fn default() -> Self {
        Self {
            cpus: 4,
            memory_mib: 8192,
            networking: true,
            audio: true,
            input: true,
            fex_cache_policy: FexCachePolicy::Disabled,
        }
    }
}

/// FEX JIT-cache policy for a VM start.
///
/// The bounded option is deliberately boot-local: it is a diagnostic control,
/// not a persistent warm-cache feature. It gives a run an isolated 256 MiB
/// tmpfs cache that vanishes with the guest shutdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FexCachePolicy {
    #[default]
    Disabled,
    EphemeralBounded,
}

impl FexCachePolicy {
    #[must_use]
    pub const fn kernel_value(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::EphemeralBounded => "ephemeral-bounded",
        }
    }
}

impl VmPreferences {
    fn validate(&self) -> Result<(), PreferencesError> {
        if !(1..=64).contains(&self.cpus) {
            return Err(PreferencesError::InvalidCpuCount(self.cpus));
        }
        if self.memory_mib < 1024 {
            return Err(PreferencesError::InvalidMemory(self.memory_mib));
        }
        Ok(())
    }
}

/// Display defaults, independent from a game's graphics stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayPreferences {
    pub fullscreen: bool,
    pub width: u16,
    pub height: u16,
    pub retina_scale: RetinaScale,
    pub refresh_hz: u16,
    pub resize_policy: ResizePolicy,
    #[serde(default)]
    pub display_id: Option<String>,
}

impl Default for DisplayPreferences {
    fn default() -> Self {
        Self {
            fullscreen: false,
            width: 1280,
            height: 720,
            retina_scale: RetinaScale::Retina,
            refresh_hz: 60,
            resize_policy: ResizePolicy::FollowWindow,
            display_id: None,
        }
    }
}

impl DisplayPreferences {
    /// Validate a display request before it reaches a VM or presentation
    /// service.
    ///
    /// # Errors
    ///
    /// Returns the first invalid display field. Keeping this public lets each
    /// launch adapter reject bad input without reimplementing Settings rules.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.width == 0 || self.height == 0 {
            return Err(PreferencesError::InvalidResolution {
                width: self.width,
                height: self.height,
            });
        }
        if self.refresh_hz == 0 {
            return Err(PreferencesError::InvalidRefreshRate);
        }
        if self
            .display_id
            .as_deref()
            .is_some_and(|display_id| display_id.trim().is_empty())
        {
            return Err(PreferencesError::EmptyDisplayId);
        }
        Ok(())
    }

    /// Return the initial macOS content size for this guest display.
    ///
    /// `width` and `height` are guest pixels. Retina presentation keeps that
    /// pixel resolution while using two guest pixels per `AppKit` point; standard
    /// presentation uses one. The presentation service may scale subsequent guest
    /// scanouts as the player resizes a follow-window view, but it must not
    /// reinterpret this ratio itself.
    #[must_use]
    pub fn initial_content_size_points(&self) -> DisplayPointSize {
        let scale = match self.retina_scale {
            RetinaScale::Standard => 1.0,
            RetinaScale::Retina => 2.0,
        };
        DisplayPointSize {
            width: f64::from(self.width) / scale,
            height: f64::from(self.height) / scale,
        }
    }
}

/// Initial native-window geometry derived from a guest display preference.
///
/// This is deliberately point-based: `DisplayPreferences` retains the guest
/// pixel dimensions that belong in configuration identity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayPointSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetinaScale {
    Standard,
    Retina,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizePolicy {
    Fixed,
    FollowWindow,
}

/// Global graphics default. A missing stack means "use the catalogue default",
/// which lets a catalogue migration change its default explicitly rather than
/// treating an old stored string as an implicit version picker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsPreferences {
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default)]
    pub objective: SelectionObjective,
    #[serde(default)]
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionObjective {
    Performance,
    #[default]
    Balanced,
    Compatibility,
}

/// A title stores only explicit differences from global defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitlePreferences {
    pub schema_version: u32,
    pub title_id: String,
    #[serde(default)]
    pub graphics: TitleGraphicsOverrides,
}

impl TitlePreferences {
    /// Parse a per-title preference record from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed, unsupported, or unnamed title records.
    pub fn from_toml(source: &str) -> Result<Self, PreferencesError> {
        let preferences: Self = toml::from_str(source)?;
        preferences.validate()?;
        Ok(preferences)
    }

    /// Validate settings independent from the selected stack catalogue.
    ///
    /// # Errors
    ///
    /// Returns an error when the record cannot be associated with a title.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.schema_version != 1 {
            return Err(PreferencesError::UnsupportedTitleSchema(
                self.schema_version,
            ));
        }
        if self.title_id.trim().is_empty() {
            return Err(PreferencesError::EmptyTitleId);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleGraphicsOverrides {
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default)]
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
}

/// A value whose type is constrained by the shared graphics catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GraphicsOptionValue {
    Boolean(bool),
    Integer(u32),
}

/// The effective named stack and settings after global and title preferences
/// have been merged. This is data only; capability checks happen separately
/// through [`GraphicsCatalogue::availability`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedGraphicsPreferences {
    pub stack: String,
    pub objective: SelectionObjective,
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
}

/// Merge Settings defaults with one title's explicit graphics override.
///
/// # Errors
///
/// Returns an error if a stored stack or option does not exist, if an option is
/// not supported by the selected stack, or if a value is outside the catalogue.
pub fn resolve_graphics_preferences(
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    title: Option<&TitlePreferences>,
) -> Result<ResolvedGraphicsPreferences, PreferencesError> {
    app.validate()?;
    if let Some(title) = title {
        title.validate()?;
    }
    let stack = title
        .and_then(|value| value.graphics.stack.as_deref())
        .or(app.graphics.stack.as_deref())
        .unwrap_or(&catalogue.default_stack);
    let stack_definition = catalogue
        .stacks
        .iter()
        .find(|candidate| candidate.id == stack)
        .ok_or_else(|| PreferencesError::UnknownStack(stack.to_owned()))?;

    let mut option_values = BTreeMap::new();
    for option_name in &stack_definition.options {
        let option = catalogue
            .options
            .get(option_name)
            .ok_or_else(|| PreferencesError::UnknownCatalogueOption(option_name.clone()))?;
        option_values.insert(option_name.clone(), default_value(option));
    }
    merge_option_values(
        &mut option_values,
        &app.graphics.option_values,
        stack_definition,
        catalogue,
    )?;
    if let Some(title) = title {
        merge_option_values(
            &mut option_values,
            &title.graphics.option_values,
            stack_definition,
            catalogue,
        )?;
    }

    Ok(ResolvedGraphicsPreferences {
        stack: stack.to_owned(),
        objective: app.graphics.objective,
        option_values,
    })
}

fn default_value(option: &crate::GraphicsOption) -> GraphicsOptionValue {
    match option {
        crate::GraphicsOption::Integer { default, .. } => GraphicsOptionValue::Integer(*default),
        crate::GraphicsOption::Boolean { default, .. } => GraphicsOptionValue::Boolean(*default),
    }
}

fn merge_option_values(
    target: &mut BTreeMap<String, GraphicsOptionValue>,
    overrides: &BTreeMap<String, GraphicsOptionValue>,
    stack: &crate::GraphicsStack,
    catalogue: &GraphicsCatalogue,
) -> Result<(), PreferencesError> {
    for (name, value) in overrides {
        if !stack.options.contains(name) {
            return Err(PreferencesError::UnsupportedStackOption {
                stack: stack.id.clone(),
                option: name.clone(),
            });
        }
        let option = catalogue
            .options
            .get(name)
            .ok_or_else(|| PreferencesError::UnknownCatalogueOption(name.clone()))?;
        match (option, value) {
            (
                crate::GraphicsOption::Integer { values, .. },
                GraphicsOptionValue::Integer(value),
            ) if values.contains(value) => {}
            (crate::GraphicsOption::Boolean { .. }, GraphicsOptionValue::Boolean(_)) => {}
            _ => return Err(PreferencesError::InvalidOptionValue(name.clone())),
        }
        target.insert(name.clone(), value.clone());
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum PreferencesError {
    #[error("invalid preferences TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("app preferences schema {0} is unsupported; expected 1")]
    UnsupportedAppSchema(u32),
    #[error("title preferences schema {0} is unsupported; expected 1")]
    UnsupportedTitleSchema(u32),
    #[error("vCPU count {0} is outside the supported 1..=64 range")]
    InvalidCpuCount(u8),
    #[error("guest memory {0} MiB is below the supported 1024 MiB minimum")]
    InvalidMemory(u32),
    #[error("invalid display resolution {width}x{height}")]
    InvalidResolution { width: u16, height: u16 },
    #[error("display refresh rate must be greater than zero")]
    InvalidRefreshRate,
    #[error("selected display identifier cannot be empty")]
    EmptyDisplayId,
    #[error("title preferences must have a non-empty title ID")]
    EmptyTitleId,
    #[error("graphics stack {0:?} is not in the shared catalogue")]
    UnknownStack(String),
    #[error("graphics option {0:?} is not in the shared catalogue")]
    UnknownCatalogueOption(String),
    #[error("stack {stack:?} does not support option {option:?}")]
    UnsupportedStackOption { stack: String, option: String },
    #[error("graphics option {0:?} has a value outside its catalogue definition")]
    InvalidOptionValue(String),
    #[error("preference-store root must be an absolute path: {0}")]
    RelativeStoreRoot(PathBuf),
    #[error("title ID {0:?} is unsafe for a preference-store path")]
    UnsafeTitleId(String),
    #[error("failed to read or write preferences: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to serialize preferences TOML: {0}")]
    SerializeToml(#[from] toml::ser::Error),
}

/// App-owned persistence paths under `Application Support/Asterion`.
///
/// The native controller supplies the absolute Application Support path. This
/// type never knows the account's home directory and never touches game
/// disks, prefixes, saves, or caches when an override is removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesStore {
    root: PathBuf,
}

impl PreferencesStore {
    /// Construct a store rooted at the app's absolute mutable-state directory.
    ///
    /// # Errors
    ///
    /// Rejects a relative root so callers cannot accidentally write settings
    /// beside a bundle or into an arbitrary current working directory.
    pub fn new(root: PathBuf) -> Result<Self, PreferencesError> {
        if !root.is_absolute() {
            return Err(PreferencesError::RelativeStoreRoot(root));
        }
        Ok(Self { root })
    }

    #[must_use]
    pub fn app_preferences_path(&self) -> PathBuf {
        self.root.join("preferences.toml")
    }

    /// Load global preferences, returning schema defaults on first launch.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid existing record.
    pub fn load_app(&self) -> Result<AppPreferences, PreferencesError> {
        let path = self.app_preferences_path();
        match fs::read_to_string(&path) {
            Ok(source) => AppPreferences::from_toml(&source),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(AppPreferences::default())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Atomically replace global preferences after schema validation.
    ///
    /// # Errors
    ///
    /// Returns an error without replacing the prior record if validation or
    /// temporary-file persistence fails.
    pub fn save_app(&self, preferences: &AppPreferences) -> Result<(), PreferencesError> {
        preferences.validate()?;
        Self::write_toml(&self.app_preferences_path(), preferences)
    }

    /// Load a title's explicit override, if it has one.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsafe title ID or invalid existing record.
    pub fn load_title(&self, title_id: &str) -> Result<Option<TitlePreferences>, PreferencesError> {
        let path = self.title_preferences_path(title_id)?;
        match fs::read_to_string(&path) {
            Ok(source) => Ok(Some(TitlePreferences::from_toml(&source)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Atomically persist a title-only override.
    ///
    /// # Errors
    ///
    /// Returns an error without replacing the prior record if validation or
    /// temporary-file persistence fails.
    pub fn save_title(&self, preferences: &TitlePreferences) -> Result<(), PreferencesError> {
        preferences.validate()?;
        let path = self.title_preferences_path(&preferences.title_id)?;
        Self::write_toml(&path, preferences)
    }

    /// Revert a title to global defaults by removing its settings record only.
    ///
    /// This never deletes a game disk, prefix, save, shader cache, or result.
    ///
    /// # Errors
    ///
    /// Returns an I/O error other than a missing record.
    pub fn remove_title(&self, title_id: &str) -> Result<(), PreferencesError> {
        let path = self.title_preferences_path(title_id)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn title_preferences_path(&self, title_id: &str) -> Result<PathBuf, PreferencesError> {
        if title_id.is_empty()
            || !title_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(PreferencesError::UnsafeTitleId(title_id.to_owned()));
        }
        Ok(self
            .root
            .join("games")
            .join(title_id)
            .join("preferences.toml"))
    }

    fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), PreferencesError> {
        let parent = path
            .parent()
            .expect("preference paths always have a parent");
        fs::create_dir_all(parent)?;
        let source = toml::to_string_pretty(value)?;
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(source.as_bytes())?;
        temporary.flush()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn catalogue() -> GraphicsCatalogue {
        GraphicsCatalogue::from_toml(include_str!("../../../config/graphics-catalogue.toml"))
            .unwrap()
    }

    #[test]
    fn title_override_wins_without_changing_the_app_default() {
        let mut app = AppPreferences::default();
        app.graphics.stack = Some("dxvk-moltenvk".to_owned());
        app.graphics
            .option_values
            .insert("drawable-count".to_owned(), GraphicsOptionValue::Integer(2));
        let title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-123".to_owned(),
            graphics: TitleGraphicsOverrides {
                stack: Some("dxmt".to_owned()),
                option_values: BTreeMap::from([(
                    "graphics-debug".to_owned(),
                    GraphicsOptionValue::Boolean(true),
                )]),
            },
        };
        let resolved = resolve_graphics_preferences(&catalogue(), &app, Some(&title)).unwrap();
        assert_eq!(resolved.stack, "dxmt");
        assert_eq!(
            resolved.option_values["drawable-count"],
            GraphicsOptionValue::Integer(2)
        );
        assert_eq!(
            resolved.option_values["graphics-debug"],
            GraphicsOptionValue::Boolean(true)
        );
        assert_eq!(app.graphics.stack.as_deref(), Some("dxvk-moltenvk"));
    }

    #[test]
    fn rejects_unknown_or_wrongly_typed_graphics_settings() {
        let mut app = AppPreferences::default();
        app.graphics.option_values.insert(
            "drawable-count".to_owned(),
            GraphicsOptionValue::Boolean(true),
        );
        assert!(matches!(
            resolve_graphics_preferences(&catalogue(), &app, None),
            Err(PreferencesError::InvalidOptionValue(name)) if name == "drawable-count"
        ));
        app.graphics.option_values.clear();
        app.graphics
            .option_values
            .insert("imaginary".to_owned(), GraphicsOptionValue::Integer(1));
        assert!(matches!(
            resolve_graphics_preferences(&catalogue(), &app, None),
            Err(PreferencesError::UnsupportedStackOption { option, .. }) if option == "imaginary"
        ));
    }

    #[test]
    fn display_settings_are_explicit_and_validated() {
        let mut app = AppPreferences::default();
        app.display.width = 0;
        assert!(matches!(
            app.validate(),
            Err(PreferencesError::InvalidResolution { .. })
        ));
    }

    #[test]
    fn retina_scale_changes_window_points_not_guest_resolution() {
        let mut display = DisplayPreferences {
            width: 1920,
            height: 1080,
            ..DisplayPreferences::default()
        };
        assert_eq!(
            display.initial_content_size_points(),
            DisplayPointSize {
                width: 960.0,
                height: 540.0,
            }
        );
        display.retina_scale = RetinaScale::Standard;
        assert_eq!(
            display.initial_content_size_points(),
            DisplayPointSize {
                width: 1920.0,
                height: 1080.0,
            }
        );
    }

    #[test]
    fn store_persists_app_and_title_separately_and_reverts_without_game_state_loss() {
        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        let mut app = AppPreferences::default();
        app.display.width = 1920;
        store.save_app(&app).unwrap();
        assert_eq!(store.load_app().unwrap(), app);

        let title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-480".to_owned(),
            graphics: TitleGraphicsOverrides {
                stack: Some("dxmt".to_owned()),
                option_values: BTreeMap::new(),
            },
        };
        store.save_title(&title).unwrap();
        let game_marker = temporary.path().join("games/steam-480/runtime.ext4");
        fs::write(&game_marker, "must stay").unwrap();
        assert_eq!(store.load_title("steam-480").unwrap(), Some(title));
        store.remove_title("steam-480").unwrap();
        assert_eq!(store.load_title("steam-480").unwrap(), None);
        assert_eq!(fs::read_to_string(game_marker).unwrap(), "must stay");
    }

    #[test]
    fn store_rejects_relative_roots_and_unsafe_title_identifiers() {
        assert!(matches!(
            PreferencesStore::new(PathBuf::from("relative")),
            Err(PreferencesError::RelativeStoreRoot(_))
        ));
        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        assert!(matches!(
            store.load_title("../other"),
            Err(PreferencesError::UnsafeTitleId(_))
        ));
    }
}
