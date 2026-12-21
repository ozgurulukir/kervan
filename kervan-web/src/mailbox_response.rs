//! Response normalizers for the mailbox oversight API.
//!
//! Dispatches by RPC method and rebuilds every daemon response into a typed,
//! camelCase shape the browser renders directly. Untrusted fields degrade to
//! null/zero with a warning instead of throwing.

use super::mailbox_api::MailboxMethod;
use super::mailbox_results::{
    normalize_mailbox_message, number_or, number_or_null, plain, string_or_null, MailboxMessage,
};
use super::mailbox_types::{
    MailboxDetailResult, MailboxFolders, MailboxHealthResult, MailboxJournalStats,
    MailboxListResult, MailboxPeerHealth, MailboxResult, MailboxThreadResult,
};
use serde_json::{Map, Value};

fn messages(raw: Option<&Value>, warnings: &mut Vec<String>) -> Vec<MailboxMessage> {
    let Some(values) = raw.and_then(Value::as_array) else {
        warnings.push("mailbox: folder payload was not an array".to_owned());
        return Vec::new();
    };
    values
        .iter()
        .filter_map(|entry| match normalize_mailbox_message(entry, warnings) {
            Some(message) => Some(message),
            None => {
                warnings.push("mailbox: skipped a malformed message entry".to_owned());
                None
            }
        })
        .collect()
}

pub fn normalize_mailbox_list(raw: &Value, warnings: &mut Vec<String>) -> MailboxListResult {
    let Some(object) = plain(raw) else {
        warnings.push("mailbox: list response was not an object".to_owned());
        return MailboxListResult {
            folders: MailboxFolders::default(),
            generated_at: None,
        };
    };
    let mut folders = MailboxFolders::default();
    match object.get("folders").and_then(plain) {
        Some(raw_folders) => {
            for (name, destination) in [
                ("inbox", &mut folders.inbox),
                ("outbox", &mut folders.outbox),
                ("queued", &mut folders.queued),
                ("expired", &mut folders.expired),
            ] {
                destination.extend(messages(raw_folders.get(name), warnings));
            }
        }
        None => warnings.push("mailbox: list response missing folders object".to_owned()),
    }
    MailboxListResult {
        folders,
        generated_at: number_or_null(raw.get("generated_at"), warnings, "generated_at"),
    }
}

pub fn normalize_mailbox_detail(raw: &Value, warnings: &mut Vec<String>) -> MailboxDetailResult {
    let Some(object) = plain(raw) else {
        warnings.push("mailbox: detail response was not an object".to_owned());
        return MailboxDetailResult { message: None };
    };
    let message = object
        .get("message")
        .filter(|value| !value.is_null())
        .and_then(|value| normalize_mailbox_message(value, warnings));
    MailboxDetailResult { message }
}

pub fn normalize_mailbox_thread(raw: &Value, warnings: &mut Vec<String>) -> MailboxThreadResult {
    let Some(object) = plain(raw) else {
        warnings.push("mailbox: thread response was not an object".to_owned());
        return MailboxThreadResult {
            correlation_id: None,
            messages: Vec::new(),
        };
    };
    MailboxThreadResult {
        correlation_id: string_or_null(object.get("correlation_id")),
        messages: messages(object.get("messages"), warnings),
    }
}

pub fn normalize_mailbox_health(raw: &Value, warnings: &mut Vec<String>) -> MailboxHealthResult {
    let Some(object) = plain(raw) else {
        warnings.push("mailbox: health response was not an object".to_owned());
        return MailboxHealthResult {
            peers: Vec::new(),
            journal_stats: MailboxJournalStats::default(),
        };
    };
    let empty: &[Value] = &[];
    let peer_entries = match object.get("peers").and_then(Value::as_array) {
        Some(values) => values.as_slice(),
        None => {
            warnings.push("mailbox: health response missing peers array".to_owned());
            empty
        }
    };
    let peers = peer_entries
        .iter()
        .filter_map(|entry| {
            let peer_object = plain(entry)?;
            Some(MailboxPeerHealth {
                peer: string_or_null(entry.get("peer"))
                    .unwrap_or_else(|| "unknown_peer".to_owned()),
                alias: string_or_null(entry.get("alias")),
                tier: string_or_null(entry.get("tier")),
                inbox_depth: number_or(peer_object.get("inbox_depth"), 0),
                inbox_capacity: number_or(peer_object.get("inbox_capacity"), 0),
                outbound_depth: number_or(peer_object.get("outbound_depth"), 0),
                drops: number_or(peer_object.get("drops"), 0),
            })
        })
        .collect();
    let stats = object.get("journal_stats").and_then(plain);
    if stats.is_none() {
        warnings.push("mailbox: health response missing journal_stats".to_owned());
    }
    let mut fields = Map::new();
    for (snake, camel) in [
        ("outbound_dropped", "outboundDropped"),
        ("inbox_dropped", "inboxDropped"),
        ("delivered_total", "deliveredTotal"),
        ("duplicates_suppressed", "duplicatesSuppressed"),
        ("expired_dropped", "expiredDropped"),
        ("stale_dropped", "staleDropped"),
        ("rejected_total", "rejectedTotal"),
        ("acked_total", "ackedTotal"),
        ("wakes_fired", "wakesFired"),
        ("outbound_pending", "outboundPending"),
        ("peers_with_pending", "peersWithPending"),
        ("inbox_depth", "inboxDepth"),
    ] {
        fields.insert(
            camel.to_owned(),
            Value::Number(number_or(stats.and_then(|s| s.get(snake)), 0)),
        );
    }
    let journal_stats = serde_json::from_value(Value::Object(fields)).unwrap_or_default();
    MailboxHealthResult {
        peers,
        journal_stats,
    }
}

pub fn normalize_mailbox_result(
    method: MailboxMethod,
    raw: &Value,
    warnings: &mut Vec<String>,
) -> MailboxResult {
    match method {
        MailboxMethod::List => MailboxResult::List(Box::new(normalize_mailbox_list(raw, warnings))),
        MailboxMethod::Detail => {
            MailboxResult::Detail(Box::new(normalize_mailbox_detail(raw, warnings)))
        }
        MailboxMethod::Thread => {
            MailboxResult::Thread(Box::new(normalize_mailbox_thread(raw, warnings)))
        }
        MailboxMethod::Health => {
            MailboxResult::Health(Box::new(normalize_mailbox_health(raw, warnings)))
        }
    }
}
