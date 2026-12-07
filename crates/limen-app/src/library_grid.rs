//! Library grid model: tiles, sections, filters, ratings and favorites.
//! No `AppKit` here; the native grid only lays these out.

use crate::community_events::Rating;
use crate::library_model::{LibrarySnapshot, LibraryTitle};
use crate::library_presentation::LibraryLive;
use limen_core::AppInstallationState as State;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The filter buttons above the grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibraryFilter {
    #[default]
    All,
    Installed,
    Recent,
    Favorites,
}

impl LibraryFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Installed, Self::Recent, Self::Favorites];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::Recent => "Recent",
            Self::Favorites => "Favorites",
        }
    }
}

/// How well an app runs, in player terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Compatibility {
    WorksWell,
    Playable,
    HasIssues,
    DoesNotRun,
    AntiCheat,
    NotTested,
}

/// Colour family for a status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Fair,
    Poor,
    Bad,
    Neutral,
}

impl Compatibility {
    /// The rating filter's choices, in menu order.
    pub const FILTERS: [Self; 5] = [
        Self::WorksWell,
        Self::Playable,
        Self::HasIssues,
        Self::DoesNotRun,
        Self::NotTested,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::WorksWell => "Works well",
            Self::Playable => "Playable",
            Self::HasIssues => "Has issues",
            Self::DoesNotRun => "Doesn’t run",
            Self::AntiCheat => "Blocked by anti-cheat",
            Self::NotTested => "Not tested",
        }
    }

    #[must_use]
    pub fn tone(self) -> Tone {
        match self {
            Self::WorksWell => Tone::Good,
            Self::Playable => Tone::Fair,
            Self::HasIssues => Tone::Poor,
            Self::DoesNotRun | Self::AntiCheat => Tone::Bad,
            Self::NotTested => Tone::Neutral,
        }
    }

    /// Your own latest rating wins; otherwise the community status.
    #[must_use]
    pub fn from_sources(local: Option<Rating>, community: Option<&str>) -> Self {
        match local {
            Some(Rating::Perfect) => return Self::WorksWell,
            Some(Rating::Playable) => return Self::Playable,
            Some(Rating::Issues) => return Self::HasIssues,
            Some(Rating::Broken) => return Self::DoesNotRun,
            None => {}
        }
        match community {
            Some("Runs") => Self::WorksWell,
            Some("Runs with issues") => Self::HasIssues,
            Some("Fails") => Self::DoesNotRun,
            Some("Blocked by anti-cheat") => Self::AntiCheat,
            _ => Self::NotTested,
        }
    }

    fn matches(self, wanted: Self) -> bool {
        self == wanted || (wanted == Self::DoesNotRun && self == Self::AntiCheat)
    }
}

/// What the grid asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryQuery {
    pub search: String,
    pub filter: LibraryFilter,
    pub rating: Option<Compatibility>,
}

impl LibraryQuery {
    fn is_default(&self) -> bool {
        self.search.trim().is_empty() && self.filter == LibraryFilter::All && self.rating.is_none()
    }
}

/// Per-app data from outside the guest report.
#[derive(Debug, Clone, Default)]
pub struct LibraryExtras {
    pub favorites: BTreeSet<String>,
    /// Latest local rating per Library id.
    pub ratings: BTreeMap<String, Rating>,
    /// Community status per Steam app id.
    pub community: BTreeMap<u32, String>,
}

impl LibraryExtras {
    #[must_use]
    pub fn compatibility(&self, id: &str) -> Compatibility {
        let community = steam_app_id(id).and_then(|appid| self.community.get(&appid));
        Compatibility::from_sources(self.ratings.get(id).copied(), community.map(String::as_str))
    }
}

/// One cover in the grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTile {
    pub id: String,
    pub name: String,
    pub steam_app_id: Option<u32>,
    pub compatibility: Compatibility,
    /// Running, downloading and similar; `None` when nothing is happening.
    pub state: Option<TileState>,
    pub favorite: bool,
    pub last_played_unix: Option<u64>,
}

