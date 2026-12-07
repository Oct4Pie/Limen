//! Per-app helper processes. Each guest app is a separate Mac app that owns
//! its windows; Home sends them frames and turns their input and window
//! actions into guest requests.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    process::{Child, Command},
    rc::{Rc, Weak},
    sync::{Arc, OnceLock},
};

use limen_app::window_ipc::{
    HelperInput, Incoming, Port, Receiver, Sender, ToHelper, ToHome, listen, on_main,
};

use super::super::{
    GuestViewport, InputEvent, NSEventModifierFlags, POINTER_BUTTON_COUNT, ShortcutAction,
    mac_key_to_linux, mac_modifier_to_linux, modifier_changes,
};
use super::{InputState, KeyRoute, WindowEvent, missing_presses_for, route_key_for, type_text};

/// One guest app's helper process.
pub(super) struct Helper {
    group: String,
    token: String,
    child: RefCell<Option<Child>>,
    link: RefCell<Option<Arc<Sender>>>,
    /// Messages sent before the helper said hello.
    queued: RefCell<Vec<(Vec<u8>, Vec<Port>)>>,
}

impl Helper {
    pub(super) fn send(&self, message: &ToHelper, ports: Vec<Port>) {
        let Ok(body) = serde_json::to_vec(message) else {
            return;
        };
        if let Some(link) = self.link.borrow().as_ref() {
            if let Err(error) = link.send(&body, ports, None) {
                eprintln!("app helper {}: {error}", self.group);
            }
        } else {
            self.queued.borrow_mut().push((body, ports));
        }
    }

    /// The send right, once the helper is connected; frames wait for it.
    pub(super) fn sender(&self) -> Option<Arc<Sender>> {
        self.link.borrow().clone()
    }

    pub(super) fn group(&self) -> &str {
        &self.group
    }

    fn pid(&self) -> Option<u32> {
        self.child.borrow().as_ref().map(Child::id)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.borrow_mut().take() {
            // Reap it off the main thread; it exits on Quit or when its
            // Home port dies.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        for (_, ports) in self.queued.borrow_mut().drain(..) {
            for port in ports {
                limen_app::window_ipc::deallocate(port);
            }
        }
    }
}

/// What the hub and Metal completion handlers share about one window.
pub(super) struct WindowLink {
    pub(super) key: u32,
    pub(super) id: String,
    /// Guest window that must be active for input: a popup's parent.
    pub(super) input_id: String,
    pub(super) viewport: Cell<GuestViewport>,
    pub(super) helper: Rc<Helper>,
    /// Display surface the helper shows and the one sent but not yet shown.
    pub(super) shown: Cell<Option<u8>>,
    pub(super) in_flight: Cell<Option<u8>>,
    /// Frames the helper has put on screen.
    pub(super) presented: Cell<u64>,
}

/// Home's end of the helper channel.
/// Crashes forgiven per app within `RESTART_WINDOW`; one more and its
/// windows go back to the Limen window.
const RESTARTS: usize = 3;
const RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
pub(super) struct RestartLimit {
    crashes: BTreeMap<String, std::collections::VecDeque<std::time::Instant>>,
    disabled: std::collections::BTreeSet<String>,
}

impl RestartLimit {
    /// Count a crash; true when it disables the app.
    pub(super) fn crashed(&mut self, group: &str, now: std::time::Instant) -> bool {
        if self.disabled.contains(group) {
            return false;
        }
        let times = self.crashes.entry(group.to_owned()).or_default();
        times.retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        times.push_back(now);
        times.len() > RESTARTS && self.disable(group)
    }

    /// True the first time.
    pub(super) fn disable(&mut self, group: &str) -> bool {
        self.disabled.insert(group.to_owned())
    }

    pub(super) fn disabled(&self, group: &str) -> bool {
        self.disabled.contains(group)
    }
}

