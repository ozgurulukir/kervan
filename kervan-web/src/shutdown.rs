//! Graceful shutdown ported from `gateways/web/src/gracefulShutdown.ts`.
//!
//! On a signal, stop accepting connections, give in-flight requests a bounded
//! drain, then let `main` exit. The drain cap starts at the signal — not at
//! boot — so a healthy server is never killed by its own watchdog. WebSocket
//! 1012 restart frames belong to the WS upgrade issue, not this skeleton.

use std::fmt;
use std::future::Future;
use std::io;
use std::time::Duration;
use tokio::sync::watch;

pub const FORCE_EXIT_AFTER: Duration = Duration::from_secs(5);

/// A lost signal bridge must stop the server, not leave it bound forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignalBridgeLost;

impl fmt::Display for SignalBridgeLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("shutdown signal bridge was lost")
    }
}

impl std::error::Error for SignalBridgeLost {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
}

#[derive(Clone, Debug)]
pub struct Shutdown {
    signal: watch::Receiver<Option<&'static str>>,
}

pub struct ShutdownSender {
    signal: watch::Sender<Option<&'static str>>,
}

pub fn channel() -> (Shutdown, ShutdownSender) {
    let (signal, receiver) = watch::channel(None);
    (Shutdown { signal: receiver }, ShutdownSender { signal })
}

impl ShutdownSender {
    /// First signal wins; a second one must not restart the drain.
    pub fn fire(&self, signal: &'static str) -> bool {
        if self.signal.borrow().is_some() {
            return false;
        }
        self.signal.send(Some(signal)).is_ok()
    }
}

/// The one mapping from an OS signal to the watch value. Tests drive it
/// directly, so removing the wiring in the real listener fails a test.
pub fn dispatch(sender: &ShutdownSender, signal: Signal) {
    match signal {
        Signal::Interrupt => {
            sender.fire("SIGINT");
        }
        Signal::Terminate => {
            sender.fire("SIGTERM");
        }
    }
}

impl Shutdown {
    /// A shutdown handle that never fires, for routers built outside `main`
    /// (tests) where no operator signal bridge exists. The sender is kept
    /// alive for the process lifetime so `wait()` never reports a lost bridge.
    pub fn never() -> Self {
        let (guard, sender) = channel();
        std::mem::forget(sender);
        guard
    }

    pub async fn wait(&mut self) -> Result<&'static str, SignalBridgeLost> {
        loop {
            if let Some(signal) = *self.signal.borrow() {
                return Ok(signal);
            }
            self.signal.changed().await.map_err(|_| SignalBridgeLost)?;
        }
    }

    pub async fn wait_and_log(&mut self) -> Result<&'static str, SignalBridgeLost> {
        let signal = self.wait().await?;
        tracing::info!("[web] graceful shutdown ({signal})");
        Ok(signal)
    }
}

/// Handlers are installed here, synchronously, before the listener binds: a
/// signal arriving between `spawn` and the task's first poll must not fall
/// through to the OS default disposition. Both signals stay registered for the
/// process lifetime, so a second signal during a stuck drain cannot reach the
/// default disposition either (#1254 review).
#[cfg(unix)]
pub struct SignalListener {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl SignalListener {
    pub fn new() -> io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    pub async fn listen(self, sender: ShutdownSender) {
        let Self {
            mut interrupt,
            mut terminate,
        } = self;
        loop {
            tokio::select! {
                _ = interrupt.recv() => dispatch(&sender, Signal::Interrupt),
                _ = terminate.recv() => dispatch(&sender, Signal::Terminate),
            }
        }
    }
}

#[cfg(not(unix))]
pub struct SignalListener;

#[cfg(not(unix))]
impl SignalListener {
    pub fn new() -> io::Result<Self> {
        Ok(Self)
    }

    pub async fn listen(self, sender: ShutdownSender) {
        loop {
            match tokio::signal::ctrl_c().await {
                Ok(()) => dispatch(&sender, Signal::Interrupt),
                Err(error) => {
                    tracing::error!("[web] Ctrl+C handler failed: {error}");
                    return;
                }
            }
        }
    }
}

/// Returns `true` when the force-exit cap fired, `false` on a clean drain.
pub async fn run_with_cap<F>(
    mut shutdown: Shutdown,
    server: F,
    cap: Duration,
) -> Result<bool, io::Error>
where
    F: Future<Output = Result<(), io::Error>>,
{
    let mut server = Box::pin(server);
    // `biased` decides a lost bridge before a simultaneously-ending server.
    tokio::select! {
        biased;
        signal = shutdown.wait() => match signal {
            Err(lost) => {
                tracing::error!("[web] {lost}; stopping server");
                Err(io::Error::other(lost.to_string()))
            }
            Ok(_) => match tokio::time::timeout(cap, &mut server).await {
                Ok(result) => result.map(|()| false),
                Err(_) => Ok(true),
            },
        },
        result = &mut server => result.map(|()| false),
    }
}

#[cfg(test)]
#[path = "shutdown_tests.rs"]
mod tests;
