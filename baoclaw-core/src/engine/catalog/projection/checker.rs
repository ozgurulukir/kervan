//! Freshness checker seam for decoupled, testable freshness evaluations.
//!
//! Provides the [`FreshnessChecker`] trait, an engine-backed production implementation,
//! and a counting decorator for benchmarking and verifying zero-I/O warm paths.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::freshness::FreshnessEngine;
use crate::engine::catalog::policy::{FreshnessPolicy, FreshnessStatus};

/// Trait abstracting freshness evaluation for catalog entries.
#[async_trait::async_trait]
pub trait FreshnessChecker: Send + Sync {
    async fn check_freshness(
        &self,
        entry: &IndexEntry,
        cwd: &Path,
        policy: &FreshnessPolicy,
    ) -> FreshnessStatus;
}

/// Production freshness checker backed by a shared [`FreshnessEngine`].
///
/// Preserves git diff memoization and content hash cache across calls (fixing defect G9).
#[derive(Clone)]
pub struct EngineFreshnessChecker {
    engine: Arc<FreshnessEngine>,
}

impl EngineFreshnessChecker {
    pub fn new(engine: Arc<FreshnessEngine>) -> Self {
        Self { engine }
    }

    pub fn engine(&self) -> &Arc<FreshnessEngine> {
        &self.engine
    }
}

#[async_trait::async_trait]
impl FreshnessChecker for EngineFreshnessChecker {
    async fn check_freshness(
        &self,
        entry: &IndexEntry,
        cwd: &Path,
        policy: &FreshnessPolicy,
    ) -> FreshnessStatus {
        self.engine.check_freshness(entry, cwd, policy).await
    }
}

/// Decorator tracking the number of times `check_freshness` is invoked.
///
/// Used to assert zero file reads / zero checker invocations on the warm path.
pub struct CountingFreshnessChecker {
    inner: Arc<dyn FreshnessChecker>,
    call_count: Arc<AtomicUsize>,
}

impl CountingFreshnessChecker {
    pub fn new(inner: Arc<dyn FreshnessChecker>) -> Self {
        Self {
            inner,
            call_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn call_count(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    pub fn reset_count(&self) {
        self.call_count.store(0, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl FreshnessChecker for CountingFreshnessChecker {
    async fn check_freshness(
        &self,
        entry: &IndexEntry,
        cwd: &Path,
        policy: &FreshnessPolicy,
    ) -> FreshnessStatus {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        self.inner.check_freshness(entry, cwd, policy).await
    }
}

/// Mock freshness checker for unit tests and simulations.
pub struct MockFreshnessChecker {
    verdicts: Arc<RwLock<HashMap<String, FreshnessStatus>>>,
    default_status: RwLock<FreshnessStatus>,
}

impl Default for MockFreshnessChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl MockFreshnessChecker {
    pub fn new() -> Self {
        Self {
            verdicts: Arc::new(RwLock::new(HashMap::new())),
            default_status: RwLock::new(FreshnessStatus::Fresh),
        }
    }

    pub async fn set_status(&self, urn: impl Into<String>, status: FreshnessStatus) {
        let mut map = self.verdicts.write().await;
        map.insert(urn.into(), status);
    }

    pub async fn set_default(&self, status: FreshnessStatus) {
        let mut def = self.default_status.write().await;
        *def = status;
    }
}

#[async_trait::async_trait]
impl FreshnessChecker for MockFreshnessChecker {
    async fn check_freshness(
        &self,
        entry: &IndexEntry,
        _cwd: &Path,
        _policy: &FreshnessPolicy,
    ) -> FreshnessStatus {
        let map = self.verdicts.read().await;
        if let Some(status) = map.get(&entry.urn) {
            status.clone()
        } else {
            self.default_status.read().await.clone()
        }
    }
}