pub(super) struct Hub {
    name: String,
    service: Arc<Receiver>,
    helpers: RefCell<BTreeMap<String, Rc<Helper>>>,
    windows: RefCell<BTreeMap<u32, Rc<WindowLink>>>,
    input: Rc<InputState>,
    events: Rc<RefCell<std::collections::VecDeque<WindowEvent>>>,
    serial: Cell<u64>,
    identities: RefCell<BTreeMap<String, AppIdentity>>,
    restarts: RefCell<RestartLimit>,
}

thread_local! {
    static HUB: RefCell<Weak<Hub>> = const { RefCell::new(Weak::new()) };
}

/// One bootstrap name per Home process; the listener outlives sessions.
fn service() -> Result<&'static (String, Arc<Receiver>), String> {
    static SERVICE: OnceLock<Result<(String, Arc<Receiver>), String>> = OnceLock::new();
    SERVICE
        .get_or_init(|| {
            let name = format!("dev.limen.vm.windows.{}", std::process::id());
            let receiver = Arc::new(Receiver::check_in(&name)?);
            listen(Arc::clone(&receiver), "limen-app-windows", |incoming| {
                on_main(move || {
                    HUB.with(|hub| {
                        if let Some(hub) = hub.borrow().upgrade() {
                            hub.receive(incoming);
                        }
                    });
                });
                true
            })
            .map_err(|error| error.to_string())?;
            Ok((name, receiver))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The signed helper app: `Contents/Helpers/Limen App.app` beside Home,
/// or the bundle around `LIMEN_APP_HELPER` for development.
fn helper_template() -> Option<PathBuf> {
    let bundle = if let Some(path) = std::env::var_os("LIMEN_APP_HELPER") {
        PathBuf::from(path)
            .parent()?
            .parent()?
            .parent()?
            .to_path_buf()
    } else {
        std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .join("Helpers/Limen App.app")
    };
    bundle
        .join("Contents/MacOS/limen-app-helper")
        .is_file()
        .then_some(bundle)
}

/// The guest app's own bundle, made from the template; the template itself
/// if that fails.
fn helper_executable(group: &str, identity: Option<&AppIdentity>) -> Option<PathBuf> {
    let template = helper_template()?;
    let fallback = template.join("Contents/MacOS/limen-app-helper");
    let Some(root) = limen_app::app_bundles::root() else {
        return Some(fallback);
    };
    let name = identity.map_or(group, |identity| identity.name.as_str());
    let icon = identity
        .and_then(|identity| identity.icon.as_deref())
        .and_then(limen_app::app_bundles::render_icon)
        .map(|images| limen_app::app_bundles::icns(&images));
    let made = std::fs::create_dir_all(root)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            limen_app::app_bundles::ensure(root, &template, group, name, icon.as_deref())
        });
    match made {
        Ok(executable) => Some(executable),
        Err(error) => {
            eprintln!("app helper {group}: own app unavailable, using Limen App: {error}");
            Some(fallback)
        }
    }
}

/// What the guest says about an app: its name and icon file.
pub(super) struct AppIdentity {
    name: String,
    icon: Option<Vec<u8>>,
}

impl Hub {
    pub(super) fn new(
        input: Rc<InputState>,
        events: Rc<RefCell<std::collections::VecDeque<WindowEvent>>>,
    ) -> Result<Rc<Self>, String> {
        let (name, service) = service()?;
        let hub = Rc::new(Self {
            name: name.clone(),
            service: Arc::clone(service),
            helpers: RefCell::default(),
            windows: RefCell::default(),
            input,
            events,
            serial: Cell::new(0),
            identities: RefCell::default(),
            restarts: RefCell::default(),
        });
        HUB.with(|current| *current.borrow_mut() = Rc::downgrade(&hub));
        Ok(hub)
    }

