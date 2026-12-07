//! Exported guest windows shown as separate Mac windows.
//!
//! The guest exports a window's capture buffers; the VMM copies each frame
//! into one of this window's `IOSurface` slots (`limen_xpc::app_windows`).
//! Each guest app is its own Mac app: a helper process owns its windows.
//! Home copies the newest slot into a display surface it shares with the
//! helper, tells the helper to show it and returns the slot when the GPU is
//! done. Input reaches the guest only after it confirms the key Mac
//! window's guest window is active.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use limen_app::app_window_handoff::{
    DragOut, DragStep, Placement, PopWindow, ScreenRect, WindowFocus, WindowHandoff, dock_point,
    focused_pop_out, mapped_top_left, pop_windows, show_desktop, switched_mode,
};
use limen_app::window_ipc::{DISPLAY_SURFACES, ToHelper, WindowKind, surface_port};
#[path = "app_window_helpers.rs"]
mod helpers;
use helpers::{Hub, WindowLink};
#[path = "app_window_tray.rs"]
mod tray;

pub(super) use limen_app::guest_input::KeyRoute;
use limen_app::guest_input::{ClickSequence, KEY_LEFTSHIFT, route_key};
use limen_core::AppWindowMode;
use limen_protocol::{
    APP_WINDOW_CONTROL_VERSION, APP_WINDOW_STREAM_VERSION, AppWindowControls,
    AppWindowExportPolicy, AppWindowOperation, AppWindowStream, AppWindowStreamAction,
    WindowReport, WindowRequest,
};
use limen_xpc::{
    FrameDescription, PixelFormat,
    app_windows::{ReadyWindowFrame, WindowBinding},
    home_window_streams,
};
use objc2_app_kit::{NSWindow, NSWindowStyleMask};

use super::{
    Arc, Cell, GuestViewport, InputEvent, MTLCommandBuffer, MTLCommandBufferStatus,
    MTLCommandQueue, MTLDevice, MTLTexture, MainThreadMarker, NSApplication, NSEvent,
    NSEventModifierFlags, NSSize, NonNull, PresentationClient, PresentationSurface, ProtocolObject,
    RcBlock, RefCell, RelativeAccumulator, Result, Retained,
};
use super::{
    CommandShortcutFilter, encode_drawable_copy, take_held_releases, wrap_surface_texture,
};

/// How long a dropped file waits for its folder to be shared.
const UNSHARED_DROP_WAIT: Duration = Duration::from_secs(300);
const SLOTS: usize = 3;
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// An unexported dialog brings Home back only after this long; exported
/// ones open as Mac child windows first.
const DIALOG_GRACE: Duration = Duration::from_millis(1500);
/// After input, the window list is refreshed this often for this long.
const INPUT_LIST_INTERVAL: Duration = Duration::from_millis(150);
const INPUT_LIST_WINDOW: Duration = Duration::from_millis(1500);
/// Home waits this long for a current desktop frame before it shows.
const HOME_REVEAL_WAIT: Duration = Duration::from_millis(500);
/// Title strip of an app window's chrome, in points.
const TITLE_HEIGHT: f64 = 28.0;

/// Developer switch: a guest window dragged past the Limen window's edge
/// pops out, and a Mac window dropped over it pops back.
fn drag_out_enabled() -> bool {
    std::env::var_os("LIMEN_APP_WINDOW_DRAG_OUT").is_some_and(|value| value == "1")
}

enum WindowEvent {
    Close(String),
    Key(String),
    Resign(String),
    Dock(String),
    /// New guest area size in points.
    Resized(String, f64, f64),
    /// A drag of the Mac window ended: pointer and guest area top-left.
    Dropped(String, (f64, f64), (f64, f64)),
    Minimized(String, bool),
    /// Finder files dropped on a Mac window.
    OpenFiles(String, Vec<String>),
    ShowDesktop,
    ExitAlways,
    /// A helper exited; its windows open again in a new one.
    HelperGone(String),
}

thread_local! {
    static CLICKS: RefCell<ClickSequence> = RefCell::default();
}

/// Presses to send before a left-button press so the guest counts as many
/// clicks as macOS did. Shared by the desktop and app windows.
pub(super) fn missing_presses(event: &NSEvent) -> isize {
    missing_presses_for(event.clickCount())
}

fn missing_presses_for(click_count: isize) -> isize {
    CLICKS.with(|clicks| clicks.borrow_mut().missing_before_press(click_count))
}

/// Route a key event by its characters when its key code doesn't make them.
pub(super) fn key_route(event: &NSEvent) -> KeyRoute {
    let characters = event
        .charactersIgnoringModifiers()
        .map(|text| text.to_string())
        .unwrap_or_default();
    let layout = event
        .charactersByApplyingModifiers(NSEventModifierFlags::empty())
        .map(|text| text.to_string())
        .unwrap_or_default();
    route_key_for(event.keyCode(), &characters, &layout, event.modifierFlags())
}

fn route_key_for(
    key_code: u16,
    characters: &str,
    layout: &str,
    flags: NSEventModifierFlags,
) -> KeyRoute {
    let shortcut = flags.intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option,
    );
    let route = route_key(key_code, characters, layout, shortcut);
    if route != KeyRoute::Physical && super::trace_input_enabled() {
        super::trace_input(&format!("key keyCode={key_code} typed as text: {route:?}"));
    }
    route
}

/// Type text keys on key down; key up has nothing left to release.
pub(super) fn type_text(keys: &[(u16, bool)], held: &BTreeSet<u16>, mut send: impl FnMut(u16, i8)) {
    let shift_held = held.contains(&KEY_LEFTSHIFT) || held.contains(&54);
    for &(code, shift) in keys {
        let press_shift = shift && !shift_held;
        if press_shift {
            send(KEY_LEFTSHIFT, 1);
        }
        send(code, 1);
        send(code, 0);
        if press_shift {
            send(KEY_LEFTSHIFT, 0);
        }
    }
}

/// Keyboard and pointer state shared by every exported window: the guest has
/// one seat, so held keys follow the Mac key window.
#[derive(Default)]
struct InputState {
    /// Last click or key press in an app window.
    active_at: Cell<Option<Instant>>,
    session: RefCell<Option<(PresentationClient, String)>>,
    target: RefCell<Option<String>>,
    held_keys: RefCell<BTreeSet<u16>>,
    held_buttons: RefCell<BTreeSet<u8>>,
    shortcuts: RefCell<CommandShortcutFilter>,
    wheel: RefCell<RelativeAccumulator>,
    horizontal_wheel: RefCell<RelativeAccumulator>,
}

impl InputState {
    fn clicked(&self) {
        self.active_at.set(Some(Instant::now()));
    }

    fn send(&self, event: &InputEvent) {
        if let Some((client, session)) = self.session.borrow().as_ref()
            && let Err(error) = client.send_input(session, event)
        {
            eprintln!("app window input failed: {error}");
        }
    }

    fn send_key(&self, code: u16, value: i8) {
        if value == 0 {
            self.held_keys.borrow_mut().remove(&code);
        } else {
            self.held_keys.borrow_mut().insert(code);
        }
        self.send(&InputEvent::Key { code, value });
    }

    fn release_held(&self) {
        self.shortcuts.borrow_mut().clear();
        let releases = take_held_releases(
            &mut self.held_keys.borrow_mut(),
            &mut self.held_buttons.borrow_mut(),
        );
        for event in releases {
            self.send(&event);
        }
        self.wheel.borrow_mut().reset();
        self.horizontal_wheel.borrow_mut().reset();
    }

