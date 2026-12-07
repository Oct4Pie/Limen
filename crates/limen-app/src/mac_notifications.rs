//! Post macOS notifications for guest apps. Home posts under Limen; a guest
//! app's own Mac app posts under its name.
//!
//! `UserNotifications` is reached through the Objective-C runtime; there are
//! no Rust bindings in the lock file.

use std::sync::{Mutex, Once};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSSet, NSString};

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

/// `UNAuthorizationOptionSound | UNAuthorizationOptionAlert`.
const AUTHORIZATION: usize = (1 << 1) | (1 << 2);
/// `UNNotificationPresentationOptionList | UNNotificationPresentationOptionBanner`.
const PRESENT: usize = (1 << 3) | (1 << 4);
const SHARE_CATEGORY: &str = "limen-share-folder";
const SHARE_ACTION: &str = "share";
const SHARE_KEY: &str = "limen-share-folder";

/// Folders the player chose to share from a notification.
static SHARE_REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

define_class!(
    // SAFETY: an NSObject that only answers the center's presentation query.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Presenter;

    impl Presenter {
        /// Show banners even while the posting app is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &AnyObject,
            _notification: &AnyObject,
            handler: &block2::DynBlock<dyn Fn(usize)>,
        ) {
            handler.call((PRESENT,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &AnyObject,
            response: &AnyObject,
            handler: &block2::DynBlock<dyn Fn()>,
        ) {
            // SAFETY: documented UNNotificationResponse accessors.
            unsafe {
                let action: Retained<NSString> = msg_send![response, actionIdentifier];
                if action.to_string() == SHARE_ACTION {
                    let notification: Retained<AnyObject> = msg_send![response, notification];
                    let request: Retained<AnyObject> = msg_send![&*notification, request];
                    let content: Retained<AnyObject> = msg_send![&*request, content];
                    let info: Retained<NSDictionary<NSString, AnyObject>> =
                        msg_send![&*content, userInfo];
                    if let Some(folder) = info.objectForKey(&NSString::from_str(SHARE_KEY))
                        && let Ok(folder) = folder.downcast::<NSString>()
                        && let Ok(mut requests) = SHARE_REQUESTS.lock()
                    {
                        requests.push(folder.to_string());
                    }
                }
            }
            handler.call(());
        }
    }
);

static SETUP: Once = Once::new();

/// Text for one notification; the title falls back to the app's name.
#[must_use]
pub fn content(app: &str, summary: &str, body: &str) -> (String, String) {
    let summary = summary.trim();
    let body = body.trim();
    if summary.is_empty() {
        (app.trim().to_owned(), body.to_owned())
    } else {
        (summary.to_owned(), body.to_owned())
    }
}

/// Folders to share, chosen from a "Share Folder" notification.
pub fn take_share_requests() -> Vec<String> {
    SHARE_REQUESTS
        .lock()
        .map(|mut requests| std::mem::take(&mut *requests))
        .unwrap_or_default()
}

/// Post now. Needs a bundled app on the main thread; does nothing otherwise.
pub fn post(mtm: objc2::MainThreadMarker, identifier: &str, title: &str, body: &str) {
    post_with(mtm, identifier, title, body, None);
}

/// A notification with a **Share Folder** button for `folder`.
pub fn post_share_offer(
    mtm: objc2::MainThreadMarker,
    identifier: &str,
    title: &str,
    body: &str,
    folder: &str,
) {
    post_with(mtm, identifier, title, body, Some(folder));
}

fn post_with(
    mtm: objc2::MainThreadMarker,
    identifier: &str,
    title: &str,
    body: &str,
    share: Option<&str>,
) {
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return;
    }
    let (Some(center_class), Some(content_class), Some(request_class)) = (
        AnyClass::get(c"UNUserNotificationCenter"),
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
    ) else {
        return;
    };
    // SAFETY: documented UserNotifications selectors with their argument
    // types; every object is retained for the duration of the call.
    unsafe {
        let center: Retained<AnyObject> = msg_send![center_class, currentNotificationCenter];
        SETUP.call_once(|| {
            if let (Some(action_class), Some(category_class)) = (
                AnyClass::get(c"UNNotificationAction"),
                AnyClass::get(c"UNNotificationCategory"),
            ) {
                let action: Retained<AnyObject> = msg_send![
                    action_class,
                    actionWithIdentifier: &*NSString::from_str(SHARE_ACTION),
                    title: &*NSString::from_str("Share Folder"),
                    options: 0_usize
                ];
                let actions = NSArray::from_retained_slice(&[action]);
                let intents = NSArray::<NSString>::new();
                let category: Retained<AnyObject> = msg_send![
                    category_class,
                    categoryWithIdentifier: &*NSString::from_str(SHARE_CATEGORY),
                    actions: &*actions,
                    intentIdentifiers: &*intents,
                    options: 0_usize
                ];
                let categories = NSSet::from_retained_slice(&[category]);
                let _: () = msg_send![&*center, setNotificationCategories: &*categories];
            }
            let presenter: Retained<Presenter> = msg_send![Presenter::alloc(mtm), init];
            let _: () = msg_send![&*center, setDelegate: &*presenter];
            // The center holds its delegate weakly.
            std::mem::forget(presenter);
            let handler = RcBlock::new(|_granted: Bool, _error: *mut AnyObject| {});
            let _: () = msg_send![
                &*center,
                requestAuthorizationWithOptions: AUTHORIZATION,
                completionHandler: &*handler
            ];
        });
        let content: Retained<AnyObject> = msg_send![content_class, new];
        let _: () = msg_send![&*content, setTitle: &*NSString::from_str(title)];
        let _: () = msg_send![&*content, setBody: &*NSString::from_str(body)];
        if let Some(folder) = share {
            let _: () = msg_send![
                &*content,
                setCategoryIdentifier: &*NSString::from_str(SHARE_CATEGORY)
            ];
            let info = NSDictionary::from_retained_objects(
                &[&*NSString::from_str(SHARE_KEY)],
                &[NSString::from_str(folder)],
            );
            let _: () = msg_send![&*content, setUserInfo: &*info];
        }
        let request: Retained<AnyObject> = msg_send![
            request_class,
            requestWithIdentifier: &*NSString::from_str(identifier),
            content: &*content,
            trigger: std::ptr::null::<AnyObject>()
        ];
        let _: () = msg_send![
            &*center,
            addNotificationRequest: &*request,
            withCompletionHandler: Option::<&block2::DynBlock<dyn Fn(*mut AnyObject)>>::None
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::content;

    #[test]
    fn a_notification_without_a_summary_is_titled_with_the_app() {
        assert_eq!(
            content("Steam", " Friend online ", "Alex"),
            ("Friend online".to_owned(), "Alex".to_owned())
        );
        assert_eq!(
            content("Steam", "", "Download finished"),
            ("Steam".to_owned(), "Download finished".to_owned())
        );
    }
}
