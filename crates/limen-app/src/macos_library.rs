//! The native Library window: a cover grid with filters, and the selected
//! app's details beside it. Text and decisions come from `library_grid` and
//! `library_presentation`; this file only builds and fills views.
use super::{
    AppDelegate, Cell, DefinedClass, LibraryMenus, LibrarySnapshot, MainThreadMarker,
    MainThreadOnly, NSBox, NSBoxType, NSButton, NSColor, NSFont, NSImage, NSPoint, NSPopUpButton,
    NSRect, NSScrollView, NSSize, NSString, NSTextField, NSView, NSWindow, NSWindowStyleMask, Path,
    RefCell, Retained, sel,
};
#[path = "macos_library_grid.rs"]
mod grid;
use grid::{Cover, LibraryGrid};
use limen_app::library_art::{ArtFetcher, ArtKind};
use limen_app::library_grid::{
    Compatibility, LibraryExtras, LibraryFilter, LibraryQuery, LibraryTile, latest_ratings,
    library_sections, no_results, unique_tiles,
};
use limen_app::library_model::LibraryTitle;
use limen_app::library_presentation::{
    LibraryDetail, LibraryLive, LibraryPrimary, library_detail, library_empty_state, play_stats,
};
use objc2::AnyThread;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBezelStyle, NSControlSize, NSImageScaling,
    NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSSearchField, NSSegmentSwitchTracking,
    NSSegmentedControl, NSTextAlignment,
};
use objc2_foundation::NSArray;
use std::collections::{BTreeMap, BTreeSet};

const HEADER_H: f64 = 52.0;
const INSPECTOR_W: f64 = 320.0;
const COVER_W: f64 = 112.0;
const COVER_H: f64 = 168.0;
const FACT_ROWS: usize = 5;
const BANNER_H: f64 = 112.0;

pub(super) struct LibraryViews {
    pub(super) window: Retained<NSWindow>,
    pub(super) search: Retained<NSSearchField>,
    filter: Retained<NSSegmentedControl>,
    rating: Retained<NSPopUpButton>,
    grid: Retained<LibraryGrid>,
    scroll: Retained<NSScrollView>,
    divider: Retained<NSBox>,
    /// Every distinct app the grid shows, in order.
    pub(super) rows: RefCell<Vec<LibraryTile>>,
    icons: RefCell<BTreeMap<String, Retained<NSImage>>>,
    covers: RefCell<BTreeMap<String, (Retained<NSImage>, ArtKind)>>,
    art: Option<ArtFetcher>,
    art_pending: RefCell<BTreeSet<u32>>,
    pub(super) add_app: Retained<NSButton>,
    inspector: Retained<NSView>,
    cover: Retained<NSView>,
    name: Retained<NSTextField>,
    source: Retained<NSTextField>,
    rating_dot: Retained<NSImageView>,
    rating_label: Retained<NSTextField>,
    online_note: Retained<NSTextField>,
    online_icon: Retained<NSImageView>,
    pub(super) play: Retained<NSButton>,
    pub(super) settings: Retained<NSButton>,
    more: Retained<NSPopUpButton>,
    rule: Retained<NSBox>,
    pub(super) note: Retained<NSTextField>,
    fact_keys: Vec<Retained<NSTextField>>,
    fact_values: Vec<Retained<NSTextField>>,
    empty: Retained<NSView>,
    pub(super) empty_title: Retained<NSTextField>,
    empty_body: Retained<NSTextField>,
    empty_action: Retained<NSButton>,
    empty_second: Retained<NSButton>,
    pub(super) selected_title_id: RefCell<Option<String>>,
    /// A launch or app-request result, kept for the app it describes.
    pub(super) message: RefCell<Option<(Option<String>, String)>>,
    pub(super) primary: RefCell<LibraryPrimary>,
    can_open_settings: Cell<bool>,
    // Legacy automation selectors still read these detached views.
    pub(super) stack_picker: Retained<NSPopUpButton>,
    pub(super) compatibility_options: Vec<super::GraphicsOptionPicker>,
    pub(super) menus: RefCell<LibraryMenus>,
    pub(super) last_guest_revision: Cell<u64>,
    last_running: RefCell<Vec<String>>,
    pub(super) last_launch_result: RefCell<Option<limen_protocol::SteamLaunchResult>>,
    pub(super) last_app_result: RefCell<Option<limen_protocol::AppRequestResult>>,
    pub(super) pending_app_selection: RefCell<Option<String>>,
}

fn label(mtm: MainThreadMarker, text: &str, size: f64, frame: NSRect) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    field.setFrame(frame);
    field
}

fn secondary(field: &NSTextField) {
    field.setTextColor(Some(&NSColor::secondaryLabelColor()));
}

fn top_anchored(view: &NSView, stretch: bool) {
    let mut mask = NSAutoresizingMaskOptions::ViewMinYMargin;
    if stretch {
        mask |= NSAutoresizingMaskOptions::ViewWidthSizable;
    }
    view.setAutoresizingMask(mask);
}

fn fill(view: &NSView) {
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
}

fn symbol(name: &str, description: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(description)),
    )
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: objc2::runtime::Sel,
    target: &objc2::runtime::AnyObject,
    enabled: bool,
) -> Retained<NSMenuItem> {
    // SAFETY: each action is implemented by `target`, which outlives the menu.
    let item = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(""),
        );
        item.setTarget(Some(target));
        item
    };
    item.setEnabled(enabled);
    item
}

impl AppDelegate {
    #[cfg(feature = "developer-tools")]
    pub(super) fn check_online_note(&self) -> anyhow::Result<()> {
        use objc2_app_kit::NSAppearanceCustomization;
        let views = self.create_library_window(self.mtm());
        self.show_library_detail(&LibraryDetail {
            id: "steam-440".into(),
            name: "Team Fortress 2".into(),
            source: "Steam".into(),
            facts: Vec::new(),
            primary: LibraryPrimary::Play,
            note: None,
            can_open_settings: true,
        });
        anyhow::ensure!(
            !views.online_note.isHidden() && views.play.isEnabled(),
            "online note blocks Play"
        );
        for (name, appearance) in [
            ("light", "NSAppearanceNameAqua"),
            ("dark", "NSAppearanceNameDarkAqua"),
        ] {
            let look =
                objc2_app_kit::NSAppearance::appearanceNamed(&NSString::from_str(appearance))
                    .ok_or_else(|| anyhow::anyhow!("appearance absent"))?;
            views.window.setAppearance(Some(&look));
            let content = views
                .window
                .contentView()
                .ok_or_else(|| anyhow::anyhow!("Library content absent"))?;
            super::snapshot_native_view(&content, &format!("online-note-{name}"))?;
        }
        self.check_library_grid()
    }