    fn pointer_mode(&self) {
        if let Some((client, session)) = self.session.borrow().as_ref()
            && let Err(error) = client.send_focus(session, true, false)
        {
            eprintln!("app window focus update failed: {error}");
        }
    }
}

/// A guest window shown by its app's helper.
struct NativeWindow {
    stream: AppWindowStream,
    link: Rc<WindowLink>,
    /// Home's slots the VMM copies guest frames into.
    slots: Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// Surfaces shared with the helper, which shows one at a time.
    display: Vec<(
        PresentationSurface,
        Retained<ProtocolObject<dyn MTLTexture>>,
    )>,
    /// Newest frame not yet copied: the helper hasn't shown the last one.
    pending: Option<ReadyWindowFrame>,
    handoff: WindowHandoff,
    export: Option<u64>,
    refreshed: Option<Instant>,
    /// Frames presented before the current binding.
    bound_presented: u64,
    submitted: u64,
    /// Last minimized state the guest reported.
    guest_minimized: bool,
    title: String,
    /// Guest area size the helper last reported, in points.
    mac_size: Option<(f64, f64)>,
    /// Parent window key and the stream origin it was placed at.
    parent: Option<(u32, i32, i32)>,
    /// Its app comes forward once the first frame shows.
    bring_forward: bool,
}

impl NativeWindow {
    fn binding(stream: &AppWindowStream) -> WindowBinding {
        WindowBinding {
            stream: stream.stream,
            generation: stream.generation,
            width: stream.width,
            height: stream.height,
            stride: stream.stride,
            format: stream.format,
            resources: stream.resources.clone(),
        }
    }

    fn register(
        device: &ProtocolObject<dyn MTLDevice>,
        stream: &AppWindowStream,
    ) -> Result<Vec<Retained<ProtocolObject<dyn MTLTexture>>>> {
        let mut surfaces = Vec::with_capacity(SLOTS);
        let mut textures = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            let surface = PresentationSurface::new_bgra(stream.width, stream.height)
                .map_err(anyhow::Error::msg)?;
            textures.push(wrap_surface_texture(device, &surface)?);
            surfaces.push(Arc::new(surface));
        }
        let registered = home_window_streams()
            .lock()
            .map_err(|_| anyhow::anyhow!("app window registry poisoned"))?
            .register(Self::binding(stream), surfaces);
        anyhow::ensure!(registered, "app window registry is full");
        Ok(textures)
    }

    /// Display surfaces and their ports for the helper.
    #[allow(clippy::type_complexity)]
    fn display_surfaces(
        device: &ProtocolObject<dyn MTLDevice>,
        stream: &AppWindowStream,
    ) -> Result<(
        Vec<(
            PresentationSurface,
            Retained<ProtocolObject<dyn MTLTexture>>,
        )>,
        Vec<u32>,
    )> {
        let mut display = Vec::with_capacity(DISPLAY_SURFACES);
        let mut ports = Vec::with_capacity(DISPLAY_SURFACES);
        for _ in 0..DISPLAY_SURFACES {
            let surface = PresentationSurface::new_bgra(stream.width, stream.height)
                .map_err(anyhow::Error::msg)?;
            let texture = wrap_surface_texture(device, &surface)?;
            ports.push(unsafe { surface_port(surface.as_ptr()) });
            display.push((surface, texture));
        }
        Ok((display, ports))
    }

    /// One point per guest layout unit, as on the Home desktop.
    fn content_size(stream: &AppWindowStream, scale: f64) -> NSSize {
        if stream.layout_width > 0 && stream.layout_height > 0 {
            NSSize::new(
                f64::from(stream.layout_width),
                f64::from(stream.layout_height),
            )
        } else {
            NSSize::new(
                f64::from(stream.width) / scale,
                f64::from(stream.height) / scale,
            )
        }
    }

    /// Map this window's view onto the guest output so absolute pointer
    /// coordinates land on the same guest pixel.
    fn update_viewport(&self, output: (u32, u32), scale: f64) {
        let view_height = self.mac_size.map_or_else(
            || Self::content_size(&self.stream, scale).height,
            |size| size.1,
        );
        let (width, height) = (f64::from(output.0) / scale, f64::from(output.1) / scale);
        self.link.viewport.set(GuestViewport {
            x: -f64::from(self.stream.x),
            y: f64::from(self.stream.y) + view_height - height,
            width,
            height,
        });
    }

    fn send(&self, message: &ToHelper) {
        self.link.helper.send(message, Vec::new());
    }

    /// A free display surface: not shown, not on its way, not still read
    /// by the window server.
    fn free_display(&self) -> Option<u8> {
        (0..self.display.len()).find_map(|index| {
            let index = u8::try_from(index).ok()?;
            (Some(index) != self.link.shown.get()
                && Some(index) != self.link.in_flight.get()
                && !unsafe { IOSurfaceIsInUse(self.display[usize::from(index)].0.as_ptr()) })
            .then_some(index)
        })
    }

    fn close(self) {
        if let Ok(mut streams) = home_window_streams().lock() {
            streams.unregister(self.stream.stream);
        }
        self.send(&ToHelper::Close { id: self.link.key });
    }
}

unsafe extern "C" {
    fn IOSurfaceIsInUse(surface: *mut std::ffi::c_void) -> bool;
}

/// The guest app a window belongs to: dialogs and menus join their owner.
fn app_group(report: Option<&WindowReport>, stream: &AppWindowStream) -> String {
    let id = stream.parent_id.as_deref().unwrap_or(&stream.id);
    report
        .and_then(|report| report.windows.iter().find(|window| window.id == id))
        .map(|window| window.app_id.trim())
        .filter(|app_id| !app_id.is_empty())
        .unwrap_or("app")
        .to_owned()
}

#[derive(Default)]
pub(super) struct AppWindowHost {
    mode: Cell<AppWindowMode>,
    windows: RefCell<BTreeMap<u32, NativeWindow>>,
    focus: RefCell<WindowFocus>,
    input: Rc<InputState>,
    events: Rc<RefCell<VecDeque<WindowEvent>>>,
    hub: RefCell<Option<Rc<Hub>>>,
    controls: RefCell<Option<AppWindowControls>>,
    desktop_requested: Cell<bool>,
    /// A helper asked for the desktop; Home comes forward at the next sync.
    activate_home: Cell<bool>,
    /// Windows sent back to the Limen window because their Mac app is off.
    returned: RefCell<std::collections::BTreeSet<String>>,
    /// Last extra window list asked for after input.
    listed_at: Cell<Option<Instant>>,
    home_hidden: Cell<bool>,
    /// Windows not on the Mac and when they were first seen.
    dialogs_seen: RefCell<BTreeMap<String, Instant>>,
    /// Home is ordered in but transparent until a new desktop frame is
    /// drawn: when it started and Home's frame count then.
    home_reveal: RefCell<Option<(Instant, u64, Retained<NSWindow>)>>,
    scale: Cell<f64>,
    /// The session's App windows setting; the View menu can override it.
    base_mode: Cell<AppWindowMode>,
    /// A View menu or app menu switch to save as the App windows setting.
    switched: Cell<Option<AppWindowMode>>,
    session_active: Cell<bool>,
    drag: RefCell<DragOut>,
    /// A fullscreen guest window owns the display.
    game_owns: Cell<bool>,
    /// Mac full screen was given to the current game.
    game_full_screen: Cell<bool>,
    /// Home asked to leave full screen and waits for it.
    leaving_full_screen: Cell<bool>,
    /// Export policy to send the guest at the next sync.
    policy: Cell<Option<AppWindowExportPolicy>>,
    /// Streams closed on leaving Always on Mac; not reopened while the
    /// guest still reports them.
    docking: RefCell<BTreeSet<String>>,
    /// Windows hidden on the guest desktop while their Mac window shows.
    concealed: RefCell<BTreeSet<String>>,
    tray: tray::TrayHost,
    release_home_input: Cell<bool>,
    /// The player's shared folders, for files dropped from Finder.
    shares: RefCell<Vec<limen_core::SharedFolder>>,
    /// Dropped files waiting for their folder to be shared.
    unshared_drops: RefCell<Vec<(String, Vec<String>, Instant)>>,
    drop_retries: RefCell<Vec<WindowRequest>>,
    /// Pop Out and Pop Back requests for the next sync.
    queued: RefCell<Vec<WindowRequest>>,
    /// Windows of the last report, for the Pop Out menus.
    guest_windows: RefCell<Vec<limen_protocol::GuestWindow>>,
    /// The guest image in the Limen window, in screen points, even while
    /// it is hidden: windows open over their place on it.
    desktop_rect: Cell<Option<ScreenRect>>,
}

