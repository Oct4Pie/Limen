//! Host handoff policy. A subscription and a confirmed presentation are
//! separate steps. Each managed window gets its own state.

use crate::desktop_geometry::GuestViewport;
use limen_core::AppWindowMode;
use limen_protocol::{
    APP_WINDOW_CONTROL_VERSION, AppWindowControls, AppWindowOperation, WindowReport, WindowRequest,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Desktop,
    Exporting(u64),
    Native,
    Docking(u64),
}

impl Placement {
    #[must_use]
    pub fn native_visible(self) -> bool {
        matches!(self, Self::Native | Self::Docking(_))
    }

    #[must_use]
    pub fn desktop_visible(self) -> bool {
        self != Self::Native
    }
}

#[derive(Debug, Default)]
pub struct WindowHandoff {
    placement: Placement,
    serial: u64,
}

impl WindowHandoff {
    #[must_use]
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// Outside Always on Mac a window leaves the desktop only when the
    /// player pops it out.
    pub fn begin_export(
        &mut self,
        mode: AppWindowMode,
        export_supported: bool,
        desktop_required: bool,
        popped_out: bool,
    ) -> Option<u64> {
        let requested = mode == AppWindowMode::Always || popped_out;
        if self.placement != Placement::Desktop
            || !requested
            || !export_supported
            || desktop_required
        {
            return None;
        }
        let serial = self.next_serial()?;
        self.placement = Placement::Exporting(serial);
        Some(serial)
    }

    /// Call only after Metal confirms presentation, using the serial from
    /// this export attempt. A delayed completion can't finish a later one.
    pub fn native_presented(&mut self, serial: u64) -> bool {
        self.finish(Placement::Exporting(serial), Placement::Native)
    }

    pub fn begin_dock(&mut self) -> Option<u64> {
        if self.placement != Placement::Native {
            return None;
        }
        let serial = self.next_serial()?;
        self.placement = Placement::Docking(serial);
        Some(serial)
    }

    /// The desktop must have presented the restored window.
    pub fn desktop_presented(&mut self, serial: u64) -> bool {
        self.finish(Placement::Docking(serial), Placement::Desktop)
    }

    pub fn cancel_export(&mut self, serial: u64) -> bool {
        self.finish(Placement::Exporting(serial), Placement::Desktop)
    }

    pub fn cancel_dock(&mut self, serial: u64) -> bool {
        self.finish(Placement::Docking(serial), Placement::Native)
    }

    /// Close or capability loss invalidates queued confirmations.
    pub fn reset(&mut self) {
        self.placement = Placement::Desktop;
    }

    fn next_serial(&mut self) -> Option<u64> {
        self.serial = self.serial.checked_add(1)?;
        Some(self.serial)
    }

    fn finish(&mut self, pending: Placement, placement: Placement) -> bool {
        if self.placement != pending {
            return false;
        }
        self.placement = placement;
        true
    }
}

#[must_use]
pub fn show_desktop(
    mode: AppWindowMode,
    bridge_ready: bool,
    desktop_requested: bool,
    desktop_required: bool,
    placements: impl IntoIterator<Item = Placement>,
) -> bool {
    mode != AppWindowMode::Always
        || !bridge_ready
        || desktop_requested
        || desktop_required
        || placements
            .into_iter()
            .any(|placement| placement != Placement::Native)
}

/// The App windows mode after View → Enter/Exit Always on Mac (⌃⌘C or an
/// app's Exit Always on Mac). Leaving a saved Always on Mac goes to the
/// Limen window; the switch is saved as the App windows setting.
#[must_use]
pub fn switched_mode(saved: AppWindowMode, always: bool) -> AppWindowMode {
    match (always, saved) {
        (true, _) => AppWindowMode::Always,
        (false, AppWindowMode::Always) => AppWindowMode::Off,
        (false, saved) => saved,
    }
}

/// A rectangle in screen points, y up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    #[must_use]
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

#[derive(Debug, PartialEq)]
pub enum DragStep {
    /// Export the window and end the guest move; its Mac window opens with
    /// the guest area's top-left here.
    Start {
        id: String,
        top_left: (f64, f64),
    },
    Follow {
        id: String,
        top_left: (f64, f64),
    },
    /// The button came up; the Mac window stays where it is.
    End {
        id: String,
    },
}

