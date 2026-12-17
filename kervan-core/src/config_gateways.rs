//! Gateway configuration schemas and flat/nested bidirectional sync.

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::config::{default_true, RedactedSecret};

/// Gateway configurations for external chat platforms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct GatewaysConfig {
    #[serde(default)]
    pub telegram: TelegramConfig,
    #[serde(default)]
    pub feishu: FeishuConfig,
    #[serde(default)]
    pub whatsapp: WhatsAppConfig,
    #[serde(default)]
    pub web: WebConfig,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TelegramConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Renamed to the camelCase spelling the TS gateway loader reads
    /// (ts-ipc/config.ts); the snake_case spelling stays as an alias so
    /// older config files still load, while daemon-side load->mutate->save
    /// rewrites keep the key in the gateway-consumed form.
    #[serde(default, rename = "allowedChatIds", alias = "allowed_chat_ids")]
    pub allowed_chat_ids: Vec<i64>,
    #[serde(
        default,
        alias = "thinkingPreviewChars",
        skip_serializing_if = "Option::is_none"
    )]
    pub thinking_preview_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, alias = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional egress proxy URL (http/https/socks5) for the Telegram gateway.
    /// Mirrors `WhatsAppConfig::proxy`; the daemon itself never dials Telegram,
    /// but config round-trips must preserve the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Operator chat for the gateway's mailbox-escalation pushes (issue #159).
    /// The TS gateway reads the camelCase key, so the field renames to it —
    /// not merely aliases — keeping the load→mutate→save rewrites (permission
    /// persist, telemetry toggle, system config set) preserving the knob in
    /// the spelling the gateway consumes (same preservation contract as
    /// `proxy`, which needs no rename because its name is case-neutral).
    #[serde(
        default,
        rename = "escalationChatId",
        alias = "escalation_chat_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub escalation_chat_id: Option<i64>,
}

impl fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramConfig")
            .field("token", &RedactedSecret(&self.token))
            .field("allowed_chat_ids", &self.allowed_chat_ids)
            .field("thinking_preview_chars", &self.thinking_preview_chars)
            .field("cwd", &self.cwd)
            .field("session_id", &self.session_id)
            .field("proxy", &self.proxy)
            .field("escalation_chat_id", &self.escalation_chat_id)
            .finish()
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeishuConfig {
    /// Gateway-facing fields rename to the camelCase spellings the TS
    /// gateway loader reads (ts-ipc/config.ts); snake_case stays as an
    /// alias so older config files still load, while daemon-side
    /// load->mutate->save rewrites keep the keys gateway-consumed.
    #[serde(
        default,
        rename = "appId",
        alias = "app_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_id: Option<String>,
    #[serde(
        default,
        rename = "appSecret",
        alias = "app_secret",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_secret: Option<String>,
    #[serde(default, rename = "allowedChatIds", alias = "allowed_chat_ids")]
    pub allowed_chat_ids: Vec<String>,
    /// Operator sender allowlist. Empty/None keeps the legacy "allow all"
    /// behavior; a configured non-empty list is enforced by the gateway.
    #[serde(
        default,
        rename = "allowedUserIds",
        alias = "allowed_user_ids",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_user_ids: Option<Vec<String>>,
    /// Explicit opt-in to any well-formed sender when no allowlist is set.
    /// The Rust config owns config.json, so a load→mutate→save must preserve
    /// the camelCase key the TS gateway reads (#1202 review).
    #[serde(default, rename = "allowAnySender", alias = "allow_any_sender")]
    pub allow_any_sender: bool,
    #[serde(default, alias = "botOpenId", skip_serializing_if = "Option::is_none")]
    pub bot_open_id: Option<String>,
}

impl fmt::Debug for FeishuConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FeishuConfig")
            .field("app_id", &self.app_id)
            .field("app_secret", &RedactedSecret(&self.app_secret))
            .field("allowed_chat_ids", &self.allowed_chat_ids)
            .field("allowed_user_ids", &self.allowed_user_ids)
            .field("allow_any_sender", &self.allow_any_sender)
            .field("bot_open_id", &self.bot_open_id)
            .finish()
    }
}

/// The TS gateway loader and docs accept only `allow`/`ignore`; any other spelling falls back,
/// so the serialized default stays in that vocabulary and a save cannot write an inert value.
fn default_whatsapp_dm_policy() -> String {
    "allow".to_string()
}

fn default_whatsapp_group_policy() -> String {
    "ignore".to_string()
}

fn default_whatsapp_max_queue_size() -> usize {
    100
}

