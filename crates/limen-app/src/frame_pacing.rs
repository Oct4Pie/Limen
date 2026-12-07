//! Home presentation pacing for capped guests.
//!
//! Home commits each guest frame when its poll picks it up. Core Animation
//! shows a commit about two refreshes later, at the first vblank whose latch
//! it made. The guest cadence, Home's poll timer and the Mac refresh share one
//! clock, so their phase is fixed for a whole session. When commits land near
//! a latch edge, small jitter alternates 1- and 3-refresh intervals at an
//! unchanged mean rate (9-19% of intervals for a 60 fps game on a 120 Hz
//! display in about a third of boots).
//!
//! The pacer gives each frame a target vblank no earlier than the previous
//! target plus the content cadence. A late frame moves the grid later; it
//! moves back once `PULL_IN_FRAMES` frames in a row could make the earlier
//! vblank with `PULL_IN_MARGIN` to spare, so commits at a latch edge stay on
//! the later grid and a single late frame costs only a few frames.
//! Hold time stays at most one refresh, except briefly while a backlog drains.
//! Uncapped content, and content at the refresh rate or faster, is presented
//! immediately as before.

// Vblank indices and frame counts stay far below 2^52.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

/// Frames used to measure the content cadence.
const CADENCE_WINDOW: usize = 33;
/// Minimum intervals before pacing engages.
const CADENCE_MIN_INTERVALS: usize = 16;
/// Allows content measured slightly faster than a whole refresh multiple.
const CADENCE_TOLERANCE: f64 = 0.15;
/// Consecutive frames that could make an earlier vblank with this much time
/// to spare before the grid moves earlier.
const PULL_IN_FRAMES: u32 = 8;
const PULL_IN_MARGIN: f64 = 0.002;
/// Frames on target before the latch estimate relaxes by `LATCH_DECAY`.
const LATCH_DECAY_FRAMES: u32 = 120;
const LATCH_DECAY: f64 = 0.000_25;
/// Margin added above a commit-to-vblank lead that missed its target.
const LATCH_MARGIN: f64 = 0.000_5;
/// `presentDrawable:atTime:` shows a drawable this many refreshes after the
/// first vblank at or after the requested time (1 on macOS 27). Learned from
/// presented times.
const INITIAL_PRESENT_DELAY: i64 = 1;
const DELAY_WINDOW: usize = 8;
/// Paced frames per miss check. Only frames committed a refresh or more
/// before their latch count, so a game's own stutter doesn't. Half of them
/// missing in `MISS_STRIKES` windows in a row turns pacing off.
const MISS_WINDOW: u32 = 64;
const MISS_LIMIT: u32 = 32;
const MISS_STRIKES: u32 = 3;
/// About 6% of recent presentations off the grid means variable refresh.
const OFF_GRID_DECAY: f64 = 63.0 / 64.0;
const OFF_GRID_LIMIT: f64 = 4.0;

/// `LIMEN_HOME_PACING=off` (or `0`) restores present-on-arrival and the
/// guest-rate poll timer.
#[must_use]
pub fn enabled(value: Option<&str>) -> bool {
    !matches!(value, Some("0" | "off"))
}

/// Bookkeeping for one committed frame, returned to `presented`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacedFrame {
    commit_at: f64,
    target: Option<i64>,
    delay: i64,
    shift_at_commit: i64,
    epoch: u64,
}

impl PacedFrame {
    /// Host time to pass to `presentDrawable:atTime:`, if the frame is paced.
    #[must_use]
    pub fn present_at(&self, pacer: &FramePacer) -> Option<f64> {
        let period = pacer.period?;
        let reference = pacer.reference?;
        let target = self.target?;
        if self.epoch != pacer.epoch {
            return None;
        }
        // Slightly early selects the vblank under either nearest or
        // first-after semantics.
        Some(reference + (target - self.delay) as f64 * period - (period / 4.0).min(0.001))
    }
}

