//! Mailbox oversight API ported from `gateways/web/src/mailboxApi.ts`.
//!
//! Strict read-only method whitelist and key-by-key param rebuild. Response
//! normalization lives in `mailbox_results` to keep both files small.

use serde_json::Value;

pub const MAILBOX_RPC_METHODS: &[&str] = &[
    "mailbox.list",
    "mailbox.detail",
    "mailbox.thread",
    "mailbox.health",
];
pub const MAILBOX_FOLDERS: &[&str] = &["inbox", "outbox", "queued", "expired"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailboxMethod {
    List,
    Detail,
    Thread,
    Health,
}

impl MailboxMethod {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mailbox.list" => Some(Self::List),
            "mailbox.detail" => Some(Self::Detail),
            "mailbox.thread" => Some(Self::Thread),
            "mailbox.health" => Some(Self::Health),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::List => "mailbox.list",
            Self::Detail => "mailbox.detail",
            Self::Thread => "mailbox.thread",
            Self::Health => "mailbox.health",
        }
    }
}

pub fn is_mailbox_method(value: &str) -> bool {
    MailboxMethod::parse(value).is_some()
}

/// Param-less methods forward nothing; detail/thread require one trimmed,
/// non-empty id string and drop every other key.
pub fn sanitize_mailbox_params(
    method: MailboxMethod,
    raw: Option<&Value>,
) -> Result<Option<Value>, String> {
    if matches!(method, MailboxMethod::List | MailboxMethod::Health) {
        return Ok(None);
    }
    let required = match method {
        MailboxMethod::Detail => "message_id",
        MailboxMethod::Thread => "correlation_id",
        _ => unreachable!(),
    };
    let object = raw
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{} requires a '{required}' string param", method.as_str()))?;
    let value = object
        .get(required)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!(
                "{} requires a non-empty string '{required}'",
                method.as_str()
            )
        })?;
    Ok(Some(serde_json::json!({ required: value })))
}

#[cfg(test)]
#[path = "mailbox_api_tests.rs"]
mod tests;
