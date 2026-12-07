//! The Library's cover grid: lays out `library_grid` sections, draws the
//! selection and takes clicks, keys and right-clicks. Decisions stay in
//! `macos_library`.
use super::AppDelegate;
use limen_app::library_art::ArtKind;
use limen_app::library_grid::{LibrarySection, LibraryTile, Tone};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAppearanceCustomization, NSColor, NSCompositingOperation, NSEvent, NSEventModifierFlags,
    NSFont, NSImage, NSImageScaling, NSImageSymbolConfiguration, NSImageView, NSLineBreakMode,
    NSMenu, NSResponder, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions,
    NSView,
};
use objc2_foundation::{NSArray, NSObject, NSPoint, NSRect, NSSize, NSString, NSTimer};
use std::cell::{Cell, RefCell};

const PAD: f64 = 24.0;
const GAP_X: f64 = 20.0;
const GAP_Y: f64 = 22.0;
const MIN_TILE: f64 = 150.0;
const MAX_TILE: f64 = 196.0;
const TEXT_H: f64 = 44.0;
const SECTION_H: f64 = 34.0;
const RADIUS: f64 = 8.0;
const PLAY: f64 = 44.0;

/// A tile's picture, as the owner found it.
pub(super) enum Cover {
    Art(Retained<NSImage>, ArtKind),
    Icon(Option<Retained<NSImage>>),
}

struct Slot {
    id: String,
    cover: NSRect,
    ring: Retained<NSView>,
    play: Retained<NSImageView>,
    glow: Retained<NSView>,
    /// Nothing in the way of starting it (not downloading, running, …).
    ready: bool,
}

#[derive(Default)]
pub(super) struct GridIvars {
    owner: RefCell<Option<Weak<AppDelegate>>>,
    sections: RefCell<Vec<LibrarySection>>,
    slots: RefCell<Vec<Slot>>,
    selected: RefCell<Option<String>>,
    focus: Cell<Option<usize>>,
    playable: Cell<bool>,
    width: Cell<f64>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    hover: Cell<Option<usize>>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    // SAFETY: an NSView subclass that keeps NSView's contracts; it only adds
    // layout, events and three actions.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LimenLibraryGrid"]
    #[ivars = GridIvars]
    pub(super) struct LibraryGrid;

    impl LibraryGrid {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        // Covers, labels and rings are decoration: the grid takes every event.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            // SAFETY: reading the superview has no side effects.
            let superview = unsafe { self.superview() };
            let local = self.convertPoint_fromView(point, superview.as_deref());
            if self.isHidden() || !ns_contains(self.bounds(), local) {
                return std::ptr::null_mut();
            }
            std::ptr::from_ref::<NSView>(self).cast_mut()
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: NSView implements setFrameSize: with an NSSize.
            unsafe {
                let _: () = msg_send![super(self), setFrameSize: size];
            }
            if (size.width - self.ivars().width.get()).abs() > 0.5 {
                self.layout_tiles();
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            if let Some(old) = self.ivars().tracking.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the grid owns the area and removes it before replacing it.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            self.ivars().tracking.replace(Some(area));
            // SAFETY: NSView implements updateTrackingAreas.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.set_hover(self.slot_at(point));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hover(None);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.layout_tiles();
            // The details pane's cover well uses the same fixed shades.
            if let Some(owner) = self.owner() {
                owner.refresh_library_contents();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let Some(index) = self.slot_at(point) else {
                return;
            };
            let (id, on_play) = {
                let slots = self.ivars().slots.borrow();
                let slot = &slots[index];
                (slot.id.clone(), !slot.play.isHidden() && ns_contains(slot.play.frame(), point))
            };
            self.ivars().focus.set(Some(index));
            if let Some(owner) = self.owner() {
                owner.library_select(&id);
                if on_play || event.clickCount() == 2 {
                    owner.library_play();
                }
            }
        }

        #[unsafe(method(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> *mut NSMenu {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let Some(index) = self.slot_at(point) else {
                return std::ptr::null_mut();
            };
            let id = self.ivars().slots.borrow()[index].id.clone();
            self.ivars().focus.set(Some(index));
            let Some(owner) = self.owner() else {
                return std::ptr::null_mut();
            };
            owner.library_select(&id);
            Retained::autorelease_return(owner.library_menu(self))
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let command = event.modifierFlags().contains(NSEventModifierFlags::Command);
            let key = event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let handled = match event.keyCode() {
                123 => self.move_focus(Direction::Left),
                124 => self.move_focus(Direction::Right),
                125 => self.move_focus(Direction::Down),
                126 => self.move_focus(Direction::Up),
                36 | 76 => {
                    if let Some(owner) = self.owner() {
                        owner.library_play();
                    }
                    true
                }
                _ if command && key == "f" => {
                    if let Some(owner) = self.owner() {
                        owner.library_focus_search();
                    }
                    true
                }
                _ => false,
            };
            if !handled {
                // SAFETY: NSResponder implements keyDown: with an NSEvent.
                unsafe {
                    let _: () = msg_send![super(self), keyDown: event];
                }
            }
        }

