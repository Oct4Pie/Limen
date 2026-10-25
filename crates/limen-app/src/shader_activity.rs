//! Per-context compilation notices, independent of VM lifecycle and repaint FPS.
use limen_core::{PipelineEvent, RendererActivity, RendererActivityKind};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const NOTICE_DELAY: Duration = Duration::from_secs(2);
const NO_PROGRESS: Duration = Duration::from_secs(30);

#[derive(Debug, Default, Clone)]
struct ContextActivity {
    created: Option<Instant>,
    name: String,
    worker: u32,
    active: BTreeMap<u64, (Instant, u32, Option<u64>)>,
    waiting: BTreeMap<(u8, u64), Instant>,
    completed: u64,
    host_ns: u64,
    last_progress: Option<Instant>,
    last_frame: Option<Instant>,
    burst_started: Option<Instant>,
    last_compile_activity: Option<Instant>,
    /// The compile burst or renderer wait the player hid from the Home card.
    hidden_burst: Option<Instant>,
    hidden_wait: Option<Instant>,
}

impl ContextActivity {
    fn compile_notice_shown(&self, now: Instant) -> bool {
        let compiling = !self.active.is_empty()
            || self
                .last_compile_activity
                .is_some_and(|last| now.saturating_duration_since(last) < NOTICE_DELAY);
        self.burst_started.is_some_and(|started| {
            compiling
                && now.saturating_duration_since(started) >= NOTICE_DELAY
                && self
                    .last_frame
                    .is_none_or(|frame| now.saturating_duration_since(frame) >= NOTICE_DELAY)
        })
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ShaderActivity {
    contexts: BTreeMap<u32, ContextActivity>,
    /// Retain counts after context destruction; context IDs can be reused by
    /// different workers. Unassociated observations stay in the raw VM log.
    pub(crate) compiles: BTreeMap<(u32, u32, String), limen_core::CompileCounts>,
}

impl ShaderActivity {
    /// The pumps own compile accounting; merge only UI-owned visibility and
    /// application-frame observations into their latest coherent snapshot.
    pub(crate) fn apply_ingress_snapshot(&mut self, mut snapshot: Self) {
        for (context, incoming) in &mut snapshot.contexts {
            if let Some(previous) = self.contexts.get(context)
                && previous.created == incoming.created
                && previous.worker == incoming.worker
            {
                incoming.last_frame = incoming.last_frame.max(previous.last_frame);
                incoming.last_progress = incoming.last_progress.max(incoming.last_frame);
                incoming.hidden_burst = previous.hidden_burst;
                incoming.hidden_wait = previous.hidden_wait;
            }
        }
        *self = snapshot;
    }

    #[cfg(test)]
    pub(crate) fn pipeline_totals(&self) -> (u64, u64, u64) {
        self.contexts.values().fold((0, 0, 0), |totals, state| {
            let active = state
                .active
                .values()
                .map(|(_, n, _)| u64::from(*n))
                .sum::<u64>();
            (
                totals.0 + active,
                totals.1 + state.completed,
                totals.2 + state.host_ns,
            )
        })
    }

    pub(crate) fn pipeline(&mut self, event: PipelineEvent, now: Instant) {
        let state = self.contexts.entry(event.context).or_default();
        if state.worker != event.worker {
            if !event.begin {
                return;
            }
            state.active.clear();
            state.completed = 0;
            state.host_ns = 0;
            state.worker = event.worker;
            state.last_progress = Some(now);
            state.burst_started = None;
            state.last_compile_activity = None;
        }
        if event.begin {
            if state.active.is_empty()
                && state
                    .last_compile_activity
                    .is_none_or(|last| now.saturating_duration_since(last) >= NOTICE_DELAY)
            {
                state.burst_started = Some(now);
            }
            state.last_compile_activity = Some(now);
            state
                .active
                .entry(event.operation)
                .or_insert((now, event.count, event.thread));
        } else if let Some((_, count, _)) = state.active.remove(&event.operation) {
            state.last_compile_activity = Some(now);
            state.completed = state.completed.saturating_add(u64::from(count));
            state.host_ns = state.host_ns.saturating_add(event.host_ns);
            state.last_progress = Some(now);
        }
    }

    pub(crate) fn compile(&mut self, event: limen_core::ShaderCompileEvent) {
        let matches: Vec<_> = self
            .contexts
            .iter()
            .filter(|(_, state)| {
                state.worker == event.worker
                    && state
                        .active
                        .values()
                        .any(|(_, _, thread)| *thread == Some(event.thread))
            })
            .collect();
        if let [(context, state)] = matches.as_slice() {
            self.compiles
                .entry((event.worker, **context, state.name.clone()))
                .or_default()
                .observe(event);
        }
    }

    pub(crate) fn renderer(&mut self, event: RendererActivity, now: Instant) {
        if event.kind == RendererActivityKind::Destroyed {
            self.contexts.remove(&event.context);
            return;
        }
        if event.kind == RendererActivityKind::Created {
            let name = event.name;
            let name = name
                .strip_prefix("limen-lane=")
                .and_then(|name| name.split_once(':'))
                .map(|(_, name)| name.to_owned())
                .unwrap_or(name);
            self.contexts.insert(
                event.context,
                ContextActivity {
                    name,
                    created: Some(now),
                    ..ContextActivity::default()
                },
            );
            return;
        }
        let state = self.contexts.entry(event.context).or_default();
        match event.kind {
            RendererActivityKind::Waiting => {
                state
                    .waiting
                    .entry((event.ring, event.fence))
                    .or_insert(now);
            }
            RendererActivityKind::Resumed => {
                state.waiting.remove(&(event.ring, event.fence));
                state.last_progress = Some(now);
            }
            RendererActivityKind::Frame => {
                state.last_frame = Some(now);
                state.last_progress = Some(now);
            }
            RendererActivityKind::Created | RendererActivityKind::Destroyed => unreachable!(),
        }
    }

    pub(crate) fn lost(&mut self, context: u32) {
        self.contexts.remove(&context);
    }

    /// Only new buffers from the same named application count, never desktop
    /// damage or switching focus to an unrelated window.
    pub(crate) fn app_frame(&mut self, app_name: &str, now: Instant) {
        for state in self.contexts.values_mut() {
            let name = state
                .name
                .split_once(':')
                .map_or(state.name.as_str(), |(_, name)| name);
            if !name.is_empty() && name.eq_ignore_ascii_case(app_name) {
                state.last_frame = Some(now);
                state.last_progress = Some(now);
            }
        }
    }

    /// Every current notice, including ones hidden from the Home card, for
    /// the window subtitle.
    pub(crate) fn notice(&self, now: Instant) -> Option<String> {
        self.select_notice(now, true)
    }

    /// The notice to show on the Home card: the same text unless the player hid
    /// it. A later compile burst or renderer wait shows the card again.
    pub(crate) fn card_notice(&self, now: Instant) -> Option<String> {
        self.select_notice(now, false)
    }

    /// Hide whatever the card currently shows.
    pub(crate) fn hide_card(&mut self, now: Instant) {
        for state in self.contexts.values_mut() {
            if state.compile_notice_shown(now) {
                state.hidden_burst = state.burst_started;
            }
            if let Some(started) = state.waiting.values().min() {
                state.hidden_wait = Some(*started);
            }
        }
    }

    fn select_notice(&self, now: Instant, include_hidden: bool) -> Option<String> {
        let mut waiting_notice = None;
        for (&context, state) in &self.contexts {
            let label = if state.name.is_empty() {
                format!("context {context}")
            } else {
                state.name.clone()
            };
            let compiling = !state.active.is_empty()
                || state
                    .last_compile_activity
                    .is_some_and(|last| now.saturating_duration_since(last) < NOTICE_DELAY);
            if let Some(started) = state.burst_started.filter(|_| compiling) {
                if !state.compile_notice_shown(now)
                    || (!include_hidden && state.hidden_burst == Some(started))
                {
                    continue;
                }
                let active: u64 = state
                    .active
                    .values()
                    .map(|(_, count, _)| u64::from(*count))
                    .sum();
                let idle = now.saturating_duration_since(state.last_progress.unwrap_or(started));
                let stalled = if idle >= NO_PROGRESS {
                    format!(" · no progress for {} s", idle.as_secs())
                } else {
                    String::new()
                };
                return Some(format!(
                    "Preparing graphics… {label} · {} shaders ready, {active} in progress{stalled}",
                    state.completed
                ));
            }
            if let Some(started) = state.waiting.values().min() {
                if !include_hidden && state.hidden_wait == Some(*started) {
                    continue;
                }
                let idle = now.saturating_duration_since(
                    state
                        .last_progress
                        .map_or(*started, |progress| progress.max(*started)),
                );
                if idle >= NO_PROGRESS {
                    waiting_notice = Some(format!(
                        "Waiting for graphics… {label} · no progress for {} s",
                        idle.as_secs()
                    ));
                }
            }
        }
        waiting_notice
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesced_snapshots_keep_event_times_and_ui_state_until_context_reuse() {
        let now = Instant::now();
        let mut source = ShaderActivity::default();
        let created = RendererActivity {
            context: 21,
            kind: RendererActivityKind::Created,
            name: "game.exe".into(),
            ring: 0,
            fence: 0,
            command: 0,
        };
        source.renderer(created.clone(), now);
        source.pipeline(event(21, 1, true), now);
        let mut ui = ShaderActivity::default();
        ui.apply_ingress_snapshot(source.clone());
        ui.hide_card(now + Duration::from_secs(3));
        ui.app_frame("game.exe", now + Duration::from_secs(3));
        ui.apply_ingress_snapshot(source.clone());
        assert!(ui.notice(now + Duration::from_secs(4)).is_none());
        assert!(ui.notice(now + Duration::from_secs(6)).is_some());
        assert!(ui.card_notice(now + Duration::from_secs(6)).is_none());
        assert_eq!(ui.contexts[&21].burst_started, Some(now));
        source.pipeline(event(21, 1, false), now + Duration::from_secs(7));
        ui.apply_ingress_snapshot(source.clone());
        assert_eq!(ui.pipeline_totals(), (0, 2, 123));
        assert_eq!(
            ui.contexts[&21].last_progress,
            Some(now + Duration::from_secs(7))
        );
        // Same context ID and worker PID still form a new lifetime on Created.
        source.renderer(created, now + Duration::from_secs(10));
        source.pipeline(event(21, 2, true), now + Duration::from_secs(10));
        ui.apply_ingress_snapshot(source);
        assert_eq!(ui.pipeline_totals(), (2, 0, 0));
        assert!(ui.card_notice(now + Duration::from_secs(13)).is_some());
        assert!(ui.contexts[&21].last_frame.is_none());
    }

    fn event(context: u32, operation: u64, begin: bool) -> PipelineEvent {
        PipelineEvent {
            context,
            worker: 42,
            operation,
            count: 2,
            begin,
            host_ns: 123,
            result: 0,
            thread: None,
            ring: None,
            timestamp_ns: None,
        }
    }

    #[test]
    fn compiler_counts_follow_the_exact_active_worker_thread_and_survive_destroy() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        activity.renderer(
            RendererActivity {
                context: 21,
                kind: RendererActivityKind::Created,
                name: "limen-lane=kosmickrisp:game.exe".into(),
                ring: 0,
                fence: 0,
                command: 0,
            },
            now,
        );
        let mut begin = event(21, 1, true);
        begin.thread = Some(123);
        activity.pipeline(begin, now);
        let mut compile = limen_core::ShaderCompileEvent {
            worker: 42,
            thread: 999,
            path: limen_core::CompilerPath::Msc,
            stages: 2,
            reason: limen_core::CompilerReason::None,
        };
        activity.compile(compile);
        assert!(activity.compiles.is_empty());
        compile.thread = 123;
        activity.compile(compile);
        let key = (42, 21, "game.exe".to_owned());
        assert_eq!(activity.compiles[&key].msc, 2);
        activity.lost(21);
        assert_eq!(activity.compiles[&key].msc, 2);
        activity.compile(compile);
        assert_eq!(activity.compiles[&key].msc, 2);
        activity.renderer(
            RendererActivity {
                context: 21,
                kind: RendererActivityKind::Created,
                name: "other.exe".into(),
                ring: 0,
                fence: 0,
                command: 0,
            },
            now,
        );
        begin.operation = 2;
        activity.pipeline(begin, now);
        activity.compile(compile);
        assert_eq!(activity.compiles[&key].msc, 2);
        assert_eq!(activity.compiles[&(42, 21, "other.exe".into())].msc, 2);
    }

    #[test]
    fn hidden_card_stays_hidden_for_its_burst_and_returns_for_the_next() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        activity.pipeline(event(21, 1, true), now);
        let shown = now + Duration::from_secs(3);
        assert!(activity.card_notice(shown).is_some());
        activity.hide_card(shown);
        assert!(activity.card_notice(shown).is_none());
        // The subtitle keeps reporting progress for the hidden burst.
        assert!(activity.notice(shown).unwrap().contains("2 in progress"));
        activity.pipeline(event(21, 2, true), shown + Duration::from_secs(1));
        assert!(
            activity
                .card_notice(shown + Duration::from_secs(4))
                .is_none()
        );
        activity.pipeline(event(21, 1, false), shown + Duration::from_secs(5));
        activity.pipeline(event(21, 2, false), shown + Duration::from_secs(5));
        // After a quiet gap, a new burst shows the card again.
        let later = shown + Duration::from_secs(10);
        activity.pipeline(event(21, 3, true), later);
        assert!(
            activity
                .card_notice(later + Duration::from_secs(3))
                .is_some()
        );
    }

    #[test]
    fn continuous_short_compiles_show_notice_even_when_no_call_lasts_two_seconds() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        for operation in 1..=4 {
            let at = now + Duration::from_millis(operation * 750);
            activity.pipeline(event(21, operation, true), at);
            activity.pipeline(event(21, operation, false), at + Duration::from_millis(20));
        }
        assert!(
            activity
                .notice(now + Duration::from_millis(3100))
                .unwrap()
                .contains("8 shaders ready")
        );
        assert!(activity.notice(now + Duration::from_secs(6)).is_none());
    }

