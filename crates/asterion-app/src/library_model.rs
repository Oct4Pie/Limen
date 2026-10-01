//! Read-only data model for Limen's eventual Home/Library view.
//!
//! The model never inspects a guest disk itself. A guest-control report is its
//! only library input, and every displayed graphics choice is resolved by the
//! shared core preference resolver used for a VM launch.

use anyhow::{Context, Result, bail};
use asterion_core::{
    AppPreferences, GraphicsCatalogue, GraphicsStack, GraphicsStackStatus, PreferencesStore,
    ResolvedGraphicsPreferences, RuntimeCapabilities, SteamClientEvidence, SteamLibraryReport,
    TitleGraphicsOverrides, TitlePreferences, resolve_graphics_preferences,
};
use std::path::{Path, PathBuf};

/// Library information in one UI-safe snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibrarySnapshot {
    /// The guest has not supplied library data for this VM session.
    NotReported,
    /// The guest's last bounded, read-only Steam report.
    Reported(LibraryReport),
}

/// Guest-observed library state enriched only with resolved local preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryReport {
    pub client: SteamClientEvidence,
    pub installed_bytes: u64,
    /// Every manifest-defined stack together with its guest-observed
    /// eligibility. A missing capability report never becomes an implicit yes.
    pub graphics_stacks: Vec<LibraryGraphicsStack>,
    pub titles: Vec<LibraryTitle>,
}

/// One named graphics choice a Library view may present for a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryGraphicsStack {
    pub id: String,
    pub label: String,
    pub status: GraphicsStackStatus,
    pub selectable: bool,
    pub reasons: Vec<String>,
}

/// One guest-installed title and the exact stack it would receive at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTitle {
    pub title_id: String,
    pub display_name: String,
    pub installed_bytes: u64,
    pub graphics: ResolvedGraphicsPreferences,
    pub uses_title_override: bool,
}

/// The complete, checked configuration for a new VM session dedicated to one
/// installed Steam title.  A renderer belongs to a VM session, so this is not
/// a request to mutate a running Steam process or game's prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleLaunchConfiguration {
    pub title_id: String,
    pub display_name: String,
    pub preferences: AppPreferences,
    pub stack: GraphicsStack,
}

/// One owner for translating a guest report into Library presentation data.
#[derive(Debug, Clone)]
pub struct LibraryModel {
    store: PreferencesStore,
    catalogue: GraphicsCatalogue,
}

impl LibraryModel {
    /// Open the model against the same persistent settings root as Settings.
    ///
    /// # Errors
    ///
    /// Returns an error when the root or graphics catalogue is invalid.
    pub fn open(application_support: PathBuf, catalogue_path: &Path) -> Result<Self> {
        let store = PreferencesStore::new(application_support)?;
        let catalogue = GraphicsCatalogue::from_toml(&std::fs::read_to_string(catalogue_path)?)?;
        Ok(Self { store, catalogue })
    }

    /// Merge one guest report with the persisted global and title preferences.
    ///
    /// A failed title record is surfaced to the caller rather than replaced
    /// with a default stack: the Library must never conceal a bad saved choice.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable preferences or an unresolved stack.
    pub fn snapshot(&self, guest: Option<&SteamLibraryReport>) -> Result<LibrarySnapshot> {
        self.snapshot_with_capabilities(guest, None)
    }

    /// Merge one guest report and its bounded capability projection with local
    /// preferences. The Library keeps an unavailable requested stack visible
    /// with its reason; it never substitutes a different one.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable preferences or an unresolved saved
    /// title override.
    pub fn snapshot_with_capabilities(
        &self,
        guest: Option<&SteamLibraryReport>,
        capabilities: Option<&RuntimeCapabilities>,
    ) -> Result<LibrarySnapshot> {
        let Some(guest) = guest else {
            return Ok(LibrarySnapshot::NotReported);
        };
        let app = self.store.load_app()?;
        let titles = guest
            .titles
            .iter()
            .map(|title| self.resolve_title(&app, &title.title_id, title))
            .collect::<Result<Vec<_>>>()?;
        Ok(LibrarySnapshot::Reported(LibraryReport {
            client: guest.client.clone(),
            installed_bytes: guest.installed_bytes,
            graphics_stacks: self.graphics_stacks(capabilities),
            titles,
        }))
    }

