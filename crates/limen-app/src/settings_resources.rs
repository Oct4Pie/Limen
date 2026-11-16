//! Host inventory and independent Settings resource limits.

use anyhow::Result;

#[derive(Debug, Clone, Copy)]
pub(crate) struct HostResources {
    pub cores: usize,
    pub memory_mib: u64,
}

/// Base Apple chips have 8 (4 fast + 4 efficiency) or 10 (4 + 6) cores; Pro
/// and Max chips have more.
const BASE_CHIP_MAX_CORES: usize = 10;

impl HostResources {
    /// Physical inventory, never current free RAM or a performance recommendation.
    /// Inventory failures are errors; no guessed host capacity is substituted.
    #[cfg(target_os = "macos")]
    pub fn detect() -> Result<Self> {
        let info = objc2_foundation::NSProcessInfo::processInfo();
        let host = Self {
            cores: info.processorCount(),
            memory_mib: info.physicalMemory() / (1024 * 1024),
        };
        anyhow::ensure!(
            host.cores > 0 && host.memory_mib > 0,
            "Limen couldn’t read this Mac’s CPU and memory."
        );
        Ok(host)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn detect() -> Result<Self> {
        use anyhow::Context;
        let memory = std::fs::read_to_string("/proc/meminfo")?;
        let kib = memory
            .lines()
            .find_map(|line| {
                line.strip_prefix("MemTotal:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .context("Could not read host physical memory")?;
        Ok(Self {
            cores: std::thread::available_parallelism()?.get(),
            memory_mib: kib / 1024,
        })
    }

    /// Leave two cores to macOS (one guest core on hosts with <=2 cores).
    /// The preferences/VMM contract currently supports at most 64 vCPUs.
    pub fn max_cpus(self) -> u32 {
        u32::try_from(self.cores.saturating_sub(2).clamp(1, 64)).expect("at most 64 cores")
    }

    /// Leave max(4 GiB, ceil(25% physical RAM)) to macOS. Round down to
    /// whole MiB; don't raise the limit to make an unchanged default fit.
    pub fn max_memory_mib(self) -> u32 {
        let reserved = 4096.max(self.memory_mib.div_ceil(4));
        u32::try_from(self.memory_mib.saturating_sub(reserved)).unwrap_or(u32::MAX)
    }

    /// First-launch vCPUs: the limit above, capped at 8. Apple's core tiers
    /// differ by generation (M5 Pro/Max have no efficiency tier), so count
    /// all cores rather than one performance level. Base chips (M1-M5, at
    /// most 10 cores) have four fast cores: 4 vCPUs used about 35% less Mac
    /// CPU than 8 at nearly the same DX12 frame rate, leaving the fast
    /// cores to macOS and the renderer.
    pub fn default_cpus(self) -> u8 {
        let cap = if self.cores <= BASE_CHIP_MAX_CORES {
            4
        } else {
            8
        };
        u8::try_from(self.max_cpus().min(cap)).expect("at most 8")
    }

    /// First-launch memory: half of physical RAM in whole GiB, kept within
    /// 8-16 GiB and never above the limit above.
    pub fn default_memory_mib(self) -> u32 {
        let half = u32::try_from(self.memory_mib / 2 / 1024 * 1024).unwrap_or(u32::MAX);
        half.clamp(8192, 16_384)
            .min(self.max_memory_mib())
            .max(1024)
    }
}

/// Include any valid saved value exactly, even a nonstandard memory size.
/// Invalid saved values get their own selected warning row, never a default.
pub(crate) fn choices(
    mut values: Vec<u32>,
    saved: u32,
    invalid: Option<&str>,
) -> (Vec<String>, Vec<u32>, usize) {
    if invalid.is_none() && !values.contains(&saved) {
        values.push(saved);
        values.sort_unstable();
    }
    let mut labels: Vec<_> = values.iter().map(ToString::to_string).collect();
    let selected = if let Some(raw) = invalid {
        labels.push(format!("Saved: {raw} — choose a valid value"));
        values.len()
    } else {
        values
            .iter()
            .position(|value| *value == saved)
            .expect("saved choice included")
    };
    (labels, values, selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_reserve_host_headroom_and_respect_schema_limits() {
        for (cores, memory_mib, max_cpus, max_memory) in [
            (1, 4096, 1, 0),
            (2, 8192, 1, 4096),
            (4, 8192, 2, 4096),
            (8, 16384, 6, 12288),
            (16, 65536, 14, 49152),
            (100, 65537, 64, 49152),
        ] {
            let host = HostResources { cores, memory_mib };
            assert_eq!(host.max_cpus(), max_cpus);
            assert_eq!(host.max_memory_mib(), max_memory);
            assert!(u64::from(max_memory) <= memory_mib);
        }
    }

    #[test]
    fn first_launch_defaults_scale_with_the_mac_within_its_limits() {
        // 8 GB M1 Air, 16 GB M2, 24 GB M3, 16 GB M4/M5, 36 GB M3 Pro,
        // 128 GB M5 Max.
        for (cores, memory_mib, cpus, memory) in [
            (8, 8192, 4, 4096),
            (8, 16_384, 4, 8192),
            (8, 24_576, 4, 12_288),
            (10, 16_384, 4, 8192),
            (12, 36_864, 8, 16_384),
            (18, 131_072, 8, 16_384),
        ] {
            let host = HostResources { cores, memory_mib };
            assert_eq!(
                (host.default_cpus(), host.default_memory_mib()),
                (cpus, memory)
            );
            assert!(u32::from(host.default_cpus()) <= host.max_cpus());
            assert!(host.default_memory_mib() <= host.max_memory_mib());
        }
    }
}
