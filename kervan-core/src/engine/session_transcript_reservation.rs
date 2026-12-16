//! Per-session reservations shared between transcript maintenance and session
//! restore/create paths, plus the RAII guard that releases them on any exit.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use tokio::sync::{MutexGuard, Notify, OwnedMutexGuard};

use super::session_prune_policy::MAINTENANCE_SUBMITTER;
use super::shared_session::{ClientId, SessionRegistry, SharedSession};

/// Session ids currently being rewritten by transcript maintenance. A
/// `get_or_create_with_restore` (or cleanup) for a reserved id waits until the
/// rewrite finishes instead of loading a stale snapshot over it.
#[derive(Default)]
pub(crate) struct TranscriptReservations {
    reserved: Mutex<HashSet<String>>,
    notify: Notify,
}

impl TranscriptReservations {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.reserved.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn reserve(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let mut reserved = self.lock();
        reserved.extend(ids.iter().cloned());
    }

    pub(crate) fn release(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        {
            let mut reserved = self.lock();
            for id in ids {
                reserved.remove(id);
            }
        }
        self.notify.notify_waiters();
    }

    pub(crate) fn is_reserved(&self, session_id: &str) -> bool {
        self.lock().contains(session_id)
    }

    async fn wait_until_available(&self, session_id: &str) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_reserved(session_id) {
                return;
            }
            notified.await;
        }
    }
}

impl SessionRegistry {
    pub(crate) fn transcript_reservations(&self) -> Arc<TranscriptReservations> {
        Arc::clone(&self.transcript_reservations)
    }

    /// Take the lifecycle lock once `session_id` is not reserved for a
    /// transcript rewrite.
    pub(crate) async fn lock_lifecycle_unreserved(&self, session_id: &str) -> MutexGuard<'_, ()> {
        loop {
            let guard = self.lifecycle.lock().await;
            if !self.transcript_reservations.is_reserved(session_id) {
                return guard;
            }
            drop(guard);
            self.transcript_reservations
                .wait_until_available(session_id)
                .await;
        }
    }

    /// Owned variant for last-client cleanup, which holds the guard across the
    /// final persist and session removal.
    pub(crate) async fn lock_lifecycle_owned_unreserved(
        &self,
        session_id: &str,
    ) -> OwnedMutexGuard<()> {
        loop {
            let guard = Arc::clone(&self.lifecycle).lock_owned().await;
            if !self.transcript_reservations.is_reserved(session_id) {
                return guard;
            }
            drop(guard);
            self.transcript_reservations
                .wait_until_available(session_id)
                .await;
        }
    }
}

impl SharedSession {
    pub(crate) fn lock_submitter(&self) -> std::sync::MutexGuard<'_, Option<ClientId>> {
        self.active_submitter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Synchronous release so a drop guard can clear the maintenance sentinel
    /// during cancellation or unwind (no await is allowed in `Drop`).
    pub(crate) fn release_submitter_sync(&self, client_id: ClientId) {
        let mut submitter = self.lock_submitter();
        if *submitter == Some(client_id) {
            *submitter = None;
        }
    }
}

/// Holds the active-submitter sentinels and registry reservations for one
/// maintenance rewrite batch. Moving this guard into the blocking rewrite
/// closure means every exit path (normal, cancellation, panic) releases them
/// only after the rewrite has stopped touching session files.
pub(crate) struct TranscriptMaintenanceGuard {
    sessions: Vec<Arc<SharedSession>>,
    reservations: Arc<TranscriptReservations>,
    reserved_ids: Vec<String>,
}

impl TranscriptMaintenanceGuard {
    pub(crate) fn new(
        registry: &SessionRegistry,
        sessions: Vec<Arc<SharedSession>>,
        reserved_ids: Vec<String>,
    ) -> Self {
        let reservations = registry.transcript_reservations();
        reservations.reserve(&reserved_ids);
        Self {
            sessions,
            reservations,
            reserved_ids,
        }
    }
}

impl Drop for TranscriptMaintenanceGuard {
    fn drop(&mut self) {
        for session in &self.sessions {
            session.release_submitter_sync(MAINTENANCE_SUBMITTER);
        }
        self.reservations.release(&self.reserved_ids);
    }
}