    /// Remember app names and icons from a report; an icon is sent only a
    /// few times.
    pub(super) fn note_apps(&self, apps: &[limen_protocol::AppWindowApp]) {
        use base64::Engine as _;
        let mut identities = self.identities.borrow_mut();
        for app in apps {
            let icon = app
                .icon
                .as_deref()
                .and_then(|icon| base64::engine::general_purpose::STANDARD.decode(icon).ok())
                .filter(|icon| icon.len() <= limen_protocol::MAX_APP_ICON_BYTES);
            let identity = identities
                .entry(app.app_id.clone())
                .or_insert_with(|| AppIdentity {
                    name: app.name.clone(),
                    icon: None,
                });
            identity.name.clone_from(&app.name);
            if icon.is_some() {
                identity.icon = icon;
            }
        }
    }

    /// The app's windows stay in the Limen window: its helper keeps
    /// crashing or can't start.
    pub(super) fn disabled(&self, group: &str) -> bool {
        self.restarts.borrow().disabled(group)
    }

    fn disable(&self, group: &str, reason: &str) {
        if self.restarts.borrow_mut().disable(group) {
            eprintln!("LIMEN_APP_HELPER_DISABLED:group={group},reason={reason}");
        }
    }

    /// The running helper for a guest app, started if needed.
    /// The running Mac app of the guest app that posted a notification:
    /// matched by its desktop entry or window class, then by name.
    pub(super) fn helper_for_notification(&self, app: &str, entry: &str) -> Option<Rc<Helper>> {
        let helpers = self.helpers.borrow();
        let identities = self.identities.borrow();
        let wanted = |name: &str| !name.is_empty() && name.eq_ignore_ascii_case(entry.trim());
        helpers
            .iter()
            .find(|(group, _)| wanted(group))
            .or_else(|| {
                helpers.iter().find(|(group, _)| {
                    !app.is_empty()
                        && identities
                            .get(*group)
                            .is_some_and(|identity| identity.name.eq_ignore_ascii_case(app.trim()))
                })
            })
            .map(|(_, helper)| Rc::clone(helper))
    }

    pub(super) fn helper(&self, group: &str) -> Result<Rc<Helper>, String> {
        if let Some(helper) = self.helpers.borrow().get(group) {
            return Ok(Rc::clone(helper));
        }
        if self.disabled(group) {
            return Err("its Mac app is off".to_owned());
        }
        let Some(executable) = helper_executable(group, self.identities.borrow().get(group)) else {
            self.disable(group, "missing");
            return Err("the app window helper is missing".to_owned());
        };
        self.serial.set(self.serial.get() + 1);
        let token = format!(
            "{:x}{:x}",
            self.serial.get(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos())
        );
        let child = Command::new(&executable)
            .args(["--host", &self.name, "--token", &token, "--app", group])
            .spawn()
            .map_err(|error| {
                self.disable(group, "spawn");
                format!("could not start {}: {error}", executable.display())
            })?;
        eprintln!("LIMEN_APP_HELPER_STARTED:group={group},pid={}", child.id());
        let helper = Rc::new(Helper {
            group: group.to_owned(),
            token,
            child: RefCell::new(Some(child)),
            link: RefCell::default(),
            queued: RefCell::default(),
        });
        self.helpers
            .borrow_mut()
            .insert(group.to_owned(), Rc::clone(&helper));
        Ok(helper)
    }

    /// Home or one of its helpers is the app in use.
    pub(super) fn limen_in_front(&self) -> bool {
        let Some(front) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()
        else {
            return false;
        };
        let pid = front.processIdentifier();
        u32::try_from(pid).is_ok_and(|pid| {
            pid == std::process::id()
                || self.helpers.borrow().values().any(|helper| {
                    helper
                        .child
                        .borrow()
                        .as_ref()
                        .is_some_and(|child| child.id() == pid)
                })
        })
    }

