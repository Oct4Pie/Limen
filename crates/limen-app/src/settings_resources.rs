//! Host inventory and independent Settings resource limits.

use anyhow::Result;

#[derive(Debug, Clone, Copy)]
pub(crate) struct HostResources {
    pub cores: usize,
    pub memory_mib: u64,
}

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
            "Could not read Mac hardware capacity"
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
}
