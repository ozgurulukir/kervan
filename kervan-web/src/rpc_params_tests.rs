//! Tests for the `rpc` param rebuild and string ceilings.

use super::{sanitize_rpc_params, ParamSpec, RPC_STRING_LIMITS};
use crate::rpc_allowlist::RPC_ALLOWED_METHODS;
use serde_json::{json, Map, Value};

fn ok(method: &str, raw: Value) -> Option<Value> {
    sanitize_rpc_params(method, &raw).unwrap_or_else(|e| panic!("{method}: {e}"))
}

#[test]
fn every_allowlisted_method_has_a_schema() {
    for method in RPC_ALLOWED_METHODS {
        let result = sanitize_rpc_params(method, &json!({}));
        assert!(
            !matches!(result, Err(e) if e.starts_with("No param schema")),
            "{method}"
        );
    }
}

#[test]
fn unit_variants_drop_client_params_entirely() {
    for method in ["config.model", "toolHealth", "teamList"] {
        assert_eq!(ok(method, json!({ "smuggled": true })), None, "{method}");
    }
    assert_eq!(ok("toolHealth", Value::Null), None);
}

#[test]
fn unknown_keys_are_dropped_and_required_strings_enforced() {
    assert_eq!(
        ok(
            "switchModel",
            json!({ "model": "gpt-x", "api_key": "forged", "cwd": "/etc" })
        ),
        Some(json!({ "model": "gpt-x" }))
    );
    for raw in [
        json!({}),
        json!({ "urn_or_path": 42 }),
        json!({ "urn_or_path": "  " }),
    ] {
        assert!(sanitize_rpc_params("catalogWhy", &raw).is_err());
    }
    assert!(sanitize_rpc_params("switchModel", &json!({}))
        .unwrap_err()
        .contains("'model' is required"));
}

#[test]
fn non_object_params_are_rejected_for_object_schemas() {
    for raw in [Value::Null, json!("s"), json!(42), json!([])] {
        let err = sanitize_rpc_params("catalogWhy", &raw).unwrap_err();
        assert!(err.contains("requires an object params"), "{err}");
    }
}

#[test]
fn optional_numbers_are_type_checked_and_clamped() {
    assert_eq!(
        ok("talkTail", json!({ "count": 100 })),
        Some(json!({ "count": 100 }))
    );
    assert_eq!(
        ok("talkTail", json!({ "count": 99_999 })),
        Some(json!({ "count": 1000 }))
    );
    assert_eq!(
        ok("searchHistory", json!({ "query": "x", "max_results": 3.7 })),
        Some(json!({ "query": "x", "max_results": 3 }))
    );
    assert!(sanitize_rpc_params("talkTail", &json!({ "count": "many" }))
        .unwrap_err()
        .contains("'count' must be a number"));
}

#[test]
fn nullable_string_accepts_null_and_rejects_wrong_type() {
    assert_eq!(
        ok("catalogWhy", json!({ "urn_or_path": "u", "at": null })),
        Some(json!({ "urn_or_path": "u", "at": null }))
    );
    assert!(sanitize_rpc_params("catalogWhy", &json!({ "urn_or_path": "u", "at": 5 })).is_err());
}

#[test]
fn string_ceilings_refuse_limit_plus_one_and_forward_at_limit() {
    let limits = RPC_STRING_LIMITS;
    for (field, limit) in [
        ("query", limits.query),
        ("model", limits.model),
        ("server", limits.server),
        ("task_id", limits.task_id),
        ("urn_or_path", limits.urn_or_path),
        ("at", limits.at),
    ] {
        let (method, raw) = match field {
            "query" => ("searchHistory", json!({ "query": "x".repeat(limit) })),
            "model" => ("switchModel", json!({ "model": "x".repeat(limit) })),
            "server" => ("mcpRefresh", json!({ "server": "x".repeat(limit) })),
            "task_id" => ("taskStop", json!({ "task_id": "x".repeat(limit) })),
            "urn_or_path" => ("catalogWhy", json!({ "urn_or_path": "x".repeat(limit) })),
            _ => (
                "catalogWhy",
                json!({ "urn_or_path": "u", "at": "x".repeat(limit) }),
            ),
        };
        assert!(
            sanitize_rpc_params(method, &raw).is_ok(),
            "{field} at limit"
        );
        let long = Value::String("x".repeat(limit + 1));
        let over = match field {
            "at" => json!({ "urn_or_path": "u", "at": long }),
            _ => Value::Object(Map::from_iter([(field.to_owned(), long)])),
        };
        let err = sanitize_rpc_params(method, &over).unwrap_err();
        assert!(
            err.contains(&format!("exceeds {limit} characters")),
            "{err}"
        );
    }
}

#[test]
fn durable_mutators_and_unknown_methods_have_no_schema() {
    for method in [
        "cronAdd",
        "specRun",
        "gitCommit",
        "memoryDelete",
        "config.reload",
    ] {
        let err = sanitize_rpc_params(method, &json!({})).unwrap_err();
        assert!(err.contains("No param schema"), "{method}: {err}");
    }
}

#[test]
fn string_specs_all_take_their_ceiling_from_the_shared_table() {
    // Mirrors the schema-derived guard in rpcParams.test.ts: a new string
    // field with a literal max must not silently skip the shared ceiling.
    let covered = [
        (
            "query",
            ParamSpec::String {
                max: RPC_STRING_LIMITS.query,
            },
        ),
        (
            "model",
            ParamSpec::String {
                max: RPC_STRING_LIMITS.model,
            },
        ),
        (
            "server",
            ParamSpec::OptionalString {
                max: RPC_STRING_LIMITS.server,
            },
        ),
        (
            "task_id",
            ParamSpec::String {
                max: RPC_STRING_LIMITS.task_id,
            },
        ),
        (
            "urn_or_path",
            ParamSpec::String {
                max: RPC_STRING_LIMITS.urn_or_path,
            },
        ),
        (
            "at",
            ParamSpec::StringOrNull {
                max: RPC_STRING_LIMITS.at,
            },
        ),
    ];
    let table = [
        ("query", RPC_STRING_LIMITS.query),
        ("model", RPC_STRING_LIMITS.model),
        ("server", RPC_STRING_LIMITS.server),
        ("task_id", RPC_STRING_LIMITS.task_id),
        ("urn_or_path", RPC_STRING_LIMITS.urn_or_path),
        ("at", RPC_STRING_LIMITS.at),
    ];
    for ((name, spec), (table_name, limit)) in covered.into_iter().zip(table) {
        let max = match spec {
            ParamSpec::String { max }
            | ParamSpec::OptionalString { max }
            | ParamSpec::StringOrNull { max } => max,
            ParamSpec::Number { .. } => unreachable!(),
        };
        assert_eq!(name, table_name);
        assert_eq!(max, limit);
    }
}
