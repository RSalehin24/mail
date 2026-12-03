//! The host's numbers for the Server page and the disk alert (00-INVENTORY 8.1): CPU ticks
//! from `/proc/stat`, memory from `/proc/meminfo`, space and inodes of the data directory.
//! A number that cannot be read is left out; the page shows it as unknown.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// Two CPU readings closer than this give no utilisation; the older one is reused.
const SAMPLE_MIN: Duration = Duration::from_secs(1);
/// Two readings further apart than this are too old to compare.
const SAMPLE_MAX: Duration = Duration::from_secs(3);

/// Space and inodes of the data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Disk {
    /// Bytes the server may still write.
    pub(crate) free: u64,
    /// The file system's size.
    pub(crate) total: u64,
    /// Bytes in use.
    pub(crate) used: u64,
    /// Bytes kept for root.
    pub(crate) reserved: u64,
    /// Inodes the server may still use.
    pub(crate) inodes_free: u64,
}

/// One reading of `/proc/stat`.
#[derive(Debug, Clone, Copy)]
struct CpuReading {
    total: u64,
    idle: u64,
    at: Instant,
    unix: f64,
}

/// The last CPU reading and the fields made from it.
#[derive(Debug)]
struct CpuSample {
    reading: CpuReading,
    fields: Map<String, Value>,
}

/// Reads the host's numbers, remembering the last CPU sample to compare against.
#[derive(Debug)]
pub(crate) struct HostProbe {
    data_directory: PathBuf,
    last: Mutex<Option<CpuSample>>,
}

impl HostProbe {
    pub(crate) fn new(data_directory: PathBuf) -> Self {
        Self {
            data_directory,
            last: Mutex::new(None),
        }
    }

    /// Space and inodes of the data directory.
    pub(crate) fn disk(&self) -> Option<Disk> {
        let stats = rustix::fs::statvfs(&self.data_directory).ok()?;
        let block = stats.f_frsize;
        Some(Disk {
            free: stats.f_bavail.saturating_mul(block),
            total: stats.f_blocks.saturating_mul(block),
            used: stats
                .f_blocks
                .saturating_sub(stats.f_bfree)
                .saturating_mul(block),
            reserved: stats
                .f_bfree
                .saturating_sub(stats.f_bavail)
                .saturating_mul(block),
            inodes_free: stats.f_favail,
        })
    }

    /// The CPU, memory and disk fields of the host summary at `unix` (seconds).
    pub(crate) fn numbers(&self, unix: f64) -> Map<String, Value> {
        let mut fields = Map::new();
        if let Some(cpu) = self.cpu(unix) {
            fields.extend(cpu);
        }
        if let Some((total, available)) = read("/proc/meminfo").as_deref().and_then(memory) {
            fields.insert("memory_total_bytes".into(), json!(total));
            fields.insert("memory_available_bytes".into(), json!(available));
        }
        if let Some(disk) = self.disk() {
            fields.insert("disk_free_bytes".into(), json!(disk.free));
            fields.insert("disk_total_bytes".into(), json!(disk.total));
            fields.insert("disk_used_bytes".into(), json!(disk.used));
            fields.insert("disk_reserved_bytes".into(), json!(disk.reserved));
            fields.insert("inodes_free".into(), json!(disk.inodes_free));
        }
        fields
    }

    /// CPU ticks, with the utilisation since the last reading when it is 1 to 3 s old. A
    /// sample younger than 1 s is given again whole, utilisation included (00-INVENTORY 8.1).
    fn cpu(&self, unix: f64) -> Option<Map<String, Value>> {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(sample) = last.as_ref()
            && now.duration_since(sample.reading.at) < SAMPLE_MIN
        {
            return Some(sample.fields.clone());
        }
        let (total, idle, logical) = cpu_ticks(&read("/proc/stat")?)?;
        let reading = CpuReading {
            total,
            idle,
            at: now,
            unix,
        };
        let mut fields = Map::new();
        fields.insert("cpu_total_ticks".into(), json!(total));
        fields.insert("cpu_idle_ticks".into(), json!(idle));
        fields.insert("cpu_logical_count".into(), json!(logical));
        if let Some(previous) = last.as_ref() {
            utilisation(&mut fields, (previous.reading, reading));
        }
        *last = Some(CpuSample {
            reading,
            fields: fields.clone(),
        });
        Some(fields)
    }
}

