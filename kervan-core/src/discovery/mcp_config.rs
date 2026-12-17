use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use tokio::fs;

use super::UserHomes;

/// A discovered MCP server configuration.
///
/// `env` values are SECRETS: the field is `skip_serializing` because this
/// struct is embedded in the `listMcpServers` RPC response, and no log
/// statement may format it.
#[derive(Clone, Serialize, Deserialize)]
pub struct McpServerInfo {
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub server_type: String, // "stdio", "sse", "http"
    pub url: Option<String>,
    pub disabled: bool,
    pub source: String, // "user", "project", "local", "plugin:<name>"
    pub config_path: String,
    #[serde(default, skip_serializing)]
    pub env: HashMap<String, String>,
    /// Per-server HTTP headers for url-based transports. Values are secrets
    /// (Authorization tokens): skipped in serialization, never logged.
    #[serde(default, skip_serializing)]
    pub headers: HashMap<String, String>,
    /// Whether this server was discovered from the WORKING DIRECTORY
    /// (project, local, or project plugin scope) rather than the user
    /// home (#458). Skipped in serialization: the RPC surface is
    /// unchanged; the flag gates boot-time startup only.
    #[serde(default, skip_serializing)]
    pub project_scope: bool,
}

impl std::fmt::Debug for McpServerInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_env: std::collections::BTreeMap<&str, &str> = self
            .env
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();
        let redacted_headers: std::collections::BTreeMap<&str, &str> = self
            .headers
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("McpServerInfo")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("server_type", &self.server_type)
            .field("url", &self.url)
            .field("disabled", &self.disabled)
            .field("source", &self.source)
            .field("config_path", &self.config_path)
            .field("env", &redacted_env)
            .field("headers", &redacted_headers)
            .field("project_scope", &self.project_scope)
            .finish()
    }
}

/// MCP config file format (mcp.json)
#[derive(Debug, Deserialize)]
struct McpJsonConfig {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: HashMap<String, McpServerEntry>,
}

#[derive(Debug, Deserialize)]
struct McpServerEntry {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    disabled: bool,
    url: Option<String>,
    #[serde(rename = "type")]
    server_type: Option<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

/// Discover all MCP server configurations from standard locations.
/// Reads from (first definition of a name wins):
///   - `<KERVAN_HOME|~/.kervan>/mcp.json` (user scope, brand home first — #371)
///   - `~/.kervan/mcp.json` (legacy user scope, when it is a different dir)
///   - `<user>/plugins/*/mcp.json` for each user root above (user plugins)
///   - .kervan/mcp.json in cwd (project scope)
///   - .kervan/plugins/*/mcp.json in cwd (project plugins)
///   - .kervan/mcp.local.json in cwd (local scope, gitignored)
pub async fn discover_mcp_servers(cwd: &Path) -> Vec<McpServerInfo> {
    discover_mcp_servers_with_homes(cwd, &UserHomes::from_env()).await
}

/// Hermetic twin of [`discover_mcp_servers`] with the home directory
/// injected (tests pass a tempdir; production passes `$HOME`). `home` doubles
/// as the brand-home base (#371), i.e. the `KERVAN_HOME`-unset shape, so the
/// brand and legacy roots collapse into one.
pub async fn discover_mcp_servers_in(home: Option<&Path>, cwd: &Path) -> Vec<McpServerInfo> {
    discover_mcp_servers_with_homes(cwd, &UserHomes::from_legacy_home(home)).await
}

/// [`discover_mcp_servers`] with both user homes injected (#371): the brand
/// home (`KERVAN_HOME`) and the legacy `$HOME` base. Deduped roots, so a
/// relocated home never double-reads the legacy files.
pub(crate) async fn discover_mcp_servers_with_homes(
    cwd: &Path,
    homes: &UserHomes,
) -> Vec<McpServerInfo> {
    let mut servers = Vec::new();

    // User-level config + plugin MCP configs, brand home first (#371).
    for root in homes.kervan_roots() {
        // User-level config: <root>/mcp.json
        servers.extend(load_mcp_config(&root.path.join("mcp.json"), "user").await);

        // Plugin MCP configs: <root>/plugins/*/mcp.json (user scope, never
        // project-gated)
        servers.extend(scan_plugin_mcp_scoped(&root.path.join("plugins"), false).await);
    }

    // Project-level config: <cwd>/.kervan/mcp.json
    let project_config = cwd.join(".kervan").join("mcp.json");
    servers.extend(load_mcp_config(&project_config, "project").await);

    // Project plugin MCP configs: <cwd>/.kervan/plugins/*/mcp.json
    servers.extend(scan_plugin_mcp_scoped(&cwd.join(".kervan").join("plugins"), true).await);

    // Local config (gitignored): <cwd>/.kervan/mcp.local.json
    let local_config = cwd.join(".kervan").join("mcp.local.json");
    servers.extend(load_mcp_config(&local_config, "local").await);

    // Dedup first-wins by name (source order above is deterministic); a
    // name defined in user scope shadows the same name in project scope.
    let mut seen = std::collections::HashSet::new();
    let mut deduped = Vec::new();
    for server in servers {
        let key = server.name.to_lowercase();
        if seen.insert(key) {
            deduped.push(server);
        } else {
            crate::log_lifecycle!(
                warn,
                "[mcp] duplicate server '{}' skipped (first definition wins)",
                server.name
            );
        }
    }
    deduped
}

/// [`scan_plugin_mcp`] with the discovery scope stamped on every entry
/// (#458): project-scope plugin servers are gated at boot like the rest of
/// the working-directory surface.
async fn scan_plugin_mcp_scoped(plugins_dir: &Path, project_scope: bool) -> Vec<McpServerInfo> {
    let mut servers = Vec::new();
    let Ok(mut entries) = fs::read_dir(plugins_dir).await else {
        return servers;
    };
    // read_dir order is OS-dependent; sort so dedup-first-wins (and the
    // discovered list) is deterministic across restarts.
    let mut plugin_dirs = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
            plugin_dirs.push(entry.path());
        }
    }
    plugin_dirs.sort();
    for dir in plugin_dirs {
        let plugin_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let mcp_config = dir.join("mcp.json");
        let source = format!("plugin:{}", plugin_name);
        let mut found = load_mcp_config(&mcp_config, &source).await;
        for server in &mut found {
            server.project_scope = project_scope;
        }
        servers.extend(found);
    }
    servers
}

