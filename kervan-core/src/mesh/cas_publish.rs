// Worker-side CAS manifest publication (issue #160 item 5).
//
// After an inbound `subagent_task` execution, the [`crate::mesh::MeshWorker`]
// publishes the caller-requested deliverable files into the node's local
// [`CasStore`] and injects a `deliverables` manifest ({path, urn, sha256})
// into the attested response; the caller materializes them via the CAS return
// leg (`remote_dispatch/cas_return.rs`).
//
// Contract:
// - Discovery is an EXPLICIT LIST: the request's optional `deliverables`
//   array names the produced files the caller wants back (relative paths).
//   An empty or missing list means no publication; an empty `project_slug`
//   skips entirely (the peer tenant gate could never resolve a slugless URN).
// - Every requested path re-passes worktree containment before any read:
//   lexical validation (absolute paths and `..` rejected), a regular-file
//   check that refuses symlinks, and a canonical-parent check that refuses
//   symlinked intermediate directories escaping the execution dir.
//   Hardlinks are indistinguishable from regular files and are not refused —
//   no escalation: anything the sandboxed agent can hardlink it can read.
// - The manifest carries only path / urn / sha256 — never absolute paths,
//   file contents, or environment material.
// - Every failure is loud (stderr + `dispatch.remote` feed event) and never
//   fails the agent run: publication degrades, the execution outcome stands.

use crate::brand;
use crate::engine::catalog::entry::{IndexEntry, Provenance};
use crate::engine::catalog::store::{CatalogStore, PERSPECTIVE_PUBLISHER};
use crate::fs_atomic::validate_in_tree_rel;
use crate::mesh::cas::{sha256_file_streaming, CasStore, CAS_MAX_TRANSFER_BYTES};
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use std::path::{Path, PathBuf};

/// Upper bound on deliverables published per dispatch, mirroring the caller
/// side's materialization cap. Excess requested paths are loudly skipped.
pub const MAX_CAS_DELIVERABLES: usize = 16;

/// One published deliverable entry injected into the attested response
/// manifest. The wire shape the CAS return leg parses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PublishedDeliverable {
    pub path: String,
    pub urn: String,
    pub sha256: String,
}

/// Extracts the caller-declared `deliverables` relative paths from a
/// `subagent_task` request input. Non-string and empty entries are skipped;
/// an empty or missing list means no publication.
pub fn requested_deliverables(input: &serde_json::Value) -> Vec<String> {
    input
        .get("deliverables")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Builds the 5-part artifact URN (`urn:kervan:artifact:<project>:<id>`)
/// whose `parts[3]` the serving node's tenant gate resolves to the project.
/// The content hash is the id: serving resolves by digest, and a slugless or
/// 4-part URN would fail [`crate::mesh::cas::peer_allows_urn`] closed.
pub fn artifact_urn(project_slug: &str, sha256: &str) -> String {
    format!("{}{project_slug}:{sha256}", brand::ARTIFACT_URN_PREFIX)
}

/// Mirrors the CAS return leg's failure-visibility pattern: `ok` stays `true`
/// (the dispatch itself succeeded), `status` carries the per-file verdict.
fn emit_cas_publish(call_id: &str, path: &str, status: &str, reason: &str) {
    emit_global(
        FeedEvent::new(EventKind::DispatchRemote)
            .extra("ok", serde_json::json!(true))
            .extra("call_id", serde_json::json!(call_id))
            .extra(
                "cas_publish",
                serde_json::json!({ "path": path, "status": status }),
            )
            .extra("reason", serde_json::json!(reason)),
    );
}

fn skip_loudly(call_id: &str, path: &str, status: &str, reason: &str) {
    eprintln!("[cas-publish] skipping '{path}' ({status}): {reason}");
    emit_cas_publish(call_id, path, status, reason);
}

/// Containment + regular-file gate for one requested path: lexical
/// validation, symlink refusal (final component and intermediate
/// directories), and existence. Returns the verified file path.
async fn resolve_contained_file(execution_dir: &Path, rel: &str) -> Result<PathBuf, String> {
    validate_in_tree_rel(Path::new(rel)).map_err(|e| e.to_string())?;
    let file = execution_dir.join(rel);
    let meta = tokio::fs::symlink_metadata(&file)
        .await
        .map_err(|e| format!("not accessible: {e}"))?;
    if meta.is_symlink() {
        return Err("path is a symlink".to_string());
    }
    if !meta.is_file() {
        return Err("not a regular file".to_string());
    }
    // Lexical validation cannot see pre-existing symlinks inside the
    // execution dir, so the canonical parent must stay inside the canonical
    // execution dir (the file exists, hence its parent does too).
    let canon_dir = tokio::fs::canonicalize(execution_dir)
        .await
        .map_err(|e| format!("canonicalize exec dir failed: {e}"))?;
    let parent = file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| execution_dir.to_path_buf());
    let canon_parent = tokio::fs::canonicalize(&parent)
        .await
        .map_err(|e| format!("canonicalize parent failed: {e}"))?;
    if !canon_parent.starts_with(&canon_dir) {
        return Err("symlinked parent escapes the execution dir".to_string());
    }
    Ok(file)
}

