//! Host CPU, energy and memory of Limen's processes, and the Mac's GPU busy
//! share, sampled once per telemetry poll. No I/O beyond `proc_pid_rusage`,
//! `proc_listchildpids` and one `IORegistry` property read.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    Home,
    Vmm,
    /// Renderer server and workers, and anything else under the VMM.
    Renderer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProcessSample {
    pub pid: i32,
    pub role: Role,
    /// `ri_proc_start_abstime`; with the pid, identifies one process.
    pub started: u64,
    pub cpu_ns: u64,
    pub energy_nj: u64,
    pub footprint: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HostSample {
    pub processes: Vec<ProcessSample>,
    pub gpu_busy_percent: Option<u32>,
}

#[repr(C)]
struct RusageV6 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wkups: u64,
    interrupt_wkups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    proc_start_abstime: u64,
    rest: [u64; 47],
}
const ENERGY_NJ: usize = 40 - 9; // ri_energy_nj, counted from ri_proc_exit_abstime
const RUSAGE_INFO_V6: i32 = 6;

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageV6) -> i32;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
    fn mach_absolute_time() -> u64;
}

fn timebase() -> (u64, u64) {
    let mut info = Timebase { numer: 0, denom: 0 };
    // SAFETY: plain out-parameter.
    if unsafe { mach_timebase_info(&raw mut info) } != 0 || info.denom == 0 {
        return (1, 1);
    }
    (u64::from(info.numer), u64::from(info.denom))
}

fn rusage(pid: i32, role: Role, (numer, denom): (u64, u64)) -> Option<ProcessSample> {
    let mut usage = std::mem::MaybeUninit::<RusageV6>::zeroed();
    // SAFETY: the buffer is a zeroed rusage_info_v6.
    if unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V6, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: zero-initialised and filled by the kernel on success.
    let usage = unsafe { usage.assume_init() };
    let ticks = u128::from(usage.user_time.saturating_add(usage.system_time));
    Some(ProcessSample {
        pid,
        role,
        started: usage.proc_start_abstime,
        cpu_ns: u64::try_from(ticks * u128::from(numer) / u128::from(denom)).unwrap_or(u64::MAX),
        energy_nj: usage.rest[ENERGY_NJ],
        footprint: usage.phys_footprint,
    })
}

fn children(pid: i32) -> Vec<i32> {
    let mut pids = vec![0_i32; 256];
    let bytes = i32::try_from(pids.len() * std::mem::size_of::<i32>()).unwrap_or(i32::MAX);
    // SAFETY: the buffer holds `bytes` bytes of pid_t.
    let count = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), bytes) };
    let count = usize::try_from(count).unwrap_or(0).min(pids.len());
    pids.truncate(count);
    pids.retain(|p| *p > 0);
    pids
}

