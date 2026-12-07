//! Guest tray icons as Mac menu bar status items, with their menus.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use base64::Engine as _;
use limen_protocol::{GuestNotification, GuestTray, TrayItem, TrayMenuEntry, WindowRequest};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, sel,
};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSSize, NSString};

type Actions = Rc<RefCell<Vec<WindowRequest>>>;

/// Menu bar icon height in points.
const ICON_HEIGHT: f64 = 18.0;
const TRAY_VERSION: u16 = 1;

struct TargetIvars {
    key: String,
    actions: Actions,
}

define_class!(
    // SAFETY: a plain NSObject subclass that only receives menu actions.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct TrayTarget;

    impl TrayTarget {
        #[unsafe(method(trayEntry:))]
        fn tray_entry(&self, sender: &NSMenuItem) {
            let Ok(id) = i32::try_from(sender.tag()) else {
                return;
            };
            self.push(Some(id));
        }

        #[unsafe(method(trayActivate:))]
        fn tray_activate(&self, _sender: &NSMenuItem) {
            self.push(None);
        }
    }
);

impl TrayTarget {
    fn new(mtm: MainThreadMarker, key: &str, actions: Actions) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            key: key.to_owned(),
            actions,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn push(&self, menu: Option<i32>) {
        self.ivars()
            .actions
            .borrow_mut()
            .push(WindowRequest::TrayAction {
                version: TRAY_VERSION,
                key: self.ivars().key.clone(),
                menu,
                activate: menu.is_none(),
            });
    }
}

struct StatusEntry {
    item: Retained<NSStatusItem>,
    target: Retained<TrayTarget>,
    /// What the menu and button show, without the icon data.
    shown: Option<TrayItem>,
    icon_id: String,
}

#[derive(Default)]
pub(super) struct TrayHost {
    entries: RefCell<BTreeMap<String, StatusEntry>>,
    icons: RefCell<BTreeMap<String, Retained<NSImage>>>,
    actions: Actions,
    notified: std::cell::Cell<u64>,
}

impl TrayHost {
    /// Follow a fresh report: add, change and remove status items.
    pub(super) fn update(&self, mtm: MainThreadMarker, tray: Option<&GuestTray>) {
        let items = tray.map_or(&[][..], |tray| tray.items.as_slice());
        let bar = NSStatusBar::systemStatusBar();
        let mut entries = self.entries.borrow_mut();
        entries.retain(|key, entry| {
            let keep = items.iter().any(|item| &item.key == key);
            if !keep {
                bar.removeStatusItem(&entry.item);
            }
            keep
        });
        let mut icons = self.icons.borrow_mut();
        icons.retain(|id, _| items.iter().any(|item| &item.icon_id == id));
        for item in items {
            if let Some(icon) = item.icon.as_deref()
                && !icons.contains_key(&item.icon_id)
                && let Some(image) = image(icon)
            {
                icons.insert(item.icon_id.clone(), image);
            }
            let entry = entries
                .entry(item.key.clone())
                .or_insert_with(|| StatusEntry {
                    item: bar.statusItemWithLength(NSVariableStatusItemLength),
                    target: TrayTarget::new(mtm, &item.key, Rc::clone(&self.actions)),
                    shown: None,
                    icon_id: String::new(),
                });
            let button = entry.item.button(mtm);
            if entry.icon_id != item.icon_id
                && let (Some(image), Some(button)) = (icons.get(&item.icon_id), &button)
            {
                button.setImage(Some(image));
                button.setTitle(&NSString::new());
                entry.icon_id.clone_from(&item.icon_id);
            }
            let mut shown = item.clone();
            shown.icon = None;
            if entry.shown.as_ref() == Some(&shown) {
                continue;
            }
            entry.item.setVisible(item.status != "Passive");
            if let Some(button) = &button {
                if entry.icon_id.is_empty() {
                    let short: String = item.title.chars().take(2).collect();
                    button.setTitle(&NSString::from_str(if short.is_empty() {
                        "•"
                    } else {
                        &short
                    }));
                }
                let tip = if item.tooltip.is_empty() {
                    &item.title
                } else {
                    &item.tooltip
                };
                button.setToolTip(Some(&NSString::from_str(tip)));
            }
            let menu = if item.menu.is_empty() {
                let menu = NSMenu::new(mtm);
                let title = if item.title.is_empty() {
                    "Open".to_owned()
                } else {
                    format!("Open {}", item.title)
                };
                let open = menu_item(mtm, &title, Some(sel!(trayActivate:)), &entry.target);
                menu.addItem(&open);
                menu
            } else {
                build_menu(mtm, &item.menu, &entry.target)
            };
            entry.item.setMenu(Some(&menu));
            entry.shown = Some(shown);
        }
    }

