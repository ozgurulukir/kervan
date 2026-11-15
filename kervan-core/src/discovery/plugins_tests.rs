#[cfg(test)]
mod tests {
    use super::super::plugins::*;
    use super::super::UserHomes;
    use std::path::Path;
    use tempfile::tempdir;
    use tokio::fs;

    /// Write a user/plugin root: `<dir>/<name>/plugin.json` (#371).
    async fn write_plugin(plugins_dir: &Path, name: &str) {
        let plugin_dir = plugins_dir.join(name);
        fs::create_dir_all(&plugin_dir).await.unwrap();
        fs::write(
            plugin_dir.join("plugin.json"),
            format!(r#"{{"name": "{name}", "version": "1.0.0"}}"#),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn test_discover_plugins_empty() {
        let dir = tempdir().unwrap();
        let plugins = discover_plugins(dir.path()).await;
        // User-level (~/.kervan) dirs are scanned too, so we cannot assert
        // the whole list is empty. The invariant: an EMPTY project dir
        // contributes zero plugins.
        let prefix = dir.path().to_string_lossy().to_string();
        assert!(
            plugins.iter().all(|p| !p.path.starts_with(&prefix)),
            "empty project dir produced plugins: {:?}",
            plugins
        );
    }

    #[tokio::test]
    async fn test_discover_plugins_project() {
        let dir = tempdir().unwrap();
        let plugin_dir = dir.path().join(".kervan").join("plugins").join("my-plugin");
        fs::create_dir_all(&plugin_dir).await.unwrap();

        let manifest = r#"{
            "name": "my-plugin",
            "version": "1.0.0",
            "description": "A test plugin"
        }"#;
        fs::write(plugin_dir.join("plugin.json"), manifest)
            .await
            .unwrap();

        let plugins = discover_plugins(dir.path()).await;
        let p = plugins.iter().find(|p| p.name == "my-plugin");
        assert!(p.is_some());
        let plug = p.unwrap();
        assert_eq!(plug.version.as_deref(), Some("1.0.0"));
        assert_eq!(plug.description.as_deref(), Some("A test plugin"));
        assert_eq!(plug.source, "project");
    }
    /// #371: the user plugin root follows the brand home (`KERVAN_HOME`), so a
    /// relocated daemon still sees `<KERVAN_HOME>/plugins`.
    #[tokio::test]
    async fn brand_home_plugin_root_is_honoured() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_plugin(&brand.path().join("plugins"), "brand-plugin").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let plugins = discover_plugins_with_homes(cwd.path(), &homes).await;

        assert_eq!(plugins.len(), 1, "only the brand plugin: {plugins:?}");
        assert_eq!(plugins[0].name, "brand-plugin");
        assert_eq!(plugins[0].source, "user");
        assert!(plugins[0]
            .path
            .starts_with(brand.path().to_string_lossy().as_ref()));
    }

    /// #371 compat: the legacy `$HOME/.kervan/plugins` root is still honoured.
    #[tokio::test]
    async fn legacy_home_plugin_root_is_still_honoured() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_plugin(
            &legacy.path().join(".kervan").join("plugins"),
            "legacy-plugin",
        )
        .await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let plugins = discover_plugins_with_homes(cwd.path(), &homes).await;

        assert_eq!(plugins.len(), 1, "only the legacy plugin: {plugins:?}");
        assert_eq!(plugins[0].name, "legacy-plugin");
        assert_eq!(plugins[0].source, "user");
    }

    /// #371 dedupe: with `KERVAN_HOME` unset (brand home == legacy home) the
    /// user plugin root is scanned exactly once — no duplicated entries.
    #[tokio::test]
    async fn equal_brand_and_legacy_homes_scan_plugins_once() {
        let cwd = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_plugin(&home.path().join(".kervan").join("plugins"), "once-plugin").await;

        let homes = UserHomes::from_legacy_home(Some(home.path()));
        let plugins = discover_plugins_with_homes(cwd.path(), &homes).await;

        assert_eq!(plugins.len(), 1, "scanned once: {plugins:?}");
        assert_eq!(plugins[0].name, "once-plugin");
    }
}