    /// Persist one explicit title stack only after the guest has proved that
    /// exact translator/backend relation selectable. This writes title-only
    /// settings and never mutates the game's prefix, saves, cache, or disk.
    ///
    /// # Errors
    ///
    /// Returns an error for a missing capability report, unknown or rejected
    /// stack, an unsafe title ID, or a title override that cannot resolve.
    pub fn set_title_graphics_stack(
        &self,
        title_id: &str,
        stack_id: &str,
        capabilities: Option<&RuntimeCapabilities>,
    ) -> Result<()> {
        let Some(capabilities) = capabilities else {
            bail!("the guest has not reported graphics capabilities yet");
        };
        let stack = self
            .catalogue
            .stacks
            .iter()
            .find(|stack| stack.id == stack_id)
            .with_context(|| format!("unknown graphics stack {stack_id:?}"))?;
        let reasons = self
            .catalogue
            .stack_capability_rejections(stack, capabilities);
        if !reasons.is_empty() {
            bail!(
                "graphics stack {stack_id:?} is unavailable: {}",
                reasons.join("; ")
            );
        }

        let app = self.store.load_app()?;
        let mut title = self
            .store
            .load_title(title_id)?
            .unwrap_or(TitlePreferences {
                schema_version: 1,
                title_id: title_id.to_owned(),
                graphics: TitleGraphicsOverrides::default(),
            });
        title.graphics.stack = Some(stack_id.to_owned());
        resolve_graphics_preferences(&self.catalogue, &app, Some(&title))?;
        self.store.save_title(&title)?;
        Ok(())
    }

    /// Remove only a title's explicit graphics settings, returning it to the
    /// app default without touching any game-owned state.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsafe title ID or persistence failure.
    pub fn revert_title_graphics_stack(&self, title_id: &str) -> Result<()> {
        self.store.remove_title(title_id)?;
        Ok(())
    }

    /// Resolve one guest-installed title into the exact preferences for its
    /// next VM session.  The guest report is the authority for installation
    /// and capability eligibility; a saved host preference alone is never
    /// enough to start an unqualified stack.
    ///
    /// # Errors
    ///
    /// Returns an error when the title is not in the latest guest report, the
    /// guest has not supplied capability data, or the resolved stack is not
    /// selectable for that guest.
    pub fn launch_configuration(
        &self,
        guest: Option<&SteamLibraryReport>,
        capabilities: Option<&RuntimeCapabilities>,
        title_id: &str,
    ) -> Result<TitleLaunchConfiguration> {
        let guest = guest.context("the guest has not reported a Steam library yet")?;
        let installed = guest
            .titles
            .iter()
            .find(|title| title.title_id == title_id)
            .with_context(|| format!("{title_id:?} is not installed in the active guest report"))?;
        let capabilities =
            capabilities.context("the guest has not reported graphics capabilities yet")?;
        let app = self.store.load_app()?;
        let title = self.store.load_title(title_id)?;
        let resolved = resolve_graphics_preferences(&self.catalogue, &app, title.as_ref())?;
        let eligible = self
            .catalogue
            .stacks
            .iter()
            .find(|stack| stack.id == resolved.stack)
            .with_context(|| format!("resolved graphics stack {:?} is unknown", resolved.stack))?;
        let reasons = self
            .catalogue
            .stack_capability_rejections(eligible, capabilities);
        if !reasons.is_empty() {
            bail!(
                "graphics stack {:?} is unavailable: {}",
                resolved.stack,
                reasons.join("; ")
            );
        }
        let stack = self
            .catalogue
            .stacks
            .iter()
            .find(|stack| stack.id == resolved.stack)
            .cloned()
            .context("resolved graphics stack disappeared from the catalogue")?;

        // `vm_service` consumes one AppPreferences instance for a VM start.
        // Materialize the shared resolver's result once here rather than
        // teaching the launcher a second title-override merge rule.
        let mut preferences = app;
        preferences.graphics.launch_override = Some(resolved.stack);
        preferences.graphics.objective = resolved.objective;
        preferences.graphics.option_values = resolved.option_values;
        Ok(TitleLaunchConfiguration {
            title_id: installed.title_id.clone(),
            display_name: installed.display_name.clone(),
            preferences,
            stack,
        })
    }

    fn graphics_stacks(
        &self,
        capabilities: Option<&RuntimeCapabilities>,
    ) -> Vec<LibraryGraphicsStack> {
        self.catalogue
            .stacks
            .iter()
            .map(|stack| {
                let reasons = capabilities.map_or_else(
                    || vec!["the active guest has not reported capabilities yet".to_owned()],
                    |capabilities| {
                        self.catalogue
                            .stack_capability_rejections(stack, capabilities)
                    },
                );
                LibraryGraphicsStack {
                    id: stack.id.clone(),
                    label: stack.label.clone(),
                    status: stack.status,
                    selectable: reasons.is_empty(),
                    reasons,
                }
            })
            .collect()
    }

