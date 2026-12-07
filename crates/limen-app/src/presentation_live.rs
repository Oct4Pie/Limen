//! Settings changes that reach a running Home session without a restart.

use super::HomePresentationHost;
use limen_app::settings_apply::resolution_fits;
use limen_core::{AppWindowMode, DisplayPreferences, ResizePolicy};

/// How a saved display change reached the running session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveDisplay {
    /// No session runs; the next start uses the saved settings.
    NoSession,
    Unchanged,
    Applied,
    /// Larger than the session's surface pool, or not delivered: the
    /// next start applies it.
    NotApplied,
}

impl HomePresentationHost {
    /// Window resizing and a fixed resolution. Interface scale stays with
    /// the session: the guest desktop reads it once at start.
    pub(crate) fn apply_display_live(&self, display: &DisplayPreferences) -> LiveDisplay {
        let mut borrowed = self.session.borrow_mut();
        let Some(session) = borrowed.as_mut() else {
            return LiveDisplay::NoSession;
        };
        let policy_changed =
            self.resize_policy.replace(display.resize_policy) != display.resize_policy;
        let size = (u32::from(display.width), u32::from(display.height));
        let result = match display.resize_policy {
            // The next poll sends the window's size.
            ResizePolicy::FollowWindow if policy_changed => {
                self.resize_debouncer.borrow_mut().reset();
                LiveDisplay::Applied
            }
            ResizePolicy::FollowWindow => LiveDisplay::Unchanged,
            ResizePolicy::Fixed if !resolution_fits(session.surface_capacity, size) => {
                LiveDisplay::NotApplied
            }
            ResizePolicy::Fixed if session.last_requested_size == size => {
                if policy_changed {
                    LiveDisplay::Applied
                } else {
                    LiveDisplay::Unchanged
                }
            }
            // While a game owns the display the VMM holds the size until
            // the desktop is back.
            ResizePolicy::Fixed => {
                match session
                    .client
                    .send_resize(&session.session_id, size.0, size.1)
                {
                    Ok(()) => {
                        session.last_requested_size = size;
                        session.awaiting_mode_since = Some(std::time::Instant::now());
                        eprintln!("LIMEN_DISPLAY_LIVE_RESIZE:{}x{}", size.0, size.1);
                        LiveDisplay::Applied
                    }
                    Err(error) => {
                        eprintln!(
                            "could not request guest size {}x{}: {error}",
                            size.0, size.1
                        );
                        LiveDisplay::NotApplied
                    }
                }
            }
        };
        drop(borrowed);
        if policy_changed {
            self.layout_viewport();
        }
        result
    }

    /// Settings → Frame buffering: drawables Home's Metal layer may queue.
    pub(crate) fn set_drawable_count(&self, count: usize) -> bool {
        let count = if count == 2 { 2 } else { 3 };
        if self.layer.maximumDrawableCount() == count {
            return false;
        }
        self.layer.setMaximumDrawableCount(count);
        eprintln!("LIMEN_HOME_DRAWABLE_COUNT:{count}");
        true
    }

    /// Settings → App windows during a session. False without one, or when
    /// the guest can't switch.
    pub(crate) fn set_app_window_mode(&self, mode: AppWindowMode) -> bool {
        self.app_windows
            .set_session_mode(mode, self.view.window().as_deref())
    }
}