    /// Bring a helper's app forward from whichever Limen app is in use:
    /// macOS lets only the app in use hand activation on. Nothing happens
    /// while another Mac app is in use.
    pub(super) fn bring_forward(&self, target: &Helper) {
        let Some(pid) = target.pid() else {
            return;
        };
        let Some(front) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()
        else {
            return;
        };
        let Ok(front) = u32::try_from(front.processIdentifier()) else {
            return;
        };
        if front == pid {
            return;
        }
        if front == std::process::id() {
            let target = i32::try_from(pid).ok().and_then(
                objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier,
            );
            if let Some(target) = target {
                target.activateFromApplication_options(
                    &objc2_app_kit::NSRunningApplication::currentApplication(),
                    objc2_app_kit::NSApplicationActivationOptions::empty(),
                );
            }
        } else if let Some(helper) = self
            .helpers
            .borrow()
            .values()
            .find(|helper| helper.pid() == Some(front))
        {
            helper.send(&ToHelper::ActivateApp { pid }, Vec::new());
        }
    }

    pub(super) fn add_window(&self, link: Rc<WindowLink>) {
        self.windows.borrow_mut().insert(link.key, link);
    }

    pub(super) fn remove_window(&self, key: u32) {
        self.windows.borrow_mut().remove(&key);
    }

    /// Ends every helper.
    pub(super) fn quit(&self) {
        for helper in std::mem::take(&mut *self.helpers.borrow_mut()).into_values() {
            helper.send(&ToHelper::Quit, Vec::new());
        }
        self.windows.borrow_mut().clear();
    }

    fn receive(&self, incoming: Incoming) {
        match incoming {
            Incoming::Message { body, ports, reply } => {
                for port in ports {
                    limen_app::window_ipc::deallocate(port);
                }
                match serde_json::from_slice::<ToHome>(&body) {
                    Ok(ToHome::Hello { token, pid }) => self.hello(&token, pid, reply),
                    Ok(message) => self.handle(message),
                    Err(error) => eprintln!("app helper message: {error}"),
                }
            }
            Incoming::PeerDied(sender) => self.helper_died(&sender),
            Incoming::Other => {}
        }
    }

    fn hello(&self, token: &str, pid: u32, reply: Option<Sender>) {
        let Some(reply) = reply else {
            return;
        };
        let helpers = self.helpers.borrow();
        let Some(helper) = helpers.values().find(|helper| helper.token == token) else {
            return;
        };
        if let Err(error) = self.service.watch(&reply) {
            eprintln!("app helper {}: {error}", helper.group);
            return;
        }
        eprintln!(
            "LIMEN_APP_HELPER_CONNECTED:group={},pid={pid}",
            helper.group
        );
        let link = Arc::new(reply);
        for (body, ports) in helper.queued.borrow_mut().drain(..) {
            if let Err(error) = link.send(&body, ports, None) {
                eprintln!("app helper {}: {error}", helper.group);
            }
        }
        *helper.link.borrow_mut() = Some(link);
    }

    /// A helper exited or crashed. Its windows open again in a new one if
    /// the guest still exports them.
    fn helper_died(&self, sender: &Sender) {
        let group = self
            .helpers
            .borrow()
            .iter()
            .find(|(_, helper)| helper.link.borrow().as_deref() == Some(sender))
            .map(|(group, _)| group.clone());
        let Some(group) = group else {
            return;
        };
        self.helpers.borrow_mut().remove(&group);
        eprintln!("LIMEN_APP_HELPER_EXITED:group={group}");
        // Exiting after its last window is normal; with windows left it
        // crashed.
        let crashed = self
            .windows
            .borrow()
            .values()
            .any(|window| window.helper.group() == group);
        if crashed
            && self
                .restarts
                .borrow_mut()
                .crashed(&group, std::time::Instant::now())
        {
            eprintln!("LIMEN_APP_HELPER_DISABLED:group={group},reason=crashes");
        }
        self.events
            .borrow_mut()
            .push_back(WindowEvent::HelperGone(group));
    }

