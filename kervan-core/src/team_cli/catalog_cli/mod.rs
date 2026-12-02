//! Centralized catalog commands, exploration, and artifact freshness.

use std::path::Path;

use super::args::unknown_flag_err;

pub mod decisions;
pub mod extract_decisions;
pub mod fleet;
pub mod history;
pub mod inspect;
pub mod list;
pub mod prune;
pub mod status;
mod sync;
pub mod tail;

pub use decisions::{cmd_decisions, resolve_memory_path};
pub use extract_decisions::cmd_catalog_extract_decisions;
pub use fleet::{
    cmd_catalog_fleet, cmd_catalog_fleet_in, render_fleet_result, render_fleet_result_into,
    write_report_into,
};
pub use history::{cmd_catalog_history, cmd_catalog_why};
pub use inspect::cmd_catalog_inspect;
pub use list::cmd_catalog_list;
pub use prune::{cmd_catalog_prune, prune_summary_line};
pub use status::{check_artifact_freshness, cmd_catalog_status, cmd_catalog_status_in};
pub use sync::cmd_catalog_sync;
pub use tail::{cmd_catalog_tail, format_event_record};

pub async fn cmd_catalog(subcmd: &str, args: &[String]) -> Result<(), String> {
    match subcmd {
        "list" => cmd_catalog_list(args).await,
        "inspect" | "get" => cmd_catalog_inspect(args).await,
        "history" => cmd_catalog_history(args).await,
        "why" => cmd_catalog_why(args).await,
        "explore" => cmd_catalog_explore(args).await,
        "status" | "freshness" => {
            if args.is_empty() {
                return Err("Usage: kervan-team catalog status <urn_or_path>".to_string());
            }
            if args.len() > 1 {
                return Err(unknown_flag_err(&args[1], &["<urn_or_path>"]));
            }
            cmd_catalog_status(&args[0]).await
        }
        "sync" => cmd_catalog_sync(args).await,
        "prune" => cmd_catalog_prune(args).await,
        "tail" => cmd_catalog_tail(args).await,
        "fleet" => cmd_catalog_fleet(args).await,
        "extract-decisions" => cmd_catalog_extract_decisions(args).await,
        "decisions" => cmd_decisions(args).await,
        _ => Err(format!(
            "Unknown catalog subcommand: '{}'. Valid subcommands: list, inspect, get, history, why, status, sync, prune, tail, explore, fleet, extract-decisions, decisions",
            subcmd
        )),
    }
}

pub async fn cmd_catalog_explore(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut db_path = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                let raw = super::args::flag_value(args, "--db", i)?;
                db_path = Some(raw);
                i += 2;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(other, &["--db", "<urn_or_path>"]));
            }
        }
    }

    let target_urn_or_path = target.ok_or_else(|| {
        "Usage: kervan-team catalog explore <urn_or_path> [--db <events.db>]".to_string()
    })?;

    let custom_path = db_path.as_deref().map(Path::new);
    crate::engine::team::tui_navigator::launch_navigator(&target_urn_or_path, custom_path)
}
