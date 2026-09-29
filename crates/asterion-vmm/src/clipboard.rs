//! Small `AppKit` adapter for the general plain-text pasteboard.
//!
//! Clipboard contents never enter diagnostic logs. A changed pasteboard with
//! no string type is ignored rather than converted from an image or file URL.

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

pub(crate) struct HostClipboard {
    pasteboard: Retained<NSPasteboard>,
    seen_change: isize,
}

pub(crate) enum PasteboardChange {
    Unchanged,
    NonText,
    Text(String),
}

impl HostClipboard {
    pub(crate) fn new() -> Self {
        let pasteboard = NSPasteboard::generalPasteboard();
        let seen_change = pasteboard.changeCount();
        Self {
            pasteboard,
            seen_change,
        }
    }

    pub(crate) fn changed_text(&mut self) -> PasteboardChange {
        let change = self.pasteboard.changeCount();
        if change == self.seen_change {
            return PasteboardChange::Unchanged;
        }
        self.seen_change = change;
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        self.pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map_or(PasteboardChange::NonText, |value| {
                PasteboardChange::Text(value.to_string())
            })
    }

    pub(crate) fn set_text(&mut self, text: &str) -> bool {
        self.pasteboard.clearContents();
        let ok = self
            .pasteboard
            // SAFETY: AppKit exports this immutable pasteboard type constant.
            .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
        self.seen_change = self.pasteboard.changeCount();
        ok
    }

    #[cfg(test)]
    pub(crate) fn private_for_test() -> Self {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        Self {
            seen_change: pasteboard.changeCount(),
            pasteboard,
        }
    }

    #[cfg(test)]
    pub(crate) fn text_for_test(&self) -> Option<String> {
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        self.pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|value| value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_pasteboard_reports_text_changes_and_ignores_nontext() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let mut clipboard = HostClipboard {
            seen_change: pasteboard.changeCount(),
            pasteboard: pasteboard.clone(),
        };
        assert!(matches!(
            clipboard.changed_text(),
            PasteboardChange::Unchanged
        ));
        pasteboard.clearContents();
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        assert!(
            pasteboard.setString_forType(&NSString::from_str("Limen λ"), unsafe {
                NSPasteboardTypeString
            })
        );
        assert!(
            matches!(clipboard.changed_text(), PasteboardChange::Text(text) if text == "Limen λ")
        );
        assert!(matches!(
            clipboard.changed_text(),
            PasteboardChange::Unchanged
        ));
        pasteboard.clearContents();
        assert!(matches!(
            clipboard.changed_text(),
            PasteboardChange::NonText
        ));
        assert!(clipboard.set_text("Linux → Mac"));
        assert!(matches!(
            clipboard.changed_text(),
            PasteboardChange::Unchanged
        ));
    }
}
