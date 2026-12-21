//! Typed mailbox result shapes ported from `gateways/web/src/mailboxApi.ts`.
//!
//! These serialize to the camelCase objects the browser renders inside a
//! `mailboxResult` frame; normalization lives in `mailbox_response`.

use super::mailbox_results::MailboxMessage;
use serde::{Deserialize, Serialize};
use serde_json::Number;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MailboxFolders {
    pub inbox: Vec<MailboxMessage>,
    pub outbox: Vec<MailboxMessage>,
    pub queued: Vec<MailboxMessage>,
    pub expired: Vec<MailboxMessage>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxListResult {
    pub folders: MailboxFolders,
    pub generated_at: Option<Number>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MailboxDetailResult {
    pub message: Option<MailboxMessage>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxThreadResult {
    pub correlation_id: Option<String>,
    pub messages: Vec<MailboxMessage>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxPeerHealth {
    pub peer: String,
    pub alias: Option<String>,
    pub tier: Option<String>,
    pub inbox_depth: Number,
    pub inbox_capacity: Number,
    pub outbound_depth: Number,
    pub drops: Number,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxJournalStats {
    pub outbound_dropped: Number,
    pub inbox_dropped: Number,
    pub delivered_total: Number,
    pub duplicates_suppressed: Number,
    pub expired_dropped: Number,
    pub stale_dropped: Number,
    pub rejected_total: Number,
    pub acked_total: Number,
    pub wakes_fired: Number,
    pub outbound_pending: Number,
    pub peers_with_pending: Number,
    pub inbox_depth: Number,
}

impl Default for MailboxJournalStats {
    fn default() -> Self {
        let zero = Number::from(0);
        Self {
            outbound_dropped: zero.clone(),
            inbox_dropped: zero.clone(),
            delivered_total: zero.clone(),
            duplicates_suppressed: zero.clone(),
            expired_dropped: zero.clone(),
            stale_dropped: zero.clone(),
            rejected_total: zero.clone(),
            acked_total: zero.clone(),
            wakes_fired: zero.clone(),
            outbound_pending: zero.clone(),
            peers_with_pending: zero.clone(),
            inbox_depth: zero,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxHealthResult {
    pub peers: Vec<MailboxPeerHealth>,
    pub journal_stats: MailboxJournalStats,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum MailboxResult {
    List(Box<MailboxListResult>),
    Detail(Box<MailboxDetailResult>),
    Thread(Box<MailboxThreadResult>),
    Health(Box<MailboxHealthResult>),
}
