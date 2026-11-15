//! Natural-language intent matching and interactive team REPL.

use std::io::Write;

use super::dag::{load_dag, resolve_dag_path};
use crate::engine::team::scheduler::DagScheduler;

// ── DAG Registry Types ─────────────────────────────────────────

#[derive(serde::Deserialize, Clone, Debug)]
pub struct DagRegistryEntry {
    pub intent: String,
    pub dag_file: String,
    pub display_name: String,
    pub description: String,
    pub trigger_phrases: Vec<String>,
    pub keywords: Vec<String>,
    pub expected_duration: String,
    pub estimated_cost: String,
}

/// Match result with confidence score
pub struct MatchResult {
    pub entry: DagRegistryEntry,
    pub score: f64,
    pub matched_phrases: Vec<String>,
}

pub fn load_registry() -> Result<Vec<DagRegistryEntry>, String> {
    let mut candidates = Vec::new();
    if let Ok(kervan_home) = std::env::var("KERVAN_HOME") {
        candidates.push(format!("{}/fixtures/dag_registry.json", kervan_home));
        candidates.push(format!("{}/templates/dag_registry.json", kervan_home));
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        candidates.push(format!("{}/.kervan/fixtures/dag_registry.json", home));
        candidates.push(format!("{}/.kervan/templates/dag_registry.json", home));
    }
    candidates.push(".kervan/fixtures/dag_registry.json".to_string());
    candidates.push("tests/fixtures/dag_registry.json".to_string());
    candidates.push("kervan-core/tests/fixtures/dag_registry.json".to_string());

    let content = candidates
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .ok_or_else(|| {
            format!(
                "Cannot find dag_registry.json. To fix, ensure Kervan fixtures are installed in ~/.kervan/fixtures/ (searched: {:?})",
                candidates
            )
        })?;
    let entries: Vec<DagRegistryEntry> =
        serde_json::from_str(&content).map_err(|e| format!("Invalid registry: {}", e))?;
    Ok(entries)
}

/// Match natural language input against the DAG registry.
pub fn match_intent(input: &str, registry: &[DagRegistryEntry]) -> Vec<MatchResult> {
    let input_lower = input.to_lowercase();
    let mut results: Vec<MatchResult> = Vec::new();

    for entry in registry {
        let mut score = 0.0_f64;
        let mut matched_phrases: Vec<String> = Vec::new();

        for phrase in &entry.trigger_phrases {
            if input_lower.contains(&phrase.to_lowercase()) {
                score += 3.0;
                matched_phrases.push(phrase.clone());
            }
        }

        for kw in &entry.keywords {
            if input_lower.contains(&kw.to_lowercase()) {
                score += 1.0;
                matched_phrases.push(kw.clone());
            }
        }

        let desc_lower = entry.description.to_lowercase();
        for word in input_lower.split_whitespace() {
            if word.len() >= 2 && desc_lower.contains(word) {
                score += 0.5;
            }
        }

        if score > 0.0 {
            results.push(MatchResult {
                entry: entry.clone(),
                score,
                matched_phrases,
            });
        }
    }

    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results
}

pub fn cmd_match(input: &str) -> Result<(), String> {
    let registry = load_registry()?;
    let results = match_intent(input, &registry);

    if results.is_empty() {
        println!("🤔 No matching DAG workflow found for: \"{}\"", input);
        println!();
        println!("Available workflows:");
        for entry in &registry {
            println!("  • {} ({})", entry.display_name, entry.intent);
        }
        return Ok(());
    }

    let best = &results[0];
    let confidence_pct = if best.score >= 6.0 {
        "high"
    } else if best.score >= 3.0 {
        "medium"
    } else {
        "low"
    };

    println!("╔══════════════════════════════════════════════╗");
    println!(
        "║  🔍 Intent: {} (confidence: {})",
        best.entry.intent, confidence_pct
    );
    println!("╠══════════════════════════════════════════════╣");
    println!("║  {}", best.entry.display_name);
    println!("║  {}", best.entry.description);
    println!(
        "║  Duration: {} | Cost: {}",
        best.entry.expected_duration, best.entry.estimated_cost
    );
    println!("║  Matched: {}", best.matched_phrases.join(", "));
    println!("╚══════════════════════════════════════════════╝");
    println!();

    if results.len() > 1 && results[1].score >= best.score * 0.5 {
        println!("Other possibilities:");
        for r in &results[1..results.len().min(3)] {
            if r.score >= 1.0 {
                println!("  · {} (score: {:.1})", r.entry.display_name, r.score);
            }
        }
        println!();
    }

    let dag_path = resolve_dag_path(&best.entry.dag_file)?;
    let team = load_dag(&dag_path)?;
    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;

    let waves = scheduler.execution_waves().map_err(|e| e.to_string())?;
    println!(
        "✅ DAG valid: {} agents, {} waves",
        team.agents.len(),
        waves.len()
    );
    for (i, wave) in waves.iter().enumerate() {
        println!("   Wave {}: {}", i, wave.nodes.join(" → "));
    }

    let critical = scheduler.critical_path().map_err(|e| e.to_string())?;
    println!("   Critical: {}", critical.join(" → "));

    println!();
    println!("📋 To execute:");
    println!("   kervan-team validate {}", dag_path);
    println!("   kervan-team run {}", dag_path);

    Ok(())
}

pub fn cmd_repl() -> Result<(), String> {
    let registry = load_registry()?;

    println!("╔══════════════════════════════════════════════╗");
    println!("║  🤖 Kervan Multi-Agent Team REPL            ║");
    println!("╠══════════════════════════════════════════════╣");
    println!("║  Describe what you want in natural language. ║");
    println!("║  Type /help, /list, or /quit.                ║");
    println!("╚══════════════════════════════════════════════╝");
    println!();

    let stdin = std::io::stdin();
    let mut line = String::new();

    loop {
        line.clear();
        print!("kervan> ");
        std::io::stdout().flush().unwrap();

        match stdin.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("Read error: {}", e);
                break;
            }
        }

        let input = line.trim();

        if input.is_empty() {
            continue;
        }

        match input {
            "/quit" | "/exit" | "/q" => {
                println!("Bye!");
                break;
            }
            "/help" | "/h" => {
                println!("Commands:");
                println!("  /help, /h     — this message");
                println!("  /list, /l     — list available DAG workflows");
                println!("  /quit, /q     — exit");
                println!("  anything else  — match against DAG registry");
                println!();
                continue;
            }
            "/list" | "/l" => {
                println!("Available DAG workflows:");
                for entry in &registry {
                    println!("  {} — {}", entry.display_name, entry.description);
                }
                println!();
                continue;
            }
            _ => match cmd_match(input) {
                Ok(()) => println!(),
                Err(e) => eprintln!("Error: {}\n", e),
            },
        }
    }

    Ok(())
}