#[derive(Debug)]
pub struct FramePacer {
    period: Option<f64>,
    /// A recent presented time; vblanks are `reference + k * period`.
    reference: Option<f64>,
    /// Estimated commit-to-vblank lead Core Animation needs.
    latch: f64,
    commits: std::collections::VecDeque<f64>,
    last_target: Option<i64>,
    slack_run: u32,
    on_target_run: u32,
    /// Total vblanks the grid moved after reported misses.
    shift: i64,
    /// Changes when the display or grid is reset; stale frames are ignored.
    epoch: u64,
    /// Decaying count of presentations off the refresh grid. Variable
    /// refresh has no fixed grid, so pacing stays off there.
    off_grid: f64,
    /// Refreshes between the requested vblank and the shown one.
    delay: i64,
    delays: std::collections::VecDeque<i64>,
    checked: u32,
    misses: u32,
    strikes: u32,
    /// Set when paced frames keep missing; pacing stays off for this display.
    failed: bool,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new()
    }
}

impl FramePacer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            period: None,
            reference: None,
            latch: 0.0,
            commits: std::collections::VecDeque::with_capacity(CADENCE_WINDOW),
            last_target: None,
            slack_run: 0,
            on_target_run: 0,
            shift: 0,
            epoch: 0,
            off_grid: 0.0,
            delay: INITIAL_PRESENT_DELAY,
            delays: std::collections::VecDeque::with_capacity(DELAY_WINDOW),
            checked: 0,
            misses: 0,
            strikes: 0,
            failed: false,
        }
    }

    /// Set the display refresh interval in seconds. A changed display resets
    /// the grid and the latch estimate.
    pub fn set_refresh_interval(&mut self, period: f64) {
        if !(period.is_finite() && period > 0.001) {
            return;
        }
        if self
            .period
            .is_some_and(|current| (current - period).abs() <= current * 0.01)
        {
            return;
        }
        self.period = Some(period);
        self.latch = 2.0 * period;
        self.reference = None;
        self.off_grid = 0.0;
        self.delay = INITIAL_PRESENT_DELAY;
        self.delays.clear();
        self.checked = 0;
        self.misses = 0;
        self.strikes = 0;
        self.failed = false;
        self.reset_grid();
    }

    /// True once paced frames kept missing their targets on this display.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Forget the grid, for example after the layer was hidden or resized.
    pub fn reset(&mut self) {
        self.commits.clear();
        self.reset_grid();
    }

    fn reset_grid(&mut self) {
        self.last_target = None;
        self.slack_run = 0;
        self.on_target_run = 0;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Whole refreshes per content frame, or 0 when not measurable. Intervals
    /// over three times the median are hitches and do not count.
    fn cadence(&self, period: f64) -> i64 {
        if self.commits.len() <= CADENCE_MIN_INTERVALS {
            return 0;
        }
        let mut intervals: Vec<f64> = self
            .commits
            .iter()
            .zip(self.commits.iter().skip(1))
            .map(|(a, b)| b - a)
            .collect();
        intervals.sort_by(f64::total_cmp);
        let median = intervals[intervals.len() / 2];
        let kept: Vec<f64> = intervals
            .into_iter()
            .filter(|interval| *interval <= 3.0 * median)
            .collect();
        if kept.len() < CADENCE_MIN_INTERVALS {
            return 0;
        }
        let mean = kept.iter().sum::<f64>() / kept.len() as f64;
        (mean / period + CADENCE_TOLERANCE).floor() as i64
    }

    fn vblank_at_or_after(reference: f64, period: f64, time: f64) -> i64 {
        ((time - reference) / period - 1e-6).ceil() as i64
    }

    fn vblank_time(reference: f64, period: f64, index: i64) -> f64 {
        reference + index as f64 * period
    }

    /// Plan a frame committed at `commit_at` (`CACurrentMediaTime`).
    pub fn plan(&mut self, commit_at: f64) -> PacedFrame {
        if self.commits.len() == CADENCE_WINDOW {
            self.commits.pop_front();
        }
        self.commits.push_back(commit_at);
        let (shift_at_commit, epoch, delay) = (self.shift, self.epoch, self.delay);
        let frame = |target| PacedFrame {
            commit_at,
            target,
            delay,
            shift_at_commit,
            epoch,
        };
        let (Some(period), Some(reference)) = (self.period, self.reference) else {
            return frame(None);
        };
        let cadence = self.cadence(period);
        if cadence < 2 || self.off_grid > OFF_GRID_LIMIT || self.failed {
            // Refresh-rate or faster content: Core Animation's FIFO already
            // keeps one frame per refresh.
            self.last_target = None;
            self.slack_run = 0;
            return frame(None);
        }
        let earliest = Self::vblank_at_or_after(reference, period, commit_at + self.latch);
        let target = match self.last_target {
            None => earliest,
            Some(last) => {
                let next = last + cadence;
                let target = if earliest > next {
                    self.slack_run = 0;
                    earliest
                } else {
                    match next - earliest {
                        0 => {
                            self.slack_run = 0;
                            next
                        }
                        1 => {
                            let spare = Self::vblank_time(reference, period, earliest)
                                - commit_at
                                - self.latch;
                            self.slack_run = if spare >= PULL_IN_MARGIN.min(period / 4.0) {
                                self.slack_run + 1
                            } else {
                                0
                            };
                            if self.slack_run >= PULL_IN_FRAMES {
                                self.slack_run = 0;
                                earliest
                            } else {
                                next
                            }
                        }
                        // A backlog after a hitch: keep one refresh of slack.
                        _ => {
                            self.slack_run = 0;
                            earliest + 1
                        }
                    }
                };
                target.max(last + 1)
            }
        };
        self.last_target = Some(target);
        frame(Some(target))
    }

    /// Report a frame's Metal presented time; zero means it was not shown.
    pub fn presented(&mut self, frame: &PacedFrame, presented_at: f64) {
        let Some(period) = self.period else {
            return;
        };
        if !(presented_at.is_finite() && presented_at > 0.0) {
            return;
        }
        let Some(reference) = self.reference else {
            self.reference = Some(presented_at);
            return;
        };
        // Index on the grid. Track slow drift; re-anchor on a jump. Variable
        // refresh keeps jumping, which turns pacing off.
        let shown = ((presented_at - reference) / period).round() as i64;
        let residual = presented_at - reference - shown as f64 * period;
        let jumped = residual.abs() > period / 10.0;
        self.off_grid = self.off_grid * OFF_GRID_DECAY + if jumped { 1.0 } else { 0.0 };
        self.reference = Some(if jumped {
            reference + residual
        } else {
            reference + residual / 8.0
        });
        let (Some(target), true) = (frame.target, frame.epoch == self.epoch) else {
            return;
        };
        // Learn the present delay first: a shorter one is proven by one
        // frame, a longer one by a full window.
        let observed = shown - (target - frame.delay);
        if self.delays.len() == DELAY_WINDOW {
            self.delays.pop_front();
        }
        self.delays.push_back(observed);
        let floor = self.delays.iter().copied().min().unwrap_or(observed);
        if observed < self.delay || (self.delays.len() == DELAY_WINDOW && floor > self.delay) {
            self.delay = floor.clamp(0, 3);
            self.delays.clear();
            self.reset_grid();
            return;
        }
        if self.delays.len() < DELAY_WINDOW || frame.delay != self.delay {
            return;
        }
        let missed = shown - target;
        let lead = reference + target as f64 * period - frame.commit_at;
        if lead >= self.latch + period {
            self.checked += 1;
            self.misses += u32::from(missed > 0);
            if self.checked == MISS_WINDOW {
                self.strikes = if self.misses > MISS_LIMIT {
                    self.strikes + 1
                } else {
                    0
                };
                self.failed = self.strikes >= MISS_STRIKES;
                self.checked = 0;
                self.misses = 0;
            }
        }
        if missed > 0 {
            self.on_target_run = 0;
            // A miss far beyond the estimate is a stall, not the latch.
            if lead < self.latch + period / 2.0 {
                self.latch = (lead + LATCH_MARGIN).clamp(self.latch, 3.0 * period);
            }
            let already = self.shift - frame.shift_at_commit;
            let extra = missed - already;
            if extra > 0
                && let Some(last) = self.last_target.as_mut()
            {
                *last += extra;
                self.shift += extra;
            }
        } else {
            self.on_target_run += 1;
            if self.on_target_run >= LATCH_DECAY_FRAMES {
                self.on_target_run = 0;
                self.latch = (self.latch - LATCH_DECAY).max(period);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P120: f64 = 1.0 / 120.0;
    const P60: f64 = 1.0 / 60.0;

    /// Core Animation model: shown at the first vblank at or after both the
    /// requested time and the commit plus the true latch lead, after the
    /// previous frame.
    struct Display {
        period: f64,
        latch: f64,
        previous: Option<i64>,
    }

    /// `presentDrawable:atTime:` shows this many refreshes after the
    /// requested vblank.
    const CA_DELAY: i64 = 1;

    impl Display {
        fn show(&mut self, commit: f64, at: Option<f64>) -> f64 {
            self.show_with_delay(commit, at, CA_DELAY)
        }

        fn show_with_delay(&mut self, commit: f64, at: Option<f64>, delay: i64) -> f64 {
            let feasible = ((commit + self.latch) / self.period - 1e-9).ceil() as i64;
            let requested = at.map_or(i64::MIN, |at| {
                (at / self.period - 1e-9).ceil() as i64 + delay
            });
            let mut index = feasible.max(requested);
            if let Some(previous) = self.previous {
                index = index.max(previous + 1);
            }
            self.previous = Some(index);
            index as f64 * self.period
        }
    }

    struct Run {
        intervals: Vec<i64>,
        holds: Vec<f64>,
        paced: usize,
    }

    /// Feed commits through the pacer and display; feedback is delivered
    /// once a frame's presented time has passed.
    fn run(period: f64, latch: f64, commits: &[f64]) -> Run {
        run_with(period, latch, commits, |_| CA_DELAY).0
    }

    /// As `run`, with Core Animation's delay chosen per frame.
    fn run_with(
        period: f64,
        latch: f64,
        commits: &[f64],
        delay: impl Fn(usize) -> i64,
    ) -> (Run, FramePacer) {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(period);
        let mut display = Display {
            period,
            latch,
            previous: None,
        };
        let mut unpaced = Display {
            period,
            latch,
            previous: None,
        };
        let mut pending: Vec<(f64, PacedFrame)> = Vec::new();
        let mut shown = Vec::new();
        let mut holds = Vec::new();
        let mut paced_frames = 0;
        for (index, &commit) in commits.iter().enumerate() {
            pending.sort_by(|a, b| a.0.total_cmp(&b.0));
            while pending.first().is_some_and(|(at, _)| *at <= commit) {
                let (at, frame) = pending.remove(0);
                pacer.presented(&frame, at);
            }
            let frame = pacer.plan(commit);
            let at = frame.present_at(&pacer);
            paced_frames += usize::from(at.is_some());
            let time = display.show_with_delay(commit, at, delay(index));
            holds.push(time - unpaced.show(commit, None));
            shown.push(time);
            pending.push((time, frame));
        }
        let intervals = shown
            .windows(2)
            .map(|pair| ((pair[1] - pair[0]) / period).round() as i64)
            .collect();
        (
            Run {
                intervals,
                holds,
                paced: paced_frames,
            },
            pacer,
        )
    }

    /// Deterministic jitter in [-amplitude, amplitude].
    fn jitter(index: usize, amplitude: f64) -> f64 {
        let x = (index as u64)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((x >> 11) as f64 / (1_u64 << 53) as f64 * 2.0 - 1.0) * amplitude
    }

    fn capped(count: usize, interval: f64, phase: f64, amplitude: f64) -> Vec<f64> {
        (0..count)
            .map(|i| 10.0 + phase + i as f64 * interval + jitter(i, amplitude))
            .collect()
    }

    #[test]
    fn edge_phase_at_60_on_120_keeps_two_refresh_intervals() {
        // Commits straddle the latch edge by +-0.4 ms; presenting as soon as
        // possible gave 15% 1-refresh intervals here.
        let latch = 2.0 * P120 - 0.000_3;
        let commits = capped(3600, P60, 0.000_3, 0.000_4);
        let unpaced_short = {
            let mut display = Display {
                period: P120,
                latch,
                previous: None,
            };
            let shown: Vec<f64> = commits.iter().map(|c| display.show(*c, None)).collect();
            shown
                .windows(2)
                .filter(|pair| pair[1] - pair[0] < 1.5 * P120)
                .count()
        };
        assert!(
            unpaced_short > 500,
            "model reproduces the judder: {unpaced_short}"
        );
        let run = run(P120, latch, &commits);
        let settled = &run.intervals[100..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular intervals");
        assert!(run.holds.iter().all(|hold| *hold <= P120 + 1e-9));
    }

    #[test]
    fn any_phase_holds_at_most_one_refresh_and_stays_regular() {
        let latch = 2.0 * P120 - 0.000_3;
        for step in 0_u8..32 {
            let phase = f64::from(step) * P60 / 32.0;
            let run = run(P120, latch, &capped(1200, P60, phase, 0.000_8));
            let settled = &run.intervals[100..];
            let off = settled.iter().filter(|interval| **interval != 2).count();
            assert!(off <= settled.len() / 50, "phase {phase}: {off} irregular");
            let hold = run.holds[100..].iter().copied().fold(0.0, f64::max);
            assert!(hold <= P120 + 1e-9, "phase {phase}: hold {hold}");
        }
    }

    #[test]
    fn uncapped_and_refresh_rate_content_is_not_paced() {
        let latch = 2.0 * P120;
        assert_eq!(
            run(P120, latch, &capped(600, 1.0 / 200.0, 0.0, 0.0002)).paced,
            0
        );
        assert_eq!(run(P120, latch, &capped(600, P120, 0.0, 0.0002)).paced, 0);
        assert_eq!(
            run(P120, latch, &capped(600, 1.0 / 90.0, 0.0, 0.0002)).paced,
            0
        );
        // 60 fps on a 60 Hz display: one frame per refresh, unchanged.
        let run60 = run(P60, P60, &capped(600, P60, 0.004, 0.0005));
        assert_eq!(run60.paced, 0);
        assert!(run60.intervals[50..].iter().all(|interval| *interval == 1));
    }

    #[test]
    fn non_integer_cadence_is_not_slowed() {
        // 45 fps on 120 Hz needs a mix of 2- and 3-refresh intervals.
        let commits = capped(900, 1.0 / 45.0, 0.002, 0.0005);
        let run = run(P120, 2.0 * P120, &commits);
        assert!(run.paced > 800);
        let shown: i64 = run.intervals[100..].iter().sum();
        let expected = ((commits[commits.len() - 1] - commits[101]) / P120).round() as i64;
        assert!((shown - expected).abs() <= 3, "{shown} vs {expected}");
        assert!(run.holds[100..].iter().all(|hold| *hold <= P120 + 1e-9));
        assert!(run.intervals[100..].iter().all(|interval| *interval >= 2));
    }

    #[test]
    fn hitch_backlog_drains_and_cadence_ignores_it() {
        let mut commits = capped(1200, P60, 0.003, 0.0004);
        // One frame 60 ms late, the next four delivered right behind it.
        for (offset, commit) in commits[600..605].iter_mut().enumerate() {
            *commit = 10.003 + 604.0 * P60 + offset as f64 * 0.001;
        }
        let run = run(P120, 2.0 * P120, &commits);
        assert!(run.paced > 1100);
        let hold = run.holds[640..].iter().copied().fold(0.0, f64::max);
        assert!(hold <= P120 + 1e-9, "latency recovered: hold {hold}");
        let after = &run.intervals[640..];
        assert!(after.iter().all(|interval| *interval == 2));
    }

    #[test]
    fn slack_pulls_in_after_a_long_run() {
        // A one-refresh late burst moves the grid; clean frames afterwards
        // eventually move it back so latency does not stay one refresh high.
        let mut commits = capped(1200, P60, 0.004, 0.0002);
        commits[300] += P120 + 0.001;
        let run = run(P120, 2.0 * P120, &commits);
        let late_holds = run.holds[300 + PULL_IN_FRAMES as usize + 20..]
            .iter()
            .filter(|hold| **hold > 1e-9)
            .count();
        assert_eq!(late_holds, 0);
    }

    #[test]
    fn frequent_hitches_do_not_hold_the_grid_late() {
        // A frame 9 ms late every 20 frames; the rest have 2.5 ms to spare.
        let mut commits = capped(2400, P60, 0.0025, 0.0003);
        for commit in commits.iter_mut().skip(300).step_by(20) {
            *commit += 0.009;
        }
        let run = run(P120, 2.0 * P120 - 0.000_4, &commits);
        let held = run.holds[300..].iter().filter(|hold| **hold > 1e-9).count();
        assert!(held < (2400 - 300) / 4, "{held} frames held");
    }

    #[test]
    fn edge_commits_stay_on_the_later_grid() {
        // Commits within half a millisecond of the latch edge.
        let latch = 2.0 * P120;
        let commits = capped(2400, P60, latch - 2.0 * P120 + 0.000_1, 0.000_4);
        let run = run(P120, latch, &commits);
        let settled = &run.intervals[300..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular");
    }

    #[test]
    fn latch_estimate_learns_from_misses() {
        // True lead is 2.6 ms longer than the initial estimate.
        let latch = 2.0 * P120 + 0.002_6;
        let run = run(P120, latch, &capped(2400, P60, 0.001, 0.0008));
        let settled = &run.intervals[300..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular");
    }

    #[test]
    fn variable_refresh_turns_pacing_off() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let mut time = 10.0;
        let mut late_paced = 0;
        for index in 0..200 {
            let frame = pacer.plan(time);
            late_paced += usize::from(frame.present_at(&pacer).is_some() && index >= 100);
            // Presented 17.1 ms apart: not a whole number of 120 Hz refreshes.
            pacer.presented(&frame, time + 0.020);
            time += 0.017_1;
        }
        assert_eq!(late_paced, 0);
    }

    #[test]
    fn present_delay_is_learned() {
        let latch = 2.0 * P120 - 0.000_3;
        let commits = capped(1800, P60, 0.000_3, 0.000_4);
        for delay in [0, 2] {
            let (run, pacer) = run_with(P120, latch, &commits, |_| delay);
            assert_eq!(pacer.delay, delay);
            assert!(!pacer.failed());
            let settled = &run.intervals[300..];
            let off = settled.iter().filter(|interval| **interval != 2).count();
            assert!(off <= settled.len() / 100, "delay {delay}: {off} irregular");
        }
    }

    #[test]
    fn unreliable_presents_turn_pacing_off() {
        let commits = capped(1200, P60, 0.004, 0.0002);
        let (run, pacer) = run_with(P120, 2.0 * P120, &commits, |index| {
            [1, 2, 3, 1, 2][index % 5]
        });
        assert!(pacer.failed());
        assert!(run.paced < 600);
    }

    #[test]
    fn game_stutter_does_not_turn_pacing_off() {
        // Five seconds of a stuttering guest: every other frame 9 ms late.
        let mut commits = capped(1800, P60, 0.004, 0.0003);
        for (index, commit) in commits.iter_mut().enumerate().skip(600).take(300) {
            if index % 2 == 0 {
                *commit += 0.009;
            }
        }
        let (run, pacer) = run_with(P120, 2.0 * P120, &commits, |_| CA_DELAY);
        assert!(!pacer.failed());
        assert!(run.paced > 1700);
    }

    #[test]
    fn switch_defaults_on() {
        assert!(enabled(None));
        assert!(enabled(Some("1")));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("off")));
    }

    #[test]
    fn display_change_resets_the_grid() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let mut time = 10.0;
        for _ in 0..40 {
            let frame = pacer.plan(time);
            pacer.presented(&frame, (time / P120).ceil() * P120 + 2.0 * P120);
            time += P60;
        }
        let frame = pacer.plan(time);
        assert!(frame.present_at(&pacer).is_some());
        pacer.set_refresh_interval(P60);
        assert!(frame.present_at(&pacer).is_none());
        assert!(pacer.plan(time + P60).present_at(&pacer).is_none());
    }
}
