//! Bounded process-level resource statistics for daemon snapshots (#802, #806).

use serde::Serialize;

/// Process-level resource counters (`None` where unsupported by the OS).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProcessStats {
    pub rss_bytes: Option<u64>,
    pub cpu_secs: Option<f64>,
    pub open_fds: Option<u64>,
    pub threads: Option<u64>,
}

/// Sample current process resource metrics. `/proc/self` reads are strictly
/// confined to Linux (`#[cfg(target_os = "linux")]`).
pub fn sample_process_stats() -> ProcessStats {
    #[cfg(target_os = "linux")]
    {
        sample_linux()
    }
    #[cfg(not(target_os = "linux"))]
    {
        ProcessStats::default()
    }
}

/// Parse `VmRSS:` (bytes) and `Threads:` from `/proc/self/status` contents.
pub fn parse_proc_status(status: &str) -> (Option<u64>, Option<u64>) {
    let mut rss_bytes = None;
    let mut threads = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok());
            rss_bytes = kb.map(|k| k.saturating_mul(1024));
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest.trim().parse::<u64>().ok();
        }
    }
    (rss_bytes, threads)
}

/// Parse user+system CPU seconds from `/proc/self/stat` and clock ticks/sec.
pub fn parse_proc_stat_cpu_secs(stat: &str, ticks_per_sec: f64) -> Option<f64> {
    if ticks_per_sec <= 0.0 {
        return None;
    }
    // `comm` at field 2 may contain spaces or parens, so anchor after last `)`.
    let after_comm = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    // After `)` is field 3 (`state` at idx 0); `utime` is field 14 (idx 11), `stime` is field 15 (idx 12).
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some((utime.saturating_add(stime)) as f64 / ticks_per_sec)
}

#[cfg(target_os = "linux")]
fn sample_linux() -> ProcessStats {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let (rss_bytes, threads) = parse_proc_status(&status);

    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let cpu_secs = if ticks > 0 {
        parse_proc_stat_cpu_secs(&stat, ticks as f64)
    } else {
        None
    };

    let open_fds = std::fs::read_dir("/proc/self/fd")
        .ok()
        .map(|iter| iter.take(16_384).filter_map(Result::ok).count() as u64);

    ProcessStats {
        rss_bytes,
        cpu_secs,
        open_fds,
        threads,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_status_and_stat_cleanly() {
        let status = "Name:\tkervan-core\nVmRSS:\t  131072 kB\nThreads:\t8\n";
        let (rss, threads) = parse_proc_status(status);
        assert_eq!(rss, Some(131_072 * 1024));
        assert_eq!(threads, Some(8));

        // 12 fields before utime/stime after `) ` -> indices 11 and 12 give 250 + 50 = 300 ticks.
        let stat = "42 (kervan core) S 1 42 42 0 -1 0 0 0 0 0 250 50 0 0";
        let cpu = parse_proc_stat_cpu_secs(stat, 100.0).unwrap();
        assert!((cpu - 3.0).abs() < 1e-6);
    }
}