        #[unsafe(method(toggleLibraryFavorite:))]
        fn toggle_favorite(&self, _sender: Option<&AnyObject>) {
            if let Some(owner) = self.owner() {
                owner.library_toggle_favorite();
            }
        }

        #[unsafe(method(changeLibraryFilter:))]
        fn change_filter(&self, _sender: Option<&AnyObject>) {
            if let Some(owner) = self.owner() {
                owner.refresh_library_contents();
            }
        }

        #[unsafe(method(showAllLibraryApps:))]
        fn show_all(&self, _sender: Option<&AnyObject>) {
            if let Some(owner) = self.owner() {
                owner.library_reset_query();
            }
        }

        #[unsafe(method(libraryArtTick:))]
        fn art_tick(&self, _timer: Option<&AnyObject>) {
            let pending = self.owner().is_some_and(|owner| owner.library_art_tick());
            if !pending && let Some(timer) = self.ivars().timer.borrow_mut().take() {
                timer.invalidate();
            }
        }
    }
);

#[derive(Clone, Copy)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

fn ns_contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.y >= rect.origin.y
        && point.x < rect.origin.x + rect.size.width
        && point.y < rect.origin.y + rect.size.height
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}

pub(super) fn tone_color(tone: Tone) -> Retained<NSColor> {
    match tone {
        Tone::Good => NSColor::systemGreenColor(),
        Tone::Fair => NSColor::systemYellowColor(),
        Tone::Poor => NSColor::systemOrangeColor(),
        Tone::Bad => NSColor::systemRedColor(),
        Tone::Neutral => NSColor::tertiaryLabelColor(),
    }
}

pub(super) fn is_dark(view: &NSView) -> bool {
    let names = NSArray::from_retained_slice(&[
        NSString::from_str("NSAppearanceNameAqua"),
        NSString::from_str("NSAppearanceNameDarkAqua"),
    ]);
    view.effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names)
        .is_some_and(|name| name.to_string() == "NSAppearanceNameDarkAqua")
}

/// A rounded, filled picture well for art or the placeholder.
pub(super) fn cover_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    cover: &Cover,
    name: Option<&str>,
    dark: bool,
) -> Retained<NSView> {
    let well = NSView::initWithFrame(NSView::alloc(mtm), frame);
    well.setWantsLayer(true);
    if let Some(layer) = well.layer() {
        layer.setCornerRadius(RADIUS);
        layer.setMasksToBounds(true);
        let shade = if dark { 0.19 } else { 0.88 };
        layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(shade, 1.0).CGColor()));
    }
    let bounds = NSRect::new(NSPoint::ZERO, frame.size);
    let backdrop = match cover {
        Cover::Art(image, ArtKind::Header) | Cover::Icon(Some(image)) => {
            add_backdrop(mtm, &well, image, dark);
            true
        }
        _ => false,
    };
    match cover {
        Cover::Art(image, kind) => {
            let art = NSImageView::initWithFrame(NSImageView::alloc(mtm), bounds);
            art.setImage(Some(image));
            art.setImageScaling(match kind {
                ArtKind::Cover => NSImageScaling::ScaleAxesIndependently,
                ArtKind::Header => NSImageScaling::ScaleProportionallyUpOrDown,
            });
            well.addSubview(&art);
        }
        Cover::Icon(icon) => {
            let side = (frame.size.width * 0.42).round();
            let icon_view = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(
                        ((frame.size.width - side) / 2.0).round(),
                        if name.is_some() {
                            (frame.size.height * 0.52).round()
                        } else {
                            ((frame.size.height - side) / 2.0).round()
                        },
                    ),
                    NSSize::new(side, side),
                ),
            );
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setImage(icon.as_deref());
            well.addSubview(&icon_view);
            let Some(name) = name else {
                return well;
            };
            let title = NSTextField::wrappingLabelWithString(&NSString::from_str(name), mtm);
            title.setFont(Some(&NSFont::boldSystemFontOfSize(
                (frame.size.width / 11.0).clamp(11.0, 15.0),
            )));
            title.setAlignment(NSTextAlignment::Center);
            title.setMaximumNumberOfLines(3);
            title.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            if let Some(cell) = title.cell() {
                cell.setTruncatesLastVisibleLine(true);
            }
            if backdrop {
                title.setTextColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.92)));
                title.setWantsLayer(true);
                if let Some(layer) = title.layer() {
                    layer.setShadowOpacity(0.6);
                    layer.setShadowRadius(3.0);
                    layer.setShadowOffset(NSSize::new(0.0, -1.0));
                }
            } else {
                title.setTextColor(Some(&NSColor::secondaryLabelColor()));
            }
            title.setFrame(NSRect::new(
                NSPoint::new(12.0, (frame.size.height * 0.16).round()),
                NSSize::new(frame.size.width - 24.0, (frame.size.height * 0.32).round()),
            ));
            well.addSubview(&title);
        }
    }
    well
}