/// Adds the utilisation between two readings 1 to 3 s apart.
fn utilisation(fields: &mut Map<String, Value>, (before, after): (CpuReading, CpuReading)) {
    let interval = after.at.duration_since(before.at);
    let total = after.total.saturating_sub(before.total);
    if !(SAMPLE_MIN..=SAMPLE_MAX).contains(&interval) || total == 0 {
        return;
    }
    let busy = total.saturating_sub(after.idle.saturating_sub(before.idle));
    #[allow(clippy::cast_precision_loss)] // Tick counts over 3 s are far below 2^52.
    let percent = (busy as f64 / total as f64 * 1000.0).round() / 10.0;
    fields.insert("cpu_utilization_percent".into(), json!(percent));
    fields.insert(
        "cpu_sample_interval_seconds".into(),
        json!(interval.as_secs_f64()),
    );
    fields.insert("cpu_sampled_at".into(), json!(after.unix));
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Total and idle ticks of all CPUs, and how many there are, from `/proc/stat`.
fn cpu_ticks(stat: &str) -> Option<(u64, u64, usize)> {
    let summary = stat.lines().find(|line| line.starts_with("cpu "))?;
    let ticks: Vec<u64> = summary
        .split_whitespace()
        .skip(1)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    // user nice system idle iowait irq softirq steal; guest time is inside user already.
    let total = ticks.iter().take(8).sum();
    let idle = ticks.get(3)? + ticks.get(4).copied().unwrap_or(0);
    let logical = stat
        .lines()
        .filter(|line| {
            line.strip_prefix("cpu")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .count();
    Some((total, idle, logical))
}

/// `MemTotal` and `MemAvailable` in bytes.
fn memory(meminfo: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?.strip_prefix(':')?;
            let kib: u64 = rest.trim().strip_suffix("kB")?.trim().parse().ok()?;
            kib.checked_mul(1024)
        })
    };
    Some((field("MemTotal")?, field("MemAvailable")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_ticks_count_idle_and_waiting_as_idle() {
        let stat = "cpu  10 2 3 100 5 1 1 0 7 0\ncpu0 5 1 1 50 2 0 1 0 0 0\n\
                    cpu1 5 1 2 50 3 1 0 0 0 0\nintr 1\n";
        assert_eq!(cpu_ticks(stat), Some((122, 105, 2)));
        assert_eq!(cpu_ticks("intr 1\n"), None);
        assert_eq!(cpu_ticks("cpu  1 x\n"), None);
    }

    #[test]
    fn memory_is_read_in_bytes() {
        let meminfo = "MemTotal:        1000 kB\nMemFree: 10 kB\nMemAvailable:     500 kB\n";
        assert_eq!(memory(meminfo), Some((1_024_000, 512_000)));
        assert_eq!(memory("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn utilisation_needs_readings_one_to_three_seconds_apart() {
        let start = Instant::now();
        let reading = |total, idle, after| CpuReading {
            total,
            idle,
            at: start + Duration::from_millis(after),
            unix: 0.0,
        };
        let mut fields = Map::new();
        utilisation(&mut fields, (reading(100, 50, 0), reading(200, 125, 1500)));
        assert_eq!(fields.get("cpu_utilization_percent"), Some(&json!(25.0)));
        let mut too_soon = Map::new();
        utilisation(&mut too_soon, (reading(100, 50, 0), reading(200, 125, 500)));
        assert!(too_soon.is_empty());
        let mut too_late = Map::new();
        utilisation(
            &mut too_late,
            (reading(100, 50, 0), reading(200, 125, 4000)),
        );
        assert!(too_late.is_empty());
    }

    #[test]
    fn a_sample_younger_than_a_second_is_given_again_whole() {
        let probe = HostProbe::new(std::env::temp_dir());
        let first = probe.cpu(1.0).expect("cpu");
        std::thread::sleep(Duration::from_millis(1100));
        let second = probe.cpu(2.1).expect("cpu");
        let again = probe.cpu(2.5).expect("cpu");
        assert_eq!(second, again);
        assert!(second.contains_key("cpu_utilization_percent"));
        assert!(!first.contains_key("cpu_utilization_percent"));
    }

    #[test]
    fn the_data_directory_has_space_and_inodes() {
        let directory = tempfile::tempdir().expect("directory");
        let disk = HostProbe::new(directory.path().to_owned())
            .disk()
            .expect("disk");
        assert!(disk.total > 0 && disk.free <= disk.total && disk.used <= disk.total);
    }
}