/// Publishes the requested deliverable files into `store`, returning the
/// manifest entries for everything that made it. Per-file failures are loud
/// (stderr + feed event) and skipped; the run never fails here.
/// `max_file_bytes` bounds a single publish (production passes
/// [`CAS_MAX_TRANSFER_BYTES`], tests shrink it).
///
/// Resumable re-publish (#180 item 3): a deliverable whose identity
/// metadata (project, canonical path, size, mtime) matches the store's hash
/// memo AND whose blob still exists in the store reuses the memoized sha —
/// no re-read, no re-hash, no re-verify. When every requested deliverable
/// hits, the manifest is byte-identical to the previous publish and a
/// `resumable: N/N cache-hit` line marks the short-circuit. The memo is
/// local trusted state (ccache-class tradeoff — see `mesh::cas_memo`);
/// [`CAS_FORCE_REHASH_ENV`] bypasses it.
pub async fn publish_deliverables(
    store: &CasStore,
    execution_dir: &Path,
    project_slug: &str,
    requested: &[String],
    max_file_bytes: usize,
    call_id: &str,
) -> Vec<PublishedDeliverable> {
    publish_deliverables_inner(
        store,
        execution_dir,
        project_slug,
        requested,
        max_file_bytes,
        call_id,
        cas_force_rehash_from_env(),
    )
    .await
}

/// Escape hatch for the publish-side hash memo (#180 item 3): when set to
/// exactly `1`, every publish re-hashes from the bytes, ignoring memo
/// entries — for distrust or forensic scenarios. The recomputed digests
/// still refresh the memo, so unsetting the knob resumes normal hits.
pub const CAS_FORCE_REHASH_ENV: &str = "KERVAN_CAS_FORCE_REHASH";

fn cas_force_rehash_from_env() -> bool {
    std::env::var(CAS_FORCE_REHASH_ENV).ok().as_deref() == Some("1")
}

async fn publish_deliverables_inner(
    store: &CasStore,
    execution_dir: &Path,
    project_slug: &str,
    requested: &[String],
    max_file_bytes: usize,
    call_id: &str,
    force_rehash: bool,
) -> Vec<PublishedDeliverable> {
    if requested.len() > MAX_CAS_DELIVERABLES {
        let reason = format!(
            "{} requested deliverables exceed the {} cap — excess skipped",
            requested.len(),
            MAX_CAS_DELIVERABLES
        );
        eprintln!("[cas-publish] {reason}");
        emit_cas_publish(call_id, "*", "manifest_truncated", &reason);
    }
    let mut manifest = Vec::new();
    let mut memo_hits: usize = 0;
    for rel in requested.iter().take(MAX_CAS_DELIVERABLES) {
        let file = match resolve_contained_file(execution_dir, rel).await {
            Ok(f) => f,
            Err(reason) => {
                skip_loudly(call_id, rel, "path_rejected", &reason);
                continue;
            }
        };
        let meta = tokio::fs::metadata(&file).await.ok();
        let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = meta.as_ref().and_then(|m| m.modified().ok());
        if len as usize > max_file_bytes {
            skip_loudly(
                call_id,
                rel,
                "oversize",
                &format!("file size {len} exceeds the CAS cap {max_file_bytes}"),
            );
            continue;
        }
        // Memo key material: the canonical path (containment already
        // verified the parent; the final component is a proven regular
        // file) plus size + mtime. Without an mtime (exotic filesystems)
        // the memo is skipped for this file — never a stale hit.
        let canon_file = match mtime {
            Some(_) => tokio::fs::canonicalize(&file).await.ok(),
            None => None,
        };
        if !force_rehash {
            if let (Some(canon), Some(mtime)) = (&canon_file, mtime) {
                if let Some(sha256) = store.memo_lookup_sha(project_slug, canon, len, mtime) {
                    memo_hits += 1;
                    // Attribution refresh (issue #447): a serve-time serve
                    // requires the request URN's project to corroborate the
                    // blob's recorded attribution. The memo key already
                    // carries this project, so re-stamping is idempotent.
                    store.attribute(&sha256, project_slug).await;
                    manifest.push(PublishedDeliverable {
                        path: rel.clone(),
                        urn: artifact_urn(project_slug, &sha256),
                        sha256,
                    });
                    continue;
                }
            }
        }
        let sha256 = match sha256_file_streaming(&file).await {
            Ok(sha) => sha,
            Err(e) => {
                skip_loudly(call_id, rel, "hash_failed", &e.to_string());
                continue;
            }
        };
        if !store.contains(&sha256) {
            // Async-persistence convention: the streaming cache write runs on
            // the blocking pool. `write_file_verified` re-verifies the
            // regular-file verdict at read time (the async verdict above and
            // this blocking read can be seconds apart), re-checks the size cap
            // mid-stream, and re-hashes while copying so the verified digest
            // gates the rename — a file swapped between the contains-check and
            // the read can never be stored under a digest it does not match.
            let cache_store = store.clone();
            let cache_file = file.clone();
            let cache_sha = sha256.clone();
            let written = tokio::task::spawn_blocking(move || {
                cache_store.write_file_verified(&cache_sha, &cache_file, max_file_bytes)
            })
            .await;
            if let Err(reason) = written
                .map_err(|e| e.to_string())
                .and_then(|r| r.map(|_| ()).map_err(|e| e.to_string()))
            {
                skip_loudly(call_id, rel, "cache_write_failed", &reason);
                continue;
            }
        }
        if let (Some(canon), Some(mtime)) = (&canon_file, mtime) {
            store
                .memo_record_sha(project_slug, canon, len, mtime, &sha256)
                .await;
        }
        // Serve-time tenant attribution (issue #447): the blob is now
        // provisioned under this project's URN namespace, so only fetches
        // whose URN names THIS project can ever serve it.
        store.attribute(&sha256, project_slug).await;
        manifest.push(PublishedDeliverable {
            path: rel.clone(),
            urn: artifact_urn(project_slug, &sha256),
            sha256,
        });
    }
    // Whole-manifest fast path (#180 item 3): every requested deliverable
    // memo-hit with store presence — the manifest is unchanged and no
    // per-file hashing or cache writing happened.
    let taken = requested.len().min(MAX_CAS_DELIVERABLES);
    if memo_hits > 0 && memo_hits == taken {
        eprintln!(
            "[cas-publish] resumable: {memo_hits}/{taken} cache-hit — manifest unchanged, no re-hash"
        );
    }
    manifest
}

