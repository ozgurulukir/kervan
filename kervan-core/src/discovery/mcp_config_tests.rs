#[cfg(test)]
mod tests {
    use super::super::mcp_config::*;
    use super::super::UserHomes;
    use std::path::Path;
    use tempfile::tempdir;
    use tokio::fs;

    /// Write a one-server `mcp.json` at `<dir>/mcp.json` (#371).
    async fn write_mcp_config(dir: &Path, name: &str) {
        fs::create_dir_all(dir).await.unwrap();
        fs::write(
            dir.join("mcp.json"),
            format!(
                r#"{{"mcpServers": {{"{name}": {{"command": "{name}-bin", "type": "stdio"}}}}}}"#
            ),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn test_discover_mcp_servers_empty() {
        let home = tempdir().unwrap();
        let dir = tempdir().unwrap();
        let servers = discover_mcp_servers_in(Some(home.path()), dir.path()).await;
        assert!(
            servers.is_empty(),
            "empty roots produced servers: {servers:?}"
        );
    }

    #[tokio::test]
    async fn test_discover_mcp_servers_project() {
        let dir = tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        fs::create_dir_all(&kervan_dir).await.unwrap();

        let config_json = r#"{
            "mcpServers": {
                "test-server": {
                    "command": "node",
                    "args": ["index.js"],
                    "disabled": false,
                    "type": "stdio"
                }
            }
        }"#;
        fs::write(kervan_dir.join("mcp.json"), config_json)
            .await
            .unwrap();

        let home = tempdir().unwrap();
        let servers = discover_mcp_servers_in(Some(home.path()), dir.path()).await;
        assert_eq!(servers.len(), 1, "exactly the project server: {servers:?}");
        let s = &servers[0];
        assert_eq!(s.name, "test-server");
        assert_eq!(s.command.as_deref(), Some("node"));
        assert_eq!(s.args, vec!["index.js"]);
        assert_eq!(s.server_type, "stdio");
        assert_eq!(s.source, "project");
    }

    #[tokio::test]
    async fn test_discover_mcp_servers_local() {
        let dir = tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        fs::create_dir_all(&kervan_dir).await.unwrap();

        let config_json = r#"{
            "mcpServers": {
                "local-server": {
                    "url": "http://localhost:8080/sse",
                    "type": "sse"
                }
            }
        }"#;
        fs::write(kervan_dir.join("mcp.local.json"), config_json)
            .await
            .unwrap();

        let home = tempdir().unwrap();
        let servers = discover_mcp_servers_in(Some(home.path()), dir.path()).await;
        assert_eq!(servers.len(), 1, "exactly the local server: {servers:?}");
        let s = &servers[0];
        assert_eq!(s.name, "local-server");
        assert_eq!(s.url.as_deref(), Some("http://localhost:8080/sse"));
        assert_eq!(s.server_type, "sse");
        assert_eq!(s.source, "local");
    }

    /// Hermetic seam: with an empty temp home, discovery sees ONLY the
    /// injected roots — the real $HOME is never touched.
    #[tokio::test]
    async fn test_discover_injected_home_is_hermetic() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();

        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        assert!(servers.is_empty(), "expected no servers, got {servers:?}");