impl AppWindowHost {
    pub(super) fn begin(&self, mode: AppWindowMode, client: PresentationClient, session: String) {
        self.end();
        self.mode.set(mode);
        self.base_mode.set(mode);
        self.session_active.set(true);
        *self.input.session.borrow_mut() = Some((client, session));
        if mode != AppWindowMode::Off {
            self.start_hub();
        }
    }

    /// Helpers start with the first mode that puts windows on the Mac.
    fn start_hub(&self) {
        if self.hub.borrow().is_some() {
            return;
        }
        match Hub::new(Rc::clone(&self.input), Rc::clone(&self.events)) {
            Ok(hub) => *self.hub.borrow_mut() = Some(hub),
            Err(error) => eprintln!("app windows: {error}"),
        }
    }

    pub(super) fn end(&self) {
        for (_, window) in std::mem::take(&mut *self.windows.borrow_mut()) {
            window.close();
        }
        if let Some(hub) = self.hub.borrow_mut().take() {
            hub.quit();
        }
        self.input.release_held();
        self.input.session.borrow_mut().take();
        self.input.target.borrow_mut().take();
        *self.focus.borrow_mut() = WindowFocus::default();
        self.controls.borrow_mut().take();
        self.events.borrow_mut().clear();
        self.desktop_requested.set(false);
        self.activate_home.set(false);
        self.returned.borrow_mut().clear();
        self.home_hidden.set(false);
        self.dialogs_seen.borrow_mut().clear();
        *self.drag.borrow_mut() = DragOut::default();
        self.concealed.borrow_mut().clear();
        self.policy.set(None);
        self.docking.borrow_mut().clear();
        self.queued.borrow_mut().clear();
        self.guest_windows.borrow_mut().clear();
        self.tray.clear();
        self.game_owns.set(false);
        self.game_full_screen.set(false);
        self.leaving_full_screen.set(false);
        if let Some((_, _, home)) = self.home_reveal.borrow_mut().take() {
            home.setAlphaValue(1.0);
        }
        self.mode.set(AppWindowMode::Off);
        self.base_mode.set(AppWindowMode::Off);
        self.session_active.set(false);
    }

    /// Always on Mac is on for this session.
    pub(super) fn always(&self) -> bool {
        self.mode.get() == AppWindowMode::Always
    }

    /// The session can switch Always on Mac on and off: it started with
    /// app windows and the guest takes an export policy.
    pub(super) fn can_switch(&self) -> bool {
        self.active()
            && self
                .controls
                .borrow()
                .as_ref()
                .is_some_and(|controls| controls.policy_supported)
    }

    /// View → Enter/Exit Always on Mac (⌃⌘C) and an app's Exit Always on
    /// Mac: switch, and save the result as the App windows setting.
    pub(super) fn switch_always(&self, always: bool, home: Option<&NSWindow>) -> bool {
        if !self.set_always(always, home) {
            return false;
        }
        // The session's setting follows, so Settings and the next start agree.
        let mode = switched_mode(self.base_mode.get(), always);
        self.base_mode.set(mode);
        self.switched.set(Some(mode));
        true
    }

    /// The App windows setting a menu switch changed, once.
    pub(super) fn take_switched_mode(&self) -> Option<AppWindowMode> {
        self.switched.take()
    }

    /// Leaving closes every Mac window at once and shows the Limen window;
    /// the guest takes them back at the next sync.
    fn set_always(&self, always: bool, home: Option<&NSWindow>) -> bool {
        if !self.can_switch() {
            return false;
        }
        // Leaving goes back to the session's own setting.
        let mode = switched_mode(self.base_mode.get(), always);
        if self.mode.get() == mode {
            return true;
        }
        if always {
            self.start_hub();
        }
        self.mode.set(mode);
        self.desktop_requested.set(false);
        self.returned.borrow_mut().clear();
        self.docking.borrow_mut().clear();
        *self.drag.borrow_mut() = DragOut::default();
        self.policy.set(Some(if always {
            AppWindowExportPolicy::Always
        } else {
            AppWindowExportPolicy::Requested
        }));
        eprintln!(
            "LIMEN_APP_WINDOW_MODE:{}",
            if always { "always" } else { "desktop" }
        );
        if always {
            for window in self.windows.borrow().values() {
                window.send(&ToHelper::Mode { always: true });
            }
            return true;
        }
        self.dock_all(home);
        true
    }

    /// Close every Mac window and show the Limen window; the guest takes
    /// the windows back at the next sync.
    fn dock_all(&self, home: Option<&NSWindow>) {
        for (_, window) in std::mem::take(&mut *self.windows.borrow_mut()) {
            self.drop_window(&window);
            self.docking.borrow_mut().insert(window.stream.id.clone());
            window.close();
        }
        self.concealed.borrow_mut().clear();
        if let Some(home) = home
            && self.home_hidden.replace(false)
        {
            home.setAlphaValue(1.0);
            home.makeKeyAndOrderFront(None);
        }
    }

    /// Settings → App windows changed while a session runs. Always on Mac
    /// needs the guest's export policy; the other two are Mac-side only.
    /// False when this session can't take the change.
    pub(super) fn set_session_mode(&self, mode: AppWindowMode, home: Option<&NSWindow>) -> bool {
        if !self.active() {
            return false;
        }
        if self.base_mode.get() == mode {
            return true;
        }
        let previous = self.base_mode.replace(mode);
        if mode == AppWindowMode::Always || self.always() {
            let switched = self.set_always(mode == AppWindowMode::Always, home);
            if !switched {
                self.base_mode.set(previous);
            }
            return switched;
        }
        if mode != AppWindowMode::Off {
            self.start_hub();
        }
        *self.drag.borrow_mut() = DragOut::default();
        self.mode.set(mode);
        if mode == AppWindowMode::Off {
            self.dock_all(home);
        }
        eprintln!("LIMEN_APP_WINDOW_MODE:{}", mode.guest_value());
        true
    }

    /// A session is running; in the Limen window mode only reports are
    /// read, so Always on Mac can start.
    pub(super) fn active(&self) -> bool {
        self.session_active.get()
    }

    pub(super) fn has_native_windows(&self) -> bool {
        self.windows
            .borrow()
            .values()
            .any(|window| window.handoff.placement().native_visible())
    }

    /// View → Show Limen Desktop.
    pub(super) fn request_desktop(&self) {
        self.desktop_requested.set(true);
    }

    /// Windows that can pop out to the Mac or back into Limen.
    pub(super) fn pop_windows(&self) -> Vec<PopWindow> {
        if !self.active() {
            return Vec::new();
        }
        self.controls
            .borrow()
            .as_ref()
            .map(|controls| pop_windows(&self.guest_windows.borrow(), controls))
            .unwrap_or_default()
    }

