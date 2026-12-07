//! Picture in Picture for Home: the same window becomes a small, borderless,
//! floating window on all Spaces that shows the whole guest desktop scaled
//! down. The guest keeps its mode; input stays live.

use crate::presentation_host::HomePresentationHost;
use limen_app::picture_in_picture::{self as pip, Rect};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBox, NSBoxType, NSButton,
    NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFloatingWindowLevel,
    NSImage, NSMenu, NSMenuItem, NSResponder, NSScreen, NSTitlePosition, NSToolbar, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowCollectionBehavior, NSWindowLevel, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use std::cell::{Cell, RefCell};

pub(super) fn toggle_action() -> Sel {
    sel!(togglePictureInPicture:)
}

pub(super) fn opacity_action() -> Sel {
    sel!(setPictureInPictureOpacity:)
}
const FRAME_KEY: &str = "LimenPictureInPictureFrame";
const OPACITY_KEY: &str = "LimenPictureInPictureOpacity";
const CORNER_RADIUS: f64 = 10.0;
const ENTER_TITLE: &str = "Enter Picture in Picture";
const EXIT_TITLE: &str = "Exit Picture in Picture";

define_class!(
    // SAFETY: NSWindow may be subclassed; a borderless Picture in Picture
    // window must still take keys for the guest.
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LimenHomeWindow"]
    struct HomeWindow;

    impl HomeWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }
    }
);

/// Drag distance, in points, before a press on the bar moves the window
/// instead of clicking the desktop under it.
const DRAG_THRESHOLD: f64 = 3.0;

#[derive(Default)]
struct PipBarIvars {
    /// Home's presentation view; clicks and scrolls that don't move the
    /// window go to it, so the bar never hides the desktop's top edge.
    desktop: RefCell<Option<Retained<NSView>>>,
}

define_class!(
    // SAFETY: an NSVisualEffectView subclass that only adds event handling.
    #[unsafe(super(NSVisualEffectView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LimenPictureInPictureBar"]
    #[ivars = PipBarIvars]
    struct PipBar;

    impl PipBar {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let Some(window) = self.window() else {
                return;
            };
            let start = NSEvent::mouseLocation();
            let origin = window.frame().origin;
            let mut moving = false;
            let mut last = None;
            while let Some(next) = window.nextEventMatchingMask(
                NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp,
            ) {
                let up = next.r#type() == NSEventType::LeftMouseUp;
                let now = NSEvent::mouseLocation();
                let (dx, dy) = (now.x - start.x, now.y - start.y);
                moving |= dx.hypot(dy) > DRAG_THRESHOLD;
                if moving {
                    window.setFrameOrigin(NSPoint::new(origin.x + dx, origin.y + dy));
                }
                if up {
                    last = Some(next);
                    break;
                }
            }
            if moving {
                return;
            }
            if let Some(desktop) = self.ivars().desktop.borrow().as_ref() {
                // SAFETY: NSView responds to mouseDown:/mouseUp: with an NSEvent.
                unsafe {
                    let _: () = msg_send![&**desktop, mouseDown: event];
                    if let Some(up) = &last {
                        let _: () = msg_send![&**desktop, mouseUp: &**up];
                    }
                }
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if let Some(desktop) = self.ivars().desktop.borrow().as_ref() {
                // SAFETY: NSView responds to scrollWheel: with an NSEvent.
                unsafe {
                    let _: () = msg_send![&**desktop, scrollWheel: event];
                }
            }
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        // A non-opaque view lets a borderless window take the press for its
        // own drag, so mouseDown: never arrives. The bar moves the window itself.
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }
    }
);

/// Home's window. Same as `NSWindow` except it can stay key without a title bar.
pub(super) fn home_window(
    mtm: MainThreadMarker,
    content: NSRect,
    style: NSWindowStyleMask,
) -> Retained<NSWindow> {
    let window: Retained<HomeWindow> = unsafe {
        msg_send![
            HomeWindow::alloc(mtm),
            initWithContentRect: content,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };
    window.into_super()
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: &str,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    };
    // SAFETY: the target is the app delegate, retained for the app's lifetime,
    // and implements both Picture in Picture actions.
    unsafe { item.setTarget(Some(target)) };
    item
}

fn opacity_menu(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Opacity"));
    for level in pip::OPACITY_LEVELS {
        let item = menu_item(
            mtm,
            &format!("{level}%"),
            Some(opacity_action()),
            "",
            target,
        );
        item.setTag(isize::from(level));
        menu.addItem(&item);
    }
    menu
}

