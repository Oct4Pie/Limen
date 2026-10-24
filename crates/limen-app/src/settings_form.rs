//! Native Settings form layout. This module owns presentation only; values,
//! eligibility and persistence remain in `SettingsModel`.

use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSBorderType, NSBox, NSBoxType, NSButton, NSColor,
    NSFont, NSPopUpButton, NSScrollView, NSTextField, NSTitlePosition, NSView,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
use std::cell::Cell;

const WIDTH: f64 = 640.0;
const MARGIN: f64 = 24.0;
const ROW_HEIGHT: f64 = 88.0;

pub(super) struct ChoiceRow {
    pub picker: Retained<NSPopUpButton>,
    pub detail: Retained<NSTextField>,
}

/// A vertically scrollable native pane; no controls can overflow the window
/// when the shared catalogue grows or a smaller display is used.
pub(super) struct SettingsForm {
    pub view: Retained<NSScrollView>,
    document: Retained<NSView>,
    top: Cell<f64>,
    mtm: MainThreadMarker,
}

impl SettingsForm {
    pub fn section(&self, title: &str) {
        let label = self.note(title, 22.0);
        label.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
        label.setTextColor(Some(&NSColor::labelColor()));
    }

    /// Remove unused space below the last row, keeping the first row at the top.
    pub fn finish(&self) {
        let spare = (self.top.get() - MARGIN).max(0.0);
        let height = self.document.frame().size.height;
        let shrink = spare.min((height - self.view.frame().size.height).max(0.0));
        self.document
            .setFrameSize(NSSize::new(WIDTH, height - shrink));
        for view in &self.document.subviews() {
            let mut origin = view.frame().origin;
            origin.y -= shrink;
            view.setFrameOrigin(origin);
        }
    }
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        height: f64,
        title: &str,
        subtitle: &str,
    ) -> Self {
        let height = height.max(frame.size.height);
        let document = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, height)),
        );
        let view = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        view.setBorderType(NSBorderType::NoBorder);
        view.setDrawsBackground(false);
        view.setHasVerticalScroller(true);
        view.setAutohidesScrollers(true);
        view.setDocumentView(Some(&document));
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let form = Self {
            view,
            document,
            top: Cell::new(height - 82.0),
            mtm,
        };
        form.text(
            &form.document,
            title,
            NSRect::new(
                NSPoint::new(MARGIN, height - 39.0),
                NSSize::new(WIDTH - 2.0 * MARGIN, 24.0),
            ),
            17.0,
            false,
        );
        form.text(
            &form.document,
            subtitle,
            NSRect::new(
                NSPoint::new(MARGIN, height - 65.0),
                NSSize::new(WIDTH - 2.0 * MARGIN, 20.0),
            ),
            11.0,
            true,
        );
        form
    }

    pub fn group(&self, rows: u32) -> Retained<NSView> {
        let height = f64::from(rows) * ROW_HEIGHT;
        let bottom = self.reserve(height);
        let card = NSBox::initWithFrame(
            NSBox::alloc(self.mtm),
            NSRect::new(
                NSPoint::new(MARGIN, bottom),
                NSSize::new(WIDTH - 2.0 * MARGIN, height),
            ),
        );
        card.setBoxType(NSBoxType::Custom);
        card.setTitlePosition(NSTitlePosition::NoTitle);
        card.setBorderWidth(0.5);
        card.setBorderColor(&NSColor::separatorColor());
        card.setFillColor(&NSColor::controlBackgroundColor());
        card.setCornerRadius(10.0);
        card.setContentViewMargins(NSSize::ZERO);
        self.document.addSubview(&card);
        self.top.set(bottom - 16.0);
        card.contentView()
            .expect("a settings group has a content view")
    }

    pub fn choice(
        &self,
        group: &NSView,
        index: u32,
        label: &str,
        detail: &str,
        values: &[impl AsRef<str>],
    ) -> ChoiceRow {
        let (top, detail) = self.row(group, index, label, detail);
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(self.mtm),
            NSRect::new(NSPoint::new(216.0, top - 45.0), NSSize::new(360.0, 28.0)),
            false,
        );
        picker.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        picker.setToolTip(Some(&objc2_foundation::NSString::from_str(&format!(
            "{label}. {}",
            detail.stringValue()
        ))));
        for value in values {
            picker.addItemWithTitle(&objc2_foundation::NSString::from_str(value.as_ref()));
        }
        group.addSubview(&picker);
        ChoiceRow { picker, detail }
    }

    /// A row of push buttons in the control column, left to right. The
    /// caller sets each button's target and action.
    pub fn buttons(
        &self,
        group: &NSView,
        index: u32,
        label: &str,
        detail: &str,
        titles: &[&str],
    ) -> Vec<Retained<NSButton>> {
        let (top, _) = self.row(group, index, label, detail);
        let mut x = 216.0;
        titles
            .iter()
            .map(|title| {
                let button = NSButton::initWithFrame(
                    NSButton::alloc(self.mtm),
                    NSRect::new(NSPoint::new(x, top - 46.0), NSSize::new(130.0, 30.0)),
                );
                button.setTitle(&objc2_foundation::NSString::from_str(title));
                button.setBezelStyle(NSBezelStyle::Push);
                button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
                group.addSubview(&button);
                x += 138.0;
                button
            })
            .collect()
    }

    /// Draw a row's label, detail and separator; return its top edge.
    fn row(
        &self,
        group: &NSView,
        index: u32,
        label: &str,
        detail: &str,
    ) -> (f64, Retained<NSTextField>) {
        let top = group.bounds().size.height - f64::from(index) * ROW_HEIGHT;
        self.text(
            group,
            label,
            NSRect::new(NSPoint::new(16.0, top - 36.0), NSSize::new(190.0, 30.0)),
            12.5,
            false,
        );
        let detail = self.text(
            group,
            detail,
            NSRect::new(NSPoint::new(16.0, top - 81.0), NSSize::new(190.0, 44.0)),
            10.5,
            true,
        );
        if index > 0 {
            let line = NSBox::initWithFrame(
                NSBox::alloc(self.mtm),
                NSRect::new(NSPoint::new(16.0, top), NSSize::new(560.0, 1.0)),
            );
            line.setBoxType(NSBoxType::Separator);
            group.addSubview(&line);
        }
        (top, detail)
    }

    pub fn note(&self, text: &str, height: f64) -> Retained<NSTextField> {
        // Static notes use their wrapped text height. Empty, live notes keep
        // the caller's space until their first value is supplied.
        let measure = NSTextField::wrappingLabelWithString(
            &objc2_foundation::NSString::from_str(text),
            self.mtm,
        );
        measure.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        let height = if text.is_empty() {
            height
        } else {
            measure.cell().map_or(height, |cell| {
                cell.cellSizeForBounds(NSRect::new(
                    NSPoint::ZERO,
                    NSSize::new(WIDTH - 2.0 * MARGIN, f64::MAX),
                ))
                .height
                .ceil()
            })
        };
        let bottom = self.reserve(height);
        let label = self.text(
            &self.document,
            text,
            NSRect::new(
                NSPoint::new(MARGIN, bottom),
                NSSize::new(WIDTH - 2.0 * MARGIN, height),
            ),
            12.0,
            true,
        );
        self.top.set(bottom - 16.0);
        label
    }

    /// Return the bottom edge for `height` more content, growing the
    /// document first so a pane's initial height is only a minimum.
    fn reserve(&self, height: f64) -> f64 {
        let shortfall = MARGIN - (self.top.get() - height);
        if shortfall > 0.0 {
            let mut size = self.document.frame().size;
            size.height += shortfall;
            self.document.setFrameSize(size);
            for view in &self.document.subviews() {
                let mut origin = view.frame().origin;
                origin.y += shortfall;
                view.setFrameOrigin(origin);
            }
            self.top.set(self.top.get() + shortfall);
        }
        self.top.get() - height
    }

    fn text(
        &self,
        parent: &NSView,
        text: &str,
        frame: NSRect,
        size: f64,
        secondary: bool,
    ) -> Retained<NSTextField> {
        let label = NSTextField::wrappingLabelWithString(
            &objc2_foundation::NSString::from_str(text),
            self.mtm,
        );
        label.setFrame(frame);
        let font = if size >= 16.0 {
            NSFont::boldSystemFontOfSize(size)
        } else {
            NSFont::systemFontOfSize(size)
        };
        let color = if secondary {
            NSColor::secondaryLabelColor()
        } else {
            NSColor::labelColor()
        };
        label.setFont(Some(&font));
        label.setTextColor(Some(&color));
        label.setMaximumNumberOfLines(0);
        label.setToolTip(Some(&objc2_foundation::NSString::from_str(text)));
        parent.addSubview(&label);
        label
    }
}
