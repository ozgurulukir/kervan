//! Per-method parameter schemas for the browser→daemon `rpc` passthrough.
//!
//! Ported from `gateways/web/src/rpcParams.ts`. Params are rebuilt key-by-key:
//! unknown keys are dropped, required strings are enforced, numbers are
//! clamped, and every string field is bounded by `RPC_STRING_LIMITS`. A method
//! without a schema fails closed — it can never reach the daemon.

use serde_json::{json, Map, Value};

/// Per-field ceilings shared by the schema and its tests (#1200).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcStringLimits {
    pub query: usize,
    pub model: usize,
    pub server: usize,
    pub task_id: usize,
    pub urn_or_path: usize,
    pub at: usize,
}

pub const RPC_STRING_LIMITS: RpcStringLimits = RpcStringLimits {
    query: 512,
    model: 256,
    server: 256,
    task_id: 256,
    urn_or_path: 1024,
    at: 128,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamSpec {
    String { max: usize },
    OptionalString { max: usize },
    StringOrNull { max: usize },
    Number { min: f64, max: f64 },
}

type Fields = &'static [(&'static str, ParamSpec)];

const TALK_TAIL: Fields = &[(
    "count",
    ParamSpec::Number {
        min: 1.0,
        max: 1000.0,
    },
)];
const SEARCH_HISTORY: Fields = &[
    (
        "query",
        ParamSpec::String {
            max: RPC_STRING_LIMITS.query,
        },
    ),
    (
        "max_results",
        ParamSpec::Number {
            min: 1.0,
            max: 100.0,
        },
    ),
];
const SWITCH_MODEL: Fields = &[(
    "model",
    ParamSpec::String {
        max: RPC_STRING_LIMITS.model,
    },
)];
const MCP_REFRESH: Fields = &[(
    "server",
    ParamSpec::OptionalString {
        max: RPC_STRING_LIMITS.server,
    },
)];
const TASK_STOP: Fields = &[(
    "task_id",
    ParamSpec::String {
        max: RPC_STRING_LIMITS.task_id,
    },
)];
const CATALOG_WHY: Fields = &[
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
const CATALOG_HISTORY: Fields = &[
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
    (
        "limit",
        ParamSpec::Number {
            min: 1.0,
            max: 1000.0,
        },
    ),
];

/// `Some(None)` = unit variant (no params); `None` = no schema, fail closed.
fn schema_for(method: &str) -> Option<Option<Fields>> {
    Some(match method {
        "session.tokens" | "projectsList" | "sessionsList" | "config.model" | "toolHealth"
        | "memoryList" | "cronList" | "listMcpServers" | "taskList" | "teamList" => None,
        "talkTail" => Some(TALK_TAIL),
        "searchHistory" => Some(SEARCH_HISTORY),
        "switchModel" => Some(SWITCH_MODEL),
        "mcpRefresh" => Some(MCP_REFRESH),
        "taskStop" => Some(TASK_STOP),
        "catalogWhy" => Some(CATALOG_WHY),
        "catalogHistory" => Some(CATALOG_HISTORY),
        _ => return None,
    })
}

/// Sanitize untrusted params. `Ok(None)` means forward no params at all (the
/// daemon deserializes unit variants from a missing params key); `Ok(Some(_))`
/// is the rebuilt object; `Err` is the refusal message.
pub fn sanitize_rpc_params(method: &str, raw: &Value) -> Result<Option<Value>, String> {
    let Some(schema) = schema_for(method) else {
        return Err(format!("No param schema for rpc method: {method}"));
    };
    let Some(fields) = schema else {
        return Ok(None);
    };
    let Value::Object(input) = raw else {
        return Err(format!("{method} requires an object params"));
    };
    let mut out = Map::new();
    for (key, spec) in fields {
        let Some(value) = input.get(*key) else {
            continue;
        };
        if matches!(value, Value::Null) && matches!(spec, ParamSpec::StringOrNull { .. }) {
            out.insert((*key).to_owned(), Value::Null);
            continue;
        }
        match spec {
            ParamSpec::Number { min, max } => {
                let Some(number) = value.as_f64().filter(|n| n.is_finite()) else {
                    return Err(format!("{method}: '{key}' must be a number"));
                };
                let clamped = number.floor().clamp(*min, *max);
                out.insert((*key).to_owned(), json!(clamped as i64));
            }
            _ => {
                let Some(text) = value.as_str().filter(|s| !s.trim().is_empty()) else {
                    let suffix = if matches!(spec, ParamSpec::StringOrNull { .. }) {
                        " or null"
                    } else {
                        ""
                    };
                    return Err(format!("{method}: '{key}' must be a string{suffix}"));
                };
                let max = match spec {
                    ParamSpec::String { max }
                    | ParamSpec::OptionalString { max }
                    | ParamSpec::StringOrNull { max } => *max,
                    ParamSpec::Number { .. } => unreachable!(),
                };
                if text.chars().count() > max {
                    return Err(format!("{method}: '{key}' exceeds {max} characters"));
                }
                out.insert((*key).to_owned(), Value::String(text.to_owned()));
            }
        }
    }
    for (key, spec) in fields {
        if matches!(spec, ParamSpec::String { .. }) && !out.contains_key(*key) {
            return Err(format!("{method}: '{key}' is required"));
        }
    }
    Ok(Some(Value::Object(out)))
}

#[cfg(test)]
#[path = "rpc_params_tests.rs"]
mod tests;