/// View menu entries: the toggle (Control-Command-P) and the Opacity submenu.
pub(super) fn view_menu_items(
    mtm: MainThreadMarker,
    target: &AnyObject,
) -> [Retained<NSMenuItem>; 2] {
    let toggle = menu_item(mtm, ENTER_TITLE, Some(toggle_action()), "p", target);
    toggle.setKeyEquivalentModifierMask(
        NSEventModifierFlags::Control | NSEventModifierFlags::Command,
    );
    let opacity = menu_item(mtm, "Opacity", None, "", target);
    opacity.setSubmenu(Some(&opacity_menu(mtm, target)));
    [toggle, opacity]
}

/// The window state Picture in Picture replaces and restores on exit.
struct SavedWindow {
    frame: NSRect,
    style: NSWindowStyleMask,
    level: NSWindowLevel,
    behavior: NSWindowCollectionBehavior,
    min_size: NSSize,
    aspect: NSSize,
    background: Retained<NSColor>,
    opaque: bool,
    fullscreen: bool,
}

pub(super) struct PictureInPicture {
    bar: Retained<PipBar>,
    saved: RefCell<Option<SavedWindow>>,
    enter_after_fullscreen: Cell<bool>,
    opacity: Cell<u8>,
}

fn rect(frame: NSRect) -> Rect {
    Rect::new(
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    )
}

fn ns_rect(frame: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(frame.x, frame.y),
        NSSize::new(frame.width, frame.height),
    )
}

