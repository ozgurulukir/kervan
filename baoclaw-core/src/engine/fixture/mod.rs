//! Deterministic fixture loop (Plan 24D).
//!
//! Fixtures are the *deterministic* curation layer of the fleet loop: the
//! system decides WHO sees WHAT WHEN (schedules, triggers, toolbelts,
//! budgets); the LLM only decides what a rendered fixture MEANS and what to
//! DO about it. The LLM never crosses tier gates, budgets, or foreign
//! sessions — enforcement stays in code.
//!
//! Layout (split from the original single-file draft for reviewability;
//! per-file tests live at the end of their file, so `engine.rs` runs largest
//! at ~430 impl lines + its suite — the tick loop, state machine, and
//! governance gates form one cohesive unit that further splitting would only
//! relocate):
//! - [`spec`]: declarative spec model, validation, schedule math
//! - [`registry`]: on-disk `*.json` registry with tolerant per-file loads
//! - [`render`]: prompt renderer (provenance header, payload-is-data fence)
//!   and the [`render::FixtureDispatcher`] seam
//! - [`engine`]: tick loop, persisted run state, governance gates
//! - [`globals`]: process-global engine handle + trigger queue producers
//! - [`context`]: turn-boundary render context (24D deliverable 4) — the
//!   live mailbox inbox digest behind `{{mailbox.inbox_summary}}`
//! - [`digest`]: the pure folder-union + clamp machinery that digest feeds
//! - [`router`]: output router table (24D deliverable 5) — maps the spec's
//!   free-form `message_type` onto the closed tier-gated mailbox kinds and
//!   delivers best-effort at the post-dispatch slot
//!
//! Registry layout: every `*.json` file under the fixture directory
//! (`<baoclaw_home>/_fixture/` by default, override via `config.fixtures.dir`)
//! declares one fixture. Load is tolerant: a malformed or invalid file is
//! *skipped* and reported in [`registry::LoadReport`] instead of failing the
//! whole registry, so one bad pilot file cannot take the daemon's scheduler
//! down. Unknown toolbelt entries are warn-and-keep; enforcement of the
//! toolbelt itself happens per-agent at dispatch time (see
//! `fixture_dispatch::build_team_spec`).
//!
//! v1 status: the loop is gated off by `config.fixtures.enabled = false`;
//! when enabled, daemon startup installs the engine and drives it from a
//! 60s tick loop.

mod context;
mod digest;
mod engine;
mod globals;
mod registry;
mod render;
mod router;
mod spec;

pub use context::turn_boundary_context;
pub use engine::{FixtureEngine, HopTracker, TickReport};
pub use globals::{install_engine, notify_mailbox_delivered};
pub use registry::{default_fixture_dir, FixtureRegistry, LoadReport};
pub use render::{FixtureContext, FixtureDispatcher, FixtureRunOutcome, NoopDispatcher};
pub(crate) use router::{fixture_chain_from_delivered, route_after_execute};
pub use spec::{
    is_due, next_due, validate_fixture, BudgetCap, FixtureSpec, OutputContract, ScheduleSpec,
    TriggerSpec,
};