    #[test]
    fn parallel_counts_deduplicate_and_clear_after_last_compile() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        activity.pipeline(event(21, 1, true), now);
        activity.pipeline(event(21, 2, true), now);
        activity.pipeline(event(21, 2, true), now);
        assert!(activity.notice(now).is_none());
        assert!(
            activity
                .notice(now + Duration::from_secs(3))
                .unwrap()
                .contains("4 in progress")
        );
        activity.pipeline(event(21, 1, false), now);
        activity.pipeline(event(21, 1, false), now);
        assert!(
            activity
                .notice(now + Duration::from_secs(3))
                .unwrap()
                .contains("2 shaders ready, 2 in progress")
        );
        activity.pipeline(event(21, 2, false), now);
        assert_eq!(activity.contexts[&21].host_ns, 246);
        assert!(activity.notice(now + Duration::from_secs(3)).is_none());
    }

    #[test]
    fn a_frame_hides_notice_but_new_stall_is_visible_and_loss_clears_it() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        activity.renderer(
            RendererActivity {
                context: 21,
                kind: RendererActivityKind::Created,
                name: "Detroit.exe".into(),
                ring: 0,
                fence: 0,
                command: 0,
            },
            now,
        );
        activity.pipeline(event(21, 1, true), now);
        activity.app_frame("labwc", now + Duration::from_secs(3));
        assert!(activity.notice(now + Duration::from_secs(3)).is_some());
        activity.app_frame("Detroit.exe", now + Duration::from_secs(3));
        assert!(activity.notice(now + Duration::from_secs(3)).is_none());
        assert!(
            activity
                .notice(now + Duration::from_secs(40))
                .unwrap()
                .contains("no progress for")
        );
        activity.lost(21);
        assert!(activity.notice(now + Duration::from_secs(40)).is_none());
    }

    #[test]
    fn no_activity_and_no_frames_is_a_wait_notice_not_a_compile_notice() {
        let mut activity = ShaderActivity::default();
        let now = Instant::now();
        let mut wait = RendererActivity {
            context: 21,
            kind: RendererActivityKind::Waiting,
            name: String::new(),
            ring: 1,
            fence: 98,
            command: 0x207,
        };
        activity.renderer(wait.clone(), now);
        assert!(activity.notice(now + Duration::from_secs(29)).is_none());
        assert!(
            activity
                .notice(now + Duration::from_secs(31))
                .unwrap()
                .contains("no progress for")
        );
        wait.kind = RendererActivityKind::Resumed;
        activity.renderer(wait, now + Duration::from_secs(32));
        assert!(activity.notice(now + Duration::from_secs(90)).is_none());
    }
}
