//! Containment for the client-supplied `evolution.export` path (#1192).
//! Only the state root and the session cwd are writable; traversal, symlink
//! escapes, and unresolvable paths fail closed. Every decision is audited.
use std::path::{Path, PathBuf};

async fn canonical_contained(path: &Path) -> Result<PathBuf, String> {
    let mut cursor = path.to_path_buf();
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match tokio::fs::symlink_metadata(&cursor).await {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "export path crosses a symlink: {}",
                        cursor.display()
                    ));
                }
                let mut result = tokio::fs::canonicalize(&cursor).await.map_err(|e| {
                    format!("cannot resolve export path {}: {}", cursor.display(), e)
                })?;
                for part in missing.iter().rev() {
                    result.push(part);
                }
                return Ok(result);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name().map(|n| n.to_os_string()) else {
                    return Err(format!("cannot resolve export path {}", path.display()));
                };
                missing.push(name);
                cursor.pop();
            }
            Err(e) => {
                return Err(format!(
                    "cannot inspect export path {}: {}",
                    cursor.display(),
                    e
                ));
            }
        }
    }
}

/// Resolve `requested` (relative to `session_cwd`) and require it to stay
/// inside a canonical allowed root. Returns the canonical target for writing.
pub(super) async fn contain_export_path(
    requested: &str,
    session_cwd: &Path,
) -> Result<PathBuf, String> {
    let fail = |reason: String| -> Result<PathBuf, String> {
        kervan_core::log_lifecycle!(warn, event = "evolution.export.rejected", path = %requested, reason = %reason);
        Err(reason)
    };
    if requested.is_empty() || requested.contains('\0') {
        return fail("export path is empty or contains NUL".to_string());
    }
    let raw = Path::new(requested);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        session_cwd.join(raw)
    };
    let mut roots = Vec::new();
    if let Some(home) = kervan_core::brand_home::home_opt() {
        if let Ok(root) = tokio::fs::canonicalize(home).await {
            roots.push(root);
        }
    }
    if let Ok(root) = tokio::fs::canonicalize(session_cwd).await {
        roots.push(root);
    }
    if roots.is_empty() {
        return fail("no resolvable export root".to_string());
    }
    let contained = match canonical_contained(&candidate).await {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    if !roots.iter().any(|root| contained.starts_with(root)) {
        return fail(format!(
            "export path escapes allowed roots: {}",
            contained.display()
        ));
    }
    kervan_core::log_lifecycle!(info, event = "evolution.export.allowed", path = %contained.display());
    Ok(contained)
}
