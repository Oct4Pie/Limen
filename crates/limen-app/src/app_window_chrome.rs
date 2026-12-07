//! Window chrome for guest app windows: a title strip with the standard
//! buttons and rounded top corners over a square-cornered guest area, so
//! the window shape never hides guest pixels.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSColor, NSEvent,
    NSEventModifierFlags, NSFont, NSImage, NSResponder, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowButton, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use objc2_quartz_core::CACornerMask;

/// Height of the title strip above the guest area, in points.
pub(super) const TITLE_HEIGHT: f64 = 28.0;
pub(super) const POP_BACK_TITLE: &str = "Pop Back into Limen";
const CORNER_RADIUS: f64 = 10.0;

define_class!(
    // SAFETY: NSWindow may be subclassed; the overrides keep its contracts.
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct ChromeWindow;

    impl ChromeWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }

        // The close button asks the delegate: the guest app decides.
        #[unsafe(method(performClose:))]
        fn perform_close(&self, _sender: Option<&AnyObject>) {
            if let Some(delegate) = self.delegate() {
                let _: bool = unsafe { msg_send![&*delegate, windowShouldClose: self] };
            }
        }

        #[unsafe(method(performMiniaturize:))]
        fn perform_miniaturize(&self, _sender: Option<&AnyObject>) {
            self.miniaturize(None);
        }

        /// The title strip's Pop Back button; the delegate sends the window
        /// back to the Limen desktop.
        #[unsafe(method(popBackIntoLimen:))]
        fn pop_back_into_limen(&self, _sender: Option<&AnyObject>) {
            if let Some(delegate) = self.delegate() {
                let _: () = unsafe { msg_send![&*delegate, moveToLimenWindow: self] };
            }
        }

        /// The green button: full screen, as for Mac apps; Option zooms.
        #[unsafe(method(performZoom:))]
        fn perform_zoom(&self, _sender: Option<&AnyObject>) {
            let full_screen = self
                .collectionBehavior()
                .contains(NSWindowCollectionBehavior::FullScreenPrimary);
            if full_screen && !NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option)
            {
                self.toggleFullScreen(None);
            } else {
                self.zoom(None);
            }
        }
    }
);

define_class!(
    // SAFETY: a plain NSVisualEffectView subclass that only adds dragging.
    #[unsafe(super(NSVisualEffectView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct TitleStrip;

    impl TitleStrip {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let Some(window) = self.window() else {
                return;
            };
            if event.clickCount() != 2 {
                window.performWindowDragWithEvent(event);
                return;
            }
            // Same as a double-click on any Mac title bar.
            let action = NSUserDefaults::standardUserDefaults()
                .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
                .map(|action| action.to_string());
            match action.as_deref() {
                Some("Minimize") => window.performMiniaturize(None),
                Some("None") => {}
                _ => window.zoom(None),
            }
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

/// A window with chrome, its content view (add the guest view to it) and
/// the title label.
pub(super) struct Chrome {
    pub(super) window: Retained<NSWindow>,
    pub(super) content: Retained<NSView>,
    pub(super) title: Retained<NSTextField>,
}

/// `dialog` windows only close; the others also minimize and zoom.
pub(super) fn chrome_window(
    mtm: MainThreadMarker,
    guest: NSSize,
    title: &str,
    dialog: bool,
    resizable: bool,
) -> Chrome {
    let mut style = NSWindowStyleMask::Closable;
    if !dialog {
        style |= NSWindowStyleMask::Miniaturizable;
    }
    if resizable && !dialog {
        style |= NSWindowStyleMask::Resizable;
    }
    let size = NSSize::new(guest.width, guest.height + TITLE_HEIGHT);
    let frame = NSRect::new(NSPoint::ZERO, size);
    let window: Retained<ChromeWindow> = unsafe {
        msg_send![
            ChromeWindow::alloc(mtm),
            initWithContentRect: frame,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: true,
        ]
    };
    let window = window.into_super();
    if resizable && !dialog {
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
    }
    window.setOpaque(false);
    // Nearly clear, not clear: the window server sends presses on fully
    // transparent pixels to the window behind, so the rounded corners
    // would lose their resize zones.
    window.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.01)));
    window.setHasShadow(true);

    let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(CORNER_RADIUS);
        // Layer y grows upward: max-Y corners are the top ones.
        layer.setMaskedCorners(
            CACornerMask::LayerMinXMaxYCorner | CACornerMask::LayerMaxXMaxYCorner,
        );
        layer.setMasksToBounds(true);
    }
    window.setContentView(Some(&content));

    let strip_frame = NSRect::new(
        NSPoint::new(0.0, guest.height),
        NSSize::new(size.width, TITLE_HEIGHT),
    );
    let strip: Retained<TitleStrip> =
        unsafe { msg_send![TitleStrip::alloc(mtm), initWithFrame: strip_frame] };
    strip.setMaterial(NSVisualEffectMaterial::Titlebar);
    strip.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    strip.setState(NSVisualEffectState::FollowsWindowActiveState);
    strip.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
    );

    let button_style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let mut buttons_width = 0.0;
    for (index, kind) in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .into_iter()
    .enumerate()
    {
        let Some(button) = NSWindow::standardWindowButton_forStyleMask(kind, button_style, mtm)
        else {
            continue;
        };
        let button_size = button.frame().size;
        #[allow(clippy::cast_precision_loss)]
        let x = 9.0 + 20.0 * index as f64;
        button.setFrameOrigin(NSPoint::new(
            x,
            ((TITLE_HEIGHT - button_size.height) / 2.0).round(),
        ));
        button.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        let enabled = kind == NSWindowButton::CloseButton
            || (!dialog && (kind == NSWindowButton::MiniaturizeButton || resizable));
        button.setEnabled(enabled);
        if kind == NSWindowButton::ZoomButton {
            // SAFETY: the window outlives its own title strip's buttons.
            unsafe {
                button.setTarget(Some(&window));
                button.setAction(Some(objc2::sel!(performZoom:)));
            }
        }
        strip.addSubview(&button);
        buttons_width = x + button_size.width;
    }

    let label = title_label(mtm, title, size.width, buttons_width + 8.0);
    strip.addSubview(&label);
    if !dialog && let Some(button) = pop_back_button(mtm, &window, size.width) {
        strip.addSubview(&button);
    }
    content.addSubview(&strip);
    Chrome {
        window,
        content,
        title: label,
    }
}