    fn handle(&self, message: ToHome) {
        let window = |id: u32| self.windows.borrow().get(&id).cloned();
        let mut events = self.events.borrow_mut();
        match message {
            ToHome::Hello { .. } => {}
            ToHome::Input { id, input } => {
                drop(events);
                if let Some(window) = window(id) {
                    handle_input(&self.input, &window, input);
                }
            }
            ToHome::Shown { id, surface } => {
                if let Some(window) = window(id) {
                    window.shown.set(Some(surface));
                    if window.in_flight.get() == Some(surface) {
                        window.in_flight.set(None);
                    }
                    window.presented.set(window.presented.get() + 1);
                }
            }
            ToHome::Key { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Key(window.id.clone()));
                }
            }
            ToHome::Resign { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Resign(window.id.clone()));
                }
            }
            ToHome::Close { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Close(window.id.clone()));
                }
            }
            ToHome::Dock { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Dock(window.id.clone()));
                }
            }
            ToHome::Resized { id, width, height } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Resized(window.id.clone(), width, height));
                }
            }
            ToHome::Minimized { id, minimized } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Minimized(window.id.clone(), minimized));
                }
            }
            ToHome::ShowDesktop => events.push_back(WindowEvent::ShowDesktop),
            ToHome::ExitAlways => events.push_back(WindowEvent::ExitAlways),
            ToHome::Dropped {
                id,
                pointer,
                top_left,
            } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Dropped(window.id.clone(), pointer, top_left));
                }
            }
            ToHome::OpenFiles { id, paths } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::OpenFiles(window.id.clone(), paths));
                }
            }
        }
    }
}

fn flags(bits: u64) -> NSEventModifierFlags {
    NSEventModifierFlags::from_bits_retain(usize::try_from(bits).unwrap_or(0))
}

/// The same input path as Home's own views, fed from a helper's events.
#[allow(clippy::too_many_lines)] // One arm per event kind.
fn handle_input(input: &InputState, window: &WindowLink, event: HelperInput) {
    let allowed = input.target.borrow().as_deref() == Some(window.input_id.as_str());
    match event {
        HelperInput::Key {
            key_code,
            down: true,
            repeat,
            flags: bits,
            characters,
            layout,
        } => {
            if !allowed {
                return;
            }
            let Some(code) = mac_key_to_linux(key_code) else {
                return;
            };
            let action = input.shortcuts.borrow_mut().key_down(
                key_code,
                code,
                flags(bits).contains(NSEventModifierFlags::Command),
                repeat,
            );
            match action {
                ShortcutAction::Forward => {
                    forward_key(input, key_code, true, repeat, bits, &characters, &layout);
                }
                ShortcutAction::Suppress => {
                    if input.held_keys.borrow().contains(&code) {
                        input.send_key(code, 0);
                    }
                }
                ShortcutAction::PressOnce => {
                    let has_control = {
                        let keys = input.held_keys.borrow();
                        keys.contains(&29) || keys.contains(&97)
                    };
                    if !has_control {
                        input.send_key(29, 1);
                    }
                    input.send_key(code, 1);
                    input.send_key(code, 0);
                    if !has_control {
                        input.send_key(29, 0);
                    }
                }
            }
        }
        HelperInput::Key {
            key_code,
            down: false,
            flags: bits,
            characters,
            layout,
            ..
        } => {
            if !input.shortcuts.borrow_mut().key_up(key_code) && allowed {
                forward_key(input, key_code, false, false, bits, &characters, &layout);
            }
        }
        HelperInput::Flags {
            key_code,
            flags: bits,
        } => {
            if allowed && let Some((code, mask)) = mac_modifier_to_linux(key_code) {
                input.send_key(code, i8::from(flags(bits).contains(mask)));
            }
        }
        HelperInput::Button {
            button,
            pressed,
            x,
            y,
            click_count,
        } => {
            super::super::trace_input(&format!(
                "app window {} button {button} pressed={pressed} allowed={allowed}",
                window.id
            ));
            if button >= POINTER_BUTTON_COUNT || !allowed {
                return;
            }
            let was_held = input.held_buttons.borrow().contains(&button);
            if !forward_absolute(input, window, x, y, was_held) {
                return;
            }
            if pressed {
                if button == 0 {
                    for _ in 0..missing_presses_for(click_count) {
                        input.send(&InputEvent::PointerButton {
                            button,
                            pressed: true,
                        });
                        input.send(&InputEvent::PointerButton {
                            button,
                            pressed: false,
                        });
                    }
                }
                input.held_buttons.borrow_mut().insert(button);
                input.clicked();
            } else {
                input.held_buttons.borrow_mut().remove(&button);
            }
            input.send(&InputEvent::PointerButton { button, pressed });
        }
        HelperInput::Motion { x, y } => {
            if allowed {
                let dragging = !input.held_buttons.borrow().is_empty();
                forward_absolute(input, window, x, y, dragging);
            }
        }
        HelperInput::Scroll {
            x,
            y,
            dx,
            dy,
            precise,
        } => {
            if !allowed || !forward_absolute(input, window, x, y, false) {
                return;
            }
            let scale = if precise { 12.0 } else { 1.0 };
            let value = input.wheel.borrow_mut().push(dy / scale);
            let horizontal = input.horizontal_wheel.borrow_mut().push(-dx / scale);
            if value != 0 || horizontal != 0 {
                input.send(&InputEvent::PointerWheel { value, horizontal });
            }
        }
        HelperInput::Release => input.release_held(),
    }
}