        fs::create_dir_all(home.path().join(".kervan"))
            .await
            .unwrap();
        fs::write(
            home.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"home-srv": {"command": "bin"}}}"#,
        )
        .await
        .unwrap();
        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "home-srv");
        assert_eq!(servers[0].source, "user");
    }

    #[tokio::test]
    async fn test_env_field_parsed_but_never_serialized() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        fs::create_dir_all(home.path().join(".kervan"))
            .await
            .unwrap();
        fs::write(
            home.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"with-env": {"command": "bin", "env": {"SECRET_TOKEN": "abc123"}}}}"#,
        )
        .await
        .unwrap();

        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers[0].env.get("SECRET_TOKEN").map(String::as_str),
            Some("abc123")
        );
        // The RPC response serializes McpServerInfo directly: env must not
        // appear in it or the secret would leak to every client.
        let wire = serde_json::to_value(&servers[0]).unwrap();
        assert!(wire.get("env").is_none());
    }

    #[tokio::test]
    async fn test_headers_field_parsed_but_never_serialized() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        fs::create_dir_all(home.path().join(".kervan"))
            .await
            .unwrap();
        fs::write(
            home.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"with-headers": {"type": "http", "url": "https://mcp.example/mcp", "headers": {"Authorization": "Bearer abc123"}}}}"#,
        )
        .await
        .unwrap();

        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers[0].headers.get("Authorization").map(String::as_str),
            Some("Bearer abc123")
        );
        // Header values are credentials: they must never reach an RPC
        // response (same discipline as `env`).
        let wire = serde_json::to_value(&servers[0]).unwrap();
        assert!(wire.get("headers").is_none());
    }

    #[tokio::test]
    async fn test_duplicate_name_first_source_wins() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        fs::create_dir_all(home.path().join(".kervan"))
            .await
            .unwrap();
        fs::create_dir_all(project.path().join(".kervan"))
            .await
            .unwrap();
        fs::write(
            home.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"dup": {"command": "home-bin"}}}"#,
        )
        .await
        .unwrap();
        fs::write(
            project.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"dup": {"command": "project-bin"}}}"#,
        )
        .await
        .unwrap();

        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        let dups: Vec<_> = servers.iter().filter(|s| s.name == "dup").collect();
        assert_eq!(dups.len(), 1, "duplicate must be deduped: {dups:?}");
        assert_eq!(dups[0].command.as_deref(), Some("home-bin"));
        assert_eq!(dups[0].source, "user");
    }

    #[tokio::test]
    async fn test_broken_config_file_warns_but_does_not_stop_discovery() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        fs::create_dir_all(home.path().join(".kervan"))
            .await
            .unwrap();
        fs::create_dir_all(project.path().join(".kervan"))
            .await
            .unwrap();
        fs::write(
            home.path().join(".kervan").join("mcp.json"),
            "{not valid json",
        )
        .await
        .unwrap();
        fs::write(
            project.path().join(".kervan").join("mcp.json"),
            r#"{"mcpServers": {"good": {"command": "bin"}}}"#,
        )
        .await
        .unwrap();

        let servers = discover_mcp_servers_in(Some(home.path()), project.path()).await;
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "good");
    }

    #[tokio::test]
    async fn test_load_mcp_config_assigns_config_path_to_every_server() {
        // The optimization moves `config_path` into the final item instead of
        // cloning it; every item (including the last) must still carry the
        // same path.
        let dir = tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        fs::write(
            &path,
            r#"{"mcpServers": {
                "alpha": {"command": "node", "type": "stdio"},
                "beta": {"command": "python", "type": "stdio"},
                "gamma": {"url": "http://127.0.0.1:9411", "type": "sse"}
            }}"#,
        )
        .await
        .unwrap();

        let servers = load_mcp_config(&path, "project").await;

        assert_eq!(servers.len(), 3);
        let expected = path.to_string_lossy().into_owned();
        for server in &servers {
            assert_eq!(
                server.config_path, expected,
                "{} must carry the config path (last item included)",
                server.name
            );
        }
    }
    /// #371: the user MCP config root follows the brand home (`KERVAN_HOME`),
    /// so `<KERVAN_HOME>/mcp.json` is discovered by a relocated daemon.
    #[tokio::test]
    async fn brand_home_mcp_config_is_honoured() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_mcp_config(brand.path(), "brand-server").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let servers = discover_mcp_servers_with_homes(cwd.path(), &homes).await;

        assert_eq!(servers.len(), 1, "only the brand server: {servers:?}");
        assert_eq!(servers[0].name, "brand-server");
        assert_eq!(servers[0].source, "user");
        assert!(servers[0]
            .config_path
            .starts_with(brand.path().to_string_lossy().as_ref()));
    }

    /// #371 compat: the legacy `$HOME/.kervan/mcp.json` root is still honoured.
    #[tokio::test]
    async fn legacy_home_mcp_config_is_still_honoured() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_mcp_config(&legacy.path().join(".kervan"), "legacy-server").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let servers = discover_mcp_servers_with_homes(cwd.path(), &homes).await;

        assert_eq!(servers.len(), 1, "only the legacy server: {servers:?}");
        assert_eq!(servers[0].name, "legacy-server");
        assert_eq!(servers[0].source, "user");
    }

    /// #371 precedence + dedupe: the brand home is read first, so a name
    /// defined in both roots resolves to the brand definition (first-wins)
    /// and the legacy root is never read twice.
    #[tokio::test]
    async fn brand_home_wins_over_legacy_for_duplicate_names() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_mcp_config(brand.path(), "duel-server").await;
        write_mcp_config(&legacy.path().join(".kervan"), "duel-server").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let servers = discover_mcp_servers_with_homes(cwd.path(), &homes).await;

        assert_eq!(servers.len(), 1, "first definition wins: {servers:?}");
        assert_eq!(servers[0].command.as_deref(), Some("duel-server-bin"));
        assert!(servers[0]
            .config_path
            .starts_with(brand.path().to_string_lossy().as_ref()));
    }

    /// #371 dedupe: with `KERVAN_HOME` unset (brand home == legacy home) the
    /// user config is read exactly once.
    #[tokio::test]
    async fn equal_brand_and_legacy_homes_read_user_config_once() {
        let cwd = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_mcp_config(&home.path().join(".kervan"), "once-server").await;

        let homes = UserHomes::from_legacy_home(Some(home.path()));
        let servers = discover_mcp_servers_with_homes(cwd.path(), &homes).await;

        assert_eq!(servers.len(), 1, "read once: {servers:?}");
        assert_eq!(servers[0].name, "once-server");
    }
}