/// Origin-side catalog registration context (#208 W5): the publishing node's
/// own catalog and sovereign node URN. Both are node-local facts — no peer
/// input flows into the registration.
pub struct PublishOrigin<'a> {
    pub catalog: &'a CatalogStore,
    pub node_urn: &'a str,
}

/// Registers one published deliverable in the PUBLISHING node's catalog
/// (#208 W5, origin viewpoint). The sha is the locally computed digest the
/// publish loop just verified against the written bytes; the URN is minted
/// locally from the project slug — nothing here trusts peer-supplied
/// identity (#210 discipline). Manifest-declared entries only (the caller
/// passes exactly the manifest), so cache-only writes never register.
/// Failures are non-fatal: logged loudly, the publication stands.
async fn register_cas_publication(
    origin: &PublishOrigin<'_>,
    agent_id: Option<&str>,
    team_id: Option<&str>,
    published: &PublishedDeliverable,
    execution_dir: &Path,
    call_id: &str,
) {
    let (category, slug, _) = match IndexEntry::parse_urn(&published.urn) {
        Ok(parts) => parts,
        Err(e) => {
            skip_loudly(
                call_id,
                &published.path,
                "catalog_registration_failed",
                &format!(
                    "locally minted URN '{}' failed to parse: {e}",
                    published.urn
                ),
            );
            return;
        }
    };
    let file = execution_dir.join(&published.path);
    let size_bytes = tokio::fs::metadata(&file)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let name = Path::new(&published.path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| published.path.clone());
    let entry = IndexEntry {
        urn: published.urn.clone(),
        category,
        name,
        relative_path: PathBuf::from(&published.path),
        content_hash: published.sha256.clone(),
        size_bytes,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: slug,
            agent_id: agent_id.map(str::to_string),
            team_id: team_id.map(str::to_string),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "content_sha256": published.sha256,
            "origin_node": origin.node_urn,
            "source": "cas_publish",
            "perspective": PERSPECTIVE_PUBLISHER,
            "attested": true,
        }),
    };
    if let Err(e) = origin.catalog.insert(entry).await {
        skip_loudly(
            call_id,
            &published.path,
            "catalog_registration_failed",
            &format!("catalog insert: {e}"),
        );
    }
}