/// Drag out to Mac: a guest move that leaves the Limen window carries on
/// as a Mac window under the pointer.
#[derive(Debug, Default)]
pub struct DragOut {
    drag: Option<Drag>,
    /// A guest move seen with the Mac button down, and when the button was
    /// first seen up while the guest still moved it.
    pressed_move: Option<(String, Option<std::time::Instant>)>,
}

/// How long a guest move may outlive the Mac button before Home ends it.
pub const STALE_MOVE: std::time::Duration = std::time::Duration::from_millis(400);

#[derive(Debug)]
struct Drag {
    id: String,
    grab: (f64, f64),
    top_left: (f64, f64),
}

impl DragOut {
    /// `moving` is the window the compositor is moving and where the
    /// pointer took hold of it, from the guest area's top-left in points.
    pub fn step(
        &mut self,
        moving: Option<(&str, (i32, i32))>,
        button_down: bool,
        pointer: (f64, f64),
        content: ScreenRect,
    ) -> Option<DragStep> {
        if let Some(drag) = &mut self.drag {
            if !button_down {
                let id = std::mem::take(&mut drag.id);
                self.drag = None;
                return Some(DragStep::End { id });
            }
            let top_left = (pointer.0 - drag.grab.0, pointer.1 + drag.grab.1);
            if top_left == drag.top_left {
                return None;
            }
            drag.top_left = top_left;
            return Some(DragStep::Follow {
                id: drag.id.clone(),
                top_left,
            });
        }
        let (id, (x, y)) = moving?;
        if !button_down || content.contains(pointer) {
            return None;
        }
        let grab = (f64::from(x), f64::from(y));
        let top_left = (pointer.0 - grab.0, pointer.1 + grab.1);
        self.drag = Some(Drag {
            id: id.to_owned(),
            grab,
            top_left,
        });
        Some(DragStep::Start {
            id: id.to_owned(),
            top_left,
        })
    }

    /// A guest move that began with the Mac button down must end when the
    /// button is up, however the release was lost (released outside every
    /// window, after a focus change, or never delivered). Returns the
    /// window whose move to end. Moves started without the button (the
    /// window menu's Move) are left alone.
    pub fn stale_move(
        &mut self,
        moving: Option<&str>,
        button_down: bool,
        now: std::time::Instant,
    ) -> Option<String> {
        let Some(id) = moving else {
            self.pressed_move = None;
            return None;
        };
        if self
            .pressed_move
            .as_ref()
            .is_some_and(|(seen, _)| seen != id)
        {
            self.pressed_move = None;
        }
        if button_down {
            self.pressed_move = Some((id.to_owned(), None));
            return None;
        }
        let (_, released) = self.pressed_move.as_mut()?;
        let since = *released.get_or_insert(now);
        if now.duration_since(since) < STALE_MOVE {
            return None;
        }
        self.pressed_move = None;
        Some(id.to_owned())
    }

    #[must_use]
    pub fn top_left(&self, id: &str) -> Option<(f64, f64)> {
        self.drag
            .as_ref()
            .filter(|drag| drag.id == id)
            .map(|drag| drag.top_left)
    }
}

/// Where a window dropped over the Limen window goes on the guest desktop:
/// its guest area's top-left, in layout units, kept on the desktop.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn dock_point(
    content: ScreenRect,
    guest: (f64, f64),
    top_left: (f64, f64),
    size: (f64, f64),
) -> (i32, i32) {
    let scale = guest.0 / content.width.max(1.0);
    let x = (top_left.0 - content.x) * scale;
    let y = (content.y + content.height - top_left.1) * scale;
    // The whole window lands on the desktop; a larger one keeps its top left.
    (
        x.clamp(0.0, (guest.0 - size.0).max(0.0)).round() as i32,
        y.clamp(0.0, (guest.1 - size.1).max(0.0)).round() as i32,
    )
}

/// Where a Mac window opens: over the guest window's place on the Limen
/// window's desktop, kept inside the screen's usable area. `desktop` is the
/// guest image on screen, `guest` the desktop in layout units, `position`
/// the window's top-left on it and `frame` the Mac window's size with its
/// title strip `title` high. Returns the guest area's top-left (y up).
#[must_use]
pub fn mapped_top_left(
    desktop: ScreenRect,
    guest: (f64, f64),
    position: (i32, i32),
    frame: (f64, f64),
    title: f64,
    visible: ScreenRect,
) -> (f64, f64) {
    let scale_x = desktop.width / guest.0.max(1.0);
    let scale_y = desktop.height / guest.1.max(1.0);
    let x = desktop.x + f64::from(position.0) * scale_x;
    let top = desktop.y + desktop.height - f64::from(position.1) * scale_y;
    let right = visible.x + visible.width - frame.0;
    let x = if right < visible.x {
        visible.x
    } else {
        x.clamp(visible.x, right)
    };
    // The title strip stays below the menu bar; a window taller than the
    // screen keeps its top.
    let highest = visible.y + visible.height - title;
    let lowest = visible.y + frame.1 - title;
    let top = if lowest > highest {
        highest
    } else {
        top.clamp(lowest, highest)
    };
    (x, top)
}