/// Redraw `from` (all of `image` when zero) at `size` with smooth scaling.
fn redraw(image: &NSImage, from: NSRect, size: NSSize) -> Retained<NSImage> {
    let out = NSImage::initWithSize(NSImage::alloc(), size);
    // Resolution doesn't matter for a picture this blurred.
    #[allow(deprecated)]
    out.lockFocus();
    if let Some(context) = objc2_app_kit::NSGraphicsContext::currentContext() {
        context.setImageInterpolation(objc2_app_kit::NSImageInterpolation::High);
    }
    image.drawInRect_fromRect_operation_fraction(
        NSRect::new(NSPoint::ZERO, size),
        from,
        NSCompositingOperation::Copy,
        1.0,
    );
    #[allow(deprecated)]
    out.unlockFocus();
    out
}

/// Box blur: the running average of nine slightly offset, overscanned draws.
fn soften(image: &NSImage) -> Retained<NSImage> {
    let size = image.size();
    let out = NSImage::initWithSize(NSImage::alloc(), size);
    #[allow(deprecated)]
    out.lockFocus();
    let mut count = 0.0;
    for dx in [-1.5, 0.0, 1.5] {
        for dy in [-1.5, 0.0, 1.5] {
            count += 1.0;
            image.drawInRect_fromRect_operation_fraction(
                NSRect::new(
                    NSPoint::new(dx - 2.0, dy - 2.0),
                    NSSize::new(size.width + 4.0, size.height + 4.0),
                ),
                NSRect::ZERO,
                NSCompositingOperation::SourceOver,
                1.0 / count,
            );
        }
    }
    #[allow(deprecated)]
    out.unlockFocus();
    out
}

/// Fill the well with a blurred, darkened copy of `image`, so wide or small
/// art sits on its own colours rather than grey bars: the centre crop at 16
/// points wide, box-blurred twice, then drawn back at full size.
fn add_backdrop(mtm: MainThreadMarker, well: &NSView, image: &NSImage, dark: bool) {
    let size = well.frame().size;
    let source = image.size();
    if size.width < 1.0 || source.width < 1.0 || source.height < 1.0 {
        return;
    }
    let aspect = size.width / size.height;
    let crop = if source.width / source.height > aspect {
        let width = source.height * aspect;
        NSRect::new(
            NSPoint::new((source.width - width) / 2.0, 0.0),
            NSSize::new(width, source.height),
        )
    } else {
        let height = source.width / aspect;
        NSRect::new(
            NSPoint::new(0.0, (source.height - height) / 2.0),
            NSSize::new(source.width, height),
        )
    };
    let small = redraw(image, crop, NSSize::new(16.0, (16.0 / aspect).round()));
    let blurred = redraw(&soften(&soften(&small)), NSRect::ZERO, size);
    let bounds = NSRect::new(NSPoint::ZERO, size);
    let blur = NSImageView::initWithFrame(NSImageView::alloc(mtm), bounds);
    blur.setImageScaling(NSImageScaling::ScaleAxesIndependently);
    blur.setImage(Some(&blurred));
    well.addSubview(&blur);
    let shade = NSView::initWithFrame(NSView::alloc(mtm), bounds);
    shade.setWantsLayer(true);
    if let Some(layer) = shade.layer() {
        let alpha = if dark { 0.4 } else { 0.25 };
        layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, alpha).CGColor()));
    }
    well.addSubview(&shade);
}