fn forward_key(
    input: &InputState,
    key_code: u16,
    down: bool,
    repeat: bool,
    bits: u64,
    characters: &str,
    layout: &str,
) {
    match route_key_for(key_code, characters, layout, flags(bits)) {
        KeyRoute::Physical => {}
        KeyRoute::Text(keys) => {
            if down {
                let held = input.held_keys.borrow().clone();
                type_text(&keys, &held, |code, value| {
                    input.send(&InputEvent::Key { code, value });
                });
            }
            return;
        }
        KeyRoute::Unsupported => return,
    }
    let Some(code) = mac_key_to_linux(key_code) else {
        return;
    };
    let modifiers = flags(bits);
    // Keys that open menus and dialogs; plain typing doesn't.
    if matches!(code, 1 | 28 | 68)
        || modifiers.intersects(NSEventModifierFlags::Option | NSEventModifierFlags::Control)
    {
        input.clicked();
    }
    let changes = modifier_changes(modifiers, &input.held_keys.borrow());
    for (modifier, value) in changes {
        input.send_key(modifier, value);
    }
    let value = if !down {
        0
    } else if repeat {
        2
    } else {
        1
    };
    input.send_key(code, value);
}

fn forward_absolute(
    input: &InputState,
    window: &WindowLink,
    x: f64,
    y: f64,
    dragging: bool,
) -> bool {
    let Some((x, y)) = window.viewport.get().absolute(x, y, dragging) else {
        return false;
    };
    input.send(&InputEvent::PointerAbsolute { x, y });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn three_crashes_a_minute_are_restarted_the_fourth_disables() {
        let mut limit = RestartLimit::default();
        let start = Instant::now();
        for second in [0, 10, 20] {
            assert!(!limit.crashed("foot", start + Duration::from_secs(second)));
        }
        assert!(!limit.disabled("foot"));
        assert!(limit.crashed("foot", start + Duration::from_secs(30)));
        assert!(limit.disabled("foot"));
        // Reported once.
        assert!(!limit.crashed("foot", start + Duration::from_secs(31)));
        assert!(!limit.disable("foot"));
        assert!(!limit.disabled("notepad"));
    }

    #[test]
    fn crashes_older_than_a_minute_are_forgotten() {
        let mut limit = RestartLimit::default();
        let start = Instant::now();
        for second in [0, 30, 61, 95, 125] {
            assert!(!limit.crashed("foot", start + Duration::from_secs(second)));
        }
        assert!(!limit.disabled("foot"));
    }
}
