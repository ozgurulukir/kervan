//! CLI and cockpit command implementation for kervan-team.

pub mod args;
pub mod catalog_cli;
pub mod client;
pub mod cockpit;
pub mod dag;
pub mod registry;
pub mod renderer;
pub mod run;

pub use args::{flag_value, parse_duration_to_days, unknown_flag_err};
pub use catalog_cli::{
    check_artifact_freshness, cmd_catalog, cmd_catalog_explore, cmd_catalog_extract_decisions,
    cmd_catalog_fleet, cmd_catalog_fleet_in, cmd_catalog_history, cmd_catalog_inspect,
    cmd_catalog_list, cmd_catalog_prune, cmd_catalog_status, cmd_catalog_status_in,
    cmd_catalog_sync, cmd_catalog_tail, cmd_catalog_why, cmd_decisions, format_event_record,
    prune_summary_line, render_fleet_result, render_fleet_result_into, resolve_memory_path,
    write_report_into,
};
pub use client::{
    connect_to_daemon, connect_to_daemon_at, open_daemon_transport, resolve_daemon_socket,
};
pub use cockpit::{handle_checkpoint, run_event_loop};
pub use dag::{cmd_dot, cmd_validate, load_dag, resolve_dag_path};
pub use registry::{
    cmd_match, cmd_repl, load_registry, match_intent, DagRegistryEntry, MatchResult,
};
pub use renderer::{CockpitRenderer, SPINNERS};
pub use run::{cmd_attach, cmd_run, cmd_run_in, detect_fresh_skip};

pub const USAGE: &str = r#"
kervan-team — Kervan Multi-Agent Team Runner & Cockpit

USAGE:
    kervan-team <command> [args...]

COMMANDS:
    match <text>        Match natural language to DAG workflow (offline)
    repl                Interactive REPL (natural language → DAG) (offline)
    validate <file>     Validate DAG JSON and print execution plan (offline)
    dot <file>          Generate DOT graph for Graphviz (offline)
    run <file|task>     Execute team workflow via daemon (falls back to offline)
    attach <team-id>    Attach to an actively running team on daemon
    explore <urn|path>  Interactive TUI time-travel & why navigator cockpit
    decisions [list]    List architectural decisions stored in memory
    catalog <cmd>       Query and manage centralized catalog (list, inspect, get, history, why, explore, status, sync, prune, tail, fleet, extract-decisions, decisions)

FLAGS:
    -V, --version          Print version information and exit
    --step, -s             Enable wave checkpoints (step-by-step interactive mode)
    --output, -o <path>    Persist agent deliverables to a file or directory
    --if-stale             Skip execution if all target deliverables are fresh
    --stale-only           Filter catalog list to only show non-fresh items
    --dry-run, -n          Simulate pruning without deleting files
    --at <seq|ts>          Time-travel view of catalog at specific sequence number or timestamp
    --json                 Output results as formatted JSON

EXAMPLES:
    kervan-team match "帮我代码审查"
    kervan-team repl
    kervan-team validate my_workflow.json
    kervan-team dot my_workflow.json | dot -Tpng -o graph.png
    kervan-team run my_workflow.json --step
    kervan-team run my_workflow.json -o docs/report.html
    kervan-team run my_workflow.json --if-stale
    kervan-team attach team-7f1c8b3e
    kervan-team explore docs/report.html
    kervan-team decisions list [--project <slug>] [--category <cat>] [--json]
    kervan-team catalog extract-decisions docs/adr/0001-record-architecture.md [--dry-run]
    kervan-team catalog explore urn:kervan:artifact:kervan:1741829392
    kervan-team catalog list --category artifact
    kervan-team catalog list --at 42
    kervan-team catalog list --stale-only
    kervan-team catalog inspect urn:kervan:artifact:kervan:1741829392
    kervan-team catalog history urn:kervan:artifact:kervan:1741829392
    kervan-team catalog why urn:kervan:artifact:kervan:1741829392
    kervan-team catalog status docs/report.html
    kervan-team catalog fleet [--json]
    kervan-team catalog sync
    kervan-team catalog prune --keep 5
    kervan-team catalog tail [--from N] [--follow] [--limit L]
"#;

/// Prints the command table plus the unified version footer so `--help`
/// surfaces the build version exactly like `--version` does (issue #232).
pub fn print_usage() {
    println!("{USAGE}");
    println!(
        "{} {}",
        crate::brand::BIN_TEAM,
        crate::brand::display_version()
    );
}
