//! Static file serving, ported from `gateways/web/src/staticServe.ts`.
//!
//! Kept decoupled from the auth/origin gates so serving rules are testable
//! without booting a server. Both the root and the requested path are
//! canonicalized (`realpath`) and containment is re-checked after resolution,
//! so a symlink inside the UI dir cannot read a file outside it.

use crate::asset_cache::AssetCache;
use crate::asset_response::respond_with_asset;
use crate::rejection_log::{loggable, RejectionLog};
use crate::security_headers::SECURITY_HEADERS;
use crate::static_assets::mime_for;
use bytes::Bytes;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

pub struct StaticResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Option<Bytes>,
}

/// Lexically resolve a decoded URL path under `root`. A `..` that climbs above
/// the root leaves it, so the containment check rejects the request.
pub fn join_url(root: &Path, url_path: &str) -> PathBuf {
    let mut resolved = root.to_path_buf();
    for component in Path::new(url_path).components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    resolved
}

/// True only when `candidate` is `root` itself or sits beneath it.
pub fn is_contained(root: &Path, candidate: &Path) -> bool {
    candidate.strip_prefix(root).is_ok_and(|relative| {
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    })
}

/// A UI directory is usable only when it is a real directory whose
/// `index.html` resolves inside it. This validates the cwd fallbacks, which
/// otherwise accepted any attacker-influenced `./dist` with a symlinked
/// entry document (#1200).
pub fn validate_ui_dir(candidate: &Path) -> Option<PathBuf> {
    let root = std::fs::canonicalize(candidate).ok()?;
    if !std::fs::metadata(&root).ok()?.is_dir() {
        return None;
    }
    let index = std::fs::canonicalize(root.join("index.html")).ok()?;
    if !is_contained(&root, &index) || !std::fs::metadata(&index).ok()?.is_file() {
        return None;
    }
    Some(root)
}

/// Built SolidJS bundle (`ui/dist`, #1239), resolved in order: the
/// `KERVAN_UI_DIST` operator override (installed binaries have no repo
/// checkout), the repo layout, the state root, then cwd fallbacks — all
/// through the same validator. A sentinel with no files is returned when
/// none pass containment, so serving fails closed instead of falling back
/// to an unvalidated `./dist`.
pub fn resolve_ui_dir() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(dir) = std::env::var("KERVAN_UI_DIST") {
        let dir = dir.trim();
        if !dir.is_empty() {
            candidates.push(PathBuf::from(dir));
        }
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/dist"));
    if let Some(state_root) = kervan_core::brand_home::state_dir("web/ui") {
        candidates.push(state_root);
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("ui/dist"));
        candidates.push(cwd.join("dist"));
    }
    candidates
        .into_iter()
        .find_map(|candidate| validate_ui_dir(&candidate))
        .unwrap_or_else(|| PathBuf::from("__kervan_ui_missing__"))
}

pub struct StaticServe {
    root: PathBuf,
    cache: AssetCache,
    rejection_log: Arc<RejectionLog>,
}

impl StaticServe {
    pub fn new(root: PathBuf) -> Self {
        Self::with_rejection_log(
            root,
            Arc::new(RejectionLog::new(|message| tracing::warn!("{message}"))),
        )
    }

    pub fn with_rejection_log(root: PathBuf, rejection_log: Arc<RejectionLog>) -> Self {
        let root =
            validate_ui_dir(&root).unwrap_or_else(|| std::fs::canonicalize(&root).unwrap_or(root));
        Self {
            root,
            cache: AssetCache::default(),
            rejection_log,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Serve one decoded path. A 403 is returned outside the root, a 404 when
    /// the file is gone, a 304 when the validator matches, and 200 with gzip
    /// when it is accepted.
    pub async fn serve(
        &self,
        url_path: &str,
        accept_encoding: Option<&str>,
        if_none_match: Option<&str>,
        extra_headers: &[(String, String)],
    ) -> StaticResponse {
        let requested = join_url(
            &self.root,
            if url_path == "/" {
                "index.html"
            } else {
                url_path
            },
        );
        if !is_contained(&self.root, &requested) {
            return refusal(403, "Forbidden");
        }
        // Reads follow symlinks, so re-check after canonicalization. A link
        // inside the UI dir to a file outside is refused before its bytes are read.
        let canonical = tokio::fs::canonicalize(&requested)
            .await
            .unwrap_or_else(|_| requested.clone());
        if !is_contained(&self.root, &canonical) {
            return refusal(403, "Forbidden");
        }
        let content_type = mime_for(&canonical).to_owned();
        let asset = match respond_with_asset(
            &self.cache,
            &canonical,
            &content_type,
            accept_encoding,
            if_none_match,
        )
        .await
        {
            Ok(Some(asset)) => asset,
            _ => {
                let safe = loggable(url_path, 80);
                self.rejection_log.log(
                    &format!("404@{safe}"),
                    &format!("[web-static] 404 for {safe}"),
                );
                return refusal(404, "Not Found");
            }
        };
        let mut headers = asset.headers;
        headers.extend(extra_headers.iter().cloned());
        // Security headers win: an extra-header caller cannot relax the CSP.
        for (name, value) in SECURITY_HEADERS {
            headers.push((name.to_owned(), value.to_owned()));
        }
        StaticResponse {
            status: asset.status,
            headers,
            body: asset.body,
        }
    }
}

/// Trailing-slash and encoded variants that resolve onto index.html cannot
/// skip the entry-document token gate.
pub fn resolves_to_entry_document(root: &Path, pathname: &str) -> bool {
    // `/` and trailing-slash / encoded variants resolve onto index.html and
    // must not slip past the token gate on a raw-string compare.
    let resolved = if pathname == "/" {
        "index.html"
    } else {
        pathname
    };
    join_url(root, resolved) == join_url(root, "index.html")
}

fn refusal(status: u16, body: &'static str) -> StaticResponse {
    StaticResponse {
        status,
        headers: SECURITY_HEADERS
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        body: Some(Bytes::from_static(body.as_bytes())),
    }
}

#[cfg(test)]
#[path = "static_serve_tests.rs"]
mod tests;