fn default_whatsapp_reconnect_max_ms() -> u64 {
    300_000
}

fn default_whatsapp_shared_session_id() -> String {
    "whatsapp".to_string()
}

fn default_whatsapp_media_max_size_mb() -> usize {
    50
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhatsAppConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Gateway-facing fields rename to the camelCase spellings the TS
    /// gateway loader reads (ts-ipc/config.ts); snake_case stays as an
    /// alias so older config files still load, while daemon-side
    /// load->mutate->save rewrites keep the keys gateway-consumed.
    #[serde(
        default,
        rename = "phoneNumber",
        alias = "phone_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub phone_number: Option<String>,
    #[serde(default, rename = "allowFrom", alias = "allow_from")]
    pub allow_from: Vec<String>,
    #[serde(
        default = "default_whatsapp_dm_policy",
        rename = "dmPolicy",
        alias = "dm_policy"
    )]
    pub dm_policy: String,
    #[serde(
        default = "default_whatsapp_group_policy",
        rename = "groupPolicy",
        alias = "group_policy"
    )]
    pub group_policy: String,
    #[serde(
        default = "default_whatsapp_max_queue_size",
        rename = "maxQueueSize",
        alias = "max_queue_size"
    )]
    pub max_queue_size: usize,
    #[serde(
        default = "default_whatsapp_reconnect_max_ms",
        rename = "reconnectMaxMs",
        alias = "reconnect_max_ms"
    )]
    pub reconnect_max_ms: u64,
    #[serde(
        default = "default_whatsapp_shared_session_id",
        rename = "sharedSessionId",
        alias = "shared_session_id"
    )]
    pub shared_session_id: String,
    #[serde(
        default = "default_true",
        rename = "mediaEnabled",
        alias = "media_enabled"
    )]
    pub media_enabled: bool,
    #[serde(
        default = "default_whatsapp_media_max_size_mb",
        rename = "mediaMaxSizeMb",
        alias = "media_max_size_mb"
    )]
    pub media_max_size_mb: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

impl Default for WhatsAppConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            phone_number: None,
            allow_from: Vec::new(),
            dm_policy: default_whatsapp_dm_policy(),
            group_policy: default_whatsapp_group_policy(),
            max_queue_size: default_whatsapp_max_queue_size(),
            reconnect_max_ms: default_whatsapp_reconnect_max_ms(),
            shared_session_id: default_whatsapp_shared_session_id(),
            media_enabled: true,
            media_max_size_mb: default_whatsapp_media_max_size_mb(),
            proxy: None,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_roots: Vec<String>,
}

impl fmt::Debug for WebConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebConfig")
            .field("token", &RedactedSecret(&self.token))
            .field("host", &self.host)
            .field("port", &self.port)
            .field("allowed_roots", &self.allowed_roots)
            .finish()
    }
}

/// Sync gateway configs between top-level flat fields and the nested `gateways` struct.
pub fn sync_gateways(config: &mut crate::config::KervanConfig) {
    if let Some(ref tg) = config.telegram {
        config.gateways.telegram = tg.clone();
    } else if config.gateways.telegram != TelegramConfig::default() {
        config.telegram = Some(config.gateways.telegram.clone());
    }

    if let Some(ref fs) = config.feishu {
        config.gateways.feishu = fs.clone();
    } else if config.gateways.feishu != FeishuConfig::default() {
        config.feishu = Some(config.gateways.feishu.clone());
    }

    if let Some(ref wa) = config.whatsapp {
        config.gateways.whatsapp = wa.clone();
    } else if config.gateways.whatsapp != WhatsAppConfig::default() {
        config.whatsapp = Some(config.gateways.whatsapp.clone());
    }

    if let Some(ref mut wb) = config.web {
        // Fill fields absent from top-level `web` from nested `gateways.web` so
        // setting `gateways.web.allowed_roots` alongside `web.token` is preserved.
        if wb.token.is_none() {
            wb.token = config.gateways.web.token.clone();
        }
        if wb.host.is_none() {
            wb.host = config.gateways.web.host.clone();
        }
        if wb.port.is_none() {
            wb.port = config.gateways.web.port;
        }
        if wb.allowed_roots.is_empty() && !config.gateways.web.allowed_roots.is_empty() {
            wb.allowed_roots = config.gateways.web.allowed_roots.clone();
        }
        config.gateways.web = wb.clone();
    } else if config.gateways.web != WebConfig::default() {
        config.web = Some(config.gateways.web.clone());
    }
}