/// Home itself, the VMM and every process below it (render server, its
/// per-context workers and their helpers), at most 256.
pub(crate) fn sample(vmm: Option<i32>) -> HostSample {
    let base = timebase();
    let mut processes = Vec::new();
    // SAFETY: getpid has no preconditions.
    if let Some(home) = rusage(unsafe { libc::getpid() }, Role::Home, base) {
        processes.push(home);
    }
    if let Some(vmm) = vmm.filter(|p| *p > 0) {
        if let Some(sample) = rusage(vmm, Role::Vmm, base) {
            processes.push(sample);
        }
        let mut seen = BTreeSet::from([vmm]);
        let mut pending = children(vmm);
        while let Some(pid) = pending.pop() {
            if seen.len() >= 256 || !seen.insert(pid) {
                continue;
            }
            if let Some(sample) = rusage(pid, Role::Renderer, base) {
                processes.push(sample);
            }
            pending.extend(children(pid));
        }
    }
    HostSample {
        processes,
        gpu_busy_percent: crate::telemetry_gpu::busy_percent(),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Totals {
    cpu_ns: u64,
    energy_nj: u64,
    peak_footprint: u64,
}

/// One session's share of the samples: counters from the processes' state
/// when the session started (or from their start, when they started later).
#[derive(Debug, Default)]
pub(crate) struct LoadAccumulator {
    /// Session start in the processes' `ri_proc_start_abstime` clock.
    started: Option<u64>,
    last: BTreeMap<(i32, u64), (u64, u64)>,
    roles: BTreeMap<Role, Totals>,
    game: Totals,
    samples: u32,
    gpu_sum: u64,
    gpu_samples: u32,
    gpu_max: u32,
}

fn now_abstime() -> u64 {
    // SAFETY: no preconditions.
    unsafe { mach_absolute_time() }
}

impl LoadAccumulator {
    /// `game` lists renderer workers that serve this session's game.
    pub fn observe(&mut self, sample: &HostSample, game: &BTreeSet<i32>) {
        let started = *self.started.get_or_insert_with(now_abstime);
        let mut footprints: BTreeMap<Role, u64> = BTreeMap::new();
        let mut game_footprint = 0_u64;
        for process in &sample.processes {
            let key = (process.pid, process.started);
            let (cpu, energy) = match self.last.get(&key) {
                Some((cpu, energy)) => (
                    process.cpu_ns.saturating_sub(*cpu),
                    process.energy_nj.saturating_sub(*energy),
                ),
                // A process that started during the session counts in full;
                // an older one counts from now.
                None if process.started >= started => (process.cpu_ns, process.energy_nj),
                None => (0, 0),
            };
            self.last.insert(key, (process.cpu_ns, process.energy_nj));
            let totals = self.roles.entry(process.role).or_default();
            totals.cpu_ns = totals.cpu_ns.saturating_add(cpu);
            totals.energy_nj = totals.energy_nj.saturating_add(energy);
            *footprints.entry(process.role).or_default() += process.footprint;
            if game.contains(&process.pid) {
                self.game.cpu_ns = self.game.cpu_ns.saturating_add(cpu);
                self.game.energy_nj = self.game.energy_nj.saturating_add(energy);
                game_footprint += process.footprint;
            }
        }
        let live: BTreeSet<_> = sample
            .processes
            .iter()
            .map(|p| (p.pid, p.started))
            .collect();
        self.last.retain(|key, _| live.contains(key));
        for (role, footprint) in footprints {
            let totals = self.roles.entry(role).or_default();
            totals.peak_footprint = totals.peak_footprint.max(footprint);
        }
        self.game.peak_footprint = self.game.peak_footprint.max(game_footprint);
        self.samples = self.samples.saturating_add(1);
        if let Some(busy) = sample.gpu_busy_percent {
            self.gpu_sum += u64::from(busy);
            self.gpu_samples += 1;
            self.gpu_max = self.gpu_max.max(busy);
        }
    }

    /// Averages over `seconds` of the session; None before two samples.
    pub fn summary(
        &self,
        seconds: u64,
        saw_game_worker: bool,
    ) -> Option<crate::telemetry::LoadSummary> {
        if self.samples < 2 || seconds == 0 {
            return None;
        }
        let percent = |ns: u64| u32::try_from(ns / 10_000_000 / seconds).ok();
        let power = |nj: u64| u32::try_from(nj / 1_000_000 / seconds).ok();
        let mib = |bytes: u64| u32::try_from(bytes >> 20).ok();
        let role = |role| self.roles.get(&role).copied();
        let limen_energy: u64 = self.roles.values().map(|t| t.energy_nj).sum();
        Some(crate::telemetry::LoadSummary {
            sampled_seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
            home_cpu_percent: role(Role::Home).and_then(|t| percent(t.cpu_ns)),
            vmm_cpu_percent: role(Role::Vmm).and_then(|t| percent(t.cpu_ns)),
            renderer_cpu_percent: role(Role::Renderer).and_then(|t| percent(t.cpu_ns)),
            game_renderer_cpu_percent: saw_game_worker.then(|| percent(self.game.cpu_ns)).flatten(),
            limen_power_mw: (!self.roles.is_empty())
                .then(|| power(limen_energy))
                .flatten(),
            game_renderer_power_mw: saw_game_worker
                .then(|| power(self.game.energy_nj))
                .flatten(),
            home_memory_mb: role(Role::Home).and_then(|t| mib(t.peak_footprint)),
            vmm_memory_mb: role(Role::Vmm).and_then(|t| mib(t.peak_footprint)),
            renderer_memory_mb: role(Role::Renderer).and_then(|t| mib(t.peak_footprint)),
            mac_gpu_busy_percent: (self.gpu_samples > 0)
                .then(|| u32::try_from(self.gpu_sum / u64::from(self.gpu_samples)).ok())
                .flatten(),
            mac_gpu_busy_max_percent: (self.gpu_samples > 0).then_some(self.gpu_max),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rusage_offsets_match_the_sdk_layout() {
        // After the uuid, ri_proc_start_abstime is u64 field 8 and
        // ri_energy_nj field 40 of 56 in rusage_info_v6.
        assert_eq!(
            std::mem::offset_of!(RusageV6, proc_start_abstime),
            16 + 8 * 8
        );
        assert_eq!(
            std::mem::offset_of!(RusageV6, rest) + 8 * ENERGY_NJ,
            16 + 8 * 40
        );
        assert_eq!(std::mem::size_of::<RusageV6>(), 16 + 8 * 56);
    }

    #[test]
    fn own_process_is_sampled() {
        let sample = sample(None);
        let home = sample
            .processes
            .iter()
            .find(|p| p.role == Role::Home)
            .unwrap();
        assert!(home.cpu_ns > 0 && home.footprint > 0 && home.started > 0);
    }

    fn process(pid: i32, role: Role, started: u64, cpu_ms: u64, mib: u64) -> ProcessSample {
        ProcessSample {
            pid,
            role,
            started,
            cpu_ns: cpu_ms * 1_000_000,
            energy_nj: cpu_ms * 2_000_000,
            footprint: mib << 20,
        }
    }

    #[test]
    fn older_processes_count_from_the_session_start_and_new_ones_in_full() {
        let mut load = LoadAccumulator {
            started: Some(1000),
            ..Default::default()
        };
        let game = BTreeSet::from([30]);
        let first = HostSample {
            processes: vec![
                process(10, Role::Home, 5, 9_000, 100),
                process(20, Role::Vmm, 5, 50_000, 4000),
            ],
            gpu_busy_percent: Some(40),
        };
        load.observe(&first, &game);
        let second = HostSample {
            processes: vec![
                process(10, Role::Home, 5, 9_500, 120),
                process(20, Role::Vmm, 5, 60_000, 4100),
                process(30, Role::Renderer, 2000, 1_500, 300),
                process(31, Role::Renderer, 500, 7_000, 50),
            ],
            gpu_busy_percent: Some(80),
        };
        load.observe(&second, &game);
        let summary = load.summary(2, true).unwrap();
        assert_eq!(summary.home_cpu_percent, Some(25));
        assert_eq!(summary.vmm_cpu_percent, Some(500));
        assert_eq!(summary.renderer_cpu_percent, Some(75));
        assert_eq!(summary.game_renderer_cpu_percent, Some(75));
        assert_eq!(summary.home_memory_mb, Some(120));
        assert_eq!(summary.renderer_memory_mb, Some(350));
        assert_eq!(summary.mac_gpu_busy_percent, Some(60));
        assert_eq!(summary.mac_gpu_busy_max_percent, Some(80));
        assert_eq!(summary.limen_power_mw, Some(12_000));
        assert_eq!(
            load.summary(2, false).unwrap().game_renderer_cpu_percent,
            None
        );
    }
}