/// Request-shaped publication for one inbound execution: reads the requested
/// paths and project slug from the request input, the execution dir from the
/// tool result, publishes into `store`, and overwrites
/// `result_data["deliverables"]` with the manifest. No-ops when nothing was
/// requested or the slug is missing (the result data is left untouched).
/// `worktree_base` bounds the accepted execution dir: a dir outside it (or a
/// missing base — fail closed) refuses publication loudly, so the tool
/// result can never point publication at arbitrary node paths.
/// With `origin` set (#208 W5), every manifest-declared publication also
/// registers an origin-side catalog entry on the PUBLISHING node —
/// non-fatal, log-and-continue on failure.
pub async fn publish_request_deliverables(
    store: &CasStore,
    request_input: &serde_json::Value,
    result_data: &mut serde_json::Value,
    call_id: &str,
    worktree_base: Option<&Path>,
    origin: Option<&PublishOrigin<'_>>,
) {
    let requested = requested_deliverables(request_input);
    if requested.is_empty() {
        return;
    }
    let project_slug = request_input
        .get("project_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if project_slug.is_empty() {
        skip_loudly(
            call_id,
            "*",
            "skipped_no_project",
            "deliverables requested without 'project_slug' — the tenant gate could never resolve the artifact URN",
        );
        return;
    }
    let Some(exec_dir) = result_data
        .get("execution_dir")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
    else {
        skip_loudly(
            call_id,
            "*",
            "skipped_no_exec_dir",
            "deliverables requested but the tool result carries no execution_dir",
        );
        return;
    };
    let bounded = match (worktree_base, tokio::fs::canonicalize(&exec_dir).await) {
        (Some(base), Ok(dir)) => match tokio::fs::canonicalize(base).await {
            Ok(base) => dir.starts_with(&base),
            Err(_) => false,
        },
        _ => false,
    };
    if !bounded {
        skip_loudly(
            call_id,
            "*",
            "skipped_outside_worktree",
            "execution_dir is missing or outside the worktree base — publication refused",
        );
        return;
    }
    let manifest = publish_deliverables(
        store,
        &exec_dir,
        &project_slug,
        &requested,
        CAS_MAX_TRANSFER_BYTES,
        call_id,
    )
    .await;
    // Origin-side registration (#208 W5): the publisher vouches for the
    // bytes it just wrote — sha computed locally, origin = this node.
    if let Some(origin) = origin {
        let agent_id = request_input
            .get("agent_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let team_id = request_input
            .get("team_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        for published in &manifest {
            register_cas_publication(origin, agent_id, team_id, published, &exec_dir, call_id)
                .await;
        }
    }
    result_data["deliverables"] = serde_json::json!(manifest);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::cas::extract_project_from_urn;
    use sha2::{Digest, Sha256};

    fn sha_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn write_exec_file(dir: &Path, rel: &str, bytes: &[u8]) {
        let dest = dir.join(rel);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, bytes).unwrap();
    }

    /// Publish happy path: the file is content-addressed into the store and
    /// the manifest entry carries a correct 5-part URN.
    #[tokio::test]
    async fn t_publish_happy_path_populates_store_and_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"published artifact";
        write_exec_file(&exec_dir, "out/a.md", content);
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "call-1",
        )
        .await;

        assert_eq!(manifest.len(), 1, "{manifest:?}");
        let sha = sha_hex(content);
        assert_eq!(manifest[0].path, "out/a.md");
        assert_eq!(manifest[0].sha256, sha);
        assert_eq!(manifest[0].urn, format!("urn:kervan:artifact:proj-x:{sha}"));
        assert_eq!(
            extract_project_from_urn(&manifest[0].urn),
            Some("proj-x".to_string()),
            "tenant gate must resolve the URN's project"
        );
        assert!(store.contains(&sha));
        assert_eq!(store.read(&sha).unwrap(), content);
    }

    /// Worktree-escape candidates (`..` traversal, absolute paths) are
    /// rejected before any byte is read; nothing lands in the store.
    #[tokio::test]
    async fn t_publish_rejects_escape_candidates() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        std::fs::create_dir_all(&exec_dir).unwrap();
        std::fs::write(tmp.path().join("escape.txt"), b"outside").unwrap();
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let requested = vec![
            "../escape.txt".to_string(),
            tmp.path().join("escape.txt").to_string_lossy().to_string(),
        ];

        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &requested,
            CAS_MAX_TRANSFER_BYTES,
            "call-2",
        )
        .await;

        assert!(
            manifest.is_empty(),
            "escapes must not publish: {manifest:?}"
        );
        assert!(!store.contains(&sha_hex(b"outside")));
    }

    /// Oversize files and entries beyond the per-dispatch cap are skipped
    /// loudly while the rest of the run still succeeds.
    #[tokio::test]
    async fn t_publish_skips_oversize_and_excess_loudly() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "big.bin", &[0u8; 16]);
        write_exec_file(&exec_dir, "small.bin", b"ok");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["big.bin".to_string(), "small.bin".to_string()],
            8,
            "call-3",
        )
        .await;
        assert_eq!(
            manifest.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(),
            vec!["small.bin"],
            "oversize file skipped, sibling published"
        );

        let requested: Vec<String> = (0..MAX_CAS_DELIVERABLES + 5)
            .map(|i| {
                let rel = format!("many-{i}.txt");
                write_exec_file(&exec_dir, &rel, format!("body-{i}").as_bytes());
                rel
            })
            .collect();
        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &requested,
            CAS_MAX_TRANSFER_BYTES,
            "call-4",
        )
        .await;
        assert_eq!(manifest.len(), MAX_CAS_DELIVERABLES);
    }

    /// Request-level gate: an empty project_slug means NO publication — the
    /// result data is left untouched and the store stays empty.
    #[tokio::test]
    async fn t_request_level_empty_project_slug_skips_publication() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "a.txt", b"body");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let mut result_data = serde_json::json!({ "execution_dir": exec_dir });
        let request_input = serde_json::json!({ "project_slug": "", "deliverables": ["a.txt"] });

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "call-5",
            Some(tmp.path()),
            None,
        )
        .await;

        assert!(result_data.get("deliverables").is_none());
        assert!(!store.contains(&sha_hex(b"body")));
    }

    /// Request-level happy path: the manifest is injected into the result
    /// data as object entries; an empty list means no publication at all.
    #[tokio::test]
    async fn t_request_level_injects_manifest_and_respects_empty_list() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "sub/b.txt", b"deliver me");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let mut result_data = serde_json::json!({ "execution_dir": exec_dir });
        let request = |deliverables: serde_json::Value| serde_json::json!({ "project_slug": "proj-x", "deliverables": deliverables });

        publish_request_deliverables(
            &store,
            &request(serde_json::json!([])),
            &mut result_data,
            "call-6",
            Some(tmp.path()),
            None,
        )
        .await;
        assert!(result_data.get("deliverables").is_none());

        publish_request_deliverables(
            &store,
            &request(serde_json::json!(["sub/b.txt"])),
            &mut result_data,
            "call-6",
            Some(tmp.path()),
            None,
        )
        .await;
        let entries = result_data["deliverables"].as_array().unwrap();
        let sha = sha_hex(b"deliver me");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["path"], "sub/b.txt");
        assert_eq!(entries[0]["sha256"], serde_json::json!(sha));
        assert_eq!(
            entries[0]["urn"],
            serde_json::json!(format!("urn:kervan:artifact:proj-x:{sha}"))
        );
    }

    /// A symlinked FINAL component is refused: a link pointing outside the
    /// execution dir must not publish the outside bytes, and the run
    /// continues (store untouched, no panic).
    #[cfg(unix)]
    #[tokio::test]
    async fn t_publish_refuses_symlinked_file() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        std::fs::create_dir_all(&exec_dir).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, b"secret bytes").unwrap();
        std::os::unix::fs::symlink(&outside, exec_dir.join("link.txt")).unwrap();
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["link.txt".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "call-7",
        )
        .await;

        assert!(
            manifest.is_empty(),
            "symlinked file must be refused: {manifest:?}"
        );
        assert!(!store.contains(&sha_hex(b"secret bytes")));
    }

    /// A symlinked INTERMEDIATE directory is refused by the canonical-parent
    /// check: lexical validation alone cannot see `sub` → outside-dir, and
    /// nothing inside may be reachable through an escaping link.
    #[cfg(unix)]
    #[tokio::test]
    async fn t_publish_refuses_symlinked_parent_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        std::fs::create_dir_all(&exec_dir).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("x.txt"), b"escapee").unwrap();
        std::os::unix::fs::symlink(&outside, exec_dir.join("sub")).unwrap();
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let manifest = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["sub/x.txt".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "call-8",
        )
        .await;

        assert!(
            manifest.is_empty(),
            "symlinked parent must be refused: {manifest:?}"
        );
        assert!(!store.contains(&sha_hex(b"escapee")));
    }

    /// Defense-in-depth: an execution_dir outside the worker's worktree base
    /// (or a missing base — fail closed) refuses publication entirely, so a
    /// tool result can never point publication at arbitrary node paths.
    /// The base and the rogue dir both REALLY exist, so canonicalize
    /// succeeds on both sides and the refusal is exercised by the actual
    /// `starts_with` containment comparison — not by a canonicalize failure
    /// on a never-created base (which would pass even if the comparison
    /// regressed to always-true).
    #[tokio::test]
    async fn t_request_level_refuses_exec_dir_outside_worktree_base() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("worktrees");
        std::fs::create_dir_all(&base).unwrap();
        let rogue_dir = tmp.path().join("rogue");
        write_exec_file(&rogue_dir, "x.txt", b"body");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let mut result_data = serde_json::json!({ "execution_dir": rogue_dir });
        let request_input =
            serde_json::json!({ "project_slug": "proj-x", "deliverables": ["x.txt"] });

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "call-9",
            Some(&base),
            None,
        )
        .await;
        assert!(result_data.get("deliverables").is_none());
        assert!(!store.contains(&sha_hex(b"body")));

        // Fail closed when no base exists at all.
        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "call-10",
            None,
            None,
        )
        .await;
        assert!(result_data.get("deliverables").is_none());
        assert!(!store.contains(&sha_hex(b"body")));
    }

    /// The positive control for the containment comparison above: an
    /// execution dir INSIDE a real worktree base canonicalizes on both
    /// sides and publishes — pinning that the gate accepts containment
    /// (not merely that it refuses everything).
    #[tokio::test]
    async fn t_request_level_publishes_exec_dir_inside_worktree_base() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("worktrees");
        let exec_dir = base.join("wt-a/exec");
        write_exec_file(&exec_dir, "x.txt", b"body");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let mut result_data = serde_json::json!({ "execution_dir": exec_dir });
        let request_input =
            serde_json::json!({ "project_slug": "proj-x", "deliverables": ["x.txt"] });

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "call-11",
            Some(&base),
            None,
        )
        .await;
        let entries = result_data["deliverables"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["path"], "x.txt");
        assert!(store.contains(&sha_hex(b"body")));
    }

    // ---- #180 item 3: resumable re-publish (hash memo) ----

    /// Rewrites `dir/<rel>` with `bytes` until the mtime actually moves.
    /// Linux file timestamps come from a coarse clock, so a same-jiffy
    /// rewrite can keep the OLD mtime — the loop makes the bump explicit
    /// and deterministic for the memo tests below.
    async fn rewrite_until_mtime_moves(dir: &Path, rel: &str, bytes: &[u8]) {
        let file = dir.join(rel);
        let before = std::fs::metadata(&file).unwrap().modified().unwrap();
        for _ in 0..100 {
            std::fs::write(&file, bytes).unwrap();
            let now = std::fs::metadata(&file).unwrap().modified().unwrap();
            if now != before {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(4)).await;
        }
        panic!("filesystem did not bump the mtime across 100 rewrites");
    }

    /// Counts content blobs in the store dir (digest-named files only —
    /// `memo.json` and `.tmp-*` staging files are not blobs).
    fn blob_count(cas_root: &Path) -> usize {
        std::fs::read_dir(cas_root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name != "memo.json"
                    && name != crate::mesh::cas::CAS_ATTRIBUTION_FILE
                    && !name.starts_with(".tmp-")
            })
            .count()
    }

    /// Memo hit: the second publish of an unchanged deliverable is a pure
    /// cache hit — zero re-hash (memo stats prove the lookup path taken),
    /// a byte-identical manifest, and the memo itself persists on disk
    /// across a store reopen (daemon restart).
    #[tokio::test]
    async fn t_resumable_memo_hit_second_publish_zero_rehash() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"stable deliverable";
        write_exec_file(&exec_dir, "out/a.md", content);
        let cas_root = tmp.path().join("cas");
        let store = CasStore::new(&cas_root).unwrap();

        let first = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
        )
        .await;
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(
            store.memo_stats(),
            (0, 1),
            "first publish must be a memo miss (full hash)"
        );
        assert!(store.contains(&sha_hex(content)));

        // Reopen the same store dir: the memo was persisted, so the second
        // publish reuses the sha without touching the bytes.
        let store = CasStore::new(&cas_root).unwrap();
        let second = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
        )
        .await;
        assert_eq!(second, first, "manifest must be identical on the memo hit");
        assert_eq!(
            store.memo_stats(),
            (1, 0),
            "second publish must be a pure cache hit — zero re-hash"
        );
    }

    /// Changed content with the SAME size and a bumped mtime is a memo
    /// miss: the full hash runs and the NEW sha lands in the manifest and
    /// the store (this is the mtime+size staleness tradeoff being exercised
    /// the safe way — the mtime bump is what saves us).
    #[tokio::test]
    async fn t_resumable_same_size_changed_content_is_a_miss_new_sha_lands() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "out/a.md", b"AAAA");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let first = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
        )
        .await;
        let sha_a = sha_hex(b"AAAA");
        assert_eq!(first[0].sha256, sha_a);
        assert_eq!(store.memo_stats(), (0, 1));

        rewrite_until_mtime_moves(&exec_dir, "out/a.md", b"BBBB").await;
        let second = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
        )
        .await;
        let sha_b = sha_hex(b"BBBB");
        assert_eq!(second[0].sha256, sha_b, "the new content's sha must land");
        assert_ne!(sha_a, sha_b);
        assert_eq!(
            store.memo_stats(),
            (0, 2),
            "bumped mtime must force a full re-hash (miss)"
        );
        assert!(store.contains(&sha_a) && store.contains(&sha_b));
    }

    /// Identical content with a bumped mtime re-hashes to the SAME sha: no
    /// duplicate blob is created (content addressing dedupes), and the memo
    /// refreshes under the new mtime key so the NEXT publish hits.
    #[tokio::test]
    async fn t_resumable_identical_content_bumped_mtime_rehashes_to_same_sha() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"still the same bytes";
        write_exec_file(&exec_dir, "out/a.md", content);
        let cas_root = tmp.path().join("cas");
        let store = CasStore::new(&cas_root).unwrap();
        let sha = sha_hex(content);

        let first = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
        )
        .await;
        assert_eq!(first[0].sha256, sha);
        assert_eq!(store.memo_stats(), (0, 1));

        rewrite_until_mtime_moves(&exec_dir, "out/a.md", content).await;
        let second = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (0, 2),
            "bumped mtime re-hashes — and finds the identical digest"
        );
        assert_eq!(second[0].sha256, sha);
        assert_eq!(
            blob_count(&cas_root),
            1,
            "same sha must not create a duplicate blob"
        );

        let third = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r3",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (1, 2),
            "memo must have refreshed under the new mtime key"
        );
        assert_eq!(third, second);
    }

    /// Eviction correctness: a memo entry whose blob has been evicted from
    /// the store must NOT satisfy a publish — the stat guard turns it into
    /// a miss and the full hash + verified write restore the blob.
    #[tokio::test]
    async fn t_resumable_memo_hit_with_evicted_blob_falls_back_to_full_publish() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"evict me later";
        write_exec_file(&exec_dir, "out/a.md", content);
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let sha = sha_hex(content);

        publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
        )
        .await;
        assert!(store.contains(&sha));

        // Simulate eviction: the memo entry stays, the blob goes.
        std::fs::remove_file(store.cache_path(&sha)).unwrap();
        assert!(!store.contains(&sha));

        let second = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (0, 2),
            "the stat guard must convert the dead memo entry into a miss"
        );
        assert_eq!(
            second[0].sha256, sha,
            "full path re-derives the same digest"
        );
        assert!(store.contains(&sha), "full path must re-land the blob");
    }

    /// The force-rehash knob (`KERVAN_CAS_FORCE_REHASH=1`, injected here as
    /// the inner flag — mutating a process-global env var would race the
    /// parallel test suite): forced publishes never consult the memo, full
    /// hashing occurs every time, and the recomputed digests keep the memo
    /// warm so an unforced publish resumes hitting.
    #[tokio::test]
    async fn t_resumable_force_rehash_knob_bypasses_memo() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"knobbed publish";
        write_exec_file(&exec_dir, "out/a.md", content);
        let store = CasStore::new(tmp.path().join("cas")).unwrap();

        let first = publish_deliverables_inner(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
            true,
        )
        .await;
        let second = publish_deliverables_inner(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
            true,
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (0, 0),
            "forced publishes must never touch the memo — full hashing both times"
        );
        assert_eq!(second, first);
        assert_eq!(
            second[0].sha256,
            sha_hex(content),
            "full hashing must still produce the correct digest"
        );

        let third = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r3",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (1, 0),
            "forced publishes still refresh the memo — unforced publish hits"
        );
        assert_eq!(third, second);
    }

    /// Cross-project isolation: the project slug is part of the memo key
    /// namespace — the same path+size+mtime published under a second
    /// project is a MISS, and neither project's entry clobbers the other.
    #[tokio::test]
    async fn t_resumable_memo_entries_never_shared_across_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        let content = b"same file, two projects";
        write_exec_file(&exec_dir, "out/a.md", content);
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let sha = sha_hex(content);

        let x1 = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r1",
        )
        .await;
        assert_eq!(store.memo_stats(), (0, 1));
        assert_eq!(x1[0].urn, format!("urn:kervan:artifact:proj-x:{sha}"));

        let y = publish_deliverables(
            &store,
            &exec_dir,
            "proj-y",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r2",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (0, 2),
            "identical path+size+mtime under another project must NOT memo-hit"
        );
        assert_eq!(y[0].urn, format!("urn:kervan:artifact:proj-y:{sha}"));

        let x2 = publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/a.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "r3",
        )
        .await;
        assert_eq!(
            store.memo_stats(),
            (1, 2),
            "proj-x's entry must survive alongside proj-y's"
        );
        assert_eq!(x2, x1);
    }

    // ---- #208 W5: origin-side publish events (publisher viewpoint) ----

    use crate::engine::catalog::store::CatalogEvent;

    fn origin_ctx<'a>(
        catalog: &'a crate::engine::catalog::CatalogStore,
        node_urn: &'a str,
    ) -> PublishOrigin<'a> {
        PublishOrigin { catalog, node_urn }
    }

    fn w5_request(exec_dir: &Path) -> (serde_json::Value, serde_json::Value) {
        (
            serde_json::json!({
                "project_slug": "proj-x",
                "deliverables": ["out/a.md"],
                "agent_id": "agent-7",
                "team_id": "team-7",
            }),
            serde_json::json!({ "execution_dir": exec_dir }),
        )
    }

    /// W5 happy path: a manifest-declared publication registers an
    /// origin-side entry on the PUBLISHING node's catalog — sha locally
    /// computed, origin = the publishing node, perspective = publisher —
    /// and the broadcast `EntryRegistered` carries the same viewpoint.
    #[tokio::test]
    async fn t_w5_publish_registers_origin_viewpoint_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "out/a.md", b"origin artifact");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let catalog = crate::engine::catalog::CatalogStore::new_in_memory();
        let mut rx = catalog.subscribe();
        let (request_input, mut result_data) = w5_request(&exec_dir);

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "w5-1",
            Some(tmp.path()),
            Some(&origin_ctx(&catalog, "urn:kervan:node:node-a")),
        )
        .await;

        let sha = sha_hex(b"origin artifact");
        let hits = catalog.find_by_sha(&sha).await;
        assert_eq!(hits.len(), 1, "publisher entry must be findable by sha");
        assert_eq!(hits[0].content_hash, sha);
        assert_eq!(
            hits[0].metadata.get("origin_node").and_then(|v| v.as_str()),
            Some("urn:kervan:node:node-a"),
            "origin must be the PUBLISHING node's own URN"
        );
        assert_eq!(
            hits[0].metadata.get("perspective").and_then(|v| v.as_str()),
            Some(PERSPECTIVE_PUBLISHER)
        );
        assert_eq!(hits[0].provenance.agent_id.as_deref(), Some("agent-7"));
        assert_eq!(hits[0].provenance.team_id.as_deref(), Some("team-7"));
        assert_eq!(hits[0].size_bytes, b"origin artifact".len() as u64);

        let event = rx.try_recv().expect("EntryRegistered must broadcast");
        match event {
            CatalogEvent::EntryRegistered {
                ref content_sha256,
                ref origin_node,
                ref agent_id,
                ref team_id,
                ref perspective,
                ..
            } => {
                assert_eq!(content_sha256.as_deref(), Some(sha.as_str()));
                assert_eq!(origin_node.as_deref(), Some("urn:kervan:node:node-a"));
                assert_eq!(agent_id.as_deref(), Some("agent-7"));
                assert_eq!(team_id.as_deref(), Some("team-7"));
                assert_eq!(perspective.as_deref(), Some(PERSPECTIVE_PUBLISHER));
            }
            other => panic!("expected EntryRegistered broadcast, got {other:?}"),
        }
    }

    /// W5: without an origin context (catalog unbound), publication works
    /// exactly as before — bytes in the store, manifest in the result, and
    /// nothing registered anywhere.
    #[tokio::test]
    async fn t_w5_without_origin_context_no_registration() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "out/a.md", b"unregistered");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let catalog = crate::engine::catalog::CatalogStore::new_in_memory();
        let (request_input, mut result_data) = w5_request(&exec_dir);

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "w5-2",
            Some(tmp.path()),
            None,
        )
        .await;

        assert_eq!(result_data["deliverables"].as_array().unwrap().len(), 1);
        assert!(
            catalog.list_all().await.is_empty(),
            "no origin context means no registration"
        );
    }

    /// W5: registration is manifest-declared only — a path that fails the
    /// publish gates (symlinked final component, refused before any byte
    /// is read) never enters the manifest and never registers, while its
    /// regular sibling does.
    #[cfg(unix)]
    #[tokio::test]
    async fn t_w5_only_manifest_declared_paths_register() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        std::fs::create_dir_all(&exec_dir).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, b"escapee").unwrap();
        std::os::unix::fs::symlink(&outside, exec_dir.join("link.md")).unwrap();
        write_exec_file(&exec_dir, "ok.md", b"small");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let catalog = crate::engine::catalog::CatalogStore::new_in_memory();
        let request_input = serde_json::json!({
            "project_slug": "proj-x",
            "deliverables": ["link.md", "ok.md"],
        });
        let mut result_data = serde_json::json!({ "execution_dir": exec_dir });

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "w5-3",
            Some(tmp.path()),
            Some(&origin_ctx(&catalog, "urn:kervan:node:node-a")),
        )
        .await;

        let all = catalog.list_all().await;
        assert_eq!(all.len(), 1, "only the manifest entry registers: {all:?}");
        assert_eq!(all[0].content_hash, sha_hex(b"small"));
        assert!(
            !store.contains(&sha_hex(b"escapee")),
            "refused path must not publish bytes"
        );
    }

    /// W5: origin-side registration is non-fatal — a read-only catalog
    /// (every insert fails) degrades loudly while the publication and
    /// manifest stand.
    #[tokio::test]
    async fn t_w5_registration_failure_is_non_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let exec_dir = tmp.path().join("exec");
        write_exec_file(&exec_dir, "out/a.md", b"still publishes");
        let store = CasStore::new(tmp.path().join("cas")).unwrap();
        let db_path = tmp.path().join("cat.db");
        drop(
            crate::engine::catalog::CatalogStore::open(&db_path)
                .await
                .unwrap(),
        );
        let catalog = crate::engine::catalog::CatalogStore::open_read_only(&db_path)
            .await
            .unwrap();
        let (request_input, mut result_data) = w5_request(&exec_dir);

        publish_request_deliverables(
            &store,
            &request_input,
            &mut result_data,
            "w5-4",
            Some(tmp.path()),
            Some(&origin_ctx(&catalog, "urn:kervan:node:node-a")),
        )
        .await;

        let entries = result_data["deliverables"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "publication must stand");
        assert!(store.contains(&sha_hex(b"still publishes")));
        assert!(
            catalog.list_all().await.is_empty(),
            "read-only store must have stayed empty"
        );
    }
}