    /// Six Steam apps, three community ratings and one favorite.
    #[cfg(feature = "developer-tools")]
    fn write_library_grid_fixture(&self) -> anyhow::Result<usize> {
        use limen_core::AppInstallationState as State;
        let root = self.ivars().application_support.clone();
        let titles = [
            ("steam-230410", "Warframe", State::Installed),
            ("steam-440", "Team Fortress 2", State::Installed),
            ("steam-570", "Dota 2", State::Installed),
            ("steam-238960", "Path of Exile", State::Installed),
            ("steam-380840", "Teeworlds", State::NeedsUpdate),
            ("steam-479030", "DOOM Demo", State::Downloading),
        ]
        .map(|(id, name, state)| limen_core::SteamInstalledTitle {
            title_id: id.into(),
            display_name: name.into(),
            installed_bytes: 1 << 30,
            installation_state: state,
        });
        // A driver probe a renderer saw: never a Library app.
        let mut reported = titles.to_vec();
        reported.push(limen_core::SteamInstalledTitle {
            title_id: format!("exe-{}", "d".repeat(64)),
            display_name: "d3ddriverquery64".into(),
            installed_bytes: 0,
            installation_state: State::Unknown,
        });
        let inventory = limen_core::SteamLibraryReport {
            schema_version: limen_core::STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
            client: limen_core::SteamClientEvidence::Installed {
                recorded_account_count: 1,
            },
            titles: reported,
            installed_bytes: 6 << 30,
        };
        std::fs::write(
            root.join("library-inventory.json"),
            serde_json::to_vec(&inventory)?,
        )?;
        let cache = self.ivars().disks.data_root().join("cache");
        std::fs::create_dir_all(&cache)?;
        std::fs::write(
            cache.join("community.json"),
            br#"{"games":[{"steam_app_id":230410,"status":"Runs"},{"steam_app_id":440,"status":"Runs with issues"},{"steam_app_id":570,"status":"Fails"}]}"#,
        )?;
        if !limen_app::library_grid::load_favorites(&root).contains("steam-230410") {
            limen_app::library_grid::toggle_favorite(&root, "steam-230410")?;
        }
        Ok(titles.len())
    }