impl LibraryTile {
    /// The line under the name: the state when there is one, else the rating.
    #[must_use]
    pub fn subtitle(&self) -> &'static str {
        self.state
            .map_or_else(|| self.compatibility.label(), TileState::label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileState {
    Running,
    Starting,
    Downloading,
    NeedsUpdate,
    Missing,
    NeedsSetup,
    NeedsReset,
}

impl TileState {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Starting => "Starting…",
            Self::Downloading => "Downloading…",
            Self::NeedsUpdate => "Needs an update",
            Self::Missing => "Files missing",
            Self::NeedsSetup => "Needs setup",
            Self::NeedsReset => "Settings need a reset",
        }
    }

    #[must_use]
    pub fn tone(self) -> Tone {
        match self {
            Self::Running | Self::Starting => Tone::Good,
            Self::Downloading => Tone::Neutral,
            Self::NeedsUpdate | Self::NeedsSetup | Self::NeedsReset => Tone::Poor,
            Self::Missing => Tone::Bad,
        }
    }
}

/// A titled run of tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySection {
    pub title: Option<&'static str>,
    pub tiles: Vec<LibraryTile>,
    /// Show at most one row: the grid trims it to its column count.
    pub single_row: bool,
}

/// Most covers in the Continue Playing row.
pub const CONTINUE_LIMIT: usize = 8;

#[must_use]
pub fn steam_app_id(id: &str) -> Option<u32> {
    id.strip_prefix("steam-")?.parse().ok()
}

fn tile_state(title: &LibraryTitle, live: &LibraryLive<'_>) -> Option<TileState> {
    if live.running.iter().any(|id| id == &title.title_id) {
        return Some(TileState::Running);
    }
    if live.starting == Some(title.title_id.as_str()) {
        return Some(TileState::Starting);
    }
    match title.installation_state {
        State::Downloading => Some(TileState::Downloading),
        State::NeedsUpdate => Some(TileState::NeedsUpdate),
        State::Missing => Some(TileState::Missing),
        State::NeedsSetup => Some(TileState::NeedsSetup),
        State::Installed | State::Unknown if title.graphics.is_err() => Some(TileState::NeedsReset),
        State::Installed | State::Unknown => None,
    }
}

/// Installers, crash reporters, driver probes and runtime helpers that a
/// guest scan or a renderer observation can pick up. Not games.
#[must_use]
pub fn helper_program(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "setup",
        "install",
        "installer",
        "uninstall",
        "launcherhelper",
        "steam",
        "steamservice",
        "steamerrorreporter",
        "steamerrorreporter64",
        "dxsetup",
        "dxwebsetup",
        "oalinst",
        "crashreportclient",
    ];
    const PREFIX: &[&str] = &[
        "d3ddriverquery",
        "vc_redist",
        "vcredist",
        "dotnetfx",
        "ndp4",
        "windowsdesktop-runtime",
        "dotnet-runtime",
        "unins",
        "physx",
        "easyanticheat",
        "directx",
        "ue4prereq",
        "ueprereq",
    ];
    const CONTAINS: &[&str] = &[
        "redist",
        "prereqsetup",
        "crashhandler",
        "crashreport",
        "crashpad",
        "webhelper",
        "browsersubprocess",
        "webengineprocess",
    ];
    let name = name.trim().to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    EXACT.contains(&name)
        || PREFIX.iter().any(|prefix| name.starts_with(prefix))
        || CONTAINS.iter().any(|part| name.contains(part))
}

/// Steam titles come from Steam's own game list; anything you added stays.
fn hidden_helper(title: &LibraryTitle) -> bool {
    !title.title_id.starts_with("steam-")
        && !title
            .sources
            .iter()
            .any(|source| source == limen_protocol::AppSource::Added.label())
        && helper_program(&title.display_name)
}

fn installed(title: &LibraryTitle) -> bool {
    !matches!(
        title.installation_state,
        State::Downloading | State::Missing | State::NeedsSetup
    )
}

