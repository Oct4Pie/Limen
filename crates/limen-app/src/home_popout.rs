//! Pop Out to Mac and Pop Back into Limen in Home's Window and Dock menus.
//! A popped-out guest window shows as its own Mac window; popping it back
//! returns it to its place on the Limen desktop.

use limen_app::app_window_handoff::PopWindow;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

const POP_OUT_TITLE: &str = "Pop Out to Mac";
const POP_OUT_MENU: &str = "Pop Out";
const POP_BACK_MENU: &str = "Pop Back";
/// Tags of the Window menu's two submenu items.
const POP_OUT_TAG: isize = 0x504f;
const POP_BACK_TAG: isize = 0x5042;
const TITLE_CHARS: usize = 60;

/// Window → Pop Out to Mac (Control–Command–O): the desktop window with focus.
pub(super) fn pop_out_action() -> Sel {
    sel!(popOutToMac:)
}

pub(super) fn pop_out_window_action() -> Sel {
    sel!(popOutWindow:)
}

pub(super) fn pop_back_window_action() -> Sel {
    sel!(popBackWindow:)
}

fn item(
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
    // SAFETY: the target is the app delegate, retained for the app's
    // lifetime, and implements every Pop Out action.
    unsafe { item.setTarget(Some(target)) };
    item
}

fn shown_title(title: &str) -> String {
    let title = title.trim();
    if title.chars().count() <= TITLE_CHARS {
        return title.to_owned();
    }
    let mut short: String = title.chars().take(TITLE_CHARS - 1).collect();
    short.push('…');
    short
}

/// A submenu of window titles; each item carries its window's id.
fn window_list(
    mtm: MainThreadMarker,
    title: &str,
    windows: &[&PopWindow],
    action: Sel,
    target: &AnyObject,
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    for window in windows {
        let entry = item(mtm, &shown_title(&window.title), Some(action), "", target);
        unsafe { entry.setRepresentedObject(Some(&NSString::from_str(&window.id))) };
        menu.addItem(&entry);
    }
    menu
}

/// Window menu: Pop Out to Mac, then Pop Out ▸ and Pop Back ▸, which
/// `update_window_menu` fills each time the menu opens.
pub(super) fn window_menu_items(
    mtm: MainThreadMarker,
    target: &AnyObject,
) -> [Retained<NSMenuItem>; 3] {
    let pop_out = item(mtm, POP_OUT_TITLE, Some(pop_out_action()), "o", target);
    pop_out.setKeyEquivalentModifierMask(
        NSEventModifierFlags::Control | NSEventModifierFlags::Command,
    );
    let lists = [(POP_OUT_MENU, POP_OUT_TAG), (POP_BACK_MENU, POP_BACK_TAG)].map(|(title, tag)| {
        let list = item(mtm, title, None, "", target);
        list.setTag(tag);
        list.setSubmenu(Some(&NSMenu::new(mtm)));
        list.setHidden(true);
        list
    });
    let [out, back] = lists;
    [pop_out, out, back]
}

/// Refill the Window menu's Pop Out and Pop Back lists; an empty one hides.
pub(super) fn update_window_menu(menu: &NSMenu, windows: &[PopWindow], target: &AnyObject) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    for (tag, popped, title, action) in [
        (POP_OUT_TAG, false, POP_OUT_MENU, pop_out_window_action()),
        (POP_BACK_TAG, true, POP_BACK_MENU, pop_back_window_action()),
    ] {
        let Some(list) = menu.itemWithTag(tag) else {
            continue;
        };
        let matching: Vec<&PopWindow> = windows
            .iter()
            .filter(|window| window.popped == popped)
            .collect();
        list.setSubmenu(Some(&window_list(mtm, title, &matching, action, target)));
        list.setHidden(matching.is_empty());
    }
}

/// Dock menu entries: Pop Out ▸ and Pop Back ▸ when they list windows.
pub(super) fn dock_items(
    mtm: MainThreadMarker,
    windows: &[PopWindow],
    target: &AnyObject,
) -> Vec<Retained<NSMenuItem>> {
    let mut items = Vec::new();
    for (popped, title, action) in [
        (false, POP_OUT_MENU, pop_out_window_action()),
        (true, POP_BACK_MENU, pop_back_window_action()),
    ] {
        let matching: Vec<&PopWindow> = windows
            .iter()
            .filter(|window| window.popped == popped)
            .collect();
        if matching.is_empty() {
            continue;
        }
        let list = item(mtm, title, None, "", target);
        list.setSubmenu(Some(&window_list(mtm, title, &matching, action, target)));
        items.push(list);
    }
    items
}

/// The window id a list item carries.
pub(super) fn item_window(sender: &AnyObject) -> Option<String> {
    let item = sender.downcast_ref::<NSMenuItem>()?;
    let id = item.representedObject()?;
    Some(id.downcast_ref::<NSString>()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::shown_title;

    #[test]
    fn long_titles_are_shortened() {
        assert_eq!(shown_title("  Untitled - Notepad "), "Untitled - Notepad");
        let long = "x".repeat(80);
        let shown = shown_title(&long);
        assert_eq!(shown.chars().count(), 60);
        assert!(shown.ends_with('…'));
    }
}