    /// Notifications not shown yet. A smaller serial means the guest's
    /// tray host restarted.
    pub(super) fn new_notifications(&self, tray: Option<&GuestTray>) -> Vec<GuestNotification> {
        let Some(tray) = tray else {
            return Vec::new();
        };
        let newest = tray
            .notifications
            .iter()
            .map(|n| n.serial)
            .max()
            .unwrap_or(0);
        if newest < self.notified.get() {
            self.notified.set(0);
        }
        let fresh: Vec<_> = tray
            .notifications
            .iter()
            .filter(|n| n.serial > self.notified.get())
            .cloned()
            .collect();
        self.notified.set(self.notified.get().max(newest));
        fresh
    }

    pub(super) fn take_actions(&self) -> Vec<WindowRequest> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub(super) fn clear(&self) {
        let bar = NSStatusBar::systemStatusBar();
        for (_, entry) in std::mem::take(&mut *self.entries.borrow_mut()) {
            bar.removeStatusItem(&entry.item);
        }
        self.icons.borrow_mut().clear();
        self.actions.borrow_mut().clear();
        self.notified.set(0);
    }
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<objc2::runtime::Sel>,
    target: &TrayTarget,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::new(),
        )
    };
    if action.is_some() {
        // SAFETY: the status entry keeps its target alive with its menu.
        unsafe { item.setTarget(Some(target)) };
    }
    item
}

fn build_menu(
    mtm: MainThreadMarker,
    entries: &[TrayMenuEntry],
    target: &TrayTarget,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for entry in entries {
        if entry.separator {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        }
        let action = entry.children.is_empty().then_some(sel!(trayEntry:));
        let item = menu_item(mtm, &entry.label, action, target);
        item.setTag(entry.id as isize);
        item.setEnabled(entry.enabled);
        if let Some(checked) = entry.check {
            item.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if !entry.children.is_empty() {
            item.setSubmenu(Some(&build_menu(mtm, &entry.children, target)));
        }
        menu.addItem(&item);
    }
    menu
}

/// A menu bar sized image from base64 PNG or SVG data.
fn image(icon: &str) -> Option<Retained<NSImage>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(icon)
        .ok()
        .filter(|bytes| bytes.len() <= 256 * 1024)?;
    let data = NSData::with_bytes(&bytes);
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    let size = image.size();
    if size.height > 0.0 {
        image.setSize(NSSize::new(
            (size.width * ICON_HEIGHT / size.height).min(ICON_HEIGHT * 2.0),
            ICON_HEIGHT,
        ));
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::TrayHost;
    use limen_protocol::{GuestNotification, GuestTray};

    fn tray(serials: &[u64]) -> GuestTray {
        GuestTray {
            items: Vec::new(),
            notifications: serials
                .iter()
                .map(|&serial| GuestNotification {
                    serial,
                    app: "Steam".into(),
                    desktop_entry: "steam".into(),
                    summary: format!("n{serial}"),
                    body: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn each_notification_shows_once_and_a_restarted_guest_starts_over() {
        let host = TrayHost::default();
        let serials = |tray: &GuestTray| -> Vec<u64> {
            host.new_notifications(Some(tray))
                .iter()
                .map(|n| n.serial)
                .collect()
        };
        assert_eq!(serials(&tray(&[1, 2])), [1, 2]);
        assert_eq!(serials(&tray(&[1, 2])), Vec::<u64>::new());
        assert_eq!(serials(&tray(&[2, 3])), [3]);
        assert!(host.new_notifications(None).is_empty());
        // The guest's tray host restarted and counts from 1 again.
        assert_eq!(serials(&tray(&[1])), [1]);
    }
}