fn by_name(a: &LibraryTile, b: &LibraryTile) -> std::cmp::Ordering {
    a.name
        .to_lowercase()
        .cmp(&b.name.to_lowercase())
        .then_with(|| a.id.cmp(&b.id))
}

fn by_recent(a: &LibraryTile, b: &LibraryTile) -> std::cmp::Ordering {
    b.last_played_unix
        .cmp(&a.last_played_unix)
        .then_with(|| by_name(a, b))
}

/// Grid sections for a query. With no search or filter, recently played apps
/// get a Continue Playing row above every app by name.
#[must_use]
pub fn library_sections(
    snapshot: &LibrarySnapshot,
    live: &LibraryLive<'_>,
    extras: &LibraryExtras,
    query: &LibraryQuery,
) -> Vec<LibrarySection> {
    let LibrarySnapshot::Reported(report) = snapshot else {
        return Vec::new();
    };
    let needle = query.search.trim().to_lowercase();
    let mut tiles: Vec<LibraryTile> = report
        .titles
        .iter()
        .filter(|title| !hidden_helper(title))
        .filter(|title| needle.is_empty() || title.display_name.to_lowercase().contains(&needle))
        .filter(|title| query.filter != LibraryFilter::Installed || installed(title))
        .map(|title| LibraryTile {
            id: title.title_id.clone(),
            name: title.display_name.clone(),
            steam_app_id: steam_app_id(&title.title_id),
            compatibility: extras.compatibility(&title.title_id),
            state: tile_state(title, live),
            favorite: extras.favorites.contains(&title.title_id),
            last_played_unix: live
                .stats
                .get(&title.title_id)
                .and_then(|stats| stats.last_played_unix),
        })
        .filter(|tile| match query.filter {
            LibraryFilter::All | LibraryFilter::Installed => true,
            LibraryFilter::Recent => tile.last_played_unix.is_some(),
            LibraryFilter::Favorites => tile.favorite,
        })
        .filter(|tile| {
            query
                .rating
                .is_none_or(|wanted| tile.compatibility.matches(wanted))
        })
        .collect();
    if query.filter == LibraryFilter::Recent {
        tiles.sort_by(by_recent);
        return vec![LibrarySection {
            title: None,
            tiles,
            single_row: false,
        }];
    }
    tiles.sort_by(by_name);
    let mut recent: Vec<LibraryTile> = tiles
        .iter()
        .filter(|tile| tile.last_played_unix.is_some())
        .cloned()
        .collect();
    if !query.is_default() || recent.is_empty() || tiles.len() < 2 {
        return vec![LibrarySection {
            title: None,
            tiles,
            single_row: false,
        }];
    }
    recent.sort_by(by_recent);
    recent.truncate(CONTINUE_LIMIT);
    vec![
        LibrarySection {
            title: Some("Continue Playing"),
            tiles: recent,
            single_row: true,
        },
        LibrarySection {
            title: Some("All Apps"),
            tiles,
            single_row: false,
        },
    ]
}

/// Every distinct tile, in first-shown order.
#[must_use]
pub fn unique_tiles(sections: &[LibrarySection]) -> Vec<LibraryTile> {
    let mut seen = BTreeSet::new();
    sections
        .iter()
        .flat_map(|section| &section.tiles)
        .filter(|tile| seen.insert(tile.id.clone()))
        .cloned()
        .collect()
}

/// What to say when a query leaves nothing to show but the Library has apps.
#[must_use]
pub fn no_results(query: &LibraryQuery) -> (String, String) {
    let search = query.search.trim();
    if !search.is_empty() {
        return ("No matches".into(), format!("No app matches “{search}”."));
    }
    match (query.filter, query.rating) {
        (LibraryFilter::Favorites, _) => (
            "No favorites yet".into(),
            "Right-click an app and choose Add to Favorites.".into(),
        ),
        (LibraryFilter::Recent, _) => (
            "Nothing played yet".into(),
            "Apps you play appear here.".into(),
        ),
        (_, Some(rating)) => (
            "No apps".into(),
            format!("No app is rated “{}”.", rating.label()),
        ),
        _ => ("No apps".into(), "No app is installed yet.".into()),
    }
}

