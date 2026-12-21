//! Shared test plumbing: a recording socket sink and a hermetic home-env guard.
//! Both live behind `cfg(test)` and never touch the operator's real state root.

use crate::sink::MessageSink;
use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Default)]
pub(crate) struct RecordingSink {
    messages: Arc<Mutex<Vec<String>>>,
}

impl RecordingSink {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn messages(&self) -> Vec<String> {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

impl MessageSink for RecordingSink {
    fn send(&self, text: &str) {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_owned());
    }
}

static HOME_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Saves, overrides and restores `KERVAN_HOME`/`HOME`/`USERPROFILE`. One lock
/// for the whole test binary: `std::env` is process-global and parallel tests
/// must not interleave. `None` unsets a variable (`env -i` semantics).
pub(crate) struct HomeEnv {
    saved: Vec<(String, Option<OsString>)>,
    _guard: MutexGuard<'static, ()>,
}

impl HomeEnv {
    pub(crate) fn new(home: Option<&Path>, kervan_home: Option<&Path>) -> Self {
        let guard = HOME_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let keys = [
            kervan_core::brand::env("HOME"),
            "HOME".to_owned(),
            "USERPROFILE".to_owned(),
        ];
        let saved = keys
            .iter()
            .map(|key| (key.clone(), std::env::var_os(key)))
            .collect();
        apply("HOME", home);
        apply(&kervan_core::brand::env("HOME"), kervan_home);
        apply("USERPROFILE", None);
        Self {
            saved,
            _guard: guard,
        }
    }
}

fn apply(key: &str, value: Option<&Path>) {
    match value {
        Some(path) => std::env::set_var(key, path),
        None => std::env::remove_var(key),
    }
}

impl Drop for HomeEnv {
    fn drop(&mut self) {
        for (key, previous) in self.saved.drain(..) {
            match previous {
                Some(value) => std::env::set_var(&key, value),
                None => std::env::remove_var(&key),
            }
        }
    }
}
