//! State management and memoized time-travel data provider for the TUI navigator.

use std::collections::HashMap;
use std::path::Path;

use crate::engine::catalog::events::{CatalogEventLog, CatalogState};
use crate::engine::catalog::history::{
    state_at_seq, CausalityGraph, HistoryRecord, WhyExplanation,
};
use crate::engine::catalog::IndexEntry;

/// Core data model managing catalog history, snapshot memoization, and drill-down stack.
pub struct NavigatorData {
    pub log: CatalogEventLog,
    pub target_urn: String,
    pub history_stack: Vec<String>,
    pub head_seq: i64,
    pub active_seq: i64,
    pub timeline_records: Vec<HistoryRecord>,
    state_cache: HashMap<i64, CatalogState>,
    why_cache: HashMap<(i64, String), WhyExplanation>,
}

impl NavigatorData {
    /// Initialize navigator data for a given target URN or file path.
    pub fn new(log: CatalogEventLog, target_input: &str) -> Result<Self, String> {
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let active_seq = head_seq;

        // Resolve input target to canonical URN
        let resolved_urn = Self::resolve_urn(&log, target_input, head_seq)?;

        let mut data = Self {
            log,
            target_urn: resolved_urn,
            history_stack: Vec::new(),
            head_seq,
            active_seq,
            timeline_records: Vec::new(),
            state_cache: HashMap::new(),
            why_cache: HashMap::new(),
        };

        data.refresh_timeline()?;
        Ok(data)
    }

    /// Resolve a target string (URN or path) against the catalog state.
    pub fn resolve_urn(
        log: &CatalogEventLog,
        target_input: &str,
        head_seq: i64,
    ) -> Result<String, String> {
        // brand-literal (Phase B): raw namespace prefix dispatch.
        if target_input.starts_with("urn:baoclaw:") {
            return Ok(target_input.to_string());
        }

        let res = state_at_seq(log, head_seq).map_err(|e| e.to_string())?;
        let p = Path::new(target_input);
        let clean = p.strip_prefix("./").unwrap_or(p);

        let entries = &res.state.entries;
        let matched = entries
            .values()
            .find(|e| e.relative_path == clean || e.relative_path == p)
            .or_else(|| {
                entries
                    .values()
                    .find(|e| e.relative_path.ends_with(clean) || e.urn.contains(target_input))
            });

        matched
            .map(|e| e.urn.clone())
            .ok_or_else(|| format!("Cannot resolve '{}' to a catalog artifact.", target_input))
    }

    /// Reload timeline records for current target URN.
    pub fn refresh_timeline(&mut self) -> Result<(), String> {
        let raw = self
            .log
            .read_history_for_urn(&self.target_urn, None)
            .map_err(|e| e.to_string())?;

        self.timeline_records = if !raw.is_empty() {
            raw.iter().map(HistoryRecord::from_event).collect()
        } else {
            self.log
                .read_all(None, Some(100))
                .map_err(|e| e.to_string())?
                .iter()
                .map(HistoryRecord::from_event)
                .collect()
        };
        Ok(())
    }

    /// Fetch memoized or reconstructed state and why-explanation at the active sequence.
    pub fn current_state(&mut self) -> Result<(&CatalogState, &WhyExplanation), String> {
        let seq = self.active_seq;
        let target = self.target_urn.clone();

        if !self.state_cache.contains_key(&seq) {
            let replay = state_at_seq(&self.log, seq).map_err(|e| e.to_string())?;
            self.state_cache.insert(seq, replay.state);
        }

        let cache_key = (seq, target.clone());
        if !self.why_cache.contains_key(&cache_key) {
            let events = self.log.read_up_to_seq(seq).map_err(|e| e.to_string())?;
            let graph = CausalityGraph::build_from_events(&events).map_err(|e| e.to_string())?;
            let state = self.state_cache.get(&seq).unwrap();
            let why = graph
                .why(&target, Some(state))
                .unwrap_or_else(|_| WhyExplanation::fresh(&target));
            self.why_cache.insert(cache_key.clone(), why);
        }

        let state_ref = self.state_cache.get(&seq).unwrap();
        let why_ref = self.why_cache.get(&cache_key).unwrap();
        Ok((state_ref, why_ref))
    }

    /// Get current IndexEntry if it exists in the active state.
    pub fn current_entry(&mut self) -> Option<IndexEntry> {
        let urn = self.target_urn.clone();
        if let Ok((state, _)) = self.current_state() {
            state.entries.get(&urn).cloned()
        } else {
            None
        }
    }

    /// Step sequence backward by one (time-travel backward).
    pub fn step_backward(&mut self) {
        if self.active_seq > 1 {
            self.active_seq -= 1;
        }
    }

    /// Step sequence forward by one (time-travel forward).
    pub fn step_forward(&mut self) {
        if self.active_seq < self.head_seq {
            self.active_seq += 1;
        }
    }

    /// Reset sequence to live head.
    pub fn reset_to_head(&mut self) {
        self.active_seq = self.head_seq;
    }

    /// Set sequence directly.
    pub fn set_active_seq(&mut self, seq: i64) {
        if self.head_seq == 0 {
            self.active_seq = 0;
        } else {
            self.active_seq = seq.clamp(1, self.head_seq);
        }
    }

    /// Invalidate cached why explanation for active sequence and target URN.
    pub fn refresh_why(&mut self) {
        let key = (self.active_seq, self.target_urn.clone());
        self.why_cache.remove(&key);
    }

    /// Drill down into an upstream dependency artifact.
    pub fn drill_into(&mut self, next_urn: &str) -> Result<(), String> {
        if next_urn == self.target_urn {
            return Ok(());
        }
        self.history_stack.push(self.target_urn.clone());
        self.target_urn = next_urn.to_string();
        self.refresh_timeline()?;
        Ok(())
    }

    /// Pop history stack and return to previous artifact (Backspace navigation).
    pub fn pop_history(&mut self) -> bool {
        if let Some(prev) = self.history_stack.pop() {
            self.target_urn = prev;
            let _ = self.refresh_timeline();
            true
        } else {
            false
        }
    }
}