    /// The desktop window Pop Out to Mac would take: the one with focus.
    pub(super) fn focused_pop_out(&self) -> Option<String> {
        focused_pop_out(&self.pop_windows()).map(str::to_owned)
    }

    /// Window → Pop Out to Mac: show this guest window as its own Mac
    /// window. Its guest copy hides once the Mac window shows a frame.
    pub(super) fn pop_out(&self, id: &str) -> bool {
        if !self
            .pop_windows()
            .iter()
            .any(|window| window.id == id && !window.popped)
        {
            return false;
        }
        self.start_hub();
        self.docking.borrow_mut().remove(id);
        self.returned.borrow_mut().remove(id);
        eprintln!("LIMEN_APP_WINDOW_POP_OUT:id={id}");
        self.queued
            .borrow_mut()
            .push(WindowRequest::AppWindowStream {
                version: APP_WINDOW_STREAM_VERSION,
                id: id.to_owned(),
                stream_action: AppWindowStreamAction::Export,
            });
        true
    }

    /// Window → Pop Back into Limen: the window returns to its place on the
    /// Limen desktop.
    pub(super) fn pop_back(&self, id: &str) -> bool {
        if !self
            .pop_windows()
            .iter()
            .any(|window| window.id == id && window.popped)
        {
            return false;
        }
        self.events
            .borrow_mut()
            .push_back(WindowEvent::Dock(id.to_owned()));
        true
    }

    /// The guest image's place in the Limen window, in screen points.
    pub(super) fn set_desktop_rect(&self, rect: Option<ScreenRect>) {
        if rect.is_some() {
            self.desktop_rect.set(rect);
        }
    }

