//! Defensive normalization of untrusted mailbox daemon responses.
//!
//! Ported from the response half of `gateways/web/src/mailboxApi.ts`. Every
//! field is rebuilt with runtime guards; malformed entries are skipped with a
//! warning, never thrown. The structs serialize to the camelCase shapes the
//! browser consumes inside a `mailboxResult` frame.

use serde::Serialize;
use serde_json::{Map, Number, Value};

const ATTESTATION_VALUES: &[&str] = &["verified", "self", "invalid", "missing", "unknown_peer"];

pub(crate) fn plain(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

pub(crate) fn string_or_null(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

pub(crate) fn json_number(value: f64) -> Number {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Number::from(value as i64)
    } else {
        Number::from_f64(value).unwrap_or_else(|| Number::from(0))
    }
}

pub(crate) fn number_or_null(
    value: Option<&Value>,
    warnings: &mut Vec<String>,
    field: &str,
) -> Option<Number> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) if !number.is_f64() => Some(number.clone()),
        Some(number) if number.as_f64().is_some_and(f64::is_finite) => {
            Some(json_number(number.as_f64().unwrap()))
        }
        _ => {
            warnings.push(format!("mailbox: non-numeric {field} skipped"));
            None
        }
    }
}

pub(crate) fn number_or(value: Option<&Value>, fallback: i64) -> Number {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(json_number)
        .unwrap_or_else(|| Number::from(fallback))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MailboxProvenance {
    pub peer: String,
    pub alias: Option<String>,
    pub tier: Option<String>,
    pub attestation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxMessage {
    pub message_id: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(rename = "type")]
    pub message_type: Option<String>,
    pub payload: Value,
    pub correlation_id: Option<String>,
    pub reply_to: Option<String>,
    pub created_at: Option<Number>,
    pub expires_at: Option<Number>,
    pub ref_artifact_urn: Option<String>,
    pub ref_artifact_hash: Option<String>,
    pub sender_tier: Option<String>,
    pub provenance: MailboxProvenance,
    pub queued_peer: Option<String>,
    pub raw: Value,
}

fn normalize_provenance(value: Option<&Value>, warnings: &mut Vec<String>) -> MailboxProvenance {
    let Some(object) = value.and_then(plain) else {
        warnings.push("mailbox: message without provenance object".to_owned());
        return MailboxProvenance {
            peer: "unknown_peer".to_owned(),
            alias: None,
            tier: None,
            attestation: "unknown_peer".to_owned(),
        };
    };
    let raw = object.get("attestation").and_then(Value::as_str);
    let attestation = if raw.is_some_and(|a| ATTESTATION_VALUES.contains(&a)) {
        raw.unwrap().to_owned()
    } else {
        warnings.push("mailbox: unknown attestation status".to_owned());
        "invalid".to_owned()
    };
    let peer = object
        .get("peer")
        .and_then(Value::as_str)
        .unwrap_or_default();
    MailboxProvenance {
        peer: if peer.is_empty() {
            "unknown_peer"
        } else {
            peer
        }
        .to_owned(),
        alias: string_or_null(object.get("alias")),
        tier: string_or_null(object.get("tier")),
        attestation,
    }
}

pub fn normalize_mailbox_message(
    raw: &Value,
    warnings: &mut Vec<String>,
) -> Option<MailboxMessage> {
    let object = plain(raw)?;
    let message_id = string_or_null(raw.get("message_id"));
    if message_id.is_none() {
        warnings.push("mailbox: message entry without message_id".to_owned());
    }
    Some(MailboxMessage {
        message_id,
        from: string_or_null(raw.get("from")),
        to: string_or_null(raw.get("to")),
        message_type: string_or_null(raw.get("type")),
        payload: raw.get("payload").cloned().unwrap_or(Value::Null),
        correlation_id: string_or_null(raw.get("correlation_id")),
        reply_to: string_or_null(raw.get("reply_to")),
        created_at: number_or_null(raw.get("created_at"), warnings, "created_at"),
        expires_at: number_or_null(raw.get("expires_at"), warnings, "expires_at"),
        ref_artifact_urn: string_or_null(raw.get("ref_artifact_urn")),
        ref_artifact_hash: string_or_null(raw.get("ref_artifact_hash")),
        sender_tier: string_or_null(raw.get("sender_tier")),
        provenance: normalize_provenance(raw.get("provenance"), warnings),
        queued_peer: string_or_null(raw.get("queued_peer")),
        raw: object.clone().into(),
    })
}
