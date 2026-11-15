//! Offline DAG loading, validation, and DOT graph generation.

use std::io::Write;
use std::path::Path;

use crate::engine::team::scheduler::DagScheduler;
use crate::engine::team::types::{AgentTeam, TeamMode};

pub fn resolve_dag_path(dag_file: &str) -> Result<String, String> {
    let mut candidates = vec![
        dag_file.to_string(),
        format!(".kervan/fixtures/{}", dag_file),
    ];
    if let Ok(kervan_home) = std::env::var("KERVAN_HOME") {
        candidates.push(format!("{}/fixtures/{}", kervan_home, dag_file));
        candidates.push(format!("{}/templates/{}", kervan_home, dag_file));
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        candidates.push(format!("{}/.kervan/fixtures/{}", home, dag_file));
        candidates.push(format!("{}/.kervan/templates/{}", home, dag_file));
    }
    candidates.push(format!("tests/fixtures/{}", dag_file));
    candidates.push(format!("kervan-core/tests/fixtures/{}", dag_file));

    for p in &candidates {
        if Path::new(p).exists() {
            return Ok(p.clone());
        }
    }
    Err(format!(
        "Cannot find DAG file '{}'. To fix, provide a valid path or install to ~/.kervan/fixtures/ (searched: {:?})",
        dag_file, candidates
    ))
}

pub fn load_dag(path: &str) -> Result<AgentTeam, String> {
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("Cannot read '{}': {}", path, e))?;
    let team: AgentTeam =
        serde_json::from_str(&content).map_err(|e| format!("Invalid DAG JSON: {}", e))?;
    if team.mode != TeamMode::Dag {
        return Err(format!(
            "Expected mode 'dag', got '{}'. This DAG loader only supports DAG mode.",
            team.mode
        ));
    }
    Ok(team)
}

pub fn cmd_validate(dag_path: &str) -> Result<(), String> {
    let resolved_path = if Path::new(dag_path).exists() {
        dag_path.to_string()
    } else {
        resolve_dag_path(dag_path)?
    };
    let team = load_dag(&resolved_path)?;
    let dag_name = team.name.as_deref().unwrap_or(&team.id);

    println!("═══ DAG: {} ═══", dag_name);
    println!("Task: {}", team.task);
    println!("  Agents: {}", team.agents.len());
    if let Some(b) = &team.budget {
        println!(
            "  Budget: ${:.2} | {} tokens | {}s timeout",
            b.max_cost_usd.unwrap_or(f64::INFINITY),
            b.max_tokens.unwrap_or(u64::MAX),
            b.max_time_secs.unwrap_or(0),
        );
    }

    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;

    println!("✅ DAG structure valid — no cycles, all dependencies satisfied.");

    let sorted = scheduler.topological_sort().map_err(|e| e.to_string())?;
    println!("\n📋 Execution order (topological):");
    for (i, id) in sorted.iter().enumerate() {
        let agent = team
            .get_agent(id)
            .ok_or_else(|| format!("Agent '{}' not found in team", id))?;
        let dep_str = if agent.dependencies.is_empty() {
            "(root)".to_string()
        } else {
            format!("← {}", agent.dependencies.join(", "))
        };
        println!("  {}. {} {}", i + 1, id, dep_str);
    }

    let waves = scheduler.execution_waves().map_err(|e| e.to_string())?;
    println!("\n🌊 Execution waves:");
    for wave in &waves {
        let label = if wave.parallel {
            "parallel"
        } else {
            "sequential"
        };
        println!(
            "  Wave {} ({}): {}",
            wave.wave,
            label,
            wave.nodes.join(", ")
        );
    }

    let critical = scheduler.critical_path().map_err(|e| e.to_string())?;
    println!("\n🔴 Critical path: {}", critical.join(" → "));
    println!();

    for agent in &team.agents {
        let deps = if agent.dependencies.is_empty() {
            "none".to_string()
        } else {
            agent.dependencies.join(", ")
        };
        let preview: String = agent.prompt.chars().take(80).collect();
        println!("  [{}] ← {} | {}...", agent.id, deps, preview);
    }

    Ok(())
}

pub fn cmd_dot(dag_path: &str) -> Result<(), String> {
    let resolved_path = if Path::new(dag_path).exists() {
        dag_path.to_string()
    } else {
        resolve_dag_path(dag_path)?
    };
    let team = load_dag(&resolved_path)?;
    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;
    writeln!(std::io::stdout(), "{}", scheduler.to_dot())
        .map_err(|e| format!("Failed to write DOT graph to stdout: {}", e))?;
    Ok(())
}