    /// Filters, ratings, favorites and empty results on a small library.
    #[cfg(feature = "developer-tools")]
    fn check_library_grid(&self) -> anyhow::Result<()> {
        use objc2_app_kit::NSAppearanceCustomization;
        let views = self.create_library_window(self.mtm());
        let count = self.write_library_grid_fixture()?;
        *views.selected_title_id.borrow_mut() = Some("steam-230410".into());
        self.library_reset_query();
        anyhow::ensure!(
            views.rows.borrow().len() >= count
                && !views
                    .rows
                    .borrow()
                    .iter()
                    .any(|tile| tile.name == "d3ddriverquery64")
                && views.rating_label.stringValue().to_string() == "Works well"
                && views.play.isEnabled(),
            "Library grid lost apps, ratings or Play, or showed a helper"
        );
        if std::env::var_os("LIMEN_NATIVE_VIEW_SNAPSHOT_DIR").is_some() {
            // Let cover art arrive so the snapshot shows it.
            for _ in 0..75 {
                if !self.library_art_tick() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            views.grid.reload();
            self.refresh_library_contents();
        }
        let content = views
            .window
            .contentView()
            .ok_or_else(|| anyhow::anyhow!("Library content absent"))?;
        for (name, appearance) in [
            ("light", "NSAppearanceNameAqua"),
            ("dark", "NSAppearanceNameDarkAqua"),
        ] {
            let look =
                objc2_app_kit::NSAppearance::appearanceNamed(&NSString::from_str(appearance))
                    .ok_or_else(|| anyhow::anyhow!("appearance absent"))?;
            views.window.setAppearance(Some(&look));
            views.grid.reload();
            self.refresh_library_contents();
            super::snapshot_native_view(&content, &format!("library-grid-{name}"))?;
        }
        // Hover Dota 2: glow and Play on a cover that isn't selected.
        views.grid.set_hover(Some(1));
        super::snapshot_native_view(&content, "library-hover")?;
        views.grid.set_hover(None);
        views.rating.selectItemAtIndex(3);
        self.refresh_library_contents();
        anyhow::ensure!(
            views
                .rows
                .borrow()
                .iter()
                .map(|t| t.id.as_str())
                .eq(["steam-440"]),
            "rating filter"
        );
        self.library_reset_query();
        views.filter.setSelectedSegment(3);
        self.refresh_library_contents();
        anyhow::ensure!(
            views.rows.borrow().len() == 1 && views.empty.isHidden(),
            "favorites filter"
        );
        super::snapshot_native_view(&content, "library-favorites")?;
        self.library_reset_query();
        views.search.setStringValue(&NSString::from_str("zzz"));
        self.refresh_library_contents();
        anyhow::ensure!(
            !views.empty.isHidden()
                && views.empty_title.stringValue().to_string() == "No matches"
                && !views.empty_action.isHidden(),
            "no-match state"
        );
        super::snapshot_native_view(&content, "library-no-match")?;
        self.library_reset_query();
        anyhow::ensure!(views.empty.isHidden(), "Show All Apps");
        views.window.setContentSize(NSSize::new(1400.0, 800.0));
        anyhow::ensure!(
            (views.grid.frame().size.width - views.scroll.contentSize().width).abs() < 1.0,
            "grid didn't follow the window width"
        );
        super::snapshot_native_view(&content, "library-wide")?;
        views.window.setContentSize(NSSize::new(1120.0, 720.0));
        Ok(())
    }

    fn library_button(
        &self,
        mtm: MainThreadMarker,
        title: &str,
        action: objc2::runtime::Sel,
    ) -> Retained<NSButton> {
        // SAFETY: every Library action is implemented by this retained
        // delegate, which outlives the window.
        unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self),
                Some(action),
                mtm,
            )
        }
    }

    #[allow(clippy::too_many_lines)] // One factory owns this native window.
    pub(super) fn create_library_window(&self, mtm: MainThreadMarker) -> &LibraryViews {
        self.ivars().library_views.get_or_init(|| {
            let size = NSSize::new(1120.0, 720.0);
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::ZERO, size),
                    NSWindowStyleMask::Titled
                        | NSWindowStyleMask::Closable
                        | NSWindowStyleMask::Miniaturizable
                        | NSWindowStyleMask::Resizable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str("Library"));
            window.setContentMinSize(NSSize::new(1000.0, 600.0));
            window.center();
            window.setFrameAutosaveName(&NSString::from_str("LimenLibraryGrid"));
            let content = window.contentView().expect("library content");
            let top = size.height;
            let grid_w = size.width - INSPECTOR_W - 1.0;
            let body_h = top - HEADER_H - 1.0;

            // Header: filters on the left; Add App and search on the right.
            let header_y = top - HEADER_H;
            let labels = NSArray::from_retained_slice(
                &LibraryFilter::ALL.map(|filter| NSString::from_str(filter.label())),
            );
            let grid = LibraryGrid::new(
                mtm,
                self,
                NSRect::new(NSPoint::ZERO, NSSize::new(grid_w, body_h)),
            );
            // SAFETY: the grid implements changeLibraryFilter: and lives as
            // long as the window.
            let filter = unsafe {
                NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                    &labels,
                    NSSegmentSwitchTracking::SelectOne,
                    Some(&grid),
                    Some(sel!(changeLibraryFilter:)),
                    mtm,
                )
            };
            filter.setSelectedSegment(0);
            filter.sizeToFit();
            let filter_size = filter.frame().size;
            filter.setFrameOrigin(NSPoint::new(
                20.0,
                header_y + ((HEADER_H - filter_size.height) / 2.0).round(),
            ));
            top_anchored(&filter, false);
            content.addSubview(&filter);
            let rating = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                NSRect::new(
                    NSPoint::new(20.0 + filter_size.width + 12.0, header_y + 12.0),
                    NSSize::new(150.0, 28.0),
                ),
                false,
            );
            rating.addItemWithTitle(&NSString::from_str("Any Rating"));
            for choice in Compatibility::FILTERS {
                rating.addItemWithTitle(&NSString::from_str(choice.label()));
            }
            // SAFETY: the grid implements changeLibraryFilter:.
            unsafe {
                rating.setTarget(Some(&grid));
                rating.setAction(Some(sel!(changeLibraryFilter:)));
            }
            rating.setToolTip(Some(&NSString::from_str("Show apps by how well they run")));
            top_anchored(&rating, false);
            content.addSubview(&rating);
            let search = NSSearchField::initWithFrame(
                NSSearchField::alloc(mtm),
                NSRect::new(
                    NSPoint::new(size.width - 20.0 - 220.0, header_y + 13.0),
                    NSSize::new(220.0, 26.0),
                ),
            );
            search.setPlaceholderString(Some(&NSString::from_str("Search")));
            search.setSendsSearchStringImmediately(true);
            search.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMinXMargin
                    | NSAutoresizingMaskOptions::ViewMinYMargin,
            );
            // SAFETY: the retained delegate implements filterLibrary:.
            unsafe {
                search.setTarget(Some(self));
                search.setAction(Some(sel!(filterLibrary:)));
            }
            content.addSubview(&search);
            let add_app = self.library_button(mtm, "Add App…", sel!(addLibraryApp:));
            if let Some(image) = symbol("plus", "Add App") {
                add_app.setImage(Some(&image));
                add_app.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            add_app.sizeToFit();
            let add_size = add_app.frame().size;
            add_app.setFrameOrigin(NSPoint::new(
                size.width - 20.0 - 220.0 - 12.0 - add_size.width,
                header_y + ((HEADER_H - add_size.height) / 2.0).round(),
            ));
            add_app.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMinXMargin
                    | NSAutoresizingMaskOptions::ViewMinYMargin,
            );
            content.addSubview(&add_app);
            let header_rule = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, body_h), NSSize::new(size.width, 1.0)),
            );
            header_rule.setBoxType(NSBoxType::Separator);
            top_anchored(&header_rule, true);
            content.addSubview(&header_rule);

            // Grid.
            let scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(grid_w, body_h)),
            );
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setDrawsBackground(false);
            fill(&scroll);
            grid.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            scroll.setDocumentView(Some(&grid));
            window.setInitialFirstResponder(Some(&grid));
            content.addSubview(&scroll);
            let divider = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(NSPoint::new(grid_w, 0.0), NSSize::new(1.0, body_h)),
            );
            divider.setBoxType(NSBoxType::Separator);
            divider.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewHeightSizable
                    | NSAutoresizingMaskOptions::ViewMinXMargin,
            );
            content.addSubview(&divider);

            // Inspector: the selected app.
            let inspector = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(grid_w + 1.0, 0.0),
                    NSSize::new(INSPECTOR_W, body_h),
                ),
            );
            inspector.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewHeightSizable
                    | NSAutoresizingMaskOptions::ViewMinXMargin,
            );
            content.addSubview(&inspector);
            let itop = body_h;
            let inner = INSPECTOR_W - 40.0;
            let cover = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(20.0, itop - 20.0 - COVER_H),
                    NSSize::new(COVER_W, COVER_H),
                ),
            );
            top_anchored(&cover, false);
            inspector.addSubview(&cover);
            let text_x = 20.0 + COVER_W + 14.0;
            let text_w = INSPECTOR_W - text_x - 20.0;
            let name = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
            name.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
            name.setMaximumNumberOfLines(4);
            name.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            if let Some(cell) = name.cell() {
                cell.setTruncatesLastVisibleLine(true);
            }
            name.setFrame(NSRect::new(
                NSPoint::new(text_x, itop - 20.0 - 84.0),
                NSSize::new(text_w, 84.0),
            ));
            top_anchored(&name, false);
            inspector.addSubview(&name);
            let source = label(
                mtm,
                "",
                12.0,
                NSRect::new(
                    NSPoint::new(text_x, itop - 124.0),
                    NSSize::new(text_w, 16.0),
                ),
            );
            secondary(&source);
            top_anchored(&source, false);
            inspector.addSubview(&source);
            let rating_dot = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(text_x, itop - 142.0), NSSize::new(8.0, 8.0)),
            );
            rating_dot.setImage(symbol("circle.fill", "Rating").as_deref());
            rating_dot.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            top_anchored(&rating_dot, false);
            inspector.addSubview(&rating_dot);
            let rating_label = label(
                mtm,
                "",
                12.0,
                NSRect::new(
                    NSPoint::new(text_x + 13.0, itop - 146.0),
                    NSSize::new(text_w - 13.0, 16.0),
                ),
            );
            top_anchored(&rating_label, false);
            inspector.addSubview(&rating_label);
            let play_y = itop - 20.0 - COVER_H - 18.0 - 36.0;
            let play = self.library_button(mtm, "Play", sel!(startSelectedGame:));
            play.setBezelStyle(NSBezelStyle::Push);
            play.setControlSize(NSControlSize::Large);
            play.setKeyEquivalent(&NSString::from_str("\r"));
            play.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
            if let Some(image) = symbol("play.fill", "Play") {
                play.setImage(Some(&image));
                play.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            play.setFrame(NSRect::new(
                NSPoint::new(16.0, play_y),
                NSSize::new(inner + 8.0, 36.0),
            ));
            top_anchored(&play, false);
            inspector.addSubview(&play);
            let row_y = play_y - 38.0;
            let settings = self.library_button(mtm, "App Settings…", sel!(showTitleSettings:));
            settings.setControlSize(NSControlSize::Large);
            settings.setFrame(NSRect::new(
                NSPoint::new(16.0, row_y),
                NSSize::new(inner - 46.0, 32.0),
            ));
            top_anchored(&settings, false);
            inspector.addSubview(&settings);
            let more = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                NSRect::new(
                    NSPoint::new(16.0 + inner - 40.0, row_y + 1.0),
                    NSSize::new(48.0, 30.0),
                ),
                true,
            );
            more.addItemWithTitle(&NSString::from_str(""));
            if let Some(item) = more.itemAtIndex(0)
                && let Some(image) = symbol("ellipsis", "More")
            {
                item.setImage(Some(&image));
            }
            if let Some(menu) = more.menu() {
                menu.setAutoenablesItems(false);
            }
            more.setToolTip(Some(&NSString::from_str("More")));
            top_anchored(&more, false);
            inspector.addSubview(&more);
            let note = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
            note.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            note.setMaximumNumberOfLines(3);
            secondary(&note);
            note.setFrame(NSRect::new(
                NSPoint::new(20.0, row_y - 10.0 - 46.0),
                NSSize::new(inner, 46.0),
            ));
            top_anchored(&note, false);
            inspector.addSubview(&note);
            let rule_y = row_y - 66.0;
            let rule = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(NSPoint::new(20.0, rule_y), NSSize::new(inner, 1.0)),
            );
            rule.setBoxType(NSBoxType::Separator);
            top_anchored(&rule, false);
            inspector.addSubview(&rule);
            let mut fact_keys = Vec::new();
            let mut fact_values = Vec::new();
            for index in 0..FACT_ROWS {
                #[allow(clippy::cast_precision_loss)]
                let y = rule_y - 30.0 - index as f64 * 24.0;
                let key = label(
                    mtm,
                    "",
                    12.0,
                    NSRect::new(NSPoint::new(20.0, y), NSSize::new(92.0, 16.0)),
                );
                secondary(&key);
                top_anchored(&key, false);
                inspector.addSubview(&key);
                let value = label(
                    mtm,
                    "",
                    12.0,
                    NSRect::new(NSPoint::new(116.0, y), NSSize::new(inner - 96.0, 16.0)),
                );
                top_anchored(&value, false);
                inspector.addSubview(&value);
                fact_keys.push(key);
                fact_values.push(value);
            }
            #[allow(clippy::cast_precision_loss)]
            let online_y = rule_y - 30.0 - FACT_ROWS as f64 * 24.0 - 26.0;
            let online_icon = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(20.0, online_y + 18.0), NSSize::new(14.0, 14.0)),
            );
            online_icon.setImage(symbol("info.circle", "Information").as_deref());
            top_anchored(&online_icon, false);
            inspector.addSubview(&online_icon);
            let online_note = NSTextField::wrappingLabelWithString(
                &NSString::from_str(limen_app::online_multiplayer::NOTE),
                mtm,
            );
            online_note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            online_note.setMaximumNumberOfLines(3);
            online_note.setToolTip(Some(&NSString::from_str(
                limen_app::online_multiplayer::NOTE,
            )));
            secondary(&online_note);
            online_note.setFrame(NSRect::new(
                NSPoint::new(40.0, online_y - 10.0),
                NSSize::new(inner - 20.0, 44.0),
            ));
            top_anchored(&online_note, false);
            inspector.addSubview(&online_note);

            // Empty and not-ready states replace the grid and inspector.
            let empty = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(size.width, body_h)),
            );
            fill(&empty);
            content.addSubview(&empty);
            let middle = body_h / 2.0 + 30.0;
            let centred = NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin;
            let empty_icon = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(size.width / 2.0 - 32.0, middle + 44.0),
                    NSSize::new(64.0, 52.0),
                ),
            );
            empty_icon.setImage(symbol("gamecontroller", "Library").as_deref());
            empty_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            empty_icon.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            empty_icon.setAutoresizingMask(centred);
            empty.addSubview(&empty_icon);
            let empty_title = label(
                mtm,
                "",
                20.0,
                NSRect::new(
                    NSPoint::new(size.width / 2.0 - 260.0, middle + 6.0),
                    NSSize::new(520.0, 28.0),
                ),
            );
            empty_title.setFont(Some(&NSFont::boldSystemFontOfSize(20.0)));
            empty_title.setAlignment(NSTextAlignment::Center);
            empty_title.setAutoresizingMask(centred);
            empty.addSubview(&empty_title);
            let empty_body = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
            empty_body.setAlignment(NSTextAlignment::Center);
            empty_body.setFont(Some(&NSFont::systemFontOfSize(13.0)));
            secondary(&empty_body);
            empty_body.setFrame(NSRect::new(
                NSPoint::new(size.width / 2.0 - 210.0, middle - 36.0),
                NSSize::new(420.0, 36.0),
            ));
            empty_body.setAutoresizingMask(centred);
            empty.addSubview(&empty_body);
            let empty_action = self.library_button(mtm, "", sel!(startVm:));
            empty_action.setControlSize(NSControlSize::Large);
            empty_action.setKeyEquivalent(&NSString::from_str("\r"));
            empty_action.setAutoresizingMask(centred);
            empty.addSubview(&empty_action);
            let empty_second = self.library_button(mtm, "", sel!(addLibraryApp:));
            empty_second.setControlSize(NSControlSize::Large);
            empty_second.setAutoresizingMask(centred);
            empty.addSubview(&empty_second);

            // Legacy actions remain callable for automation, but all visible
            // editing belongs to the per-app sheet.
            let detached = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
            let stack_picker =
                self.add_empty_picker(&detached, mtm, "", 0.0, sel!(selectLibraryGraphicsStack:));
            LibraryViews {
                window,
                search,
                filter,
                rating,
                grid,
                scroll,
                divider,
                rows: RefCell::new(Vec::new()),
                icons: RefCell::new(BTreeMap::new()),
                covers: RefCell::new(BTreeMap::new()),
                art: ArtFetcher::start(self.ivars().disks.data_root().to_path_buf()),
                art_pending: RefCell::new(BTreeSet::new()),
                add_app,
                inspector,
                cover,
                name,
                source,
                rating_dot,
                rating_label,
                online_note,
                online_icon,
                play,
                settings,
                more,
                rule,
                note,
                fact_keys,
                fact_values,
                empty,
                empty_title,
                empty_body,
                empty_action,
                empty_second,
                selected_title_id: RefCell::new(None),
                message: RefCell::new(None),
                primary: RefCell::new(LibraryPrimary::Unavailable),
                can_open_settings: Cell::new(false),
                stack_picker,
                compatibility_options: Vec::new(),
                menus: RefCell::new(LibraryMenus::default()),
                last_guest_revision: Cell::new(u64::MAX),
                last_running: RefCell::new(Vec::new()),
                last_launch_result: RefCell::new(None),
                last_app_result: RefCell::new(None),
                pending_app_selection: RefCell::new(None),
            }
        })
    }

    fn library_running(controller: &limen_app::vm_controller::VmController) -> Vec<String> {
        controller
            .active_session_records()
            .iter()
            .filter_map(|record| {
                record
                    .identity
                    .steam_app_id
                    .map(|appid| format!("steam-{appid}"))
                    .or_else(|| record.route.requested.get("title_id").cloned())
            })
            .collect()
    }

    /// Whether the visible Library is behind the guest report or running apps.
    pub(super) fn library_is_stale(&self, views: &LibraryViews) -> bool {
        let controller = self.ivars().controller.borrow();
        views.window.isVisible()
            && (views.last_guest_revision.get() != controller.library_revision()
                || *views.last_running.borrow() != Self::library_running(&controller))
    }

    /// Guest, session and history state the Library combines with its report.
    fn library_state(&self) -> (LibraryLive<'static>, LibraryExtras) {
        let controller = self.ivars().controller.borrow();
        let running = Self::library_running(&controller);
        if let Some(views) = self.ivars().library_views.get() {
            views.last_running.replace(running.clone());
        }
        let guest_ready = controller.owns_process()
            && controller
                .guest_app_inventory()
                .is_some_and(|report| report.app_launch_supported);
        drop(controller);
        let root = &self.ivars().application_support;
        let sessions = limen_app::telemetry_store::TelemetryStore::open(root)
            .and_then(|store| store.sessions())
            .unwrap_or_default();
        let stats = play_stats(&sessions);
        let saved = limen_app::library_grid::saved_ratings(root);
        let extras = LibraryExtras {
            favorites: limen_app::library_grid::load_favorites(root),
            ratings: latest_ratings(&sessions, &saved),
            community: limen_app::community_compat::statuses(self.ivars().disks.data_root()),
        };
        let detected_apis =
            limen_app::game_settings::observations(&self.ivars().disks.default_disk_path())
                .unwrap_or_default()
                .into_iter()
                .filter(|title| !title.apis.is_empty())
                .map(|title| (title.title_id, title.apis))
                .collect();
        let live = LibraryLive {
            now_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            stats,
            running,
            starting: None,
            detected_apis,
            guest_ready,
            shutting_down: self.ivars().termination_pending.get(),
        };
        (live, extras)
    }

    pub(super) fn refresh_library_contents(&self) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        views
            .last_guest_revision
            .set(self.ivars().controller.borrow().library_revision());
        let snapshot = match self.library_snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("Library: {error:#}");
                *views.menus.borrow_mut() = LibraryMenus::default();
                views.rows.borrow_mut().clear();
                views.grid.set_sections(Vec::new());
                self.show_library_empty(
                    "Couldn’t read your Library",
                    "Try again in a moment. If this keeps happening, choose Help → Report a Problem…",
                    &[],
                );
                return;
            }
        };
        self.refresh_library_selection(&snapshot);
    }

    fn library_query(views: &LibraryViews) -> LibraryQuery {
        let filter = usize::try_from(views.filter.selectedSegment())
            .ok()
            .and_then(|index| LibraryFilter::ALL.get(index).copied())
            .unwrap_or_default();
        let rating = usize::try_from(views.rating.indexOfSelectedItem())
            .ok()
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| Compatibility::FILTERS.get(index).copied());
        LibraryQuery {
            search: views.search.stringValue().to_string(),
            filter,
            rating,
        }
    }

    pub(super) fn refresh_library_selection(&self, snapshot: &LibrarySnapshot) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let starting = self
            .ivars()
            .pending_library_launch
            .borrow()
            .as_ref()
            .map(|intent| intent.title_id.clone());
        let (mut live, extras) = self.library_state();
        live.starting = starting.as_deref();
        let add_supported = self
            .ivars()
            .controller
            .borrow()
            .guest_app_inventory()
            .is_some_and(|report| report.app_add_supported)
            && !live.shutting_down;
        views.add_app.setEnabled(add_supported);
        views.add_app.setToolTip(
            (!add_supported)
                .then(|| NSString::from_str("Start Limen to add a Windows app."))
                .as_deref(),
        );

        let pending = views.pending_app_selection.borrow().clone();
        if let LibrarySnapshot::Reported(report) = snapshot
            && let Some(id) = pending
            && report.titles.iter().any(|title| title.title_id == id)
        {
            *views.selected_title_id.borrow_mut() = Some(id);
            views.pending_app_selection.borrow_mut().take();
        }
        let query = Self::library_query(views);
        let sections = library_sections(snapshot, &live, &extras, &query);
        let rows = unique_tiles(&sections);
        let selected = views
            .selected_title_id
            .borrow()
            .clone()
            .filter(|id| rows.iter().any(|row| &row.id == id))
            .or_else(|| rows.first().map(|row| row.id.clone()));
        // A search with no matches keeps the last selection for later.
        if selected.is_some() {
            views.selected_title_id.borrow_mut().clone_from(&selected);
        }
        let menus = LibraryMenus::from_snapshot(snapshot, selected.as_deref());
        views.menus.replace(menus);
        if *views.rows.borrow() != rows {
            views.rows.replace(rows);
        }
        views.grid.set_sections(sections);

        let title = match snapshot {
            LibrarySnapshot::Reported(report) => selected
                .as_ref()
                .and_then(|id| report.titles.iter().find(|title| &title.title_id == id)),
            LibrarySnapshot::NotReported => None,
        };
        let Some(title) = title else {
            views.grid.select(None, false);
            self.show_library_nothing_selected(snapshot, &query, add_supported);
            return;
        };
        self.show_library_title(views, title, &live, &extras);
    }

    /// No app to show: either the search or filter matched nothing, or there
    /// are no apps yet.
    fn show_library_nothing_selected(
        &self,
        snapshot: &LibrarySnapshot,
        query: &LibraryQuery,
        add_supported: bool,
    ) {
        let filtered =
            matches!(snapshot, LibrarySnapshot::Reported(report) if !report.titles.is_empty());
        if filtered {
            let (heading, body) = no_results(query);
            self.show_library_empty(
                &heading,
                &body,
                &[("Show All Apps", sel!(showAllLibraryApps:), true)],
            );
            return;
        }
        let (heading, body) = library_empty_state(snapshot, &query.search);
        let mut actions = Vec::new();
        match snapshot {
            LibrarySnapshot::NotReported if !self.ivars().controller.borrow().owns_process() => {
                actions.push(("Start Limen", sel!(startVm:), false));
            }
            LibrarySnapshot::Reported(_) => {
                actions.push(("Show Limen Desktop", sel!(showLimenDesktop:), false));
                if add_supported {
                    actions.push(("Add App…", sel!(addLibraryApp:), false));
                }
            }
            LibrarySnapshot::NotReported => {}
        }
        self.show_library_empty(&heading, &body, &actions);
    }

    fn show_library_title(
        &self,
        views: &LibraryViews,
        title: &LibraryTitle,
        live: &LibraryLive<'_>,
        extras: &LibraryExtras,
    ) {
        let mut detail = library_detail(title, live);
        let mut notes = detail.note.take().into_iter().collect::<Vec<_>>();
        if let Some(status) =
            limen_app::prepared_shaders::status(self.ivars().disks.data_root(), &title.title_id)
        {
            notes.push(status);
        }
        if limen_app::community_compat::improved(self.ivars().disks.data_root(), &title.title_id) {
            notes.push("Runs better since this update.".into());
        }
        detail.note = (!notes.is_empty()).then(|| notes.join("\n"));
        let compatibility = extras.compatibility(&title.title_id);
        self.show_library_detail(&detail);
        views
            .rating_label
            .setStringValue(&NSString::from_str(compatibility.label()));
        views
            .rating_dot
            .setContentTintColor(Some(&grid::tone_color(compatibility.tone())));
        views
            .grid
            .select(Some(&detail.id), detail.primary == LibraryPrimary::Play);
    }

    /// `actions`: title, selector, and whether the grid (not the delegate)
    /// implements it.
    fn show_library_empty(
        &self,
        heading: &str,
        body: &str,
        actions: &[(&str, objc2::runtime::Sel, bool)],
    ) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        for view in [
            &*views.scroll as &NSView,
            &*views.inspector,
            &*views.divider,
        ] {
            view.setHidden(true);
        }
        views.empty.setHidden(false);
        views
            .empty_title
            .setStringValue(&NSString::from_str(heading));
        views.empty_body.setStringValue(&NSString::from_str(body));
        let buttons = [&views.empty_action, &views.empty_second];
        let mut widths = Vec::new();
        for (index, button) in buttons.iter().enumerate() {
            let action = actions.get(index);
            button.setHidden(action.is_none());
            if let Some((title, selector, on_grid)) = action {
                button.setTitle(&NSString::from_str(title));
                // SAFETY: the delegate or the grid implements each selector.
                unsafe {
                    if *on_grid {
                        button.setTarget(Some(&views.grid));
                    } else {
                        button.setTarget(Some(self));
                    }
                    button.setAction(Some(*selector));
                }
                button.sizeToFit();
                widths.push(button.frame().size.width.max(140.0));
            }
        }
        let width = views.empty.frame().size.width;
        let gaps = if widths.len() > 1 { 12.0 } else { 0.0 };
        let total: f64 = widths.iter().sum::<f64>() + gaps;
        let mut x = ((width - total) / 2.0).round();
        let y = views.empty_body.frame().origin.y - 52.0;
        for (button, w) in buttons.iter().zip(&widths) {
            button.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(*w, 34.0)));
            x += w + 12.0;
        }
        views.play.setEnabled(false);
        views.settings.setEnabled(false);
        views.primary.replace(LibraryPrimary::Unavailable);
        self.show_library_rating();
    }

    /// Keep the source and rating right under however many lines the name takes.
    fn place_library_name(views: &LibraryViews, name: &str) {
        views.name.setStringValue(&NSString::from_str(name));
        let name_frame = views.name.frame();
        let top = name_frame.origin.y + name_frame.size.height;
        let fitted = views
            .name
            .cell()
            .map_or(22.0, |cell| {
                cell.cellSizeForBounds(NSRect::new(
                    NSPoint::ZERO,
                    NSSize::new(name_frame.size.width, 84.0),
                ))
                .height
            })
            .min(84.0);
        for (view, offset) in [
            (&*views.source as &NSView, 18.0),
            (&*views.rating_dot, 32.0),
            (&*views.rating_label, 36.0),
        ] {
            let mut origin = view.frame().origin;
            origin.y = top - fitted - offset - 4.0;
            view.setFrameOrigin(origin);
        }
    }

    fn show_library_detail(&self, detail: &LibraryDetail) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        views.empty.setHidden(true);
        for view in [
            &*views.scroll as &NSView,
            &*views.inspector,
            &*views.divider,
        ] {
            view.setHidden(false);
        }
        Self::place_library_name(views, &detail.name);
        let online = limen_app::online_multiplayer::unavailable(&detail.id);
        views.online_note.setHidden(!online);
        views.online_icon.setHidden(!online);
        views
            .source
            .setStringValue(&NSString::from_str(&detail.source));
        for view in &views.cover.subviews() {
            view.removeFromSuperview();
        }
        let tile = views
            .rows
            .borrow()
            .iter()
            .find(|t| t.id == detail.id)
            .cloned();
        let cover = tile.as_ref().map_or_else(
            || Cover::Icon(self.library_icon(&detail.id)),
            |tile| self.library_cover(tile),
        );
        let well = grid::cover_view(
            self.mtm(),
            NSRect::new(NSPoint::ZERO, NSSize::new(COVER_W, COVER_H)),
            &cover,
            None,
            grid::is_dark(&views.inspector),
        );
        views.cover.addSubview(&well);
        views
            .play
            .setTitle(&NSString::from_str(detail.primary.title()));
        views.play.setEnabled(detail.primary.enabled());
        let image = match detail.primary {
            LibraryPrimary::ChooseApp => None,
            LibraryPrimary::Running => symbol("checkmark.circle.fill", "Running"),
            _ => symbol("play.fill", "Play"),
        };
        views.play.setImage(image.as_deref());
        // SAFETY: both selectors are implemented by this retained delegate.
        unsafe {
            views
                .play
                .setAction(Some(if detail.primary == LibraryPrimary::ChooseApp {
                    sel!(addLibraryApp:)
                } else {
                    sel!(startSelectedGame:)
                }));
        }
        views.primary.replace(detail.primary.clone());
        views.can_open_settings.set(detail.can_open_settings);
        views.settings.setEnabled(detail.can_open_settings);
        views.more.setEnabled(detail.can_open_settings);
        if let Some(menu) = views.more.menu() {
            while menu.numberOfItems() > 1 {
                menu.removeItemAtIndex(1);
            }
            self.fill_library_menu(&menu, &views.grid, false);
        }
        let message = views
            .message
            .borrow()
            .as_ref()
            .filter(|(id, _)| id.as_deref() == Some(detail.id.as_str()))
            .filter(|_| detail.primary != LibraryPrimary::Running)
            .map(|(_, text)| text.clone());
        views.note.setStringValue(&NSString::from_str(
            message.as_deref().or(detail.note.as_deref()).unwrap_or(""),
        ));
        views.rule.setHidden(detail.facts.is_empty());
        for (index, (key, value)) in views.fact_keys.iter().zip(&views.fact_values).enumerate() {
            let fact = detail.facts.get(index);
            key.setStringValue(&NSString::from_str(fact.map_or("", |f| f.0)));
            value.setStringValue(&NSString::from_str(fact.map_or("", |f| f.1.as_str())));
        }
        Self::place_library_facts(views);
        self.show_library_rating();
    }

    /// Keep the facts right under the note, or under the buttons when there
    /// is no note.
    fn place_library_facts(views: &LibraryViews) {
        let note = views.note.frame();
        let note_top = views.settings.frame().origin.y - 10.0;
        let text = views.note.stringValue().to_string();
        let height = if text.is_empty() {
            0.0
        } else {
            views
                .note
                .cell()
                .map_or(note.size.height, |cell| {
                    cell.cellSizeForBounds(NSRect::new(
                        NSPoint::ZERO,
                        NSSize::new(note.size.width, 200.0),
                    ))
                    .height
                })
                .min(note.size.height)
                + 8.0
        };
        let rule_y = note_top - height - 8.0;
        let mut frame = views.rule.frame();
        let shift = rule_y - frame.origin.y;
        if shift.abs() < 0.5 {
            return;
        }
        frame.origin.y = rule_y;
        views.rule.setFrame(frame);
        for view in views
            .fact_keys
            .iter()
            .chain(&views.fact_values)
            .map(|field| &**field as &NSView)
            .chain([&*views.online_icon as &NSView, &*views.online_note])
        {
            let mut origin = view.frame().origin;
            origin.y += shift;
            view.setFrameOrigin(origin);
        }
    }

    /// Show the pending session rating as a banner above the grid, or remove
    /// it once the rating is done.
    pub(super) fn show_library_rating(&self) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let panel = self.ivars().rating_panel.borrow();
        let wanted = panel.as_ref().filter(|_| !views.scroll.isHidden());
        let content = views.window.contentView();
        let body_h = content
            .as_ref()
            .map_or(0.0, |c| c.frame().size.height - HEADER_H - 1.0);
        let mut frame = views.scroll.frame();
        let Some(panel) = wanted else {
            if let Some(panel) = panel.as_ref()
                && let Some(view) = panel.view.borrow_mut().take()
            {
                view.removeFromSuperview();
            }
            frame.size.height = body_h;
            views.scroll.setFrame(frame);
            return;
        };
        frame.size.height = body_h - BANNER_H;
        views.scroll.setFrame(frame);
        if panel.view.borrow().is_some() {
            return;
        }
        let Some(content) = content else {
            return;
        };
        let card = super::telemetry_ui::rating_view(self.mtm(), &panel.name, Some(self));
        let size = card.frame().size;
        card.setFrameOrigin(NSPoint::new(20.0, body_h - size.height - 8.0));
        top_anchored(&card, false);
        content.addSubview(&card);
        panel.view.replace(Some(card));
    }

    /// Show a result for the selected app until another app is selected.
    pub(super) fn set_library_message(&self, message: &str) {
        if let Some(views) = self.ivars().library_views.get() {
            let id = views.selected_title_id.borrow().clone();
            views.message.replace(Some((id, message.to_owned())));
            views.note.setStringValue(&NSString::from_str(message));
            Self::place_library_facts(views);
        }
    }

    /// The app's icon exported by the guest, or Limen's icon.
    pub(super) fn library_icon(&self, id: &str) -> Option<Retained<NSImage>> {
        let views = self.ivars().library_views.get()?;
        if let Some(image) = views.icons.borrow().get(id) {
            return Some(image.clone());
        }
        // Windows programs' icons arrive on the control share
        // (limen-title-routes); Steam games' icons on the logs share, where
        // limen-agent exports them.
        let disk = self.ivars().disks.default_disk_path();
        let directories = [
            limen_app::vm_service::guest_control_dir(&disk).join("title-icons"),
            limen_app::vm_service::game_logs_dir(&disk).join("title-icons"),
        ];
        let candidates = directories.iter().flat_map(|directory| {
            ["png", "ico", "jpg"]
                .iter()
                .map(move |extension| directory.join(format!("{id}.{extension}")))
        });
        let exported = candidates.into_iter().find_map(|path| {
            std::fs::symlink_metadata(&path)
                .is_ok_and(|m| m.file_type().is_file() && m.len() <= 4 * 1024 * 1024)
                .then(|| {
                    NSImage::initWithContentsOfFile(
                        NSImage::alloc(),
                        &NSString::from_str(&path.to_string_lossy()),
                    )
                })
                .flatten()
        });
        let image = exported.or_else(|| {
            let catalogue = self.ivars().resources.graphics_catalogue();
            let dir = catalogue.parent().and_then(Path::parent)?;
            NSImage::initWithContentsOfFile(
                NSImage::alloc(),
                &NSString::from_str(&dir.join("Limen.icns").to_string_lossy()),
            )
        })?;
        views
            .icons
            .borrow_mut()
            .insert(id.to_owned(), image.clone());
        Some(image)
    }

    /// Steam cover art when cached, else the icon; asks for missing art.
    fn library_cover(&self, tile: &LibraryTile) -> Cover {
        let Some(views) = self.ivars().library_views.get() else {
            return Cover::Icon(None);
        };
        if let Some((image, kind)) = views.covers.borrow().get(&tile.id) {
            return Cover::Art(image.clone(), *kind);
        }
        if let Some(appid) = tile.steam_app_id {
            let root = self.ivars().disks.data_root();
            if let Some((path, kind)) = limen_app::library_art::cached(root, appid)
                && let Some(image) = NSImage::initWithContentsOfFile(
                    NSImage::alloc(),
                    &NSString::from_str(&path.to_string_lossy()),
                )
            {
                views
                    .covers
                    .borrow_mut()
                    .insert(tile.id.clone(), (image.clone(), kind));
                return Cover::Art(image, kind);
            }
            if let Some(fetcher) = &views.art
                && limen_app::library_art::wanted(root, appid)
                && views.art_pending.borrow_mut().insert(appid)
            {
                fetcher.request(appid);
                views.grid.ensure_art_timer();
            }
        }
        Cover::Icon(self.library_icon(&tile.id))
    }

    /// Collect finished art; returns whether any is still pending.
    fn library_art_tick(&self) -> bool {
        let Some(views) = self.ivars().library_views.get() else {
            return false;
        };
        let Some(fetcher) = &views.art else {
            return false;
        };
        let mut arrived = false;
        while let Ok((appid, ok)) = fetcher.finished.try_recv() {
            views.art_pending.borrow_mut().remove(&appid);
            arrived |= ok;
        }
        if arrived {
            views.grid.reload();
            self.refresh_library_contents();
        }
        !views.art_pending.borrow().is_empty()
    }

    fn library_select(&self, id: &str) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        if views.selected_title_id.borrow().as_deref() == Some(id) {
            return;
        }
        views.pending_app_selection.borrow_mut().take();
        views.message.replace(None);
        *views.selected_title_id.borrow_mut() = Some(id.to_owned());
        self.refresh_library_contents();
    }

    fn library_play(&self) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let primary = views.primary.borrow().clone();
        // SAFETY: both selectors are implemented by this retained delegate.
        unsafe {
            match primary {
                LibraryPrimary::Play => {
                    let _: () = objc2::msg_send![self, startSelectedGame: &*views.play];
                }
                LibraryPrimary::ChooseApp => {
                    let _: () = objc2::msg_send![self, addLibraryApp: &*views.play];
                }
                _ => {}
            }
        }
    }

    fn library_focus_search(&self) {
        if let Some(views) = self.ivars().library_views.get() {
            views.window.makeFirstResponder(Some(&views.search));
        }
    }

    fn library_reset_query(&self) {
        if let Some(views) = self.ivars().library_views.get() {
            views.search.setStringValue(&NSString::from_str(""));
            views.filter.setSelectedSegment(0);
            views.rating.selectItemAtIndex(0);
            self.refresh_library_contents();
        }
    }

    fn library_toggle_favorite(&self) {
        let Some(id) = self
            .ivars()
            .library_views
            .get()
            .and_then(|views| views.selected_title_id.borrow().clone())
        else {
            return;
        };
        if let Err(error) =
            limen_app::library_grid::toggle_favorite(&self.ivars().application_support, &id)
        {
            eprintln!("Library favorites: {error:#}");
            self.set_library_message("Couldn’t save your favorites. Try again.");
            return;
        }
        self.refresh_library_contents();
    }

    /// The right-click menu for the selected app.
    fn library_menu(&self, grid: &LibraryGrid) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        menu.setAutoenablesItems(false);
        self.fill_library_menu(&menu, grid, true);
        menu
    }

    fn fill_library_menu(&self, menu: &NSMenu, grid: &LibraryGrid, with_primary: bool) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let mtm = self.mtm();
        let me: &objc2::runtime::AnyObject = self;
        let grid_target: &objc2::runtime::AnyObject = grid;
        let settings = views.can_open_settings.get();
        if with_primary {
            let primary = views.primary.borrow().clone();
            let (title, action) = if primary == LibraryPrimary::ChooseApp {
                ("Choose App…", sel!(addLibraryApp:))
            } else {
                ("Play", sel!(startSelectedGame:))
            };
            menu.addItem(&menu_item(mtm, title, action, me, primary.enabled()));
            menu.addItem(&menu_item(
                mtm,
                "App Settings…",
                sel!(showTitleSettings:),
                me,
                settings,
            ));
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        let favorite = views.selected_title_id.borrow().as_ref().is_some_and(|id| {
            limen_app::library_grid::load_favorites(&self.ivars().application_support).contains(id)
        });
        menu.addItem(&menu_item(
            mtm,
            if favorite {
                "Remove from Favorites"
            } else {
                "Add to Favorites"
            },
            sel!(toggleLibraryFavorite:),
            grid_target,
            views.selected_title_id.borrow().is_some(),
        ));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        for (title, action) in [
            ("History…", sel!(showGameHistory:)),
            ("Windows Components…", sel!(showDependencies:)),
            ("Show Logs in Finder", sel!(showSessionLogs:)),
        ] {
            menu.addItem(&menu_item(mtm, title, action, me, settings));
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&menu_item(
            mtm,
            "Report a Problem…",
            sel!(reportGameProblem:),
            me,
            settings,
        ));
    }
}