impl PictureInPicture {
    pub(super) fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(320.0, pip::BAR_HEIGHT));
        let bar = PipBar::alloc(mtm).set_ivars(PipBarIvars::default());
        let bar: Retained<PipBar> = unsafe { msg_send![super(bar), initWithFrame: frame] };
        // The material has nothing to blur over the Metal layer and draws
        // clear; a box gives the tint. Presses on the box reach the bar.
        bar.setMaterial(NSVisualEffectMaterial::HUDWindow);
        bar.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        bar.setState(NSVisualEffectState::Active);
        let tint = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        tint.setBoxType(NSBoxType::Custom);
        tint.setTitlePosition(NSTitlePosition::NoTitle);
        tint.setBorderWidth(0.0);
        tint.setFillColor(&NSColor::colorWithWhite_alpha(0.0, 0.55));
        tint.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        bar.addSubview(&tint);
        bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        bar.setHidden(true);
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("pip.exit"),
            Some(&NSString::from_str(EXIT_TITLE)),
        ) {
            let button = unsafe {
                NSButton::buttonWithImage_target_action(
                    &image,
                    Some(target),
                    Some(toggle_action()),
                    mtm,
                )
            };
            button.setBordered(false);
            button.setContentTintColor(Some(&NSColor::whiteColor()));
            button.setToolTip(Some(&NSString::from_str(EXIT_TITLE)));
            // Right end, clear of the desktop's menu at the top left.
            button.setFrame(NSRect::new(
                NSPoint::new(frame.size.width - 32.0, 2.0),
                NSSize::new(24.0, pip::BAR_HEIGHT - 4.0),
            ));
            button.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            bar.addSubview(&button);
        }
        let menu = opacity_menu(mtm, target);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&menu_item(
            mtm,
            EXIT_TITLE,
            Some(toggle_action()),
            "",
            target,
        ));
        // SAFETY: the bar retains its menu; items target the app delegate.
        unsafe { bar.setMenu(Some(&menu)) };
        let saved =
            NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(OPACITY_KEY));
        Self {
            bar,
            saved: RefCell::new(None),
            enter_after_fullscreen: Cell::new(false),
            opacity: Cell::new(pip::opacity_level(i64::try_from(saved).unwrap_or(0))),
        }
    }

    pub(super) fn active(&self) -> bool {
        self.saved.borrow().is_some()
    }

    fn saved_frame() -> Option<Rect> {
        NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str(FRAME_KEY))
            .and_then(|text| pip::parse_frame(&text.to_string()))
    }

    fn target_frame(window: &NSWindow, guest: (u32, u32)) -> Option<NSRect> {
        let mtm = window.mtm();
        let screens: Vec<Rect> = NSScreen::screens(mtm)
            .iter()
            .map(|screen| rect(screen.visibleFrame()))
            .collect();
        let fallback = window
            .screen()
            .or_else(|| NSScreen::mainScreen(mtm))
            .map(|screen| rect(screen.visibleFrame()))?;
        Some(ns_rect(pip::restore_frame(
            Self::saved_frame(),
            &screens,
            fallback,
            guest,
        )))
    }

    /// Enter from window mode. From full screen this leaves full screen first
    /// and finishes in `resume_after_fullscreen`.
    pub(super) fn enter(&self, window: &NSWindow, presentation: &HomePresentationHost) {
        if self.active() || !presentation.has_session() {
            return;
        }
        let fullscreen = window.styleMask().contains(NSWindowStyleMask::FullScreen);
        if fullscreen {
            self.enter_after_fullscreen.set(true);
            if let Err(error) = presentation.prepare_for_resize() {
                eprintln!("could not keep Limen visible during resize: {error:#}");
            }
            window.toggleFullScreen(None);
            return;
        }
        let mtm = window.mtm();
        let guest = presentation.guest_size();
        let Some(frame) = Self::target_frame(window, guest) else {
            return;
        };
        let restore_fullscreen = self.enter_after_fullscreen.replace(false);
        *self.saved.borrow_mut() = Some(SavedWindow {
            frame: window.frame(),
            style: window.styleMask(),
            level: window.level(),
            behavior: window.collectionBehavior(),
            min_size: window.contentMinSize(),
            aspect: window.contentAspectRatio(),
            background: window.backgroundColor(),
            opaque: window.isOpaque(),
            fullscreen: restore_fullscreen,
        });
        // Before any resize, so the guest is never asked for the small size.
        presentation.set_picture_in_picture(true);
        window.setToolbar(None);
        window.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::Resizable);
        window.setLevel(NSFloatingWindowLevel);
        // The bar moves the window; AppKit must not take presses for a drag.
        window.setMovable(false);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        window.setOpaque(false);
        // Nearly clear, not clear: the window server sends presses on fully
        // transparent pixels to the window behind, which would leave the
        // rounded corners without their resize zones.
        window.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.01)));
        window.setHasShadow(true);
        if let Some(content) = window.contentView() {
            content.setWantsLayer(true);
            if let Some(layer) = content.layer() {
                layer.setCornerRadius(CORNER_RADIUS);
                layer.setMasksToBounds(true);
                layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.12, 1.0).CGColor()));
            }
        }
        // `constrain_size` keeps the desktop's aspect inside the frame.
        window.setContentResizeIncrements(NSSize::new(1.0, 1.0));
        let min = pip::constrain_size((1.0, 1.0), (0.0, 0.0), guest);
        window.setContentMinSize(NSSize::new(min.0, min.1));
        window.setFrame_display(frame, true);
        window.setAlphaValue(f64::from(self.opacity.get()) / 100.0);
        if let Some(content) = window.contentView() {
            let bounds = content.bounds();
            let desktop = pip::desktop_rect(bounds.size.width, bounds.size.height);
            self.bar.setFrame(NSRect::new(
                NSPoint::new(desktop.x, desktop.y + desktop.height - pip::BAR_HEIGHT),
                NSSize::new(desktop.width, pip::BAR_HEIGHT),
            ));
            self.bar.setHidden(true);
            *self.bar.ivars().desktop.borrow_mut() = Some(presentation.view().retain());
            content.addSubview(&self.bar);
        }
        window.invalidateShadow();
        // Changing the style mask can drop key status; keys must keep going to
        // the desktop, not to the app behind.
        NSApplication::sharedApplication(mtm).activate();
        window.makeKeyAndOrderFront(None);
        let _ = window.makeFirstResponder(Some(presentation.view()));
    }

    /// Finish an enter that had to leave full screen first.
    pub(super) fn resume_after_fullscreen(
        &self,
        window: &NSWindow,
        presentation: &HomePresentationHost,
    ) -> bool {
        if !self.enter_after_fullscreen.get() {
            return false;
        }
        self.enter(window, presentation);
        true
    }

    /// Restore the window frame and mode from before Picture in Picture.
    pub(super) fn exit(
        &self,
        window: &NSWindow,
        toolbar: &NSToolbar,
        presentation: &HomePresentationHost,
        then_fullscreen: bool,
    ) {
        self.enter_after_fullscreen.set(false);
        let Some(saved) = self.saved.borrow_mut().take() else {
            return;
        };
        // SAFETY: an NSString value is a valid property-list object.
        unsafe {
            NSUserDefaults::standardUserDefaults().setObject_forKey(
                Some(&NSString::from_str(&pip::format_frame(rect(
                    window.frame(),
                )))),
                &NSString::from_str(FRAME_KEY),
            );
        }
        self.bar.setHidden(true);
        self.bar.removeFromSuperview();
        self.bar.ivars().desktop.borrow_mut().take();
        if let Some(content) = window.contentView()
            && let Some(layer) = content.layer()
        {
            layer.setCornerRadius(0.0);
            layer.setMasksToBounds(false);
            layer.setBackgroundColor(None);
        }
        window.setAlphaValue(1.0);
        window.setStyleMask(saved.style);
        window.setToolbar(Some(toolbar));
        window.setLevel(saved.level);
        window.setMovable(true);
        window.setCollectionBehavior(saved.behavior);
        window.setOpaque(saved.opaque);
        window.setBackgroundColor(Some(&saved.background));
        window.setContentMinSize(saved.min_size);
        window.setContentAspectRatio(saved.aspect);
        window.setFrame_display(saved.frame, true);
        // After the frame, so the guest never sees the small size.
        presentation.set_picture_in_picture(false);
        // The style change drops key status; Limen stays the app in use.
        NSApplication::sharedApplication(window.mtm()).activate();
        window.makeKeyAndOrderFront(None);
        let _ = window.makeFirstResponder(Some(presentation.view()));
        if saved.fullscreen || then_fullscreen {
            if let Err(error) = presentation.prepare_for_resize() {
                eprintln!("could not keep Limen visible during resize: {error:#}");
            }
            window.toggleFullScreen(None);
        }
    }

    /// Show the move bar while the pointer is over the top strip.
    pub(super) fn poll_hover(&self, window: &NSWindow, presentation: &HomePresentationHost) {
        if !self.active() {
            return;
        }
        let mouse = NSEvent::mouseLocation();
        let frame = window.frame();
        let desktop = pip::desktop_rect(frame.size.width, frame.size.height);
        let show = !presentation.pointer_captured()
            && pip::in_bar(
                mouse.x - frame.origin.x - desktop.x,
                mouse.y - frame.origin.y - desktop.y,
                desktop.width,
                desktop.height,
            );
        if self.bar.isHidden() == show {
            self.bar.setHidden(!show);
        }
    }

    /// Where Home's desktop view goes: inside the frame in Picture in Picture.
    pub(super) fn presentation_frame(&self, bounds: NSRect) -> NSRect {
        if !self.active() {
            return bounds;
        }
        ns_rect(pip::desktop_rect(bounds.size.width, bounds.size.height))
    }

    /// A live-resize size that keeps the desktop's aspect, or `proposed`.
    pub(super) fn constrain(
        &self,
        window: &NSWindow,
        presentation: &HomePresentationHost,
        proposed: NSSize,
    ) -> NSSize {
        if !self.active() {
            return proposed;
        }
        let current = window.frame().size;
        let (width, height) = pip::constrain_size(
            (current.width, current.height),
            (proposed.width, proposed.height),
            presentation.guest_size(),
        );
        NSSize::new(width, height)
    }

    /// The shadow follows the rounded content after a resize.
    pub(super) fn window_resized(&self, window: &NSWindow) {
        if self.active() {
            window.invalidateShadow();
        }
    }

    pub(super) fn set_opacity(&self, window: &NSWindow, tag: isize) {
        let level = pip::opacity_level(i64::try_from(tag).unwrap_or(0));
        self.opacity.set(level);
        NSUserDefaults::standardUserDefaults()
            .setInteger_forKey(isize::from(level), &NSString::from_str(OPACITY_KEY));
        if self.active() {
            window.setAlphaValue(f64::from(level) / 100.0);
        }
    }

    /// Menu state for the toggle and the opacity levels.
    pub(super) fn validate(&self, item: &NSMenuItem, presentation: &HomePresentationHost) -> bool {
        if item.action() == Some(toggle_action()) {
            // Only the View menu entry changes title; the bar's menu says Exit.
            if unsafe { item.menu().is_some_and(|menu| menu.supermenu().is_some()) } {
                item.setTitle(&NSString::from_str(if self.active() {
                    EXIT_TITLE
                } else {
                    ENTER_TITLE
                }));
            }
            return self.active() || presentation.has_session();
        }
        item.setState(isize::from(item.tag() == isize::from(self.opacity.get())));
        self.active()
    }
}
