//! Bounded process-level resource statistics for daemon snapshots (#802, #806, #845).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Measurements with no data yet are `None`; the boolean and counter have
/// meaningful `false`/`0` defaults (#845).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProcessStats {
    pub rss_bytes: Option<u64>,
    pub cpu_secs: Option<f64>,
    pub open_fds: Option<u64>,
    pub threads: Option<u64>,
    /// CPU percent over the trailing 60s window; `None` before a second sample.
    pub cpu_pct: Option<f64>,
    /// Latest event-loop overshoot beyond the 100ms probe interval.
    pub loop_lag_ms: Option<u64>,
    /// 99th percentile of the bounded lag ring.
    pub loop_lag_p99_ms: Option<u64>,
    /// True when the latest lag exceeds `RUNTIME_STARVED_LAG_MS`.
    pub runtime_starved: bool,
    /// Instrumented blocking calls currently in flight.
    pub blocking_in_flight: u32,
}

const CPU_WINDOW_SECS: u64 = 60;
const CPU_RING_CAP: usize = 64;
const LAG_RING_CAP: usize = 128;
const LAG_PROBE_INTERVAL_MS: u64 = 100;
/// A 250ms overshoot means the tokio worker could not run on time (#845).
pub const RUNTIME_STARVED_LAG_MS: u64 = 250;

static CPU_SAMPLES: LazyLock<Mutex<VecDeque<(Instant, f64)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(CPU_RING_CAP)));
static LAG_SAMPLES: LazyLock<Mutex<VecDeque<u64>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(LAG_RING_CAP)));
static BLOCKING_IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
static LAG_PROBE_STARTED: OnceLock<()> = OnceLock::new();

/// Sample current process resource metrics. `/proc/self` reads are strictly
/// confined to Linux (`#[cfg(target_os = "linux")]`).
pub fn sample_process_stats() -> ProcessStats {
    #[cfg(target_os = "linux")]
    let mut stats = sample_linux();
    #[cfg(not(target_os = "linux"))]
    let mut stats = ProcessStats::default();

    if let Some(cpu_secs) = stats.cpu_secs {
        let mut ring = CPU_SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
        stats.cpu_pct = compute_cpu_pct(&mut ring, Instant::now(), cpu_secs);
    }
    let lags = LAG_SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    stats.loop_lag_ms = lags.back().copied();
    stats.loop_lag_p99_ms = lag_p99(&lags);
    stats.runtime_starved = stats
        .loop_lag_ms
        .is_some_and(|ms| ms > RUNTIME_STARVED_LAG_MS);
    stats.blocking_in_flight = blocking_in_flight();
    stats
}

/// Append a sample and derive the rate over the bounded 60s window. A negative
/// delta (counter reset) or a zero interval yields `None`, never a fake rate.
fn compute_cpu_pct(
    ring: &mut VecDeque<(Instant, f64)>,
    now: Instant,
    cpu_secs: f64,
) -> Option<f64> {
    ring.push_back((now, cpu_secs));
    while ring.len() > CPU_RING_CAP
        || ring
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t).as_secs() > CPU_WINDOW_SECS)
    {
        ring.pop_front();
    }
    let (first_at, first_cpu) = *ring.front()?;
    let elapsed = now.saturating_duration_since(first_at).as_secs_f64();
    if elapsed <= 0.0 || cpu_secs < first_cpu {
        return None;
    }
    Some(((cpu_secs - first_cpu) / elapsed) * 100.0)
}

fn lag_p99(samples: &VecDeque<u64>) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted: Vec<u64> = samples.iter().copied().collect();
    sorted.sort_unstable();
    Some(sorted[((sorted.len() - 1) * 99) / 100])
}

fn record_lag(lag_ms: u64) {
    let mut lags = LAG_SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    if lags.len() >= LAG_RING_CAP {
        lags.pop_front();
    }
    lags.push_back(lag_ms);
}

/// Start the idempotent lag probe on the daemon path only; tests and one-shot
/// CLI runs never spawn it. The probe measures how late a 100ms timer fires.
pub fn start_lag_probe(is_daemon: bool) {
    if !is_daemon || LAG_PROBE_STARTED.set(()).is_err() {
        return;
    }
    tokio::spawn(async {
        loop {
            let started = Instant::now();
            tokio::time::sleep(Duration::from_millis(LAG_PROBE_INTERVAL_MS)).await;
            let overshoot = started
                .elapsed()
                .saturating_sub(Duration::from_millis(LAG_PROBE_INTERVAL_MS));
            record_lag(overshoot.as_millis() as u64);
        }
    });
}

/// RAII handle for an instrumented blocking call. The private field prevents
/// callers from constructing a guard without a matching increment.
pub struct BlockingGuard {
    _private: (),
}

impl Drop for BlockingGuard {
    fn drop(&mut self) {
        BLOCKING_IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Mark one blocking call as in flight until the returned guard is dropped.
pub fn enter_blocking() -> BlockingGuard {
    BLOCKING_IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    BlockingGuard { _private: () }
}

pub fn blocking_in_flight() -> u32 {
    BLOCKING_IN_FLIGHT.load(Ordering::Relaxed)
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
    // The synchronous /proc reads below are the only blocking call site in this
    // module; longer blocking operations elsewhere are not instrumented yet.
    let (rss_bytes, threads, cpu_secs, open_fds) = {
        let _blocking = enter_blocking();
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
        (rss_bytes, threads, cpu_secs, open_fds)
    };
    ProcessStats {
        rss_bytes,
        cpu_secs,
        open_fds,
        threads,
        ..Default::default()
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

    #[test]
    fn cpu_rate_needs_two_samples_and_rejects_resets() {
        let t0 = Instant::now();
        let mut ring = VecDeque::new();
        assert_eq!(compute_cpu_pct(&mut ring, t0, 1.0), None);
        assert_eq!(compute_cpu_pct(&mut ring, t0, 1.1), None);
        let pct = compute_cpu_pct(&mut ring, t0 + Duration::from_secs(10), 1.7).unwrap();
        assert!((pct - 7.0).abs() < 1e-6);

        // A counter reset yields no rate rather than a negative one.
        let mut reset_ring = VecDeque::new();
        compute_cpu_pct(&mut reset_ring, t0, 1.0);
        assert_eq!(
            compute_cpu_pct(&mut reset_ring, t0 + Duration::from_secs(10), 0.5),
            None
        );
    }

    #[test]
    fn lag_p99_and_starvation_threshold_are_deterministic() {
        assert_eq!(lag_p99(&VecDeque::new()), None);
        let lags: VecDeque<u64> = (1..=100).collect();
        assert_eq!(lag_p99(&lags), Some(99));
        assert!(!Some(250_u64).is_some_and(|ms| ms > RUNTIME_STARVED_LAG_MS));
        assert!(Some(251_u64).is_some_and(|ms| ms > RUNTIME_STARVED_LAG_MS));
    }

    #[test]
    fn blocking_guard_counts_an_in_flight_call() {
        let guard = enter_blocking();
        assert!(blocking_in_flight() >= 1);
        drop(guard);
        // No post-drop global assertion: parallel lib tests may sample too.
    }

    #[test]
    fn lag_probe_is_a_noop_outside_the_daemon_path() {
        start_lag_probe(false);
        start_lag_probe(false);
        assert!(LAG_PROBE_STARTED.get().is_none());
    }
}