    /// Match helper windows to the guest's exported streams and return the
    /// requests for the guest.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(super) fn sync(
        &self,
        mtm: MainThreadMarker,
        device: &ProtocolObject<dyn MTLDevice>,
        report: Option<&WindowReport>,
        output: (u32, u32),
        scale: f64,
        home: Option<&NSWindow>,
        home_frames: u64,
    ) -> Vec<WindowRequest> {
        let mut requests = Vec::new();
        if !self.active() {
            return requests;
        }
        self.scale.set(scale);
        // Menus and dialogs open in response to input; the regular list is
        // once a second, so ask sooner for a moment after a click or key.
        let dragging = self.mode.get() != AppWindowMode::Always
            && drag_out_enabled()
            && home.is_some_and(NSWindow::isKeyWindow)
            && NSEvent::pressedMouseButtons() & 1 != 0;
        if (dragging
            || self
                .input
                .active_at
                .get()
                .is_some_and(|at| at.elapsed() < INPUT_LIST_WINDOW))
            && self
                .listed_at
                .get()
                .is_none_or(|at| at.elapsed() >= INPUT_LIST_INTERVAL)
        {
            self.listed_at.set(Some(Instant::now()));
            requests.push(WindowRequest::List);
        }
        // Windows of a helper that exited open again in a new one.
        let gone: Vec<String> = self
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                WindowEvent::HelperGone(group) => Some(group.clone()),
                _ => None,
            })
            .collect();
        for group in gone {
            let keys: Vec<u32> = self
                .windows
                .borrow()
                .iter()
                .filter(|(_, window)| window.link.helper.group() == group)
                .map(|(key, _)| *key)
                .collect();
            for key in keys {
                if let Some(window) = self.windows.borrow_mut().remove(&key) {
                    self.drop_window(&window);
                    if let Ok(mut streams) = home_window_streams().lock() {
                        streams.unregister(window.stream.stream);
                    }
                }
            }
        }
        let controls = report
            .filter(|report| !report.error)
            .and_then(|report| report.app_window_controls.as_ref())
            .filter(|controls| controls.stream_version == Some(APP_WINDOW_STREAM_VERSION));
        let streams: BTreeMap<u32, &AppWindowStream> = controls
            .map(|controls| {
                controls
                    .streams
                    .iter()
                    .filter(|stream| stream.is_valid())
                    .map(|stream| (stream.stream, stream))
                    .collect()
            })
            .unwrap_or_default();
        if let (Some(controls), Some(hub)) = (controls, self.hub.borrow().as_ref()) {
            hub.note_apps(&controls.apps);
        }
        // Guest tray icons show in the menu bar in every mode.
        if let Some(report) = report.filter(|report| !report.error) {
            self.game_owns.set(report.display_ownership() == Some(true));
            self.tray.update(mtm, report.tray.as_ref());
            for notification in self.tray.new_notifications(report.tray.as_ref()) {
                self.notify(mtm, &notification);
            }
        }
        requests.extend(self.tray.take_actions());
        requests.append(&mut self.drop_retries.borrow_mut());
        requests.append(&mut self.queued.borrow_mut());
        if let Some(policy) = self.policy.take() {
            requests.push(WindowRequest::AppWindowPolicy {
                version: APP_WINDOW_STREAM_VERSION,
                policy,
            });
            // Home shows the whole desktop again.
            requests.push(WindowRequest::DesktopRepaint {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
        if report.is_some() {
            self.docking
                .borrow_mut()
                .retain(|id| streams.values().any(|stream| &stream.id == id));
        }
        if let Some(report) = report {
            *self.controls.borrow_mut() = controls.cloned();
            self.guest_windows.borrow_mut().clone_from(&report.windows);
            // A missing report only means it is stale; keep windows until a
            // fresh one drops them.
            let gone: Vec<u32> = self
                .windows
                .borrow()
                .keys()
                .filter(|key| !streams.contains_key(key))
                .copied()
                .collect();
            for key in gone {
                if let Some(window) = self.windows.borrow_mut().remove(&key) {
                    self.drop_window(&window);
                    eprintln!(
                        "LIMEN_APP_WINDOW_CLOSED:stream={key},presented={}",
                        window.link.presented.get()
                    );
                    window.close();
                }
            }
        }
        for (key, stream) in &streams {
            if self.docking.borrow().contains(&stream.id) {
                continue;
            }
            let title = report
                .and_then(|report| report.windows.iter().find(|window| window.id == stream.id))
                .map(|window| window.title.as_str())
                .filter(|title| !title.is_empty())
                .unwrap_or("Untitled");
            let mut windows = self.windows.borrow_mut();
            // Dialogs and popups attach to their parent's window.
            let parent = stream.parent_id.as_ref().and_then(|parent_id| {
                windows
                    .iter()
                    .find(|(_, window)| &window.stream.id == parent_id)
                    .map(|(key, window)| (*key, window.stream.x, window.stream.y))
            });
            if let Some(window) = windows.get_mut(key) {
                let rebind = window.stream.generation != stream.generation
                    || window.stream.width != stream.width
                    || window.stream.height != stream.height
                    || window.stream.resources != stream.resources;
                if rebind {
                    let bound = NativeWindow::register(device, stream).and_then(|slots| {
                        NativeWindow::display_surfaces(device, stream).map(|d| (slots, d))
                    });
                    match bound {
                        Ok((slots, (display, ports))) => {
                            window.slots = slots;
                            window.display = display;
                            window.pending = None;
                            window.link.shown.set(None);
                            window.link.in_flight.set(None);
                            window.refreshed = None;
                            window.bound_presented = window.link.presented.get();
                            window
                                .link
                                .helper
                                .send(&ToHelper::Surfaces { id: *key }, ports);
                            let size = NativeWindow::content_size(stream, scale);
                            window.send(&ToHelper::Size {
                                id: *key,
                                width: size.width,
                                height: size.height,
                            });
                        }
                        Err(error) => eprintln!("app window {key}: {error:#}"),
                    }
                }
                let moved = (window.stream.x, window.stream.y) != (stream.x, stream.y);
                window.stream = (*stream).clone();
                if window.title != title {
                    title.clone_into(&mut window.title);
                    window.send(&ToHelper::Title {
                        id: *key,
                        title: title.to_owned(),
                    });
                }
                // A menu follows the guest; a dialog stays where it was
                // put on the Mac.
                if let Some(parent) = parent
                    && (window.parent.is_none() || (stream.popup && moved))
                {
                    window.parent = Some(parent);
                    window.send(&Self::attach(*key, stream, parent));
                }
                window.update_viewport(output, scale);
                let guest_minimized = controls.map(|controls| {
                    controls
                        .windows
                        .iter()
                        .any(|state| state.id == stream.id && state.minimized)
                });
                // Follow minimizing done in the guest, e.g. from its dock.
                if let Some(guest_minimized) = guest_minimized
                    && guest_minimized != window.guest_minimized
                {
                    window.guest_minimized = guest_minimized;
                    window.send(&ToHelper::Minimize {
                        id: *key,
                        minimized: guest_minimized,
                    });
                }
            } else if self
                .hub
                .borrow()
                .as_ref()
                .is_some_and(|hub| hub.disabled(&app_group(report, stream)))
            {
                // Its Mac app keeps crashing: show the window in the Limen
                // window instead, once.
                if self.returned.borrow_mut().insert(stream.id.clone()) {
                    self.desktop_requested.set(true);
                    self.activate_home.set(true);
                    requests.push(WindowRequest::AppWindowStream {
                        version: APP_WINDOW_STREAM_VERSION,
                        id: stream.id.clone(),
                        stream_action: AppWindowStreamAction::Unexport,
                    });
                }
                continue;
            } else {
                match self.open(device, report, stream, title, (output, scale), home) {
                    Ok(mut window) => {
                        if let Some(parent) = parent {
                            window.parent = Some(parent);
                            window.send(&Self::attach(*key, stream, parent));
                        }
                        window.update_viewport(output, scale);
                        // A new app window ends Show Limen Desktop.
                        if stream.parent_id.is_none() {
                            self.desktop_requested.set(false);
                        }
                        eprintln!(
                            "LIMEN_APP_WINDOW_OPENED:stream={key},generation={},size={}x{},app={}",
                            stream.generation,
                            stream.width,
                            stream.height,
                            window.link.helper.group()
                        );
                        windows.insert(*key, window);
                    }
                    Err(error) => eprintln!("app window {key}: {error:#}"),
                }
            }
            // Ask for the current image when a binding has shown nothing yet:
            // a resized client may not draw again after its last frame raced
            // the new binding.
            if let Some(window) = windows.get_mut(key)
                && window.link.presented.get() == window.bound_presented
                && window
                    .refreshed
                    .is_none_or(|at| at.elapsed() >= REFRESH_INTERVAL)
            {
                window.refreshed = Some(Instant::now());
                requests.push(WindowRequest::AppWindowStream {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: stream.id.clone(),
                    stream_action: AppWindowStreamAction::Refresh,
                });
            }
        }

        if let Some(report) = report {
            self.focus.borrow_mut().observe_guest_report(report);
        }
        let mut events = std::mem::take(&mut *self.events.borrow_mut());
        while let Some(event) = events.pop_front() {
            match event {
                WindowEvent::Close(id) => requests.push(WindowRequest::Close { id }),
                WindowEvent::Key(id) => {
                    self.input.release_held();
                    self.input.pointer_mode();
                    if let Some(request) = self
                        .focus
                        .borrow_mut()
                        .key_changed(Some(&id), self.controls.borrow().as_ref())
                    {
                        requests.push(request);
                    }
                }
                // The guest stops exporting it; the Mac window closes with
                // the stream and Home shows the window again.
                WindowEvent::Dock(id) => {
                    eprintln!("LIMEN_APP_WINDOW_POP_BACK:id={id}");
                    self.desktop_requested.set(true);
                    self.activate_home.set(true);
                    requests.push(WindowRequest::AppWindowStream {
                        version: APP_WINDOW_STREAM_VERSION,
                        id: id.clone(),
                        stream_action: AppWindowStreamAction::Unexport,
                    });
                    // Typing goes on in the window, now on the desktop.
                    requests.push(WindowRequest::Activate { id });
                }
                WindowEvent::ShowDesktop => {
                    self.desktop_requested.set(true);
                    self.activate_home.set(true);
                }
                WindowEvent::ExitAlways => {
                    if self.switch_always(false, home) {
                        self.activate_home.set(true);
                    }
                }
                WindowEvent::Resign(id) => {
                    if self.focus.borrow().input_target() == Some(id.as_str()) {
                        self.input.release_held();
                        self.focus.borrow_mut().key_changed(None, None);
                    }
                }
                WindowEvent::Resized(id, width, height) => {
                    let mut windows = self.windows.borrow_mut();
                    if let Some(window) = windows.values_mut().find(|window| window.stream.id == id)
                    {
                        window.mac_size = Some((width, height));
                        window.update_viewport(output, scale);
                        let (width, height) = (layout_units(width), layout_units(height));
                        // Our own resize to what the guest drew needs no reply.
                        if (width, height)
                            != (window.stream.layout_width, window.stream.layout_height)
                        {
                            requests.push(WindowRequest::AppWindowResize {
                                version: APP_WINDOW_STREAM_VERSION,
                                id,
                                width,
                                height,
                            });
                        }
                    }
                }
                WindowEvent::Minimized(id, minimized) => {
                    let windows = self.windows.borrow();
                    if windows
                        .values()
                        .any(|window| window.stream.id == id && window.guest_minimized != minimized)
                    {
                        requests.push(WindowRequest::AppWindowOperation {
                            version: APP_WINDOW_CONTROL_VERSION,
                            id,
                            operation: if minimized {
                                AppWindowOperation::Minimize
                            } else {
                                AppWindowOperation::Unminimize
                            },
                        });
                    }
                }
                WindowEvent::Dropped(id, pointer, top_left) => {
                    let size = self
                        .windows
                        .borrow()
                        .values()
                        .find(|window| window.stream.id == id)
                        .map_or((0.0, 0.0), |window| {
                            (
                                f64::from(window.stream.layout_width),
                                f64::from(window.stream.layout_height),
                            )
                        });
                    if let Some(request) =
                        self.dock_dropped(home, output, scale, pointer, top_left, size)
                    {
                        eprintln!("LIMEN_APP_WINDOW_DOCKED:id={id}");
                        // Typing goes on in the window, now inside Home.
                        self.activate_home.set(true);
                        requests.push(WindowRequest::AppWindowStream {
                            version: APP_WINDOW_STREAM_VERSION,
                            id: id.clone(),
                            stream_action: AppWindowStreamAction::Unexport,
                        });
                        requests.push(request(id));
                    } else if drag_out_enabled() {
                        eprintln!(
                            "LIMEN_APP_WINDOW_DROP_KEPT:id={id},pointer={:.0},{:.0}",
                            pointer.0, pointer.1
                        );
                    }
                }
                WindowEvent::OpenFiles(id, paths) => {
                    let shares = self.shares.borrow();
                    let (guest, missing) =
                        limen_app::app_window_handoff::guest_paths(&shares, &paths);
                    if let Some(name) = missing.first() {
                        Self::offer_share(mtm, &id, name);
                        self.unshared_drops.borrow_mut().push((
                            id.clone(),
                            missing.clone(),
                            Instant::now(),
                        ));
                    }
                    if !guest.is_empty() {
                        requests.push(WindowRequest::AppWindowOpenFiles {
                            version: limen_protocol::APP_WINDOW_CONTROL_VERSION,
                            id,
                            paths: guest,
                        });
                    }
                }
                WindowEvent::HelperGone(_) => {}
            }
        }
        self.end_stale_move(&mut requests);
        self.conceal_popped(&mut requests);
        self.drag_out(home, &mut requests);
        *self.input.target.borrow_mut() = self.focus.borrow().input_target().map(str::to_owned);
        if self.activate_home.take()
            && let Some(home) = home
        {
            home.makeKeyAndOrderFront(None);
            // A helper in use yielded before asking for this.
            NSApplication::sharedApplication(mtm).activate();
        }
        if self.update_home(home, home_frames) {
            requests.push(WindowRequest::DesktopRepaint {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
        requests
    }

    pub(super) fn set_shared_folders(&self, folders: &[limen_core::SharedFolder]) {
        *self.shares.borrow_mut() = folders.to_vec();
        // Files dropped before their folder was shared open now.
        let mut drops = self.unshared_drops.borrow_mut();
        drops.retain(|(_, _, since)| since.elapsed() < UNSHARED_DROP_WAIT);
        let mut retries = self.drop_retries.borrow_mut();
        drops.retain_mut(|(id, paths, _)| {
            let (guest, missing) = limen_app::app_window_handoff::guest_paths(folders, paths);
            if !guest.is_empty() {
                retries.push(WindowRequest::AppWindowOpenFiles {
                    version: limen_protocol::APP_WINDOW_CONTROL_VERSION,
                    id: id.clone(),
                    paths: guest,
                });
            }
            *paths = missing;
            !paths.is_empty()
        });
    }

    /// A dropped file outside every shared folder: offer to share its folder.
    fn offer_share(mtm: MainThreadMarker, id: &str, path: &str) {
        let file = std::path::Path::new(path);
        let name = file.file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let folder = home
            .as_deref()
            .and_then(|home| limen_app::app_window_handoff::folder_to_share(file, home));
        let title = format!("Can’t open “{name}”");
        let identifier = format!("limen-open-{id}");
        match folder {
            Some(folder) => {
                let folder_name = folder
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                limen_app::mac_notifications::post_share_offer(
                    mtm,
                    &identifier,
                    &title,
                    &format!("Share “{folder_name}” with Limen to open it."),
                    &folder.to_string_lossy(),
                );
            }
            None => limen_app::mac_notifications::post(
                mtm,
                &identifier,
                &title,
                "Its folder isn’t shared with Limen. Add it in Settings → Sharing.",
            ),
        }
    }

    /// A guest notification: from the app's own Mac app when it runs,
    /// else from Limen.
    fn notify(&self, mtm: MainThreadMarker, notification: &limen_protocol::GuestNotification) {
        let (title, body) = limen_app::mac_notifications::content(
            &notification.app,
            &notification.summary,
            &notification.body,
        );
        let identifier = format!("limen-guest-{}", notification.serial);
        let helper = self.hub.borrow().as_ref().and_then(|hub| {
            hub.helper_for_notification(&notification.app, &notification.desktop_entry)
        });
        if let Some(helper) = helper {
            helper.send(
                &ToHelper::Notify {
                    identifier,
                    title,
                    body,
                },
                Vec::new(),
            );
        } else {
            limen_app::mac_notifications::post(mtm, &identifier, &title, &body);
        }
    }

    /// End a guest move whose button release never reached the guest, in
    /// every mode, and release what Home still holds.
    fn end_stale_move(&self, requests: &mut Vec<WindowRequest>) {
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref().filter(|controls| controls.drag_supported) else {
            return;
        };
        let button_down = NSEvent::pressedMouseButtons() & 1 != 0;
        let guest_move = controls
            .windows
            .iter()
            .find(|state| state.moving.is_some())
            .map(|state| state.id.as_str());
        if let Some(id) = self
            .drag
            .borrow_mut()
            .stale_move(guest_move, button_down, Instant::now())
        {
            eprintln!("LIMEN_APP_WINDOW_STALE_MOVE_ENDED:id={id}");
            self.input.release_held();
            self.release_home_input.set(true);
            requests.push(WindowRequest::AppWindowEndMove {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
    }

    /// Home's own view should release held buttons and keys.
    pub(super) fn take_release_home_input(&self) -> bool {
        self.release_home_input.replace(false)
    }

    /// A popped-out window's guest copy hides once its Mac window shows a
    /// frame. Always on Mac hides the whole desktop instead.
    fn conceal_popped(&self, requests: &mut Vec<WindowRequest>) {
        let windows = self.windows.borrow();
        let mut concealed = self.concealed.borrow_mut();
        concealed.retain(|id| windows.values().any(|window| &window.stream.id == id));
        if self.mode.get() == AppWindowMode::Always
            || !self
                .controls
                .borrow()
                .as_ref()
                .is_some_and(|controls| controls.drag_supported)
        {
            return;
        }
        for window in windows.values() {
            if !window.stream.popup
                && window.link.presented.get() > 0
                && concealed.insert(window.stream.id.clone())
            {
                requests.push(WindowRequest::AppWindowConceal {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: window.stream.id.clone(),
                    hidden: true,
                });
            }
        }
    }

    /// Developer switch: a compositor move that leaves the Limen window
    /// opens the window on the Mac under the pointer.
    fn drag_out(&self, home: Option<&NSWindow>, requests: &mut Vec<WindowRequest>) {
        if self.mode.get() == AppWindowMode::Always || !drag_out_enabled() {
            return;
        }
        let windows = self.windows.borrow();
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref().filter(|controls| controls.drag_supported) else {
            return;
        };
        let Some(content) = home.and_then(content_rect) else {
            return;
        };
        let moving = controls.windows.iter().find_map(|state| {
            let grab = state.moving?;
            (state.parent_id.is_none()
                && !windows.values().any(|window| window.stream.id == state.id))
            .then_some((state.id.as_str(), grab))
        });
        let pointer = NSEvent::mouseLocation();
        let button_down = NSEvent::pressedMouseButtons() & 1 != 0;
        let step =
            self.drag
                .borrow_mut()
                .step(moving, button_down, (pointer.x, pointer.y), content);
        let window = |id: &str| windows.values().find(|window| window.stream.id == id);
        match step {
            Some(DragStep::Start { id, .. }) => {
                eprintln!("LIMEN_APP_WINDOW_DRAG_OUT:id={id}");
                requests.push(WindowRequest::AppWindowStream {
                    version: APP_WINDOW_STREAM_VERSION,
                    id,
                    stream_action: AppWindowStreamAction::Export,
                });
                requests.push(WindowRequest::AppWindowEndMove {
                    version: APP_WINDOW_STREAM_VERSION,
                });
            }
            Some(DragStep::Follow { id, top_left }) => {
                if let Some(window) = window(&id) {
                    window.send(&ToHelper::Place {
                        id: window.link.key,
                        x: top_left.0,
                        y: top_left.1,
                    });
                }
            }
            Some(DragStep::End { id }) => {
                if let Some(window) = window(&id) {
                    window.send(&ToHelper::Activate {
                        id: window.link.key,
                    });
                    if let Some(hub) = self.hub.borrow().as_ref() {
                        hub.bring_forward(&window.link.helper);
                    }
                    self.input.release_held();
                    if let Some(request) = self.focus.borrow_mut().move_ended(&id, Some(controls)) {
                        requests.push(request);
                    }
                }
            }
            None => {}
        }
    }

    /// A Mac window let go over the Limen window's desktop goes back to it:
    /// returns the guest move that puts it where it was dropped.
    fn dock_dropped(
        &self,
        home: Option<&NSWindow>,
        output: (u32, u32),
        scale: f64,
        pointer: (f64, f64),
        top_left: (f64, f64),
        size: (f64, f64),
    ) -> Option<impl FnOnce(String) -> WindowRequest> {
        if self.mode.get() == AppWindowMode::Always || !drag_out_enabled() {
            return None;
        }
        let content = home.and_then(content_rect)?;
        if !content.contains(pointer) || scale <= 0.0 {
            return None;
        }
        let guest = (f64::from(output.0) / scale, f64::from(output.1) / scale);
        let (x, y) = dock_point(content, guest, top_left, size);
        Some(move |id| WindowRequest::AppWindowMove {
            version: APP_WINDOW_STREAM_VERSION,
            id,
            x,
            y,
        })
    }

    fn attach(key: u32, stream: &AppWindowStream, parent: (u32, i32, i32)) -> ToHelper {
        let (parent, parent_x, parent_y) = parent;
        ToHelper::Attach {
            id: key,
            parent,
            offset: stream.popup.then(|| {
                (
                    f64::from(stream.x - parent_x),
                    f64::from(stream.y - parent_y),
                )
            }),
        }
    }

    /// Forget a window's input and focus state.
    fn drop_window(&self, window: &NativeWindow) {
        if let Some(hub) = self.hub.borrow().as_ref() {
            hub.remove_window(window.link.key);
        }
        if self.input.target.borrow().as_deref() == Some(window.stream.id.as_str()) {
            self.input.release_held();
            self.input.target.borrow_mut().take();
        }
    }

    fn open(
        &self,
        device: &ProtocolObject<dyn MTLDevice>,
        report: Option<&WindowReport>,
        stream: &AppWindowStream,
        title: &str,
        (output, scale): ((u32, u32), f64),
        home: Option<&NSWindow>,
    ) -> Result<NativeWindow> {
        let hub = self
            .hub
            .borrow()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("app window helpers are unavailable"))?;
        let helper = hub
            .helper(&app_group(report, stream))
            .map_err(anyhow::Error::msg)?;
        let resizable = self
            .controls
            .borrow()
            .as_ref()
            .is_some_and(|controls| controls.resize_supported);
        let slots = NativeWindow::register(device, stream)?;
        let (display, ports) = NativeWindow::display_surfaces(device, stream)?;
        let size = NativeWindow::content_size(stream, scale);
        let activate = hub.limen_in_front();
        let kind = if stream.popup {
            WindowKind::Popup
        } else if stream.parent_id.is_some() {
            WindowKind::Dialog
        } else {
            WindowKind::Window { resizable }
        };
        // Children move beside their parent when shown.
        let top_left = self
            .drag
            .borrow()
            .top_left(&stream.id)
            .or_else(|| self.placement(stream, size, (output, scale), home));
        helper.send(
            &ToHelper::Open {
                id: stream.stream,
                title: title.to_owned(),
                kind,
                width: size.width,
                height: size.height,
                top_left,
                scale,
                activate,
            },
            ports,
        );
        helper.send(
            &ToHelper::Mode {
                always: self.mode.get() == AppWindowMode::Always,
            },
            Vec::new(),
        );
        let input_id = stream
            .parent_id
            .clone()
            .filter(|_| stream.popup)
            .unwrap_or_else(|| stream.id.clone());
        let link = Rc::new(WindowLink {
            key: stream.stream,
            id: stream.id.clone(),
            input_id,
            viewport: Cell::new(GuestViewport::default()),
            helper,
            shown: Cell::new(None),
            in_flight: Cell::new(None),
            presented: Cell::new(0),
        });
        hub.add_window(Rc::clone(&link));
        let mut handoff = WindowHandoff::default();
        // Outside Always on Mac the guest exports only what was popped out.
        let export = handoff.begin_export(self.mode.get(), true, false, true);
        Ok(NativeWindow {
            stream: stream.clone(),
            link,
            slots,
            display,
            pending: None,
            handoff,
            export,
            refreshed: None,
            bound_presented: 0,
            submitted: 0,
            guest_minimized: false,
            title: title.to_owned(),
            mac_size: None,
            parent: None,
            bring_forward: activate && stream.parent_id.is_none(),
        })
    }

    /// Over the window's place on the Limen window's desktop, whether or
    /// not that shows, kept on screen.
    fn placement(
        &self,
        stream: &AppWindowStream,
        size: NSSize,
        (output, scale): ((u32, u32), f64),
        home: Option<&NSWindow>,
    ) -> Option<(f64, f64)> {
        let strip = if stream.popup { 0.0 } else { TITLE_HEIGHT };
        let screen = home
            .and_then(NSWindow::screen)
            .or_else(|| objc2_app_kit::NSScreen::mainScreen(objc2::MainThreadMarker::new()?))?;
        let area = screen.visibleFrame();
        let visible = ScreenRect {
            x: area.origin.x,
            y: area.origin.y,
            width: area.size.width,
            height: area.size.height,
        };
        let guest = (f64::from(output.0) / scale, f64::from(output.1) / scale);
        // Without Home's frame, the desktop fills the usable area.
        let desktop = self.desktop_rect.get().unwrap_or(ScreenRect {
            width: guest.0,
            height: guest.1,
            y: visible.y + visible.height - guest.1,
            ..visible
        });
        let top_left = mapped_top_left(
            desktop,
            guest,
            (stream.x, stream.y),
            (size.width, size.height + strip),
            strip,
            visible,
        );
        eprintln!(
            "LIMEN_APP_WINDOW_PLACED:stream={},guest={},{},layout={}x{},mac={:.0},{:.0}",
            stream.stream,
            stream.x,
            stream.y,
            stream.layout_width,
            stream.layout_height,
            top_left.0,
            top_left.1
        );
        Some(top_left)
    }

    /// Copy each stream's newest frame to a free display surface and tell
    /// its helper to show it. Older frames go back to the VMM at once.
    #[allow(clippy::too_many_lines)] // Copy, lease return and first-frame handoff.
    pub(super) fn present(&self, queue: &ProtocolObject<dyn MTLCommandQueue>) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        let ready = home_window_streams()
            .lock()
            .map_err(|_| anyhow::anyhow!("app window registry poisoned"))?
            .take_ready();
        let release = |stream: u32, generation: u32, slot: u8| {
            if let Ok(mut streams) = home_window_streams().lock() {
                streams.release(stream, generation, slot);
            }
        };
        let mut windows = self.windows.borrow_mut();
        for frame in ready {
            match windows
                .get_mut(&frame.stream)
                .filter(|window| window.stream.generation == frame.generation)
            {
                Some(window) => {
                    if let Some(old) = window.pending.replace(frame) {
                        release(old.stream, old.generation, old.slot);
                    }
                }
                None => release(frame.stream, frame.generation, frame.slot),
            }
        }
        for window in windows.values_mut() {
            let Some(frame) = window.pending else {
                continue;
            };
            // One frame on its way at a time; the newest waits.
            if window.link.in_flight.get().is_some() {
                continue;
            }
            let Some(sender) = window.link.helper.sender() else {
                continue;
            };
            let Some(source) = window.slots.get(usize::from(frame.slot)) else {
                window.pending = None;
                release(frame.stream, frame.generation, frame.slot);
                continue;
            };
            let Some(target) = window.free_display() else {
                continue;
            };
            window.pending = None;
            let Some(command_buffer) = queue.commandBuffer() else {
                release(frame.stream, frame.generation, frame.slot);
                anyhow::bail!("Metal could not create an app window command buffer");
            };
            let description = FrameDescription {
                width: window.stream.width,
                height: window.stream.height,
                source_x: 0,
                source_y: 0,
                source_width: window.stream.width,
                source_height: window.stream.height,
                guest_size: None,
                pixel_format: PixelFormat::Bgra8Unorm,
            };
            if let Err(error) = encode_drawable_copy(
                None,
                &command_buffer,
                source,
                &window.display[usize::from(target)].1,
                &description,
            ) {
                release(frame.stream, frame.generation, frame.slot);
                return Err(error);
            }
            let (stream, generation, slot) = (frame.stream, frame.generation, frame.slot);
            let completed = RcBlock::new(
                move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                    let status = unsafe { buffer.as_ref() }.status();
                    if status != MTLCommandBufferStatus::Completed {
                        eprintln!("app window {stream}: copy ended with {status:?}");
                    }
                    release(stream, generation, slot);
                    let show = ToHelper::Show {
                        id: stream,
                        surface: target,
                    };
                    if let Ok(body) = serde_json::to_vec(&show)
                        && let Err(error) = sender.send(&body, Vec::new(), None)
                    {
                        eprintln!("app window {stream}: {error}");
                    }
                },
            );
            unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&completed)) };
            command_buffer.commit();
            window.link.in_flight.set(Some(target));
            window.submitted = window.submitted.saturating_add(1);
        }
        // A window counts as on the Mac once its helper showed a frame.
        for window in windows.values_mut() {
            if let Some(serial) = window.export
                && window.link.presented.get() > 0
                && window.handoff.placement() == Placement::Exporting(serial)
            {
                window.handoff.native_presented(serial);
                window.export = None;
                eprintln!("LIMEN_APP_WINDOW_SHOWN:stream={}", window.stream.stream);
                if std::mem::take(&mut window.bring_forward)
                    && let Some(hub) = self.hub.borrow().as_ref()
                {
                    hub.bring_forward(&window.link.helper);
                }
            }
        }
        Ok(())
    }

    /// Home is ordered in but still transparent; it takes desktop frames.
    pub(super) fn revealing_home(&self) -> bool {
        self.home_reveal.borrow().is_some()
    }

    /// Show or hide Home. Returns true when Home comes back, so the guest
    /// redraws what changed while Home skipped its frames.
    fn update_home(&self, home: Option<&NSWindow>, home_frames: u64) -> bool {
        let Some(home) = home else {
            return false;
        };
        // Home stays transparent until a current desktop frame is on it.
        let revealed = self
            .home_reveal
            .borrow()
            .as_ref()
            .is_some_and(|(started, frames, _)| {
                home_frames > *frames || started.elapsed() >= HOME_REVEAL_WAIT
            });
        if revealed && let Some((_, _, window)) = self.home_reveal.borrow_mut().take() {
            window.setAlphaValue(1.0);
        }
        let always = self.mode.get() == AppWindowMode::Always;
        let hide = always && self.hide_home();
        // A fullscreen game in Always on Mac takes Mac full screen once.
        // Home leaves full screen before it hides again.
        let full_screen = home.styleMask().contains(NSWindowStyleMask::FullScreen);
        let game = always && self.game_owns.get();
        // Wait until Home is shown; a hidden window can't enter full screen.
        if game && !self.game_full_screen.get() && !self.home_hidden.get() {
            self.game_full_screen.set(true);
            if !full_screen {
                home.toggleFullScreen(None);
            }
        } else if !game {
            self.game_full_screen.set(false);
        }
        if hide && full_screen {
            if !self.leaving_full_screen.replace(true) {
                home.toggleFullScreen(None);
            }
            return false;
        }
        self.leaving_full_screen.set(false);
        if hide == self.home_hidden.get() {
            return false;
        }
        self.home_hidden.set(hide);
        if hide {
            if let Some((_, _, window)) = self.home_reveal.borrow_mut().take() {
                window.setAlphaValue(1.0);
            }
            home.orderOut(None);
            return false;
        }
        // Its last frame is from before it was hidden.
        home.setAlphaValue(0.0);
        home.makeKeyAndOrderFront(None);
        *self.home_reveal.borrow_mut() = Some((Instant::now(), home_frames, Retained::from(home)));
        true
    }

    /// Always on Mac: Home's window goes away while every window is on the
    /// Mac and nothing asks for the desktop.
    fn hide_home(&self) -> bool {
        let windows = self.windows.borrow();
        let controls = self.controls.borrow();
        let bridge_ready = controls.is_some();
        // A window that doesn't open on the Mac (a fullscreen game, one
        // moved to the Limen window, a failed export) shows the desktop.
        let unexported_open = {
            let mut seen = self.dialogs_seen.borrow_mut();
            let unexported: BTreeSet<&str> = controls
                .iter()
                .flat_map(|controls| {
                    controls.windows.iter().filter(|window| {
                        !window.minimized
                            && !controls.streams.iter().any(|stream| stream.id == window.id)
                    })
                })
                .map(|window| window.id.as_str())
                .collect();
            seen.retain(|id, _| unexported.contains(id.as_str()));
            for id in unexported {
                seen.entry(id.to_owned()).or_insert_with(Instant::now);
            }
            seen.values().any(|since| since.elapsed() >= DIALOG_GRACE)
        };
        !show_desktop(
            self.mode.get(),
            bridge_ready,
            self.desktop_requested.get(),
            unexported_open,
            // Dialogs and menus open beside their window, not on Home.
            windows
                .values()
                .filter(|window| window.stream.parent_id.is_none())
                .map(|window| window.handoff.placement()),
        )
    }
}

/// Home's desktop in screen points, when Home is on screen.
fn content_rect(home: &NSWindow) -> Option<ScreenRect> {
    if !home.isVisible() || home.isMiniaturized() {
        return None;
    }
    let view = home.contentView()?;
    let rect = home.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
    Some(ScreenRect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    })
}

