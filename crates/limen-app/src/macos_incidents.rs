//! Short player notices for problems detected during play, and the startup
//! scan for Limen's own crashes. Recording and sending happen in the library
//! (`incidents`, `crash_reports`); this only shows them.
use super::{AppDelegate, DefinedClass, Duration, Instant, LibrarySnapshot, Retained};
use limen_app::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
use objc2::{MainThreadOnly, Message};
use std::cell::RefCell;

/// Main-thread state: next crash-report scan, the notice waiting to show
/// (with when it was detected), and whether panic markers were read.
type NoticeState = (Option<Instant>, Option<(IncidentEvent, Instant)>, bool);

thread_local! {
    static STATE: RefCell<NoticeState> = const { RefCell::new((None, None, false)) };
}

/// Title and body for a problem worth telling the player about.
fn notice(name: &str, event: &IncidentEvent) -> Option<(String, &'static str)> {
    Some(match (event.class, event.detail) {
        (IncidentClass::Hang, _) => (
            format!("{name} stopped responding."),
            "It hasn’t shown a new frame for 10 seconds. If it doesn’t recover, quit it and play again.",
        ),
        (IncidentClass::RendererFailure, _) => (
            format!("Graphics stopped working in {name}."),
            "Quit the game and play again. If this keeps happening, choose a different graphics option in the game’s App Settings.",
        ),
        (IncidentClass::OutOfMemory, _) if event.steam_app_id.is_some() => (
            format!("{name} ran out of memory."),
            "Quit other apps, then play again.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Limen | IncidentDetail::LimenPanic) => (
            "Limen quit unexpectedly last time.".into(),
            "If this keeps happening, please report it.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Renderer) => (
            "Limen’s graphics stopped unexpectedly.".into(),
            "If a game stopped responding, quit it and play again. If this keeps happening, please report it.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Vmm) => (
            "Limen’s Linux system stopped unexpectedly.".into(),
            "Start it again from Home. If this keeps happening, please report it.",
        ),
        _ => return None,
    })
}

impl AppDelegate {
    fn incident_name(&self, event: &IncidentEvent) -> String {
        let Some(id) = event.steam_app_id else {
            return "The game".into();
        };
        let title_id = format!("steam-{id}");
        match self.library_snapshot() {
            Ok(LibrarySnapshot::Reported(report)) => report
                .titles
                .into_iter()
                .find(|t| t.title_id == title_id)
                .map_or_else(|| "The game".into(), |t| t.display_name),
            _ => "The game".into(),
        }
    }

    /// Called from the recovery timer. Scans for Limen crash reports every
    /// 30 s, and shows at most one notice at a time on Home.
    pub(super) fn poll_incidents(&self) {
        let now = Instant::now();
        let scan = STATE.with_borrow(|s| s.0.is_none_or(|at| now >= at));
        let mut fresh = self.ivars().controller.borrow_mut().take_new_incidents();
        if scan {
            STATE.with_borrow_mut(|s| s.0 = Some(now + Duration::from_secs(30)));
            let store =
                limen_app::telemetry_store::TelemetryStore::open(self.ivars().disks.data_root());
            if let Ok(store) = store {
                let unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let first = STATE.with_borrow_mut(|s| !std::mem::replace(&mut s.2, true));
                if first {
                    match limen_app::crash_reports::report_panics(&store, unix) {
                        Ok(found) => fresh.extend(found),
                        Err(error) => eprintln!("Crash markers: {error:#}"),
                    }
                }
                match limen_app::crash_reports::scan(&store, unix) {
                    Ok(found) => fresh.extend(found),
                    Err(error) => eprintln!("Crash reports: {error:#}"),
                }
                if !fresh.is_empty() {
                    self.ivars().controller.borrow().wake_telemetry_upload();
                }
            }
        }
        // Newest wins: a burst of problems shows one notice.
        if let Some(event) = fresh.into_iter().rev().find(|e| notice("", e).is_some()) {
            STATE.with_borrow_mut(|s| s.1 = Some((event, now)));
        }
        let home = self.create_home_window(self.mtm());
        if home.window.attachedSheet().is_some() || self.ivars().crash_sheet.borrow().is_some() {
            return;
        }
        let Some((event, detected)) = STATE.with_borrow_mut(|s| s.1.take()) else {
            return;
        };
        // A renderer failure that ends the session gets Home's own failure
        // screen a few seconds later; only an unended one needs a notice.
        if event.class == IncidentClass::RendererFailure {
            if now < detected + Duration::from_secs(5) {
                STATE.with_borrow_mut(|s| {
                    s.1.get_or_insert((event, detected));
                });
                return;
            }
            if matches!(
                self.ivars().controller.borrow().lifecycle(),
                limen_core::VmLifecycleState::Failed { .. }
            ) {
                return;
            }
        }
        let name = self.incident_name(&event);
        let Some((title, body)) = notice(&name, &event) else {
            return;
        };
        let alert = self.game_alert(&title, body, &["OK", "Report a Problem…"]);
        let delegate: Retained<Self> = self.retain();
        let completion = block2::RcBlock::new(move |response: isize| {
            if response == 1001
                && let Err(error) = delegate.present_problem_report(false)
            {
                delegate.telemetry_error("Couldn’t Create Report", &error);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&completion));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notices_are_short_and_only_for_problems_a_player_can_act_on() {
        let event = |class, detail, game| IncidentEvent {
            steam_app_id: game,
            ..IncidentEvent::unattributed("t", class, detail, None)
        };
        for (class, detail, shown) in [
            (IncidentClass::Hang, IncidentDetail::NoFrames, true),
            (
                IncidentClass::RendererFailure,
                IncidentDetail::DeviceLost,
                true,
            ),
            (IncidentClass::GameCrash, IncidentDetail::ExitStatus, false),
            (
                IncidentClass::GraphicsIncompatibility,
                IncidentDetail::ShaderFallback,
                false,
            ),
            (
                IncidentClass::CompileWorkerCrash,
                IncidentDetail::WorkerFailed,
                false,
            ),
            (IncidentClass::AppCrash, IncidentDetail::Helper, false),
            (IncidentClass::AppCrash, IncidentDetail::LimenPanic, true),
        ] {
            let found = notice("Warframe", &event(class, detail, Some(230_410)));
            assert_eq!(found.is_some(), shown, "{class:?}");
            if let Some((title, body)) = found {
                assert!(title.len() < 60 && body.len() < 160);
            }
        }
    }
}