fn play_badge(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSImageView> {
    let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    let colors =
        NSArray::from_retained_slice(&[NSColor::whiteColor(), NSColor::controlAccentColor()]);
    let palette = NSImageSymbolConfiguration::configurationWithPaletteColors(&colors);
    let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(PLAY, 0.0);
    let image = symbol("play.circle.fill").and_then(|image| {
        image.imageWithSymbolConfiguration(&size.configurationByApplyingConfiguration(&palette))
    });
    view.setImage(image.as_deref());
    view.setToolTip(Some(&NSString::from_str("Play")));
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setShadowOpacity(0.35);
        layer.setShadowRadius(4.0);
        layer.setShadowOffset(NSSize::new(0.0, -1.0));
    }
    view.setHidden(true);
    view
}

fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, frame: NSRect) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFont(Some(font));
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    field.setFrame(frame);
    field
}

impl LibraryGrid {
    pub(super) fn new(mtm: MainThreadMarker, owner: &AppDelegate, frame: NSRect) -> Retained<Self> {
        let ivars = GridIvars::default();
        ivars.owner.replace(Some(Weak::from(owner)));
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn owner(&self) -> Option<Retained<AppDelegate>> {
        self.ivars().owner.borrow().as_ref()?.load()
    }

    /// Replace the tiles; keeps the selection by id.
    pub(super) fn set_sections(&self, sections: Vec<LibrarySection>) {
        if *self.ivars().sections.borrow() == sections {
            return;
        }
        self.ivars().sections.replace(sections);
        self.layout_tiles();
    }

    /// Rebuild every tile, e.g. after new art arrives.
    pub(super) fn reload(&self) {
        self.layout_tiles();
    }

    /// Mark the selected app; `playable` shows the cover's Play button.
    pub(super) fn select(&self, id: Option<&str>, playable: bool) {
        let changed = self.ivars().selected.borrow().as_deref() != id;
        self.ivars().selected.replace(id.map(str::to_owned));
        self.ivars().playable.set(playable);
        let focus = self.ivars().focus.get().filter(|&index| {
            self.ivars()
                .slots
                .borrow()
                .get(index)
                .is_some_and(|slot| Some(slot.id.as_str()) == id)
        });
        let focus = focus.or_else(|| {
            self.ivars()
                .slots
                .borrow()
                .iter()
                .position(|slot| Some(slot.id.as_str()) == id)
        });
        self.ivars().focus.set(focus);
        self.paint_selection();
        if changed && let Some(index) = focus {
            let rect = self.ivars().slots.borrow()[index].cover;
            self.scrollRectToVisible(NSRect::new(
                NSPoint::new(rect.origin.x, rect.origin.y - 12.0),
                NSSize::new(rect.size.width, rect.size.height + TEXT_H + 24.0),
            ));
        }
    }

    /// Poll for finished art until the owner says nothing is pending.
    pub(super) fn ensure_art_timer(&self) {
        if self.ivars().timer.borrow().is_some() {
            return;
        }
        // SAFETY: this view implements libraryArtTick: and outlives the
        // timer, which it invalidates when no art is pending.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.5,
                self,
                sel!(libraryArtTick:),
                None,
                true,
            )
        };
        self.ivars().timer.replace(Some(timer));
    }

    fn paint_selection(&self) {
        let selected = self.ivars().selected.borrow().clone();
        let focus = self.ivars().focus.get();
        let playable = self.ivars().playable.get();
        let hover = self.ivars().hover.get();
        for (index, slot) in self.ivars().slots.borrow().iter().enumerate() {
            let hovered = hover == Some(index);
            slot.glow.setHidden(!hovered);
            let on = Some(&slot.id) == selected.as_ref();
            slot.ring.setHidden(!on);
            if let Some(layer) = slot.ring.layer() {
                let color = if focus == Some(index) {
                    NSColor::controlAccentColor()
                } else {
                    NSColor::controlAccentColor().colorWithAlphaComponent(0.45)
                };
                layer.setBorderColor(Some(&color.CGColor()));
            }
            slot.play
                .setHidden(!((on && playable && focus == Some(index)) || (hovered && slot.ready)));
        }
    }

    pub(super) fn set_hover(&self, index: Option<usize>) {
        if self.ivars().hover.get() != index {
            self.ivars().hover.set(index);
            self.paint_selection();
        }
    }

    fn slot_at(&self, point: NSPoint) -> Option<usize> {
        self.ivars().slots.borrow().iter().position(|slot| {
            let tile = NSRect::new(
                slot.cover.origin,
                NSSize::new(slot.cover.size.width, slot.cover.size.height + TEXT_H),
            );
            ns_contains(tile, point)
        })
    }

    fn move_focus(&self, direction: Direction) -> bool {
        let next = {
            let slots = self.ivars().slots.borrow();
            if slots.is_empty() {
                return true;
            }
            let Some(current) = self.ivars().focus.get().filter(|&i| i < slots.len()) else {
                drop(slots);
                return self.focus_index(0);
            };
            let here = slots[current].cover;
            match direction {
                Direction::Left => current.checked_sub(1),
                Direction::Right => (current + 1 < slots.len()).then_some(current + 1),
                Direction::Up | Direction::Down => {
                    let down = matches!(direction, Direction::Down);
                    let row = slots
                        .iter()
                        .map(|slot| slot.cover.origin.y)
                        .filter(|&y| {
                            if down {
                                y > here.origin.y + 1.0
                            } else {
                                y < here.origin.y - 1.0
                            }
                        })
                        .fold(None, |best: Option<f64>, y| {
                            Some(best.map_or(y, |b| if down { b.min(y) } else { b.max(y) }))
                        });
                    row.and_then(|y| {
                        slots
                            .iter()
                            .enumerate()
                            .filter(|(_, slot)| (slot.cover.origin.y - y).abs() < 1.0)
                            .min_by(|a, b| {
                                let da = (a.1.cover.origin.x - here.origin.x).abs();
                                let db = (b.1.cover.origin.x - here.origin.x).abs();
                                da.total_cmp(&db)
                            })
                            .map(|(index, _)| index)
                    })
                }
            }
        };
        next.is_none_or(|index| self.focus_index(index))
    }

    fn focus_index(&self, index: usize) -> bool {
        let Some(id) = self
            .ivars()
            .slots
            .borrow()
            .get(index)
            .map(|slot| slot.id.clone())
        else {
            return true;
        };
        self.ivars().focus.set(Some(index));
        if let Some(owner) = self.owner() {
            owner.library_select(&id);
        }
        true
    }

    #[allow(clippy::too_many_lines)] // One pass places every tile.
    fn layout_tiles(&self) {
        let mtm = self.mtm();
        let width = self
            .enclosingScrollView()
            .map_or(self.frame().size.width, |scroll| scroll.contentSize().width);
        self.ivars().width.set(width);
        for view in &self.subviews() {
            view.removeFromSuperview();
        }
        let Some(owner) = self.owner() else {
            return;
        };
        let dark = is_dark(self);
        let available = (width - 2.0 * PAD).max(MIN_TILE);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let columns = (((available + GAP_X) / (MIN_TILE + GAP_X)).floor() as usize).max(1);
        #[allow(clippy::cast_precision_loss)]
        let tile = ((available - (columns - 1) as f64 * GAP_X) / columns as f64)
            .min(MAX_TILE)
            .floor();
        let cover_h = (tile * 1.5).round();
        let name_font =
            NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightMedium });
        let small_font = NSFont::systemFontOfSize(11.0);
        let section_font = NSFont::boldSystemFontOfSize(17.0);
        let mut slots = Vec::new();
        let mut y = PAD - 6.0;
        let sections = self.ivars().sections.borrow().clone();
        for section in &sections {
            if let Some(title) = section.title {
                let heading = label(
                    mtm,
                    title,
                    &section_font,
                    NSRect::new(NSPoint::new(PAD, y), NSSize::new(available, 22.0)),
                );
                self.addSubview(&heading);
                y += SECTION_H;
            }
            let tiles: &[LibraryTile] = if section.single_row {
                &section.tiles[..section.tiles.len().min(columns)]
            } else {
                &section.tiles
            };
            for (index, entry) in tiles.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let (column, row) = ((index % columns) as f64, (index / columns) as f64);
                let origin = NSPoint::new(
                    PAD + column * (tile + GAP_X),
                    y + row * (cover_h + TEXT_H + GAP_Y),
                );
                let cover_rect = NSRect::new(origin, NSSize::new(tile, cover_h));
                let ring = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(
                        NSPoint::new(origin.x - 4.0, origin.y - 4.0),
                        NSSize::new(tile + 8.0, cover_h + 8.0),
                    ),
                );
                ring.setWantsLayer(true);
                if let Some(layer) = ring.layer() {
                    layer.setCornerRadius(RADIUS + 3.0);
                    layer.setBorderWidth(3.0);
                }
                ring.setHidden(true);
                self.addSubview(&ring);
                let cover = owner.library_cover(entry);
                let well = cover_view(mtm, cover_rect, &cover, Some(&entry.name), dark);
                well.setToolTip(Some(&NSString::from_str(&entry.name)));
                self.addSubview(&well);
                let glow = NSView::initWithFrame(NSView::alloc(mtm), cover_rect);
                glow.setWantsLayer(true);
                if let Some(layer) = glow.layer() {
                    layer.setCornerRadius(RADIUS);
                    layer.setBackgroundColor(Some(
                        &NSColor::colorWithWhite_alpha(1.0, 0.12).CGColor(),
                    ));
                    layer.setBorderWidth(1.0);
                    layer.setBorderColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.35).CGColor()));
                }
                glow.setHidden(true);
                self.addSubview(&glow);
                if entry.favorite {
                    let star = NSImageView::initWithFrame(
                        NSImageView::alloc(mtm),
                        NSRect::new(
                            NSPoint::new(origin.x + tile - 26.0, origin.y + 8.0),
                            NSSize::new(18.0, 18.0),
                        ),
                    );
                    star.setImage(symbol("star.fill").as_deref());
                    star.setContentTintColor(Some(&NSColor::systemYellowColor()));
                    star.setWantsLayer(true);
                    if let Some(layer) = star.layer() {
                        layer.setShadowOpacity(0.5);
                        layer.setShadowRadius(2.0);
                    }
                    self.addSubview(&star);
                }
                let play = play_badge(
                    mtm,
                    NSRect::new(
                        NSPoint::new(
                            origin.x + tile - PLAY - 10.0,
                            origin.y + cover_h - PLAY - 10.0,
                        ),
                        NSSize::new(PLAY, PLAY),
                    ),
                );
                self.addSubview(&play);
                let name = label(
                    mtm,
                    &entry.name,
                    &name_font,
                    NSRect::new(
                        NSPoint::new(origin.x - 2.0, origin.y + cover_h + 7.0),
                        NSSize::new(tile + 4.0, 18.0),
                    ),
                );
                self.addSubview(&name);
                let (text, tone) = entry.state.map_or_else(
                    || (entry.compatibility.label(), entry.compatibility.tone()),
                    |state| (state.label(), state.tone()),
                );
                let dot = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    NSRect::new(
                        NSPoint::new(origin.x, origin.y + cover_h + 29.0),
                        NSSize::new(8.0, 8.0),
                    ),
                );
                dot.setImage(symbol("circle.fill").as_deref());
                dot.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                dot.setContentTintColor(Some(&tone_color(tone)));
                self.addSubview(&dot);
                let status = label(
                    mtm,
                    text,
                    &small_font,
                    NSRect::new(
                        NSPoint::new(origin.x + 12.0, origin.y + cover_h + 25.0),
                        NSSize::new(tile - 12.0, 15.0),
                    ),
                );
                status.setTextColor(Some(&NSColor::secondaryLabelColor()));
                self.addSubview(&status);
                slots.push(Slot {
                    id: entry.id.clone(),
                    cover: cover_rect,
                    ring,
                    play,
                    glow,
                    ready: entry.state.is_none(),
                });
            }
            #[allow(clippy::cast_precision_loss)]
            let rows = tiles.len().div_ceil(columns) as f64;
            y += rows * (cover_h + TEXT_H + GAP_Y) + 4.0;
        }
        self.ivars().slots.replace(slots);
        self.ivars().hover.set(None);
        let visible = self
            .enclosingScrollView()
            .map_or(0.0, |scroll| scroll.contentSize().height);
        let height = (y + PAD - GAP_Y).max(visible);
        if (self.frame().size.height - height).abs() > 0.5 {
            // SAFETY: NSView implements setFrameSize: with an NSSize.
            unsafe {
                let _: () = msg_send![super(self), setFrameSize: NSSize::new(width, height)];
            }
        }
        self.paint_selection();
    }
}