/// The latest local rating per Library id, from newest session to oldest.
#[must_use]
pub fn latest_ratings(
    sessions: &[crate::telemetry::SessionRecord],
    ratings: &BTreeMap<String, Rating>,
) -> BTreeMap<String, Rating> {
    let mut ordered: Vec<_> = sessions
        .iter()
        .filter(|session| ratings.contains_key(&session.session_id))
        .collect();
    ordered.sort_by_key(|session| std::cmp::Reverse(session.started_unix_seconds));
    let mut latest = BTreeMap::new();
    for session in ordered {
        let Some(id) = session
            .identity
            .steam_app_id
            .map(|appid| format!("steam-{appid}"))
            .or_else(|| session.route.requested.get("title_id").cloned())
        else {
            continue;
        };
        latest
            .entry(id)
            .or_insert(ratings[session.session_id.as_str()]);
    }
    latest
}

/// Every saved session rating, by session id. Unreadable files are skipped.
#[must_use]
pub fn saved_ratings(root: &Path) -> BTreeMap<String, Rating> {
    let Ok(entries) = std::fs::read_dir(root.join("Ratings")) else {
        return BTreeMap::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = path.file_stem()?.to_str()?.to_owned();
            let bytes = std::fs::read(&path).ok().filter(|b| b.len() <= 4096)?;
            let event: crate::community_events::RatingEvent =
                serde_json::from_slice(&bytes).ok()?;
            Some((id, event.rating))
        })
        .collect()
}

const FAVORITES: &str = "library-favorites.json";