    fn resolve_title(
        &self,
        app: &AppPreferences,
        title_id: &str,
        title: &asterion_core::SteamInstalledTitle,
    ) -> Result<LibraryTitle> {
        let preferences: Option<TitlePreferences> = self.store.load_title(title_id)?;
        let graphics = resolve_graphics_preferences(&self.catalogue, app, preferences.as_ref())?;
        Ok(LibraryTitle {
            title_id: title.title_id.clone(),
            display_name: title.display_name.clone(),
            installed_bytes: title.installed_bytes,
            graphics,
            uses_title_override: preferences.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asterion_core::{
        STEAM_LIBRARY_REPORT_SCHEMA_VERSION, SteamClientEvidence, SteamInstalledTitle,
        SteamLibraryReport, TitleGraphicsOverrides,
    };
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    fn report() -> SteamLibraryReport {
        SteamLibraryReport {
            schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
            client: SteamClientEvidence::Installed {
                recorded_account_count: 1,
            },
            titles: vec![SteamInstalledTitle {
                title_id: "steam-480".to_owned(),
                display_name: "Spacewar".to_owned(),
                installed_bytes: 100,
            }],
            installed_bytes: 100,
        }
    }

    fn model(root: PathBuf) -> LibraryModel {
        LibraryModel::open(
            root,
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../config/graphics-catalogue.toml")
                .as_path(),
        )
        .unwrap()
    }

    fn capabilities_with_dxmt_abi() -> RuntimeCapabilities {
        let mut capabilities =
            RuntimeCapabilities::from_toml(include_str!("../../../examples/capabilities.toml"))
                .unwrap()
                .selection_projection();
        capabilities
            .backends
            .get_mut(&asterion_core::GraphicsBackend::NeptuneDxmt)
            .unwrap()
            .features
            .push("arm64ec".to_owned());
        capabilities
    }

    #[test]
    fn no_guest_report_never_becomes_an_empty_or_ready_library() {
        let temporary = tempdir().unwrap();
        assert_eq!(
            model(temporary.path().to_path_buf())
                .snapshot(None)
                .unwrap(),
            LibrarySnapshot::NotReported
        );
    }

    #[test]
    fn report_uses_the_shared_title_override_resolver() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().to_path_buf();
        let store = PreferencesStore::new(root.clone()).unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-480".to_owned(),
                graphics: TitleGraphicsOverrides {
                    stack: Some("dxmt".to_owned()),
                    option_values: BTreeMap::new(),
                },
            })
            .unwrap();
        let LibrarySnapshot::Reported(snapshot) = model(root).snapshot(Some(&report())).unwrap()
        else {
            panic!("expected guest report");
        };
        assert_eq!(snapshot.titles.len(), 1);
        assert_eq!(snapshot.titles[0].graphics.stack, "dxmt");
        assert!(snapshot.titles[0].uses_title_override);
    }

    #[test]
    fn title_stack_choice_requires_the_guest_capability_relation() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().to_path_buf();
        let model = model(root);
        let capabilities = capabilities_with_dxmt_abi();

        model
            .set_title_graphics_stack("steam-480", "dxmt", Some(&capabilities))
            .unwrap();
        let LibrarySnapshot::Reported(snapshot) = model
            .snapshot_with_capabilities(Some(&report()), Some(&capabilities))
            .unwrap()
        else {
            panic!("expected guest report");
        };
        assert_eq!(snapshot.titles[0].graphics.stack, "dxmt");
        assert!(snapshot.titles[0].uses_title_override);
        assert!(
            snapshot
                .graphics_stacks
                .iter()
                .find(|stack| stack.id == "dxmt")
                .unwrap()
                .selectable
        );
        assert!(
            model
                .set_title_graphics_stack("steam-480", "dxvk-kosmickrisp", Some(&capabilities))
                .is_err()
        );

        model.revert_title_graphics_stack("steam-480").unwrap();
        let LibrarySnapshot::Reported(snapshot) = model.snapshot(Some(&report())).unwrap() else {
            panic!("expected guest report");
        };
        assert!(!snapshot.titles[0].uses_title_override);
    }

    #[test]
    fn title_launch_uses_the_shared_resolved_stack_only_when_guest_qualifies_it() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().to_path_buf();
        let model = model(root.clone());
        let capabilities = capabilities_with_dxmt_abi();
        model
            .set_title_graphics_stack("steam-480", "dxmt", Some(&capabilities))
            .unwrap();

        let launch = model
            .launch_configuration(Some(&report()), Some(&capabilities), "steam-480")
            .unwrap();
        assert_eq!(launch.display_name, "Spacewar");
        assert_eq!(launch.stack.id, "dxmt");
        assert_eq!(
            launch.preferences.graphics.launch_override.as_deref(),
            Some("dxmt")
        );
        assert!(
            model
                .launch_configuration(Some(&report()), None, "steam-480")
                .is_err()
        );
    }
}