/// Mac points as guest layout units, within the exporter's limits.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn layout_units(points: f64) -> u32 {
    points.round().clamp(1.0, 8192.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(x: i32, y: i32) -> AppWindowStream {
        AppWindowStream {
            id: "session:3".to_owned(),
            stream: 1,
            generation: 1,
            width: 200,
            height: 100,
            stride: 800,
            format: u32::from_le_bytes(*b"XR24"),
            resources: vec![5, 6],
            x,
            y,
            layout_width: 0,
            layout_height: 0,
            parent_id: None,
            popup: false,
        }
    }

    #[test]
    fn window_pointer_lands_on_the_same_guest_pixel() {
        let stream = stream(100, 50);
        let view_height = f64::from(stream.height);
        let (output_w, output_h) = (1000.0, 500.0);
        let viewport = GuestViewport {
            x: -f64::from(stream.x),
            y: f64::from(stream.y) + view_height - output_h,
            width: output_w,
            height: output_h,
        };
        // View top-left (AppKit y up) is guest pixel (100, 50).
        let (x, y) = viewport.absolute(0.0, view_height, false).unwrap();
        assert_eq!(x, 3277);
        assert_eq!(y, 3277);
        // View bottom-right is guest pixel (300, 150).
        let (x, y) = viewport.absolute(200.0, 0.0, false).unwrap();
        assert_eq!(x, 9830);
        assert_eq!(y, 9830);
    }

    #[test]
    fn windows_use_guest_layout_size() {
        let mut stream = stream(0, 0);
        assert_eq!(
            NativeWindow::content_size(&stream, 2.0),
            NSSize::new(100.0, 50.0)
        );
        // An X11 client's 1x buffer still fills its window.
        (stream.layout_width, stream.layout_height) = (200, 100);
        assert_eq!(
            NativeWindow::content_size(&stream, 2.0),
            NSSize::new(200.0, 100.0)
        );
    }
}
