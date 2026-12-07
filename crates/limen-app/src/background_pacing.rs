//! Home visibility controls a short guest compositor pacing lease.

use limen_core::PreferencesStore;
use limen_protocol::{BackgroundFrameRate, WindowReport};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_millis(500);
const RENEWAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct BackgroundPacing {
    hidden_since: Option<Instant>,
    sent: Option<(BackgroundFrameRate, Instant)>,
}

impl BackgroundPacing {
    #[must_use]
    pub fn request(
        &mut self,
        now: Instant,
        visible: bool,
        allowed: bool,
        target: BackgroundFrameRate,
    ) -> Option<BackgroundFrameRate> {
        let normal = BackgroundFrameRate::NORMAL;
        let desired = if visible || !allowed {
            self.hidden_since = None;
            normal
        } else if now.duration_since(*self.hidden_since.get_or_insert(now)) >= GRACE {
            target
        } else {
            normal
        };
        let pending = self.sent.map_or(desired != normal, |(sent, at)| {
            sent != desired || (desired != normal && now.duration_since(at) >= RENEWAL)
        });
        pending.then_some(desired)
    }

    pub fn sent(&mut self, now: Instant, rate: BackgroundFrameRate) {
        self.sent = Some((rate, now));
    }
}

/// Steam has a window identity convention. A native title without a reliable
/// window identity conservatively exempts the desktop from pacing.
#[derive(Default)]
pub struct BackgroundExemptions {
    steam: BTreeSet<u32>,
    unidentified: bool,
}

impl BackgroundExemptions {
    /// # Errors
    /// Returns an error if the preferences cannot be read.
    pub fn load(root: &Path) -> anyhow::Result<Self> {
        let store = PreferencesStore::new(root.to_owned())?;
        let mut result = Self::default();
        let titles = match std::fs::read_dir(store.titles_directory()) {
            Ok(titles) => titles,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(error.into()),
        };
        for entry in titles {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            let Some(title) = store.load_title(id)? else {
                continue;
            };
            if title.graphics.keep_full_speed_in_background {
                if let Ok(app_id) = crate::vm_service::steam_app_id(id) {
                    result.steam.insert(app_id);
                } else {
                    result.unidentified = true;
                }
            }
        }
        Ok(result)
    }

    #[must_use]
    pub fn permits(&self, report: &WindowReport) -> bool {
        report.background_frame_rate_supported
            && !self.unidentified
            && (self.steam.is_empty()
                || (report.windows.len() < 128
                    && report.windows.iter().all(|window| {
                        window.app_id == "steam"
                            || window
                                .app_id
                                .strip_prefix("steam_app_")
                                .and_then(|id| id.parse::<u32>().ok())
                                .is_some_and(|id| !self.steam.contains(&id))
                    })))
    }
}

#[must_use]
pub fn hidden_rate() -> Option<BackgroundFrameRate> {
    match std::env::var("LIMEN_BACKGROUND_THROTTLE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("1") => {}
        _ => return None,
    }
    match std::env::var("LIMEN_BACKGROUND_FPS") {
        Err(std::env::VarError::NotPresent) => Some(BackgroundFrameRate::DEFAULT_HIDDEN),
        Ok(raw) => raw
            .parse::<u8>()
            .ok()
            .filter(|hz| *hz != 0)
            .and_then(|hz| BackgroundFrameRate::try_from(hz).ok()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_hides_cancel_the_grace_and_show_restores_immediately() {
        let mut state = BackgroundPacing::default();
        let now = Instant::now();
        let rate = BackgroundFrameRate::DEFAULT_HIDDEN;
        assert_eq!(state.request(now, false, true, rate), None);
        assert_eq!(state.request(now + GRACE / 2, true, true, rate), None);
        assert_eq!(state.request(now + GRACE, false, true, rate), None);
        let entered = now + GRACE * 2;
        assert_eq!(state.request(entered, false, true, rate), Some(rate));
        state.sent(entered, rate);
        let later = entered + Duration::from_millis(1);
        assert_eq!(
            state.request(later, true, true, rate),
            Some(BackgroundFrameRate::NORMAL)
        );
        state.sent(later, BackgroundFrameRate::NORMAL);
        assert_eq!(state.request(later, true, true, rate), None);
    }

    #[test]
    fn lease_renews_and_lost_support_or_exemption_requests_release() {
        let mut state = BackgroundPacing::default();
        let now = Instant::now();
        let rate = BackgroundFrameRate::DEFAULT_HIDDEN;
        assert_eq!(state.request(now, false, true, rate), None);
        assert_eq!(state.request(now + GRACE, false, true, rate), Some(rate));
        // A failed send doesn't advance the state.
        assert_eq!(state.request(now + GRACE, false, true, rate), Some(rate));
        state.sent(now + GRACE, rate);
        assert_eq!(
            state.request(now + GRACE + RENEWAL / 2, false, true, rate),
            None
        );
        assert_eq!(
            state.request(now + GRACE + RENEWAL, false, true, rate),
            Some(rate)
        );
        assert_eq!(
            state.request(now + GRACE + RENEWAL, false, false, rate),
            Some(BackgroundFrameRate::NORMAL)
        );
    }

    #[test]
    fn opted_out_windows_exempt_the_desktop_even_without_focus() {
        let mut exemptions = BackgroundExemptions {
            steam: BTreeSet::from([230_410]),
            unidentified: false,
        };
        let mut report = WindowReport {
            background_frame_rate_supported: true,
            windows: vec![limen_protocol::GuestWindow {
                id: "1".into(),
                title: "Game".into(),
                app_id: "steam_app_480".into(),
                active: false,
                fullscreen: None,
                can_terminate: false,
            }],
            ..Default::default()
        };
        assert!(exemptions.permits(&report));
        report.windows[0].app_id = "steam_app_230410".into();
        assert!(!exemptions.permits(&report));
        report.windows[0].app_id = "steam_proton".into();
        assert!(!exemptions.permits(&report));
        report.windows[0].app_id = "native-game".into();
        assert!(!exemptions.permits(&report));
        exemptions.steam.clear();
        assert!(exemptions.permits(&report));
        exemptions.unidentified = true;
        assert!(!exemptions.permits(&report));
    }
}