/// Favorites saved in Limen's application support folder.
#[must_use]
pub fn load_favorites(root: &Path) -> BTreeSet<String> {
    std::fs::read(root.join(FAVORITES))
        .ok()
        .filter(|bytes| bytes.len() <= 256 * 1024)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Add or remove a favorite; returns whether it is now a favorite.
///
/// # Errors
/// Returns an error when the favorites file can't be written.
pub fn toggle_favorite(root: &Path, id: &str) -> anyhow::Result<bool> {
    let mut favorites = load_favorites(root);
    let now = if favorites.remove(id) {
        false
    } else {
        favorites.insert(id.to_owned());
        true
    };
    crate::telemetry_store::atomic_json(&root.join(FAVORITES), &favorites)?;
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_model::{LibraryReport, LibraryTitle};
    use crate::library_presentation::PlayStats;
    use limen_core::{ResolvedGraphicsPreferences, SelectionObjective, SteamClientEvidence};

    fn title(id: &str, name: &str, state: State) -> LibraryTitle {
        LibraryTitle {
            title_id: id.into(),
            display_name: name.into(),
            installed_bytes: 1,
            installation_state: state,
            sources: vec![],
            graphics: Ok(ResolvedGraphicsPreferences {
                stack: "dxvk-kosmickrisp".into(),
                objective: SelectionObjective::Compatibility,
                option_values: BTreeMap::default(),
            }),
            uses_title_override: false,
            requested_stack: None,
            api_routes: vec![],
        }
    }

    fn snapshot() -> LibrarySnapshot {
        LibrarySnapshot::Reported(LibraryReport {
            client: SteamClientEvidence::Installed {
                recorded_account_count: 1,
            },
            installed_bytes: 0,
            graphics_stacks: vec![],
            titles: vec![
                title("steam-3", "gamma", State::Installed),
                title("steam-1", "Alpha", State::Installed),
                title("steam-2", "Beta", State::Downloading),
                title("exe-4", "Delta Tool", State::Installed),
            ],
        })
    }

    const NOW: u64 = 1_800_000_000;

    fn live() -> LibraryLive<'static> {
        let mut live = LibraryLive {
            now_unix: NOW,
            ..LibraryLive::default()
        };
        for (id, ago) in [("steam-3", 86_400), ("exe-4", 3_600)] {
            live.stats.insert(
                id.into(),
                PlayStats {
                    last_played_unix: Some(NOW - ago),
                    total_seconds: 600,
                },
            );
        }
        live
    }

    fn names(section: &LibrarySection) -> Vec<&str> {
        section.tiles.iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn default_view_has_continue_row_then_every_app_by_name() {
        let sections = library_sections(
            &snapshot(),
            &live(),
            &LibraryExtras::default(),
            &LibraryQuery::default(),
        );
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].title, Some("Continue Playing"));
        assert!(sections[0].single_row);
        assert_eq!(names(&sections[0]), ["Delta Tool", "gamma"]);
        assert_eq!(
            names(&sections[1]),
            ["Alpha", "Beta", "Delta Tool", "gamma"]
        );
        assert_eq!(unique_tiles(&sections).len(), 4);
    }

    #[test]
    fn search_and_filters_drop_the_continue_row() {
        let extras = LibraryExtras {
            favorites: BTreeSet::from(["steam-1".to_owned()]),
            ..LibraryExtras::default()
        };
        let run = |query: LibraryQuery| library_sections(&snapshot(), &live(), &extras, &query);
        let search = run(LibraryQuery {
            search: " ALP".into(),
            ..LibraryQuery::default()
        });
        assert_eq!(search.len(), 1);
        assert_eq!(names(&search[0]), ["Alpha"]);
        let installed = run(LibraryQuery {
            filter: LibraryFilter::Installed,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&installed[0]), ["Alpha", "Delta Tool", "gamma"]);
        let recent = run(LibraryQuery {
            filter: LibraryFilter::Recent,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&recent[0]), ["Delta Tool", "gamma"]);
        let favorites = run(LibraryQuery {
            filter: LibraryFilter::Favorites,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&favorites[0]), ["Alpha"]);
        assert!(favorites[0].tiles[0].favorite);
    }

    #[test]
    fn ratings_prefer_your_own_and_filter_by_label() {
        assert_eq!(
            Compatibility::from_sources(Some(Rating::Playable), Some("Runs")),
            Compatibility::Playable
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Runs")),
            Compatibility::WorksWell
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Runs with issues")),
            Compatibility::HasIssues
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Blocked by anti-cheat")),
            Compatibility::AntiCheat
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Not enough reports")),
            Compatibility::NotTested
        );
        let extras = LibraryExtras {
            community: BTreeMap::from([(1, "Runs".to_owned()), (3, "Fails".to_owned())]),
            ratings: BTreeMap::from([("exe-4".to_owned(), Rating::Issues)]),
            ..LibraryExtras::default()
        };
        let rated = |rating| {
            library_sections(
                &snapshot(),
                &live(),
                &extras,
                &LibraryQuery {
                    rating: Some(rating),
                    ..LibraryQuery::default()
                },
            )
            .remove(0)
        };
        assert_eq!(names(&rated(Compatibility::WorksWell)), ["Alpha"]);
        assert_eq!(names(&rated(Compatibility::HasIssues)), ["Delta Tool"]);
        assert_eq!(names(&rated(Compatibility::DoesNotRun)), ["gamma"]);
        assert_eq!(names(&rated(Compatibility::NotTested)), ["Beta"]);
    }

    #[test]
    fn state_line_wins_over_rating() {
        let mut live = live();
        live.running.push("steam-1".into());
        let sections = library_sections(
            &snapshot(),
            &live,
            &LibraryExtras::default(),
            &LibraryQuery {
                search: "a".into(),
                ..LibraryQuery::default()
            },
        );
        let subtitle = |name: &str| {
            sections[0]
                .tiles
                .iter()
                .find(|t| t.name == name)
                .map(LibraryTile::subtitle)
        };
        assert_eq!(subtitle("Alpha"), Some("Running"));
        assert_eq!(subtitle("Beta"), Some("Downloading…"));
        assert_eq!(subtitle("gamma"), Some("Not tested"));
    }

    fn session(id: char, appid: u32, started: u64) -> crate::telemetry::SessionRecord {
        serde_json::from_value(serde_json::json!({"schema_version":1,"finalized":true,"session_id":id.to_string().repeat(32),"started_unix_seconds":started,"duration_ms":60_000,
            "identity":{"steam_app_id":appid,"executable_name":"game.exe","executable_sha256":null,"process_role":"game"},
            "route":{"requested":{},"actual":{},"spoofs":{},"lean":null,"graphics_pipeline_library":null},"versions":{},"outcomes":[],"windows_exception":null,"performance":{},"wsi":null,"unavailable":[]})).unwrap()
    }

    #[test]
    fn newest_rated_session_decides_and_files_round_trip() {
        let sessions = [
            session('a', 1, 100),
            session('b', 1, 300),
            session('c', 2, 200),
            session('d', 1, 400),
        ];
        let ratings = BTreeMap::from([
            ("a".repeat(32), Rating::Broken),
            ("b".repeat(32), Rating::Perfect),
            ("c".repeat(32), Rating::Issues),
        ]);
        let latest = latest_ratings(&sessions, &ratings);
        assert_eq!(latest.get("steam-1"), Some(&Rating::Perfect));
        assert_eq!(latest.get("steam-2"), Some(&Rating::Issues));
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("Ratings")).unwrap();
        std::fs::write(
            root.path()
                .join("Ratings")
                .join(format!("{}.json", "b".repeat(32))),
            serde_json::json!({"schema_version":1,"event_id":"b".repeat(32),"rating":"playable"})
                .to_string(),
        )
        .unwrap();
        std::fs::write(root.path().join("Ratings/bad.json"), b"{").unwrap();
        let saved = saved_ratings(root.path());
        assert_eq!(saved.len(), 1);
        assert_eq!(saved.get(&"b".repeat(32)), Some(&Rating::Playable));
    }

    #[test]
    fn helper_programs_stay_out_of_the_library() {
        for name in [
            "d3ddriverquery64",
            "VC_redist.x64.exe",
            "UnityCrashHandler64",
            "UE4PrereqSetup_x64",
            "DXSETUP",
            "unins000",
            "EasyAntiCheat_EOS_Setup",
            "steamwebhelper",
        ] {
            assert!(helper_program(name), "{name}");
        }
        for name in ["Teeworlds", "Setup Wizard Simulator", "Redfall", "Skyhaven"] {
            assert!(!helper_program(name), "{name}");
        }
        let LibrarySnapshot::Reported(mut report) = snapshot() else {
            unreachable!()
        };
        report
            .titles
            .push(title("exe-5", "d3ddriverquery64", State::Unknown));
        let mut added = title("exe-6", "vcredist_tool", State::Installed);
        added.sources = vec![limen_protocol::AppSource::Added.label().into()];
        report.titles.push(added);
        // Steam's own list is trusted even when a name looks like a helper.
        report
            .titles
            .push(title("steam-7", "Crashpad Racer", State::Installed));
        let tiles = unique_tiles(&library_sections(
            &LibrarySnapshot::Reported(report),
            &live(),
            &LibraryExtras::default(),
            &LibraryQuery::default(),
        ));
        let ids: Vec<_> = tiles.iter().map(|t| t.id.as_str()).collect();
        assert!(!ids.contains(&"exe-5"));
        assert!(ids.contains(&"exe-6") && ids.contains(&"steam-7"));
    }

    #[test]
    fn favorites_round_trip_and_empty_texts() {
        let root = tempfile::tempdir().unwrap();
        assert!(toggle_favorite(root.path(), "steam-1").unwrap());
        assert!(load_favorites(root.path()).contains("steam-1"));
        assert!(!toggle_favorite(root.path(), "steam-1").unwrap());
        assert!(load_favorites(root.path()).is_empty());
        assert_eq!(
            no_results(&LibraryQuery {
                filter: LibraryFilter::Favorites,
                ..LibraryQuery::default()
            })
            .0,
            "No favorites yet"
        );
        assert_eq!(
            no_results(&LibraryQuery {
                search: "zz".into(),
                ..LibraryQuery::default()
            })
            .1,
            "No app matches “zz”."
        );
    }
}