/// A guest window that can pop out to the Mac or back into Limen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopWindow {
    pub id: String,
    pub title: String,
    /// It shows on the Mac now.
    pub popped: bool,
    /// It has the guest's keyboard focus.
    pub active: bool,
}

/// Top-level windows that can move between the desktop and the Mac:
/// captured, not a dialog, not minimized or full screen.
#[must_use]
pub fn pop_windows(
    windows: &[limen_protocol::GuestWindow],
    controls: &AppWindowControls,
) -> Vec<PopWindow> {
    if controls.version != APP_WINDOW_CONTROL_VERSION || !controls.policy_supported {
        return Vec::new();
    }
    windows
        .iter()
        .filter(|window| window.fullscreen != Some(true))
        .filter_map(|window| {
            let state = controls
                .windows
                .iter()
                .find(|state| state.id == window.id)?;
            (state.capture_id.is_some() && state.parent_id.is_none() && !state.minimized).then(
                || PopWindow {
                    id: window.id.clone(),
                    title: if window.title.trim().is_empty() {
                        window.app_id.clone()
                    } else {
                        window.title.clone()
                    },
                    popped: controls.streams.iter().any(|stream| stream.id == window.id),
                    active: window.active,
                },
            )
        })
        .collect()
}

/// Pop Out to Mac acts on the desktop window that has focus.
#[must_use]
pub fn focused_pop_out(windows: &[PopWindow]) -> Option<&str> {
    windows
        .iter()
        .find(|window| window.active && !window.popped)
        .map(|window| window.id.as_str())
}

/// Input is eligible once the compositor confirms the current `AppKit` key
/// window. The caller releases held input before replacing a key target.
#[derive(Debug, Default)]
pub struct WindowFocus {
    target: Option<String>,
    serial: u64,
    awaiting_activation: bool,
    /// The guest acknowledged the current request. X11 windows report
    /// active a moment after the acknowledgement.
    delivered: bool,
    confirmed: bool,
}

impl WindowFocus {
    pub fn key_changed(
        &mut self,
        id: Option<&str>,
        controls: Option<&AppWindowControls>,
    ) -> Option<WindowRequest> {
        self.confirmed = false;
        self.awaiting_activation = false;
        self.delivered = false;
        self.target = None;
        let id = id?;
        let controls = controls?;
        if controls.version != APP_WINDOW_CONTROL_VERSION
            || !controls.activation_supported
            || !controls.windows.iter().any(|window| window.id == id)
        {
            return None;
        }
        self.serial = self.serial.checked_add(1)?;
        self.target = Some(id.to_owned());
        self.awaiting_activation = true;
        Some(WindowRequest::AppWindowActivate {
            version: APP_WINDOW_CONTROL_VERSION,
            id: id.to_owned(),
            request_id: self.serial,
        })
    }

    /// A window dragged out of Home is activated again once its guest move
    /// ended: labwc does not take keyboard focus during a move, and the
    /// helper may have become key before it ended.
    pub fn move_ended(
        &mut self,
        id: &str,
        controls: Option<&AppWindowControls>,
    ) -> Option<WindowRequest> {
        self.key_changed(Some(id), controls)
    }

    /// Inactive reports revoke input immediately. Activation must name the
    /// exact window and be correlated with the current request.
    pub fn observe_guest_report(&mut self, report: &WindowReport) {
        if report.error
            || !report.app_window_controls.as_ref().is_some_and(|controls| {
                controls.activation_supported && controls.version == APP_WINDOW_CONTROL_VERSION
            })
        {
            self.awaiting_activation = false;
            self.delivered = false;
            self.confirmed = false;
            return;
        }
        let active = self.target.as_deref().is_some_and(|target| {
            report
                .windows
                .iter()
                .any(|window| window.active && window.id == target)
        });
        if let Some(receipt) = &report.app_window_activation {
            if receipt.request_id != self.serial
                || Some(receipt.id.as_str()) != self.target.as_deref()
            {
                return;
            }
            self.delivered |= self.awaiting_activation;
            self.awaiting_activation = false;
        }
        let was_confirmed = self.confirmed;
        self.confirmed = self.delivered && active;
        // Losing guest focus needs a new request.
        self.delivered &= !was_confirmed || self.confirmed;
    }

