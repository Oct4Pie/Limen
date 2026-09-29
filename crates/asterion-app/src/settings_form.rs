//! Native Settings form layout. This module owns presentation only; values,
//! eligibility and persistence remain in `SettingsModel`.

use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBorderType, NSBox, NSBoxType, NSColor, NSFont, NSPopUpButton,
    NSScrollView, NSTextField, NSTitlePosition, NSView,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
use std::cell::Cell;

const WIDTH: f64 = 760.0;
const MARGIN: f64 = 28.0;
const ROW_HEIGHT: f64 = 82.0;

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
            top: Cell::new(height - 118.0),
            mtm,
        };
        form.text(
            &form.document,
            title,
            NSRect::new(
                NSPoint::new(MARGIN, height - 53.0),
                NSSize::new(704.0, 32.0),
            ),
            25.0,
            false,
        );
        form.text(
            &form.document,
            subtitle,
            NSRect::new(
                NSPoint::new(MARGIN, height - 92.0),
                NSSize::new(704.0, 34.0),
            ),
            12.0,
            true,
        );
        // NSView is not flipped: make the first visible region the top of the
        // document, including on a pane that has more rows than fit at once.
        let clip = form.view.contentView();
        clip.scrollToPoint(NSPoint::new(0.0, (height - frame.size.height).max(0.0)));
        form.view.reflectScrolledClipView(&clip);
        form
    }

    pub fn group(&self, rows: u32) -> Retained<NSView> {
        let height = f64::from(rows) * ROW_HEIGHT;
        let bottom = self.top.get() - height;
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
        self.top.set(bottom - 20.0);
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
        let top = group.bounds().size.height - f64::from(index) * ROW_HEIGHT;
        self.text(
            group,
            label,
            NSRect::new(NSPoint::new(18.0, top - 31.0), NSSize::new(360.0, 20.0)),
            13.0,
            false,
        );
        let detail = self.text(
            group,
            detail,
            NSRect::new(NSPoint::new(18.0, top - 70.0), NSSize::new(356.0, 34.0)),
            11.5,
            true,
        );
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(self.mtm),
            NSRect::new(NSPoint::new(394.0, top - 52.0), NSSize::new(292.0, 28.0)),
            false,
        );
        picker.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        picker.setToolTip(Some(&objc2_foundation::NSString::from_str(label)));
        for value in values {
            picker.addItemWithTitle(&objc2_foundation::NSString::from_str(value.as_ref()));
        }
        group.addSubview(&picker);
        if index > 0 {
            let line = NSBox::initWithFrame(
                NSBox::alloc(self.mtm),
                NSRect::new(NSPoint::new(18.0, top), NSSize::new(668.0, 1.0)),
            );
            line.setBoxType(NSBoxType::Separator);
            group.addSubview(&line);
        }
        ChoiceRow { picker, detail }
    }

    pub fn note(&self, text: &str, height: f64) -> Retained<NSTextField> {
        let bottom = self.top.get() - height;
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
        let font = if size >= 20.0 {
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
        parent.addSubview(&label);
        label
    }
}
