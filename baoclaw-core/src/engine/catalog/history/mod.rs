//! Historical lineage, causality graph, and time-travel replay.
//!
//! Provides W3C PROV and OpenLineage-inspired causality analysis over the catalog event log,
//! explaining why entries became stale and reconstructing deterministic catalog states at past
//! sequence numbers or timestamps.

pub mod graph;
pub mod render;
pub mod replay;

pub use graph::{CausalStep, CausalityGraph, ProvEdge, ProvNode, WhyExplanation};
pub use render::{
    render_history_json, render_history_text, render_why_json, render_why_text, HistoryRecord,
};
pub use replay::{state_at, state_at_seq, state_at_timestamp, ReplayInfo, ReplayResult};
