//! One guest app as a Mac app: its own Dock icon, Cmd-Tab entry and
//! windows. Home sends the windows and their frames over Mach; this process
//! shows them and sends input and window actions back. It draws only when a
//! frame arrives and exits with its last window or with Home.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    helper::run();
}

#[cfg(target_os = "macos")]
#[path = "../app_window_chrome.rs"]
mod chrome;

#[cfg(target_os = "macos")]
mod helper {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use limen_app::window_ipc::{
        HelperInput, Incoming, Receiver, Sender, ToHelper, ToHome, WindowKind, listen, on_main,
        surface_from_port,
    };
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
        NSApplicationTerminateReply, NSAutoresizingMaskOptions, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSPasteboard,
        NSPasteboardTypeFileURL, NSView, NSWindow, NSWindowDelegate, NSWindowOrderingMode,
        NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
        NSURL,
    };
    use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResize};

    use super::chrome;

    /// A last window may be replaced at once (a splash, a reopened dialog).
    const EXIT_GRACE: Duration = Duration::from_secs(2);

    static HOME: OnceLock<Sender> = OnceLock::new();
    /// Home's process, from its bootstrap name `dev.limen.vm.windows.<pid>`.
    static HOME_PID: OnceLock<i32> = OnceLock::new();

    /// Bring Home forward: macOS honours an app's own activation only when
    /// the app in use yields to it, so yield and, while this app is in use,
    /// activate Home from here. Home's own request then can't lose to
    /// the app macOS would pick once this window closes.
    fn yield_to_home(mtm: MainThreadMarker) {
        if let Some(home) = HOME_PID.get().and_then(|pid| {
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(*pid)
        }) {
            let app = NSApplication::sharedApplication(mtm);
            app.yieldActivationToApplication(&home);
            if app.isActive() {
                home.activateFromApplication_options(
                    &objc2_app_kit::NSRunningApplication::currentApplication(),
                    objc2_app_kit::NSApplicationActivationOptions::empty(),
                );
            }
        }
    }

    /// Bring another Limen app forward. Works only while this one is in use.
    fn activate_app(pid: u32) {
        let target = i32::try_from(pid)
            .ok()
            .and_then(objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier);
        if let Some(target) = target {
            let current = objc2_app_kit::NSRunningApplication::currentApplication();
            target.activateFromApplication_options(
                &current,
                objc2_app_kit::NSApplicationActivationOptions::empty(),
            );
        }
    }

    /// Developer switch: a drop over the Limen window docks the window.
    fn drop_docks() -> bool {
        std::env::var_os("LIMEN_APP_WINDOW_DRAG_OUT").is_some_and(|value| value == "1")
    }

    fn send(message: &ToHome) {
        if let Some(home) = HOME.get()
            && let Ok(body) = serde_json::to_vec(message)
            && let Err(error) = home.send(&body, Vec::new(), None)
        {
            eprintln!("limen-app-helper: {error}");
        }
    }

    struct Surface(NonNull<c_void>);

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    struct HelperWindow {
        kind: WindowKind,
        window: Retained<NSWindow>,
        layer: Retained<CALayer>,
        _view: Retained<GuestView>,
        _delegate: Retained<WindowDelegate>,
        title: Option<Retained<objc2_app_kit::NSTextField>>,
        surfaces: Vec<Surface>,
        /// Parent and popup offset, applied when first shown.
        attach: Option<(u32, Option<(f64, f64)>)>,
        attached: bool,
        /// Home asked to bring the app forward with this window.
        activate: bool,
    }

    impl HelperWindow {
        fn guest_rect(&self) -> NSRect {
            if self.kind == WindowKind::Popup {
                self.window.frame()
            } else {
                chrome::guest_rect(&self.window)
            }
        }

        fn frame_for_guest(&self, guest: NSRect) -> NSRect {
            if self.kind == WindowKind::Popup {
                guest
            } else {
                chrome::frame_for_guest(guest)
            }
        }
    }

    #[derive(Default)]
    struct State {
        windows: BTreeMap<u32, HelperWindow>,
        /// Bumped whenever a window opens, so a pending exit sees it.
        opened: Cell<u64>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::default();
        static EXIT_ALWAYS: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let mut args = std::env::args().skip(1);
        let (mut host, mut token) = (None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--host" => host = args.next(),
                "--token" => token = args.next(),
                _ => {}
            }
        }
        let (Some(host), Some(token)) = (host, token) else {
            eprintln!("limen-app-helper: Limen starts this app");
            std::process::exit(64);
        };
        let home = match Sender::look_up(&host) {
            Ok(home) => home,
            Err(error) => {
                eprintln!("limen-app-helper: {error}");
                std::process::exit(69);
            }
        };
        let receiver = Arc::new(Receiver::new().expect("Mach port"));
        if let Err(error) = receiver.watch(&home) {
            eprintln!("limen-app-helper: Limen is gone: {error}");
            std::process::exit(0);
        }
        let hello = ToHome::Hello {
            token,
            pid: std::process::id(),
        };
        let body = serde_json::to_vec(&hello).expect("hello");
        if let Err(error) = home.send(&body, Vec::new(), Some(&receiver)) {
            eprintln!("limen-app-helper: {error}");
            std::process::exit(69);
        }
        let _ = HOME.set(home);
        if let Some(pid) = host.rsplit('.').next().and_then(|pid| pid.parse().ok()) {
            let _ = HOME_PID.set(pid);
        }
        listen(
            Arc::clone(&receiver),
            "limen-app-helper",
            |incoming| match incoming {
                Incoming::Message { body, ports, .. } => {
                    match serde_json::from_slice::<ToHelper>(&body) {
                        Ok(message) => on_main(move || handle(message, ports)),
                        Err(error) => eprintln!("limen-app-helper: bad message: {error}"),
                    }
                    true
                }
                // Home quit or crashed.
                Incoming::PeerDied(_) => std::process::exit(0),
                Incoming::Other => true,
            },
        )
        .expect("listener thread");

        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let delegate = AppDelegate::new(mtm);
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        app.setMainMenu(Some(&main_menu(mtm)));
        app.run();
    }

    fn item(
        mtm: MainThreadMarker,
        title: &str,
        action: Option<Sel>,
        key: &str,
    ) -> Retained<NSMenuItem> {
        unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        }
    }

    /// The guest app's name from its bundle, as the menu bar shows it.
    fn app_name() -> String {
        objc2_foundation::NSBundle::mainBundle()
            .objectForInfoDictionaryKey(&NSString::from_str("CFBundleName"))
            .and_then(|name| name.downcast::<NSString>().ok())
            .map_or_else(
                || {
                    objc2_foundation::NSProcessInfo::processInfo()
                        .processName()
                        .to_string()
                },
                |name| name.to_string(),
            )
    }

    /// Untitled guest windows, such as Wine message boxes, show the app's
    /// name.
    fn shown_title(title: &str) -> String {
        if title.trim().is_empty() {
            app_name()
        } else {
            title.to_owned()
        }
    }

    fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
        let name = app_name();
        let menu = NSMenu::new(mtm);
        let app_item = item(mtm, &name, None, "");
        let app_menu = NSMenu::new(mtm);
        app_menu.addItem(&item(mtm, &format!("Hide {name}"), Some(sel!(hide:)), "h"));
        let others = item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)), "h");
        others.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Command | NSEventModifierFlags::Option,
        );
        app_menu.addItem(&others);
        app_menu.addItem(&item(
            mtm,
            "Show All",
            Some(sel!(unhideAllApplications:)),
            "",
        ));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        app_menu.addItem(&item(
            mtm,
            &format!("Quit {name}"),
            Some(sel!(terminate:)),
            "q",
        ));
        app_item.setSubmenu(Some(&app_menu));
        menu.addItem(&app_item);

        let window_item = item(mtm, "Window", None, "");
        let window_menu = NSMenu::new(mtm);
        window_menu.setTitle(&NSString::from_str("Window"));
        window_menu.addItem(&item(mtm, "Close", Some(sel!(performClose:)), "w"));
        window_menu.addItem(&item(mtm, "Minimize", Some(sel!(performMiniaturize:)), "m"));
        window_menu.addItem(&item(mtm, "Zoom", Some(sel!(zoom:)), ""));
        let full_screen = item(mtm, "Enter Full Screen", Some(sel!(toggleFullScreen:)), "f");
        full_screen.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        window_menu.addItem(&full_screen);
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let pop_back = item(
            mtm,
            chrome::POP_BACK_TITLE,
            Some(sel!(moveToLimenWindow:)),
            "o",
        );
        pop_back.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        window_menu.addItem(&pop_back);
        window_menu.addItem(&item(
            mtm,
            "Show Limen Desktop",
            Some(sel!(showLimenDesktop:)),
            "",
        ));
        let exit = item(mtm, "Exit Always on Mac", Some(sel!(exitAlwaysOnMac:)), "c");
        exit.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        exit.setHidden(true);
        window_menu.addItem(&exit);
        EXIT_ALWAYS.with(|item| *item.borrow_mut() = Some(exit));
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        window_menu.addItem(&item(
            mtm,
            "Bring All to Front",
            Some(sel!(arrangeInFront:)),
            "",
        ));
        window_item.setSubmenu(Some(&window_menu));
        menu.addItem(&window_item);
        NSApplication::sharedApplication(mtm).setWindowsMenu(Some(&window_menu));
        menu
    }

    fn surfaces(ports: Vec<u32>) -> Vec<Surface> {
        ports
            .into_iter()
            .filter_map(surface_from_port)
            .map(Surface)
            .collect()
    }

    fn handle(message: ToHelper, ports: Vec<u32>) {
        let mtm = MainThreadMarker::new().expect("main thread");
        match message {
            ToHelper::Open {
                id,
                title,
                kind,
                width,
                height,
                top_left,
                scale,
                activate,
            } => {
                let window = open(
                    mtm,
                    id,
                    &title,
                    kind,
                    NSSize::new(width, height),
                    top_left,
                    scale,
                    surfaces(ports),
                );
                insert_window(id, HelperWindow { activate, ..window });
            }
            ToHelper::Surfaces { id } => with_window(id, |window| {
                window.surfaces = surfaces(ports);
            }),
            ToHelper::Show { id, surface } => show(mtm, id, surface),
            ToHelper::Title { id, title } => with_window(id, |window| {
                let title = NSString::from_str(&shown_title(&title));
                window.window.setTitle(&title);
                if let Some(label) = &window.title {
                    label.setStringValue(&title);
                }
            }),
            ToHelper::Size { id, width, height } => resize_to_guest(id, width, height),
            ToHelper::Place { id, x, y } => with_window(id, |window| {
                let size = window.guest_rect().size;
                let guest = NSRect::new(NSPoint::new(x, y - size.height), size);
                window
                    .window
                    .setFrameOrigin(window.frame_for_guest(guest).origin);
            }),
            ToHelper::Mode { always } => EXIT_ALWAYS.with(|item| {
                if let Some(item) = item.borrow().as_ref() {
                    item.setHidden(!always);
                }
            }),
            ToHelper::Notify {
                identifier,
                title,
                body,
            } => limen_app::mac_notifications::post(mtm, &identifier, &title, &body),
            ToHelper::Activate { id } => with_window(id, |window| {
                window.window.makeKeyAndOrderFront(None);
                NSApplication::sharedApplication(mtm).activate();
            }),
            ToHelper::ActivateApp { pid } => activate_app(pid),
            ToHelper::Attach { id, parent, offset } => attach(id, parent, offset),
            ToHelper::Minimize { id, minimized } => with_window(id, |window| {
                if minimized && !window.window.isMiniaturized() {
                    window.window.miniaturize(None);
                } else if !minimized && window.window.isMiniaturized() {
                    window.window.deminiaturize(None);
                }
            }),
            ToHelper::Close { id } => {
                let window = STATE.with(|state| state.borrow_mut().windows.remove(&id));
                if let Some(window) = window {
                    close_window(&window);
                }
                exit_when_empty();
            }
            ToHelper::Quit => std::process::exit(0),
        }
    }

    fn insert_window(id: u32, window: HelperWindow) {
        STATE.with(|state| {
            let state = state.borrow_mut();
            state.opened.set(state.opened.get() + 1);
        });
        STATE.with(|state| {
            if let Some(old) = state.borrow_mut().windows.insert(id, window) {
                close_window(&old);
            }
        });
    }

    /// The guest resized the window: keep its top edge, unless the Mac
    /// side is resizing it now.
    fn resize_to_guest(id: u32, width: f64, height: f64) {
        with_window(id, |window| {
            if window.window.inLiveResize() {
                return;
            }
            let current = window.guest_rect();
            let top = current.origin.y + current.size.height;
            let guest = NSRect::new(
                NSPoint::new(current.origin.x, top - height),
                NSSize::new(width, height),
            );
            window
                .window
                .setFrame_display(window.frame_for_guest(guest), true);
        });
    }

    fn attach(id: u32, parent: u32, offset: Option<(f64, f64)>) {
        let shown = STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.windows.get_mut(&id).map(|window| {
                window.attach = Some((parent, offset));
                window.attached
            })
        });
        // A shown menu follows its parent's guest position.
        if shown == Some(true) && offset.is_some() {
            place(id);
        }
    }

    /// `NSDragOperationCopy` for file drags, else none.
    fn drag_operation(sender: &AnyObject) -> usize {
        usize::from(!dropped_files(sender).is_empty())
    }

    /// File paths on a drag's pasteboard.
    fn dropped_files(sender: &AnyObject) -> Vec<String> {
        // SAFETY: `sender` is the NSDraggingInfo AppKit passes to a drag
        // destination; both selectors return retained-or-nil objects.
        let pasteboard: Option<Retained<NSPasteboard>> =
            unsafe { msg_send![sender, draggingPasteboard] };
        let Some(items) = pasteboard.and_then(|pasteboard| pasteboard.pasteboardItems()) else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| item.stringForType(unsafe { NSPasteboardTypeFileURL }))
            .filter_map(|url| NSURL::URLWithString(&url))
            .filter(|url| url.isFileURL())
            .filter_map(|url| url.path())
            .map(|path| path.to_string())
            .take(limen_app::window_ipc::MAX_OPEN_FILES)
            .collect()
    }

    static WATCHING_DROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// While the left button stays down after a move, check every 50 ms;
    /// on release report the drop. Nothing runs between drags.
    fn watch_drop(id: u32) {
        use std::sync::atomic::Ordering;
        if !drop_docks()
            || NSEvent::pressedMouseButtons() & 1 == 0
            || WATCHING_DROP.swap(true, Ordering::AcqRel)
        {
            return;
        }
        std::thread::spawn(move || {
            while NSEvent::pressedMouseButtons() & 1 != 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            WATCHING_DROP.store(false, Ordering::Release);
            on_main(move || {
                let pointer = NSEvent::mouseLocation();
                STATE.with(|state| {
                    let Ok(state) = state.try_borrow() else {
                        return;
                    };
                    if let Some(window) = state.windows.get(&id)
                        && window.kind != WindowKind::Popup
                    {
                        let guest = window.guest_rect();
                        send(&ToHome::Dropped {
                            id,
                            pointer: (pointer.x, pointer.y),
                            top_left: (guest.origin.x, guest.origin.y + guest.size.height),
                        });
                    }
                });
            });
        });
    }

    fn with_window(id: u32, f: impl FnOnce(&mut HelperWindow)) {
        STATE.with(|state| {
            if let Some(window) = state.borrow_mut().windows.get_mut(&id) {
                f(window);
            }
        });
    }

    fn close_window(window: &HelperWindow) {
        if let Some(parent) = window.window.parentWindow() {
            parent.removeChildWindow(&window.window);
        }
        window.window.setDelegate(None);
        window.window.orderOut(None);
        window.window.close();
    }

    fn exit_when_empty() {
        let opened = STATE.with(|state| state.borrow().opened.get());
        std::thread::spawn(move || {
            std::thread::sleep(EXIT_GRACE);
            on_main(move || {
                let empty = STATE.with(|state| {
                    let state = state.borrow();
                    state.windows.is_empty() && state.opened.get() == opened
                });
                if empty {
                    std::process::exit(0);
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        mtm: MainThreadMarker,
        id: u32,
        title: &str,
        kind: WindowKind,
        size: NSSize,
        top_left: Option<(f64, f64)>,
        scale: f64,
        surfaces: Vec<Surface>,
    ) -> HelperWindow {
        let title = &shown_title(title);
        let (window, content, title_label) = match kind {
            WindowKind::Popup => {
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        NSRect::new(NSPoint::ZERO, size),
                        NSWindowStyleMask::Borderless,
                        NSBackingStoreType::Buffered,
                        true,
                    )
                };
                window.setHasShadow(true);
                (window, None, None)
            }
            WindowKind::Dialog | WindowKind::Window { .. } => {
                let resizable = matches!(kind, WindowKind::Window { resizable: true });
                let chrome =
                    chrome::chrome_window(mtm, size, title, kind == WindowKind::Dialog, resizable);
                (chrome.window, Some(chrome.content), Some(chrome.title))
            }
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setAcceptsMouseMovedEvents(true);
        let view = GuestView::new(
            mtm,
            id,
            kind == WindowKind::Popup,
            NSRect::new(NSPoint::ZERO, size),
        );
        let layer = CALayer::new();
        layer.setContentsGravity(unsafe { kCAGravityResize });
        layer.setContentsScale(scale);
        layer.setOpaque(true);
        // XRGB frames leave alpha undefined, often 0. Contents are
        // premultiplied, so over opaque black they show as drawn.
        layer.setBackgroundColor(Some(&objc2_core_graphics::CGColor::new_srgb(
            0.0, 0.0, 0.0, 1.0,
        )));
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        if let Some(content) = &content {
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            content.addSubview(&view);
        } else {
            window.setContentView(Some(&view));
        }
        if kind != WindowKind::Popup {
            // SAFETY: AppKit exports this immutable pasteboard type.
            let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
            view.registerForDraggedTypes(&types);
        }
        window.setInitialFirstResponder(Some(&view));
        let _ = window.makeFirstResponder(Some(&view));
        let delegate = WindowDelegate::new(mtm, id, kind == WindowKind::Popup);
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let helper = HelperWindow {
            kind,
            window,
            layer,
            _view: view,
            _delegate: delegate,
            title: title_label,
            surfaces,
            attach: None,
            attached: false,
            activate: false,
        };
        match top_left {
            Some((x, y)) => {
                let guest = NSRect::new(NSPoint::new(x, y - size.height), size);
                helper
                    .window
                    .setFrameOrigin(helper.frame_for_guest(guest).origin);
            }
            None => helper.window.center(),
        }
        helper
    }

    /// Menus sit where they are relative to their parent in the guest;
    /// dialogs are centred over it, as on the Mac.
    fn place(id: u32) {
        STATE.with(|state| {
            let state = state.borrow();
            let Some(window) = state.windows.get(&id) else {
                return;
            };
            let Some((parent, offset)) = window.attach else {
                return;
            };
            let Some(parent) = state.windows.get(&parent) else {
                return;
            };
            let content = parent.guest_rect();
            let size = window.guest_rect().size;
            let (left, top) = match offset {
                Some((dx, dy)) => (
                    content.origin.x + dx,
                    content.origin.y + content.size.height - dy,
                ),
                None => (
                    content.origin.x + (content.size.width - size.width) / 2.0,
                    content.origin.y + content.size.height.midpoint(size.height),
                ),
            };
            let guest = NSRect::new(NSPoint::new(left, top - size.height), size);
            window
                .window
                .setFrameOrigin(window.frame_for_guest(guest).origin);
        });
    }

    fn show(mtm: MainThreadMarker, id: u32, surface: u8) {
        let first = STATE.with(|state| {
            let state = state.borrow();
            let window = state.windows.get(&id)?;
            let contents = window.surfaces.get(usize::from(surface))?;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe {
                window
                    .layer
                    .setContents(Some(&*contents.0.as_ptr().cast::<AnyObject>()));
            }
            CATransaction::commit();
            Some(!window.window.isVisible())
        });
        let Some(first) = first else {
            return;
        };
        if first {
            place(id);
            let app = NSApplication::sharedApplication(mtm);
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                let parent = state
                    .windows
                    .get(&id)
                    .and_then(|window| window.attach)
                    .and_then(|(parent, _)| state.windows.get(&parent))
                    .map(|parent| parent.window.clone());
                let Some(window) = state.windows.get_mut(&id) else {
                    return;
                };
                // A window opened while another Mac app is active doesn't
                // take the keyboard.
                if window.kind == WindowKind::Popup || !(app.isActive() || window.activate) {
                    window.window.orderFront(None);
                } else {
                    window.window.makeKeyAndOrderFront(None);
                    // Takes effect once the app in use yields; Home sees
                    // to that when this window's first frame is shown.
                    if !app.isActive() {
                        app.activate();
                    }
                }
                if let Some(parent) = parent {
                    unsafe {
                        parent.addChildWindow_ordered(&window.window, NSWindowOrderingMode::Above);
                    }
                    window.attached = true;
                }
            });
        }
        send(&ToHome::Shown { id, surface });
    }

    // --- Input -----------------------------------------------------------

    struct ViewIvars {
        id: u32,
        popup: bool,
    }

    define_class!(
        #[unsafe(super = NSView)]
        #[thread_kind = MainThreadOnly]
        #[ivars = ViewIvars]
        struct GuestView;
        unsafe impl NSObjectProtocol for GuestView {}

        impl GuestView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool { true }

            // The first click only makes the window key; the guest activates
            // the matching window before it gets input. Menus take it.
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool { self.ivars().popup }

            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool { true }

            // Finder files dropped on the window open in the guest app.
            #[unsafe(method(draggingEntered:))]
            fn dragging_entered(&self, sender: &AnyObject) -> usize {
                drag_operation(sender)
            }

            #[unsafe(method(draggingUpdated:))]
            fn dragging_updated(&self, sender: &AnyObject) -> usize {
                drag_operation(sender)
            }

            #[unsafe(method(performDragOperation:))]
            fn perform_drag_operation(&self, sender: &AnyObject) -> Bool {
                let paths = dropped_files(sender);
                if paths.is_empty() {
                    return Bool::NO;
                }
                send(&ToHome::OpenFiles { id: self.ivars().id, paths });
                Bool::YES
            }

            #[unsafe(method(resignFirstResponder))]
            fn resign_first_responder(&self) -> bool {
                self.input(HelperInput::Release);
                true
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) { self.key(event, true); }
            #[unsafe(method(keyUp:))]
            fn key_up(&self, event: &NSEvent) { self.key(event, false); }

            #[unsafe(method(flagsChanged:))]
            fn flags_changed(&self, event: &NSEvent) {
                self.input(HelperInput::Flags {
                    key_code: event.keyCode(),
                    flags: event.modifierFlags().bits() as u64,
                });
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, event: &NSEvent) { self.button(event, 0, true); }
            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, event: &NSEvent) { self.button(event, 0, false); }
            #[unsafe(method(rightMouseDown:))]
            fn right_mouse_down(&self, event: &NSEvent) { self.button(event, 1, true); }
            #[unsafe(method(rightMouseUp:))]
            fn right_mouse_up(&self, event: &NSEvent) { self.button(event, 1, false); }
            #[unsafe(method(otherMouseDown:))]
            fn other_mouse_down(&self, event: &NSEvent) {
                if let Ok(button) = u8::try_from(event.buttonNumber()) { self.button(event, button, true); }
            }
            #[unsafe(method(otherMouseUp:))]
            fn other_mouse_up(&self, event: &NSEvent) {
                if let Ok(button) = u8::try_from(event.buttonNumber()) { self.button(event, button, false); }
            }
            #[unsafe(method(mouseMoved:))]
            fn mouse_moved(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(rightMouseDragged:))]
            fn right_mouse_dragged(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(otherMouseDragged:))]
            fn other_mouse_dragged(&self, event: &NSEvent) { self.motion(event); }

            #[unsafe(method(scrollWheel:))]
            fn scroll_wheel(&self, event: &NSEvent) {
                let point = self.point(event);
                self.input(HelperInput::Scroll {
                    x: point.x,
                    y: point.y,
                    dx: event.scrollingDeltaX(),
                    dy: event.scrollingDeltaY(),
                    precise: event.hasPreciseScrollingDeltas(),
                });
            }
        }
    );

    impl GuestView {
        fn new(mtm: MainThreadMarker, id: u32, popup: bool, frame: NSRect) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ViewIvars { id, popup });
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn input(&self, input: HelperInput) {
            send(&ToHome::Input {
                id: self.ivars().id,
                input,
            });
        }

        fn point(&self, event: &NSEvent) -> NSPoint {
            self.convertPoint_fromView(event.locationInWindow(), None)
        }

        fn key(&self, event: &NSEvent, down: bool) {
            let text = |value: Option<Retained<NSString>>| {
                value.map(|text| text.to_string()).unwrap_or_default()
            };
            self.input(HelperInput::Key {
                key_code: event.keyCode(),
                down,
                repeat: down && event.isARepeat(),
                flags: event.modifierFlags().bits() as u64,
                characters: text(event.charactersIgnoringModifiers()),
                layout: text(event.charactersByApplyingModifiers(NSEventModifierFlags::empty())),
            });
        }

        fn button(&self, event: &NSEvent, button: u8, pressed: bool) {
            let point = self.point(event);
            let click_count = if event.r#type() == NSEventType::LeftMouseDown {
                event.clickCount()
            } else {
                1
            };
            self.input(HelperInput::Button {
                button,
                pressed,
                x: point.x,
                y: point.y,
                click_count,
            });
        }

        fn motion(&self, event: &NSEvent) {
            let point = self.point(event);
            self.input(HelperInput::Motion {
                x: point.x,
                y: point.y,
            });
        }
    }

    // --- Window and app delegates ----------------------------------------

    struct DelegateIvars {
        id: u32,
        popup: bool,
    }

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = DelegateIvars]
        struct WindowDelegate;
        unsafe impl NSObjectProtocol for WindowDelegate {}

        unsafe impl NSWindowDelegate for WindowDelegate {
            // The guest app decides: it may ask to save first.
            #[unsafe(method(windowShouldClose:))]
            fn window_should_close(&self, _sender: &NSWindow) -> bool {
                send(&ToHome::Close { id: self.ivars().id });
                false
            }

            #[unsafe(method(windowDidBecomeKey:))]
            fn window_did_become_key(&self, _notification: &NSNotification) {
                send(&ToHome::Key { id: self.ivars().id });
            }

            #[unsafe(method(windowDidResignKey:))]
            fn window_did_resign_key(&self, _notification: &NSNotification) {
                send(&ToHome::Resign { id: self.ivars().id });
            }

            #[unsafe(method(windowWillEnterFullScreen:))]
            fn window_will_enter_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, true);
                }
            }

            #[unsafe(method(windowDidEnterFullScreen:))]
            fn window_did_enter_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, true);
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidExitFullScreen:))]
            fn window_did_exit_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, false);
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidEndLiveResize:))]
            fn window_did_end_live_resize(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidResize:))]
            fn window_did_resize(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification)
                    && !window.inLiveResize()
                {
                    self.resized(&window);
                }
            }

            /// A move with the mouse button down is a drag: tell Home where
            /// it ended, so a drop over the Limen window docks it (developer
            /// switch).
            #[unsafe(method(windowDidMove:))]
            fn window_did_move(&self, notification: &NSNotification) {
                if Self::window(notification).is_some_and(|window| !window.inLiveResize()) {
                    watch_drop(self.ivars().id);
                }
            }

            #[unsafe(method(windowDidMiniaturize:))]
            fn window_did_miniaturize(&self, _notification: &NSNotification) {
                send(&ToHome::Minimized { id: self.ivars().id, minimized: true });
            }

            #[unsafe(method(windowDidDeminiaturize:))]
            fn window_did_deminiaturize(&self, _notification: &NSNotification) {
                send(&ToHome::Minimized { id: self.ivars().id, minimized: false });
            }
        }

        impl WindowDelegate {
            #[unsafe(method(moveToLimenWindow:))]
            fn move_to_limen_window(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::Dock { id: self.ivars().id });
            }

            #[unsafe(method(showLimenDesktop:))]
            fn show_limen_desktop(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::ShowDesktop);
            }

            #[unsafe(method(exitAlwaysOnMac:))]
            fn exit_always_on_mac(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::ExitAlways);
            }
        }
    );

    impl WindowDelegate {
        fn new(mtm: MainThreadMarker, id: u32, popup: bool) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateIvars { id, popup });
            unsafe { msg_send![super(this), init] }
        }

        fn window(notification: &NSNotification) -> Option<Retained<NSWindow>> {
            notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
        }

        // Runs inside AppKit calls made while `STATE` is borrowed, so it
        // reads only the window.
        fn resized(&self, window: &NSWindow) {
            let size = if self.ivars().popup {
                window.frame().size
            } else {
                chrome::guest_rect(window).size
            };
            send(&ToHome::Resized {
                id: self.ivars().id,
                width: size.width,
                height: size.height,
            });
        }
    }

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct AppDelegate;
        unsafe impl NSObjectProtocol for AppDelegate {}

        unsafe impl NSApplicationDelegate for AppDelegate {
            // Quit closes each window as its close button would; the app
            // exits once the guest has closed them.
            #[unsafe(method(applicationShouldTerminate:))]
            fn application_should_terminate(
                &self,
                _app: &NSApplication,
            ) -> NSApplicationTerminateReply {
                let ids: Vec<u32> = STATE.with(|state| {
                    state
                        .borrow()
                        .windows
                        .iter()
                        .filter(|(_, window)| {
                            window.kind != WindowKind::Popup && window.attach.is_none()
                        })
                        .map(|(id, _)| *id)
                        .collect()
                });
                if ids.is_empty() {
                    return NSApplicationTerminateReply::TerminateNow;
                }
                for id in ids {
                    send(&ToHome::Close { id });
                }
                NSApplicationTerminateReply::TerminateCancel
            }

            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn application_should_handle_reopen(
                &self,
                _app: &NSApplication,
                _visible: bool,
            ) -> bool {
                STATE.with(|state| {
                    for window in state.borrow().windows.values() {
                        if window.window.isMiniaturized() {
                            window.window.deminiaturize(None);
                        }
                    }
                });
                true
            }

            /// Coming forward with a guest dialog open puts the keyboard in
            /// the dialog, as Windows does with its modal prompts. The
            /// window clicked to activate becomes key first, so this runs
            /// after it.
            #[unsafe(method(applicationDidBecomeActive:))]
            fn application_did_become_active(&self, _notification: &NSNotification) {
                on_main(focus_dialog);
            }
        }
    );

    /// Make the newest shown dialog key, else keep a key window: these
    /// windows have no title bar, so activation alone may leave none.
    fn focus_dialog() {
        STATE.with(|state| {
            let Ok(state) = state.try_borrow() else {
                return;
            };
            let dialog = state.windows.values().rev().find(|window| {
                window.kind == WindowKind::Dialog && window.attached && window.window.isVisible()
            });
            if let Some(dialog) = dialog {
                if !dialog.window.isKeyWindow() {
                    dialog.window.makeKeyAndOrderFront(None);
                }
                return;
            }
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(mtm);
            if app.keyWindow().is_some() {
                return;
            }
            // Front to back; the frontmost shown app window takes the keyboard.
            let ordered = app.orderedWindows();
            let front = ordered.iter().find(|candidate| {
                state.windows.values().any(|window| {
                    window.kind != WindowKind::Popup
                        && window.window.isVisible()
                        && !window.window.isMiniaturized()
                        && Retained::as_ptr(&window.window) == Retained::as_ptr(candidate)
                })
            });
            if let Some(front) = front {
                front.makeKeyAndOrderFront(None);
            }
        });
    }

    impl AppDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            unsafe { msg_send![Self::alloc(mtm), init] }
        }
    }
}