/// Pop Back into Limen, at the title strip's right end.
fn pop_back_button(
    mtm: MainThreadMarker,
    window: &NSWindow,
    width: f64,
) -> Option<Retained<NSButton>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("pip.enter"),
        Some(&NSString::from_str(POP_BACK_TITLE)),
    )?;
    // SAFETY: the window outlives its own title strip's button.
    let button = unsafe {
        NSButton::buttonWithImage_target_action(
            &image,
            Some(window),
            Some(objc2::sel!(popBackIntoLimen:)),
            mtm,
        )
    };
    button.setBordered(false);
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.setToolTip(Some(&NSString::from_str(POP_BACK_TITLE)));
    button.setFrame(NSRect::new(
        NSPoint::new(width - 30.0, 3.0),
        NSSize::new(22.0, TITLE_HEIGHT - 6.0),
    ));
    button.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    Some(button)
}

/// The window title, clear of the buttons that end at `inset`.
fn title_label(
    mtm: MainThreadMarker,
    title: &str,
    width: f64,
    inset: f64,
) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
    label.setFont(Some(&NSFont::titleBarFontOfSize(0.0)));
    label.setAlignment(NSTextAlignment::Center);
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let label_height = label.fittingSize().height;
    // Centred on the window; small dialogs use the space right of the
    // buttons instead.
    let right = if width - 2.0 * inset >= 80.0 {
        inset
    } else {
        8.0
    };
    label.setFrame(NSRect::new(
        NSPoint::new(inset, ((TITLE_HEIGHT - label_height) / 2.0).round()),
        NSSize::new((width - inset - right).max(0.0), label_height),
    ));
    label.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    if let Some(cell) = label.cell() {
        cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    }
    label
}

/// In full screen the guest fills the screen: the title strip hides and
/// the corners go square.
pub(super) fn set_full_screen(window: &NSWindow, on: bool) {
    let Some(content) = window.contentView() else {
        return;
    };
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(if on { 0.0 } else { CORNER_RADIUS });
    }
    let bounds = content.bounds();
    for view in content.subviews() {
        if objc2_foundation::NSObjectProtocol::isKindOfClass(&*view, TitleStrip::class()) {
            view.setHidden(on);
        } else {
            let height = if on {
                bounds.size.height
            } else {
                (bounds.size.height - TITLE_HEIGHT).max(0.0)
            };
            view.setFrame(NSRect::new(
                NSPoint::ZERO,
                NSSize::new(bounds.size.width, height),
            ));
        }
    }
}

/// The guest area of a chrome window, in screen coordinates.
pub(super) fn guest_rect(window: &NSWindow) -> NSRect {
    let frame = window.frame();
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return frame;
    }
    NSRect::new(
        frame.origin,
        NSSize::new(
            frame.size.width,
            (frame.size.height - TITLE_HEIGHT).max(0.0),
        ),
    )
}

/// The window frame whose guest area is `guest`.
pub(super) fn frame_for_guest(guest: NSRect) -> NSRect {
    NSRect::new(
        guest.origin,
        NSSize::new(guest.size.width, guest.size.height + TITLE_HEIGHT),
    )
}