    #[must_use]
    pub fn input_target(&self) -> Option<&str> {
        self.target.as_deref().filter(|_| self.confirmed)
    }
}

#[must_use]
pub fn window_operation(
    controls: &AppWindowControls,
    id: &str,
    operation: AppWindowOperation,
) -> Option<WindowRequest> {
    if controls.version != APP_WINDOW_CONTROL_VERSION {
        return None;
    }
    let current = controls.windows.iter().find(|window| window.id == id)?;
    let already_applied = match operation {
        AppWindowOperation::Minimize => current.minimized,
        AppWindowOperation::Unminimize => !current.minimized,
        AppWindowOperation::Maximize => current.maximized,
        AppWindowOperation::Unmaximize => !current.maximized,
    };
    (!already_applied).then(|| WindowRequest::AppWindowOperation {
        version: APP_WINDOW_CONTROL_VERSION,
        id: id.to_owned(),
        operation,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPoint {
    pub geometry_generation: u64,
    pub x: u32,
    pub y: u32,
}

/// Map `AppKit` points to the window's guest logical coordinates. Resize
/// requests only change this mapping once the matching geometry is committed.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn window_point(
    viewport: GuestViewport,
    logical_size: [u32; 2],
    geometry_generation: u64,
    position: [f64; 2],
    dragging: bool,
) -> Option<WindowPoint> {
    let [width, height] = logical_size;
    let [x, y] = position;
    if width == 0
        || height == 0
        || ![
            viewport.x,
            viewport.y,
            viewport.width,
            viewport.height,
            x,
            y,
        ]
        .into_iter()
        .all(f64::is_finite)
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return None;
    }
    let x = (x - viewport.x) / viewport.width;
    let y = 1.0 - (y - viewport.y) / viewport.height;
    if !dragging && (!(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y)) {
        return None;
    }
    Some(WindowPoint {
        geometry_generation,
        x: ((x.clamp(0.0, 1.0) * f64::from(width)) as u32).min(width - 1),
        y: ((y.clamp(0.0, 1.0) * f64::from(height)) as u32).min(height - 1),
    })
}

/// Guest paths for Mac files: `/mnt/mac/<share>/<relative path>`. Files
/// outside every shared folder come back in the second list.
#[must_use]
pub fn guest_paths(
    shares: &[limen_core::SharedFolder],
    paths: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut guest = Vec::new();
    let mut missing = Vec::new();
    for path in paths {
        let mac = std::path::Path::new(path);
        let found = shares.iter().find_map(|share| {
            let relative = mac.strip_prefix(&share.path).ok()?;
            let relative = relative.to_str()?;
            let mut out = share.guest_path();
            if !relative.is_empty() {
                out.push('/');
                out.push_str(relative);
            }
            Some(out)
        });
        match found {
            Some(out) if out.len() <= 1024 && !out.contains('\0') => guest.push(out),
            _ => missing.push(path.clone()),
        }
    }
    (guest, missing)
}

/// The folder to offer sharing for a dropped file: its own folder, never
/// the home folder or anything above it.
#[must_use]
pub fn folder_to_share(
    file: &std::path::Path,
    home: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let folder = file.parent()?;
    (folder.is_absolute() && folder.starts_with(home) && folder != home)
        .then(|| folder.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_always_on_mac_saves_the_limen_window() {
        use AppWindowMode::{Always, DragOut, Off};
        assert_eq!(switched_mode(Always, false), Off);
        assert_eq!(switched_mode(Off, true), Always);
        assert_eq!(switched_mode(DragOut, true), Always);
        // A session that entered from another mode returns to it.
        assert_eq!(switched_mode(DragOut, false), DragOut);
        assert_eq!(switched_mode(Off, false), Off);
    }

    #[test]
    fn a_guest_move_outliving_the_mac_button_is_ended() {
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let mut drag = DragOut::default();
        // The window menu's Move runs with the button up: left alone.
        assert_eq!(drag.stale_move(Some("a"), false, at(0)), None);
        assert_eq!(drag.stale_move(Some("a"), false, at(5_000)), None);
        // A pressed move whose release never reached the guest.
        assert_eq!(drag.stale_move(Some("a"), true, at(0)), None);
        assert_eq!(drag.stale_move(Some("a"), false, at(100)), None);
        assert_eq!(drag.stale_move(Some("a"), false, at(300)), None);
        assert_eq!(drag.stale_move(Some("a"), false, at(500)), Some("a".into()));
        assert_eq!(drag.stale_move(Some("a"), false, at(2_000)), None);
        // A release the guest handles in time needs nothing.
        assert_eq!(drag.stale_move(Some("b"), true, at(3_000)), None);
        assert_eq!(drag.stale_move(Some("b"), false, at(3_100)), None);
        assert_eq!(drag.stale_move(None, false, at(3_200)), None);
        assert_eq!(drag.stale_move(Some("b"), false, at(9_000)), None);
        // Pressing again restarts the wait.
        assert_eq!(drag.stale_move(Some("c"), true, at(10_000)), None);
        assert_eq!(drag.stale_move(Some("c"), false, at(10_300)), None);
        assert_eq!(drag.stale_move(Some("c"), true, at(10_350)), None);
        assert_eq!(drag.stale_move(Some("c"), false, at(10_600)), None);
        assert_eq!(
            drag.stale_move(Some("c"), false, at(11_000)),
            Some("c".into())
        );
    }

    #[test]
    fn only_a_folder_inside_home_is_offered_for_sharing() {
        let home = std::path::Path::new("/Users/limen");
        assert_eq!(
            folder_to_share("/Users/limen/Desktop/x.txt".as_ref(), home),
            Some("/Users/limen/Desktop".into())
        );
        assert_eq!(folder_to_share("/Users/limen/x.txt".as_ref(), home), None);
        assert_eq!(folder_to_share("/Volumes/USB/x.txt".as_ref(), home), None);
    }

    #[test]
    fn dropped_files_map_into_their_shared_folder() {
        let shares = [limen_core::SharedFolder {
            name: "Documents".into(),
            path: "/Users/limen/Documents".into(),
            read_only: true,
        }];
        let (guest, missing) = guest_paths(
            &shares,
            &[
                "/Users/limen/Documents/notes/todo.txt".into(),
                "/Users/limen/Desktop/x.txt".into(),
                "/Users/limen/DocumentsOld/y.txt".into(),
            ],
        );
        assert_eq!(guest, ["/mnt/mac/Shared/Documents/notes/todo.txt"]);
        assert_eq!(
            missing,
            [
                "/Users/limen/Desktop/x.txt",
                "/Users/limen/DocumentsOld/y.txt"
            ]
        );
    }

    const HOME: ScreenRect = ScreenRect {
        x: 100.0,
        y: 50.0,
        width: 800.0,
        height: 600.0,
    };

    #[test]
    fn a_move_past_the_edge_becomes_a_mac_window_under_the_pointer() {
        let mut drag = DragOut::default();
        let moving = Some(("session:3", (30, -12)));
        // Inside, or without a compositor move, nothing happens.
        assert_eq!(drag.step(moving, true, (500.0, 300.0), HOME), None);
        assert_eq!(drag.step(None, true, (950.0, 300.0), HOME), None);
        assert_eq!(drag.step(moving, false, (950.0, 300.0), HOME), None);
        let start = DragStep::Start {
            id: "session:3".into(),
            top_left: (920.0, 288.0),
        };
        assert_eq!(drag.step(moving, true, (950.0, 300.0), HOME), Some(start));
        assert_eq!(drag.top_left("session:3"), Some((920.0, 288.0)));
        assert_eq!(drag.top_left("session:4"), None);
        // Follows the pointer, even back over Home, once per change.
        assert_eq!(drag.step(None, true, (950.0, 300.0), HOME), None);
        assert_eq!(
            drag.step(None, true, (700.0, 320.0), HOME),
            Some(DragStep::Follow {
                id: "session:3".into(),
                top_left: (670.0, 308.0)
            })
        );
        assert_eq!(
            drag.step(moving, false, (700.0, 320.0), HOME),
            Some(DragStep::End {
                id: "session:3".into()
            })
        );
        assert_eq!(drag.top_left("session:3"), None);
        assert_eq!(drag.step(moving, false, (950.0, 300.0), HOME), None);
    }

    #[test]
    fn a_popped_window_opens_over_its_place_on_the_desktop() {
        // A 1600x1200 desktop shown at half size; the screen is 1000x800
        // below a 30 pt menu bar.
        let guest = (1600.0, 1200.0);
        let screen = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 770.0,
        };
        let place = |position, frame| mapped_top_left(HOME, guest, position, frame, 28.0, screen);
        assert_eq!(place((400, 200), (300.0, 228.0)), (300.0, 550.0));
        assert_eq!(place((0, 0), (300.0, 228.0)), (100.0, 650.0));
        // Off the right edge and below the bottom: pulled back on screen.
        assert_eq!(place((1500, 1100), (300.0, 228.0)), (700.0, 200.0));
        // The title strip stays under the menu bar.
        let high = ScreenRect {
            y: 0.0,
            height: 600.0,
            ..screen
        };
        assert_eq!(
            mapped_top_left(HOME, guest, (0, 0), (300.0, 228.0), 28.0, high),
            (100.0, 572.0)
        );
        // Wider or taller than the screen: its top-left corner shows.
        assert_eq!(place((800, 600), (1200.0, 900.0)), (0.0, 742.0));
    }

    #[test]
    fn pop_out_lists_top_level_captured_windows() {
        let state = |id: &str, capture: bool, parent: Option<&str>, minimized| AppWindowState {
            id: id.to_owned(),
            minimized,
            maximized: false,
            capture_id: capture.then(|| format!("c-{id}")),
            parent_id: parent.map(str::to_owned),
            moving: None,
        };
        let window = |id: &str, title: &str, active, fullscreen| limen_protocol::GuestWindow {
            id: id.to_owned(),
            title: title.to_owned(),
            app_id: format!("app-{id}"),
            active,
            fullscreen: Some(fullscreen),
            can_terminate: false,
        };
        let mut controls = AppWindowControls {
            version: APP_WINDOW_CONTROL_VERSION,
            activation_supported: true,
            windows: vec![
                state("a", true, None, false),
                state("b", true, None, false),
                state("dialog", true, Some("a"), false),
                state("uncaptured", false, None, false),
                state("min", true, None, true),
                state("game", true, None, false),
            ],
            stream_version: None,
            streams: Vec::new(),
            resize_supported: true,
            drag_supported: true,
            policy_supported: true,
            apps: Vec::new(),
        };
        let windows = [
            window("a", "Notepad", false, false),
            window("b", "", true, false),
            window("dialog", "Save", false, false),
            window("uncaptured", "x", false, false),
            window("min", "y", false, false),
            window("game", "Game", false, true),
        ];
        let listed = pop_windows(&windows, &controls);
        assert_eq!(
            listed,
            [
                PopWindow {
                    id: "a".into(),
                    title: "Notepad".into(),
                    popped: false,
                    active: false
                },
                PopWindow {
                    id: "b".into(),
                    title: "app-b".into(),
                    popped: false,
                    active: true
                },
            ]
        );
        assert_eq!(focused_pop_out(&listed), Some("b"));
        // A window on the Mac pops back; focus on it pops nothing out.
        controls.streams.push(limen_protocol::AppWindowStream {
            id: "b".into(),
            stream: 1,
            generation: 1,
            width: 2,
            height: 2,
            stride: 8,
            format: 0,
            resources: Vec::new(),
            x: 0,
            y: 0,
            layout_width: 0,
            layout_height: 0,
            parent_id: None,
            popup: false,
        });
        let listed = pop_windows(&windows, &controls);
        assert!(listed[1].popped);
        assert_eq!(focused_pop_out(&listed), None);
        // Old guests without the export policy offer nothing.
        controls.policy_supported = false;
        assert!(pop_windows(&windows, &controls).is_empty());
    }

    #[test]
    fn a_drop_over_home_maps_to_the_guest_desktop() {
        // A 1600x1200 guest shown at half size.
        let guest = (1600.0, 1200.0);
        let small = (1.0, 1.0);
        assert_eq!(dock_point(HOME, guest, (300.0, 550.0), small), (400, 200));
        assert_eq!(dock_point(HOME, guest, (50.0, 700.0), small), (0, 0));
        assert_eq!(dock_point(HOME, guest, (2000.0, 0.0), small), (1599, 1199));
        // A window dropped near the bottom right stays wholly inside.
        assert_eq!(
            dock_point(HOME, guest, (700.0, 200.0), (600.0, 500.0)),
            (1000, 700)
        );
        assert_eq!(
            dock_point(HOME, guest, (300.0, 550.0), (2000.0, 1500.0)),
            (0, 0)
        );
        assert!(HOME.contains((100.0, 50.0)));
        assert!(!HOME.contains((900.0, 300.0)));
    }
    use limen_protocol::AppWindowState;

    #[test]
    fn pop_out_needs_the_player_and_keeps_source_until_destination_presents() {
        let mut window = WindowHandoff::default();
        assert_eq!(
            window.begin_export(AppWindowMode::Off, true, false, false),
            None
        );
        assert_eq!(
            window.begin_export(AppWindowMode::DragOut, true, false, false),
            None
        );
        assert_eq!(
            window.begin_export(AppWindowMode::Off, false, false, true),
            None
        );
        let first = window
            .begin_export(AppWindowMode::Off, true, false, true)
            .unwrap();
        assert!(window.placement().desktop_visible());
        assert!(window.cancel_export(first));
        let second = window
            .begin_export(AppWindowMode::Off, true, false, true)
            .unwrap();
        assert!(!window.native_presented(first));
        assert!(window.native_presented(second));
        assert!(window.placement().native_visible());
        let dock = window.begin_dock().unwrap();
        assert!(window.placement().native_visible());
        assert!(window.placement().desktop_visible());
        assert!(!window.desktop_presented(second));
        assert!(window.cancel_dock(dock));
        let dock_again = window.begin_dock().unwrap();
        assert!(!window.desktop_presented(dock));
        assert!(window.desktop_presented(dock_again));
        assert!(window.placement().desktop_visible());
    }

    #[test]
    fn always_waits_for_two_frames_and_recovers_desktop() {
        let mut windows = [WindowHandoff::default(), WindowHandoff::default()];
        assert_eq!(
            windows[0].begin_export(AppWindowMode::Always, false, false, false),
            None
        );
        assert_eq!(
            windows[0].begin_export(AppWindowMode::Always, true, true, false),
            None
        );
        let [first, second] = windows.each_mut().map(|window| {
            window
                .begin_export(AppWindowMode::Always, true, false, false)
                .unwrap()
        });
        assert!(windows[0].native_presented(first));
        let placements =
            |windows: &[WindowHandoff; 2]| windows.each_ref().map(WindowHandoff::placement);
        assert!(show_desktop(
            AppWindowMode::Always,
            true,
            false,
            false,
            placements(&windows)
        ));
        assert!(windows[1].native_presented(second));
        assert!(!show_desktop(
            AppWindowMode::Always,
            true,
            false,
            false,
            placements(&windows)
        ));
        assert!(show_desktop(
            AppWindowMode::Always,
            true,
            true,
            false,
            placements(&windows)
        ));
        assert!(show_desktop(
            AppWindowMode::Always,
            true,
            false,
            true,
            placements(&windows)
        ));
        windows.iter_mut().for_each(WindowHandoff::reset);
        assert!(!windows[1].native_presented(second));
        assert!(show_desktop(AppWindowMode::Always, false, false, false, []));
        assert!(show_desktop(AppWindowMode::Off, true, false, false, []));
    }

    #[test]
    fn activation_requires_exact_current_receipt_and_reported_focus() {
        let controls = AppWindowControls {
            version: APP_WINDOW_CONTROL_VERSION,
            activation_supported: true,
            windows: ["window-a", "window-b"]
                .into_iter()
                .map(|id| AppWindowState {
                    id: id.to_owned(),
                    minimized: false,
                    maximized: false,
                    capture_id: None,
                    parent_id: None,
                    moving: None,
                })
                .collect(),
            stream_version: None,
            streams: Vec::new(),
            resize_supported: false,
            drag_supported: false,
            policy_supported: false,
            apps: Vec::new(),
        };
        let report = |id: &str, receipt: Option<(&str, u64, bool)>| WindowReport {
            app_window_controls: Some(controls.clone()),
            windows: vec![limen_protocol::GuestWindow {
                id: id.to_owned(),
                title: String::new(),
                app_id: String::new(),
                active: true,
                fullscreen: None,
                can_terminate: false,
            }],
            app_window_activation: receipt.map(|(target, request_id, active)| {
                limen_protocol::AppWindowActivation {
                    id: target.to_owned(),
                    request_id,
                    active,
                }
            }),
            ..WindowReport::default()
        };
        let mut focus = WindowFocus::default();
        assert_eq!(focus.key_changed(Some("window-a"), None), None);
        let request = focus
            .key_changed(Some("window-a"), Some(&controls))
            .unwrap();
        assert_eq!(
            request,
            WindowRequest::AppWindowActivate {
                version: APP_WINDOW_CONTROL_VERSION,
                id: "window-a".to_owned(),
                request_id: 1,
            }
        );
        focus.observe_guest_report(&report("window-a", None));
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-a", Some(("window-a", 1, true))));
        assert_eq!(focus.input_target(), Some("window-a"));
        focus.key_changed(Some("window-b"), Some(&controls));
        focus.key_changed(Some("window-a"), Some(&controls));
        focus.observe_guest_report(&report("window-a", Some(("window-a", 1, true))));
        focus.observe_guest_report(&report("window-a", Some(("window-b", 3, true))));
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-a", Some(("window-a", 3, true))));
        assert_eq!(focus.input_target(), Some("window-a"));
        focus.observe_guest_report(&report("window-b", None));
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-a", Some(("window-a", 3, true))));
        assert_eq!(focus.input_target(), None);
        focus.key_changed(None, Some(&controls));
        focus.observe_guest_report(&report("window-a", Some(("window-a", 3, true))));
        assert_eq!(focus.input_target(), None);

        // Activated while the guest still moved it: a new request, and
        // input waits for its receipt.
        assert_eq!(
            focus.move_ended("window-a", Some(&controls)),
            Some(WindowRequest::AppWindowActivate {
                version: APP_WINDOW_CONTROL_VERSION,
                id: "window-a".to_owned(),
                request_id: 4,
            })
        );
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-a", Some(("window-a", 3, true))));
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-a", Some(("window-a", 4, true))));
        assert_eq!(focus.input_target(), Some("window-a"));

        // An X11 window turns active after the receipt.
        focus.key_changed(Some("window-b"), Some(&controls));
        focus.observe_guest_report(&report("window-a", Some(("window-b", 5, false))));
        assert_eq!(focus.input_target(), None);
        focus.observe_guest_report(&report("window-b", None));
        assert_eq!(focus.input_target(), Some("window-b"));
    }

    #[test]
    fn fake_window_operations_target_the_id_and_wire_version() {
        let state = |id: &str| AppWindowState {
            id: id.to_owned(),
            minimized: false,
            maximized: false,
            capture_id: None,
            parent_id: None,
            moving: None,
        };
        let mut controls = AppWindowControls {
            version: APP_WINDOW_CONTROL_VERSION,
            activation_supported: false,
            windows: vec![state("window-a"), state("window-b")],
            stream_version: None,
            streams: Vec::new(),
            resize_supported: false,
            drag_supported: false,
            policy_supported: false,
            apps: Vec::new(),
        };
        for operation in [
            AppWindowOperation::Minimize,
            AppWindowOperation::Unminimize,
            AppWindowOperation::Maximize,
            AppWindowOperation::Unmaximize,
        ] {
            assert_eq!(
                window_operation(&controls, "window-b", operation),
                Some(WindowRequest::AppWindowOperation {
                    version: APP_WINDOW_CONTROL_VERSION,
                    id: "window-b".to_owned(),
                    operation,
                })
            );
            match operation {
                AppWindowOperation::Minimize => controls.windows[1].minimized = true,
                AppWindowOperation::Unminimize => controls.windows[1].minimized = false,
                AppWindowOperation::Maximize => controls.windows[1].maximized = true,
                AppWindowOperation::Unmaximize => controls.windows[1].maximized = false,
            }
            assert_eq!(window_operation(&controls, "window-b", operation), None);
        }
        assert_eq!(
            window_operation(&controls, "closed", AppWindowOperation::Maximize),
            None
        );
        controls.version += 1;
        assert_eq!(
            window_operation(&controls, "window-b", AppWindowOperation::Maximize),
            None
        );
    }

    #[test]
    fn appkit_points_map_once_to_logical_coordinates_and_keep_resize_generation() {
        let viewport = GuestViewport::fit(200.0, 200.0, 800, 400);
        let translate = |point, drag| window_point(viewport, [800, 400], 17, point, drag);
        assert_eq!(
            translate([25.0, 125.0], false),
            Some(WindowPoint {
                geometry_generation: 17,
                x: 100,
                y: 100
            })
        );
        assert_eq!(translate([200.0, 160.0], false), None);
        assert_eq!(
            translate([220.0, 25.0], true),
            Some(WindowPoint {
                geometry_generation: 17,
                x: 799,
                y: 399
            })
        );
        assert_eq!(translate([f64::NAN, 25.0], true), None);
    }
}
