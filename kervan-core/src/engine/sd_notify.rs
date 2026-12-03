//! Minimal zero-dependency systemd `sd_notify` + watchdog heartbeat (#802, #803).

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use super::shared_session::SessionRegistry;

const MIN_WATCHDOG_INTERVAL: Duration = Duration::from_millis(100);
const STALL_SWEEP_CAP: Duration = Duration::from_secs(30);

/// Pure watchdog decision: hold back pings ONLY when >= 1 active turn exists and
/// **every** active turn is unhealthy — stalled on model silence or past its
/// tool budget — so an idle or healthy busy daemon stays up (#802, #850).
pub fn should_ping_watchdog(
    active_turns: usize,
    stalled_turns: usize,
    overdue_turns: usize,
) -> bool {
    let unhealthy = stalled_turns.saturating_add(overdue_turns);
    !(active_turns > 0 && unhealthy >= active_turns)
}

/// Return `NOTIFY_SOCKET` when non-empty.
pub fn notify_socket() -> Option<OsString> {
    std::env::var_os("NOTIFY_SOCKET").filter(|v| !v.is_empty())
}

/// Read `WATCHDOG_USEC` (plus optional `WATCHDOG_PID` check) and return half of
/// `WatchdogSec`, which systemd recommends for heartbeat cadence.
pub fn watchdog_interval() -> Option<Duration> {
    if let Ok(pid_raw) = std::env::var("WATCHDOG_PID") {
        if let Ok(pid) = pid_raw.trim().parse::<u32>() {
            if pid != std::process::id() {
                return None;
            }
        }
    }
    let usec: u64 = std::env::var("WATCHDOG_USEC").ok()?.trim().parse().ok()?;
    if usec == 0 {
        return None;
    }
    Some(Duration::from_micros(usec / 2).max(MIN_WATCHDOG_INTERVAL))
}

/// Send an `sd_notify` datagram to `NOTIFY_SOCKET`. No-op returning `false` when
/// `NOTIFY_SOCKET` is absent or on non-Unix platforms.
pub fn send_notify(state: &str) -> bool {
    let Some(sock) = notify_socket() else {
        return false;
    };
    send_notify_to(&sock, state)
}

#[cfg(unix)]
fn send_notify_to(sock: &std::ffi::OsStr, state: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixDatagram;

    let bytes = sock.as_bytes();
    let Ok(dgram) = UnixDatagram::unbound() else {
        return false;
    };
    if let Some(rest) = bytes.strip_prefix(b"@") {
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            let Ok(addr) = std::os::unix::net::SocketAddr::from_abstract_name(rest) else {
                return false;
            };
            return dgram.send_to_addr(state.as_bytes(), &addr).is_ok();
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (rest, dgram);
            return false;
        }
    }
    dgram
        .send_to(state.as_bytes(), std::path::Path::new(sock))
        .is_ok()
}

#[cfg(not(unix))]
fn send_notify_to(_sock: &std::ffi::OsStr, _state: &str) -> bool {
    false
}

pub fn notify_ready() {
    let _ = send_notify("READY=1");
}

/// Build the `RELOADING=1` payload, including `MONOTONIC_USEC=<usec>` on Unix
/// as required by systemd >= 253 `sd_notify(3)`.
pub fn reloading_payload() -> String {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, properly aligned `libc::timespec` pointer.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } == 0
            && ts.tv_sec >= 0
            && ts.tv_nsec >= 0
        {
            let usec = (ts.tv_sec as u128)
                .saturating_mul(1_000_000)
                .saturating_add((ts.tv_nsec as u128) / 1_000);
            return format!("RELOADING=1\nMONOTONIC_USEC={usec}");
        }
    }
    "RELOADING=1".to_string()
}

pub fn notify_reloading() {
    let _ = send_notify(&reloading_payload());
}

/// RAII guard sending `RELOADING=1` on creation and `READY=1` on drop so even
/// early `?` returns or task cancellation cannot leave systemd in `reloading`.
pub struct ReloadingGuard;

impl Drop for ReloadingGuard {
    fn drop(&mut self) {
        notify_ready();
    }
}

pub fn reloading_guard() -> ReloadingGuard {
    notify_reloading();
    ReloadingGuard
}

/// Evaluate all live turns (recording single-episode stall warnings + ring entries)
/// and send `WATCHDOG=1` when `NOTIFY_SOCKET` is present and progress has not stalled.
pub async fn evaluate_and_ping_watchdog(registry: &SessionRegistry) -> bool {
    let (active, stalled, overdue) = registry.sweep_stalls().await;
    if should_ping_watchdog(active, stalled, overdue) {
        send_notify("WATCHDOG=1")
    } else {
        false
    }
}

/// Spawn the daemon watchdog + periodic stall-sweep loop.
pub fn spawn_watchdog_task(registry: Arc<SessionRegistry>) {
    let wd_interval = watchdog_interval();
    let tick = wd_interval
        .map(|d| d.min(STALL_SWEEP_CAP))
        .unwrap_or(STALL_SWEEP_CAP);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tick);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if wd_interval.is_some() {
                let _ = evaluate_and_ping_watchdog(&registry).await;
            } else {
                let _ = registry.sweep_stalls().await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_only_withholds_ping_when_all_active_turns_are_stalled() {
        assert!(should_ping_watchdog(0, 0, 0));
        assert!(should_ping_watchdog(2, 0, 0));
        assert!(should_ping_watchdog(2, 1, 0));
        assert!(!should_ping_watchdog(1, 1, 0));
        assert!(!should_ping_watchdog(3, 3, 0));
    }

    #[test]
    fn watchdog_withholds_ping_for_an_overdue_tool() {
        // A hung tool is not "model silence", but it must still stop the
        // heartbeat so systemd can restart a wedged daemon (#850).
        assert!(should_ping_watchdog(2, 0, 1));
        assert!(!should_ping_watchdog(1, 0, 1));
        assert!(!should_ping_watchdog(3, 1, 2));
    }

    #[test]
    fn notify_is_noop_when_socket_env_unset() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap();
        struct Restore(Option<OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("NOTIFY_SOCKET", prev);
                }
            }
        }
        let _restore = Restore(std::env::var_os("NOTIFY_SOCKET"));
        std::env::remove_var("NOTIFY_SOCKET");
        assert!(!send_notify("READY=1"));
    }

    #[cfg(unix)]
    #[test]
    fn sends_datagram_when_notify_socket_points_to_unix_dgram() {
        use std::os::unix::net::UnixDatagram;
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("notify.sock");
        let server = UnixDatagram::bind(&sock_path).unwrap();
        let payload = reloading_payload();
        assert!(payload.starts_with("RELOADING=1\nMONOTONIC_USEC="));
        assert!(send_notify_to(sock_path.as_os_str(), &payload));
        let mut buf = [0u8; 64];
        let n = server.recv(&mut buf).unwrap();
        let text = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.starts_with("RELOADING=1\nMONOTONIC_USEC="));
    }
}
