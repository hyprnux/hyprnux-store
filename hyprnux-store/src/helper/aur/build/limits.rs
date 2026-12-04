//! A container's resource limits (`docs/privileged-helper.md` section
//! 9.3): computed once per build from the machine, then fixed numbers in
//! every argv.

use std::io::Read;

/// The most memory a step gets.
pub const MEMORY_CAP: u64 = 8 << 30;
/// Less than this for a step (half the RAM) refuses the build
/// (`build_check`, `too_small`).
pub const MEMORY_FLOOR: u64 = 2 << 30;
/// `/proc/meminfo` is read whole up to this.
const MEMINFO_MAX: u64 = 64 * 1024;

/// The machine is too small to build on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("half the memory is below 2 GiB")]
pub struct TooSmall;

/// What the machine could not tell.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LimitsError {
    #[error("{0}")]
    TooSmall(#[from] TooSmall),
    #[error("/proc/meminfo: {0}")]
    Meminfo(String),
}

/// The numbers every container of one build gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    memory_max: u64,
    jobs: u32,
}

impl Limits {
    /// From the machine's memory (bytes) and online CPUs:
    /// `MemoryMax` = min(8 GiB, half the memory), refused below 2 GiB; the
    /// CPUs a build may use = online CPUs − 1, at least 1.
    pub fn compute(memory_total: u64, cpus: usize) -> Result<Self, TooSmall> {
        let memory_max = (memory_total / 2).min(MEMORY_CAP);
        if memory_max < MEMORY_FLOOR {
            return Err(TooSmall);
        }
        let jobs = u32::try_from(cpus.saturating_sub(1).max(1)).unwrap_or(u32::MAX);
        Ok(Self { memory_max, jobs })
    }

    /// The machine's: `MemTotal` from `/proc/meminfo` and the CPUs this
    /// process may run on.
    pub fn of_machine() -> Result<Self, LimitsError> {
        let memory = read_mem_total()?;
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Ok(Self::compute(memory, cpus)?)
    }

    pub fn memory_max(self) -> u64 {
        self.memory_max
    }

    /// `CPUQuota`, in percent.
    pub fn cpu_quota_percent(self) -> u64 {
        u64::from(self.jobs) * 100
    }

    /// `MAKEFLAGS=-j<jobs>`.
    pub fn jobs(self) -> u32 {
        self.jobs
    }
}

fn read_mem_total() -> Result<u64, LimitsError> {
    let error = |why: String| LimitsError::Meminfo(why);
    let file = std::fs::File::open("/proc/meminfo").map_err(|why| error(why.to_string()))?;
    let mut text = String::new();
    file.take(MEMINFO_MAX)
        .read_to_string(&mut text)
        .map_err(|why| error(why.to_string()))?;
    parse_mem_total(&text).ok_or_else(|| error("no MemTotal line".to_string()))
}

/// `MemTotal:   16318040 kB` in bytes.
pub fn parse_mem_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let mut words = line["MemTotal:".len()..].split_whitespace();
    let kib: u64 = words.next()?.parse().ok()?;
    (words.next()? == "kB" && words.next().is_none()).then_some(())?;
    kib.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn memory_is_half_the_ram_capped_at_8_gib_and_refused_below_2() {
        assert_eq!(Limits::compute(32 * GIB, 8).unwrap().memory_max(), 8 * GIB);
        assert_eq!(Limits::compute(16 * GIB, 8).unwrap().memory_max(), 8 * GIB);
        assert_eq!(Limits::compute(8 * GIB, 8).unwrap().memory_max(), 4 * GIB);
        assert_eq!(Limits::compute(4 * GIB, 8).unwrap().memory_max(), 2 * GIB);
        assert_eq!(Limits::compute(4 * GIB - 2, 8), Err(TooSmall));
        assert_eq!(Limits::compute(0, 8), Err(TooSmall));
    }

    #[test]
    fn the_cpu_quota_leaves_one_cpu_and_is_at_least_one() {
        let at = |cpus| Limits::compute(16 * GIB, cpus).unwrap();
        assert_eq!((at(8).cpu_quota_percent(), at(8).jobs()), (700, 7));
        assert_eq!((at(2).cpu_quota_percent(), at(2).jobs()), (100, 1));
        assert_eq!((at(1).cpu_quota_percent(), at(1).jobs()), (100, 1));
        assert_eq!((at(0).cpu_quota_percent(), at(0).jobs()), (100, 1));
    }

    #[test]
    fn the_machine_is_read_from_proc_meminfo() {
        match Limits::of_machine() {
            Ok(limits) => assert!((MEMORY_FLOOR..=MEMORY_CAP).contains(&limits.memory_max())),
            Err(LimitsError::TooSmall(TooSmall)) => {}
            Err(other) => panic!("{other}"),
        }
    }

    #[test]
    fn mem_total_is_read_in_kib_strictly() {
        let text = "MemFree: 1 kB\nMemTotal:       16318040 kB\nSwap: 2 kB\n";
        assert_eq!(parse_mem_total(text), Some(16_318_040 * 1024));
        for bad in [
            "",
            "MemTotal: 12\n",
            "MemTotal: 12 MB\n",
            "MemTotal: x kB\n",
            "MemTotal: 12 kB extra\n",
            "MemTotal: 99999999999999999999 kB\n",
        ] {
            assert_eq!(parse_mem_total(bad), None, "{bad:?}");
        }
    }
}
