use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use super::super::entry::{IndexCategory, IndexEntry, Provenance};
use super::super::naming::NamingTemplateEngine;
use super::super::policy::{FreshnessStatus, StalenessReason};
use super::super::CatalogError;
use super::IndexLayer;
use crate::discovery::mcp_config::discover_mcp_servers;
use crate::discovery::plugins::discover_plugins;

/// Ecosystem adapter for MCP servers, tool plugins, and external integrations.
pub struct PluginMcpLayer;

impl Default for PluginMcpLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginMcpLayer {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl IndexLayer for PluginMcpLayer {
    fn category(&self) -> IndexCategory {
        IndexCategory::Plugin
    }

    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
        let mut entries: Vec<IndexEntry> = Vec::new();
        let project_slug = NamingTemplateEngine::detect_project_slug(project_root).await;

        // 1. Discover MCP servers
        let mcp_servers = discover_mcp_servers(project_root).await;
        for server in mcp_servers {
            let mut hasher = Sha256::new();
            hasher.update(server.name.as_bytes());
            if let Some(ref cmd) = server.command {
                hasher.update(cmd.as_bytes());
            }
            for arg in &server.args {
                hasher.update(arg.as_bytes());
            }
            if let Some(ref url) = server.url {
                hasher.update(url.as_bytes());
            }
            let content_hash = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();

            let config_path = PathBuf::from(&server.config_path);
            let relative_path = config_path
                .strip_prefix(project_root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| config_path.clone());

            let urn = IndexEntry::build_urn(
                IndexCategory::Plugin,
                &project_slug,
                &format!("mcp-{}", server.name),
            );
            if entries.iter().any(|e| e.urn == urn) {
                continue;
            }

            let provenance = Provenance {
                project_slug: project_slug.clone(),
                ..Default::default()
            };

            // Metadata: Strictly safe fields (never logging/storing env or secret headers)
            let metadata = serde_json::json!({
                "kind": "mcp_server",
                "server_type": server.server_type,
                "command": server.command,
                "args": server.args,
                "url": server.url,
                "disabled": server.disabled,
                "source": server.source,
            });

            entries.push(IndexEntry {
                urn,
                category: IndexCategory::Plugin,
                name: format!("mcp:{}", server.name),
                relative_path,
                content_hash,
                size_bytes: 0,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                provenance,
                metadata,
            });
        }

        // 2. Discover Plugins
        let plugins = discover_plugins(project_root).await;
        for plugin in plugins {
            let plugin_path = PathBuf::from(&plugin.path);
            let mut hasher = Sha256::new();
            hasher.update(plugin.name.as_bytes());
            if let Some(ref v) = plugin.version {
                hasher.update(v.as_bytes());
            }
            let content_hash = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();

            let relative_path = plugin_path
                .strip_prefix(project_root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| plugin_path.clone());

            let urn = IndexEntry::build_urn(
                IndexCategory::Plugin,
                &project_slug,
                &format!("plugin-{}", plugin.name),
            );
            if entries.iter().any(|e| e.urn == urn) {
                continue;
            }

            let provenance = Provenance {
                project_slug: project_slug.clone(),
                ..Default::default()
            };

            let metadata = serde_json::json!({
                "kind": "extension_plugin",
                "version": plugin.version,
                "description": plugin.description,
                "source": plugin.source,
                "has_tools": plugin.has_tools,
                "has_skills": plugin.has_skills,
                "has_mcp": plugin.has_mcp,
            });

            entries.push(IndexEntry {
                urn,
                category: IndexCategory::Plugin,
                name: format!("plugin:{}", plugin.name),
                relative_path,
                content_hash,
                size_bytes: 0,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                provenance,
                metadata,
            });
        }

        Ok(entries)
    }

    async fn check_freshness(&self, entry: &IndexEntry, project_root: &Path) -> FreshnessStatus {
        let full_path = if entry.relative_path.is_absolute() {
            entry.relative_path.clone()
        } else {
            project_root.join(&entry.relative_path)
        };

        // If the configuration path no longer exists
        if !full_path.exists() && !entry.relative_path.as_os_str().is_empty() {
            return FreshnessStatus::Missing;
        }

        // For MCP servers, verify whether the server is disabled or command binary exists
        if let Some(kind) = entry.metadata.get("kind").and_then(|k| k.as_str()) {
            if kind == "mcp_server" {
                if entry.metadata.get("disabled").and_then(|d| d.as_bool()) == Some(true) {
                    return FreshnessStatus::Stale(StalenessReason::PolicyViolation {
                        message: "MCP server is disabled in configuration".to_string(),
                    });
                }

                if let Some(cmd) = entry.metadata.get("command").and_then(|c| c.as_str()) {
                    let cmd_path = Path::new(cmd);
                    let exists = if cmd_path.is_absolute() {
                        cmd_path.exists()
                    } else if cmd.contains('/') || cmd.contains('\\') {
                        project_root.join(cmd_path).exists()
                    } else {
                        // Check in PATH. On Windows, an installed binary is
                        // `<cmd>.exe` on disk; a bare name never matches a
                        // file without the extension appended.
                        std::env::var_os("PATH").is_some_and(|paths| {
                            std::env::split_paths(&paths).any(|p| {
                                p.join(cmd).is_file()
                                    || (cfg!(windows) && p.join(format!("{cmd}.exe")).is_file())
                            })
                        })
                    };
                    if !exists {
                        return FreshnessStatus::Stale(StalenessReason::PolicyViolation {
                            message: format!("Command binary not found: {}", cmd),
                        });
                    }
                }
            }
        }

        FreshnessStatus::Fresh
    }

    async fn prune(&self, _entry: &IndexEntry, _project_root: &Path) -> Result<(), CatalogError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::fs;

    #[tokio::test]
    async fn test_plugin_layer_scan_and_freshness() {
        // No user scope at all, or the count absorbs this machine's own
        // ~/.kervan/mcp.json servers (same hermeticity class as #822).
        let _env = crate::brand_home::test_env::HomeEnv::new(None, None);
        let temp = tempdir().unwrap();
        let mcp_json = temp.path().join(".kervan").join("mcp.json");
        fs::create_dir_all(mcp_json.parent().unwrap())
            .await
            .unwrap();

        let config_data = r#"{
            "mcpServers": {
                "test-mcp": {
                    "command": "node",
                    "args": ["server.js"]
                }
            }
        }"#;
        fs::write(&mcp_json, config_data).await.unwrap();

        let layer = PluginMcpLayer::new();
        let entries = layer.scan(temp.path()).await.unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.category, IndexCategory::Plugin);
        assert_eq!(entry.name, "mcp:test-mcp");

        let status = layer.check_freshness(entry, temp.path()).await;
        assert_eq!(status, FreshnessStatus::Fresh);
    }
}
