use crate::engine::model_router::budget::BudgetManager;
use crate::engine::model_router::router::ModelRouter;
use serde_json::{json, Value};

/// List available models and capabilities from ModelRouter.
pub fn handle_model_list() -> Value {
    let router = ModelRouter::new();
    let models = router.list_models();
    let model_list: Vec<Value> = models
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "provider": m.provider,
                "max_tokens": m.max_tokens,
                "cost_per_1k_input": m.cost_per_1k_input,
                "cost_per_1k_output": m.cost_per_1k_output,
                "capabilities": m.capabilities,
                "priority": m.priority,
            })
        })
        .collect();
    let count = model_list.len();
    json!({
        "models": model_list,
        "count": count,
    })
}

/// Route task description to the optimal model using the default config path.
pub fn handle_model_route(task: &str) -> Value {
    let path =
        crate::engine::session_persistence::default_kervan_home_dir().join("model_routing.json");
    handle_model_route_in(task, &path)
}

/// Route task description to the optimal model using an explicit routing config path (#683).
pub fn handle_model_route_in(task: &str, routing_path: &std::path::Path) -> Value {
    // Operator rules from model_routing.json — without them the
    // routing decision is the hardcoded default regardless of input (#639).
    let router = ModelRouter::from_config_in(routing_path);
    let decision = router.route(task, 0, 0.5);
    json!({
        "selected_model": decision.selected_model,
        "reason": decision.reason,
        "confidence": decision.confidence,
    })
}

/// Retrieve current budget and remaining quotas.
pub fn handle_model_budget() -> Value {
    let budget = BudgetManager::load();
    json!({
        "daily_limit": budget.daily_limit,
        "monthly_limit": budget.monthly_limit,
        "current_daily": budget.current_daily,
        "current_monthly": budget.current_monthly,
        "remaining_daily": budget.remaining_daily(),
        "remaining_monthly": budget.remaining_monthly(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn handle_model_route_in_uses_configured_routing_rules() {
        let dir = tempdir().unwrap();
        let routing_path = dir.path().join("model_routing.json");
        std::fs::write(
            &routing_path,
            serde_json::json!({
                "rules": [],
                "default": "glm-5.2"
            })
            .to_string(),
        )
        .unwrap();

        let routed = handle_model_route_in("run lint-check on src", &routing_path);
        assert_eq!(routed["selected_model"], "glm-5.2");
    }
}