/// A missing file is normal (silent); a file that EXISTS but fails to parse
/// is a misconfiguration the operator must see.
pub(super) async fn load_mcp_config(path: &Path, source: &str) -> Vec<McpServerInfo> {
    let content = match super::read_bounded_text(path).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            crate::log_lifecycle!(warn, "[mcp] WARNING: cannot read {}: {}", path.display(), e);
            return Vec::new();
        }
    };
    let config: McpJsonConfig = match serde_json::from_str(&content) {
        Ok(c) => c,
        Err(e) => {
            crate::log_lifecycle!(
                warn,
                "[mcp] WARNING: failed to parse {}: {}",
                path.display(),
                e
            );
            return Vec::new();
        }
    };
    if config.mcp_servers.is_empty() {
        return Vec::new();
    }

    let total = config.mcp_servers.len();
    let mut config_path = path.to_string_lossy().into_owned();

    config
        .mcp_servers
        .into_iter()
        .enumerate()
        .map(|(i, (name, entry))| {
            let server_type = entry.server_type.unwrap_or_else(|| {
                if entry.url.is_some() {
                    "sse".to_string()
                } else {
                    "stdio".to_string()
                }
            });

            let item_config_path = if i + 1 == total {
                std::mem::take(&mut config_path)
            } else {
                config_path.clone()
            };

            McpServerInfo {
                name,
                command: entry.command,
                args: entry.args,
                server_type,
                url: entry.url,
                disabled: entry.disabled,
                project_scope: matches!(source, "project" | "local"),
                source: source.to_string(),
                config_path: item_config_path,
                env: entry.env,
                headers: entry.headers,
            }
        })
        .collect()
}

#[cfg(test)]
mod project_scope_tests {
    use super::*;

    /// #458: servers discovered from the working directory (project, local,
    /// project plugins) are stamped `project_scope`; user-scope servers
    /// (including user plugins) are never stamped.
    #[tokio::test]
    async fn discovery_stamps_project_scope_by_source() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();

        // User scope: <home>/.kervan/mcp.json + <home>/.kervan/plugins/*
        let user_root = home.path().join(".kervan");
        std::fs::create_dir_all(&user_root).unwrap();
        std::fs::write(
            user_root.join("mcp.json"),
            r#"{"mcpServers":{"user-srv":{"command":"echo"}}}"#,
        )
        .unwrap();
        let user_plugin = user_root.join("plugins").join("p1");
        std::fs::create_dir_all(&user_plugin).unwrap();
        std::fs::write(
            user_plugin.join("mcp.json"),
            r#"{"mcpServers":{"user-plugin-srv":{"command":"echo"}}}"#,
        )
        .unwrap();

        // Project scope: cwd mcp.json + project plugin + local
        let kdir = project.path().join(".kervan");
        std::fs::create_dir_all(kdir.join("plugins").join("p2")).unwrap();
        std::fs::write(
            kdir.join("mcp.json"),
            r#"{"mcpServers":{"proj-srv":{"command":"echo"}}}"#,
        )
        .unwrap();
        std::fs::write(
            kdir.join("plugins").join("p2").join("mcp.json"),
            r#"{"mcpServers":{"proj-plugin-srv":{"command":"echo"}}}"#,
        )
        .unwrap();
        std::fs::write(
            kdir.join("mcp.local.json"),
            r#"{"mcpServers":{"local-srv":{"command":"echo"}}}"#,
        )
        .unwrap();

        let found = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        let scope_of = |name: &str| {
            found
                .iter()
                .find(|s| s.name == name)
                .map(|s| s.project_scope)
                .unwrap_or_else(|| panic!("server {name} not discovered"))
        };
        assert!(!scope_of("user-srv"), "user scope is not project-gated");
        assert!(
            !scope_of("user-plugin-srv"),
            "user plugins are not project-gated"
        );
        assert!(scope_of("proj-srv"), "project mcp.json is project-gated");
        assert!(
            scope_of("proj-plugin-srv"),
            "project plugins are project-gated"
        );
        assert!(scope_of("local-srv"), "local mcp.json is project-gated");
    }

    #[test]
    fn test_mcp_server_info_debug_redacts_env_and_headers() {
        let mut env = HashMap::new();
        env.insert("API_KEY".to_string(), "sk-super-secret-123".to_string());
        let mut headers = HashMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer top-secret-token".to_string(),
        );
        let info = McpServerInfo {
            name: "demo".to_string(),
            command: Some("node".to_string()),
            args: vec![],
            server_type: "http".to_string(),
            url: Some("https://example.com".to_string()),
            disabled: false,
            source: "user".to_string(),
            config_path: "/tmp/mcp.json".to_string(),
            env,
            headers,
            project_scope: false,
        };
        let dbg = format!("{info:?}");
        assert!(dbg.contains("API_KEY"));
        assert!(dbg.contains("Authorization"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("sk-super-secret-123"));
        assert!(!dbg.contains("top-secret-token"));
    }
}
