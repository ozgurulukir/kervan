// 24E E2 CAS return leg: materialize content-addressed deliverables that a
// remote sub-agent's response advertises, fetching each artifact from the
// peer's CAS store over Stream 0x06 and landing it under the caller's
// workspace.
//
// Security posture (peer-supplied manifest fields are untrusted):
// - every deliverable path passes `fs_atomic::validate_in_tree_rel` BEFORE
//   any fetch — absolute paths (which would replace the `Path::join` base)
//   and `..` components are rejected outright;
// - lexical validation cannot see pre-existing symlinks inside the
//   workspace, so the canonical parent must stay inside the canonical cwd
//   and a symlinked final component is refused before any byte lands;
// - cache bytes are re-verified STREAMING against the advertised sha256
//   before landing — bounded memory regardless of artifact size, and corrupt
//   bytes never touch the workspace (no land-then-remove window).

use super::RemoteNodeCapability;
use crate::fs_atomic::validate_in_tree_rel;
use crate::mesh::cas::sha256_file_streaming;
use crate::mesh::cas_publish::MAX_CAS_DELIVERABLES;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::tools::builtins::remote_proxy::RemoteToolDispatcher;
use std::path::{Path, PathBuf};

/// One content-addressed deliverable advertised in a remote sub-agent's
/// response payload (24E E2 CAS return leg).
#[derive(Debug, Clone)]
struct CasDeliverable {
    path: String,
    urn: String,
    sha256: String,
}

/// Parses the `deliverables` array out of a remote response payload. Entries
/// missing any of `path` / `urn` / `sha256` (or non-object entries) are
/// skipped rather than failing the whole manifest.
///
/// The manifest is produced worker-side by `mesh::cas_publish` after an
/// inbound execution and rides the attested response; this leg still treats
/// every entry as untrusted peer input.
fn cas_manifest(data: &serde_json::Value) -> Vec<CasDeliverable> {
    data.get("deliverables")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| {
                    let obj = e.as_object()?;
                    Some(CasDeliverable {
                        path: obj.get("path")?.as_str()?.to_string(),
                        urn: obj.get("urn")?.as_str()?.to_string(),
                        sha256: obj.get("sha256")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// True when the remote response advertises CAS deliverables to materialize.
pub(super) fn needs_cas_return(data: &serde_json::Value) -> bool {
    !cas_manifest(data).is_empty()
}

/// Emits one `dispatch.remote` feed event for a deliverable outcome so the
/// fleet feed (SmartUI) shows CAS return results, matching the 24E E1
/// failure-visibility pattern. `ok` stays `true`: the dispatch itself
/// succeeded; `status` carries the per-deliverable verdict.
fn emit_cas_outcome(
    peer: &RemoteNodeCapability,
    agent_id: &str,
    path: &str,
    status: &str,
    reason: Option<&str>,
) {
    let mut event = FeedEvent::new(EventKind::DispatchRemote)
        .node(peer.node_urn.as_str())
        .agent(peer.alias.clone())
        .extra("ok", serde_json::json!(true))
        .extra("agent_id", serde_json::json!(agent_id))
        .extra(
            "cas_return",
            serde_json::json!({ "path": path, "status": status }),
        );
    if let Some(reason) = reason {
        event = event.extra("reason", serde_json::json!(reason));
    }
    emit_global(event);
}

/// Re-verifies the cache bytes STREAMING against `expected` via
/// `sha256_file_streaming` (64 KiB chunks) — bounded memory instead of
/// loading the artifact (up to `CAS_MAX_TRANSFER_BYTES`, 256 MiB) into RAM.
async fn verify_file_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let got = sha256_file_streaming(path)
        .await
        .map_err(|e| format!("read failed: {e}"))?;
    if got != expected {
        return Err(format!("sha mismatch (expected {expected}, got {got})"));
    }
    Ok(())
}

/// Materializes each advertised CAS deliverable into the caller's workspace.
/// Failures at any stage are loud (stderr + `dispatch.remote` feed event)
/// and never fail the agent run — a missing local copy keeps the remote
/// reference instead.
pub(super) async fn run_cas_return_leg(
    dispatcher: &dyn RemoteToolDispatcher,
    peer: &RemoteNodeCapability,
    agent_id: &str,
    data: &serde_json::Value,
    cwd: &str,
) {
    let manifest = cas_manifest(data);
    if manifest.len() > MAX_CAS_DELIVERABLES {
        let reason = format!(
            "{} deliverable entries exceed the {} cap — excess skipped",
            manifest.len(),
            MAX_CAS_DELIVERABLES
        );
        eprintln!("[cas-return] {reason}");
        emit_cas_outcome(peer, agent_id, "*", "manifest_truncated", Some(&reason));
    }
    for d in manifest.into_iter().take(MAX_CAS_DELIVERABLES) {
        // 1. Path gate BEFORE any fetch: the manifest is peer-supplied, and an
        //    absolute path would replace the join base below entirely.
        if let Err(e) = validate_in_tree_rel(Path::new(&d.path)) {
            eprintln!(
                "[cas-return] rejected deliverable path '{}' from peer '{}': {e}",
                d.path, peer.alias
            );
            emit_cas_outcome(
                peer,
                agent_id,
                &d.path,
                "path_rejected",
                Some(&e.to_string()),
            );
            continue;
        }
        // 2. Fetch the artifact over the dispatcher's CAS back-channel.
        let fetched = dispatcher
            .fetch_artifact(&peer.node_urn, &d.urn, &d.sha256)
            .await;
        let cache_path: PathBuf = match fetched {
            Some(Ok(p)) => p,
            other => {
                let reason = other
                    .as_ref()
                    .and_then(|r| r.as_ref().err())
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "dispatcher lacks CAS fetch".into());
                eprintln!(
                    "[cas-return] deliverable fetch failed: {} ({reason}) — keeping remote reference",
                    d.path
                );
                emit_cas_outcome(peer, agent_id, &d.path, "fetch_failed", Some(&reason));
                continue;
            }
        };
        // 3. Verify the cache bytes BEFORE anything lands. The router verified
        //    at fetch time; this second check stands on its own so the local
        //    workspace never holds bytes that fail the advertised sha.
        if let Err(e) = verify_file_sha256(&cache_path, &d.sha256).await {
            eprintln!(
                "[cas-return] sha verification failed for {} ({e}) — keeping remote reference",
                d.path
            );
            emit_cas_outcome(peer, agent_id, &d.path, "sha_mismatch", Some(&e));
            continue;
        }
        // 4. Containment: `validate_in_tree_rel` covered the lexical cases;
        //    canonicalize the (created) parent to refuse escaping through a
        //    symlinked directory, and refuse a symlinked final component.
        let dest = Path::new(cwd).join(&d.path);
        if let Some(parent) = dest.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                let reason = format!("mkdir {}: {e}", parent.display());
                eprintln!("[cas-return] {reason} — keeping remote reference");
                emit_cas_outcome(peer, agent_id, &d.path, "copy_failed", Some(&reason));
                continue;
            }
        }
        let canon_cwd = tokio::fs::canonicalize(cwd).await;
        let canon_parent = match dest.parent() {
            Some(parent) => tokio::fs::canonicalize(parent).await,
            None => Ok(PathBuf::from(cwd)),
        };
        match (canon_cwd, canon_parent) {
            (Ok(cwd_p), Ok(parent_p)) if parent_p.starts_with(&cwd_p) => {}
            (cwd_r, parent_r) => {
                let reason = format!(
                    "symlinked parent escapes the workspace (cwd={cwd_r:?}, parent={parent_r:?})"
                );
                eprintln!(
                    "[cas-return] rejected deliverable '{}' from peer '{}': {reason}",
                    d.path, peer.alias
                );
                emit_cas_outcome(peer, agent_id, &d.path, "path_rejected", Some(&reason));
                continue;
            }
        }
        if tokio::fs::symlink_metadata(&dest)
            .await
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            let reason = "deliverable path is a pre-existing symlink".to_string();
            eprintln!(
                "[cas-return] rejected deliverable '{}' from peer '{}': {reason}",
                d.path, peer.alias
            );
            emit_cas_outcome(peer, agent_id, &d.path, "path_rejected", Some(&reason));
            continue;
        }
        // 5. Land — cache bytes are sha-verified, dest is contained.
        match tokio::fs::copy(&cache_path, &dest).await {
            Err(e) => {
                let reason = format!("copy to {}: {e}", dest.display());
                eprintln!("[cas-return] {reason} — keeping remote reference");
                emit_cas_outcome(peer, agent_id, &d.path, "copy_failed", Some(&reason));
            }
            Ok(_) => {
                eprintln!(
                    "[cas-return] landed {} (sha ok) from {}",
                    d.path, peer.alias
                );
                emit_cas_outcome(peer, agent_id, &d.path, "landed", None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::team::remote_dispatch::test_cap;
    use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, MetaToolRpcResponse};
    use crate::tools::trait_def::ToolError;
    use std::sync::Arc;

    /// Dispatcher whose meta-tool RPCs are never reached; only the CAS
    /// artifact back-channel is live, resolving to a caller-provided cache path.
    struct FakeCasDispatcher(std::path::PathBuf);

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for FakeCasDispatcher {
        async fn dispatch(
            &self,
            _target_node_urn: &str,
            _request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            Err(ToolError::ExecutionFailed("unused".into()))
        }

        async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}

        async fn fetch_artifact(
            &self,
            _peer_urn: &str,
            _urn: &str,
            _sha256: &str,
        ) -> Option<std::io::Result<std::path::PathBuf>> {
            Some(Ok(self.0.clone()))
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    /// 24E E2: manifest parsing keeps exactly the well-formed deliverable entries —
    /// non-objects, non-string fields, and entries missing urn/sha are skipped.
    #[test]
    fn t_cas_manifest_valid_and_malformed() {
        let data: serde_json::Value = serde_json::json!({
            "output": "text",
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:baoclaw:artifact:proj-x:a1", "sha256": sha256_hex(b"ok") },
                "not-an-object",
                { "path": 42, "urn": "urn:baoclaw:artifact:proj-x:b2", "sha256": "x" },
                { "path": "no-urn.md" }
            ]
        });
        let manifest = cas_manifest(&data);
        assert_eq!(
            manifest.len(),
            1,
            "only the valid entry survives: {manifest:?}"
        );
        assert_eq!(manifest[0].path, "sub/out.md");
        assert_eq!(manifest[0].urn, "urn:baoclaw:artifact:proj-x:a1");
        assert_eq!(manifest[0].sha256, sha256_hex(b"ok"));
        assert!(needs_cas_return(&data));
    }

    /// 24E E2: the current worker response shape (inline text, no manifest)
    /// must not trigger the CAS return leg.
    #[test]
    fn t_needs_cas_return_false_for_worker_shape() {
        let data: serde_json::Value = serde_json::json!({ "agent_id": "a1", "output": "done" });
        assert!(!needs_cas_return(&data));
    }

    /// 24E E2: a cache file whose bytes do not match the advertised sha256 must
    /// never land in the caller's workspace.
    #[tokio::test]
    async fn t_cas_return_corrupt_sha_never_lands() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, "WRONG BYTES").unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "landed.txt", "urn": "urn:baoclaw:artifact:proj-x:a1",
                  "sha256": sha256_hex(b"the genuine artifact") }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !cwd.join("landed.txt").exists(),
            "corrupt-sha artifact must not land in the workspace"
        );
    }

    /// 24E E2 review: a traversal path from a (possibly hostile) peer is rejected
    /// before any file is written outside the caller's workspace.
    #[tokio::test]
    async fn t_cas_return_rejects_path_traversal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "../evil", "urn": "urn:baoclaw:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !tmp.path().join("evil").exists() && !cwd.join("evil").exists(),
            "traversal path must not write outside the workspace"
        );
    }

    /// 24E E2 review (Critical): an ABSOLUTE deliverable path would replace the
    /// `Path::join` base entirely — a hostile peer must not write arbitrary
    /// filesystem locations on the caller host.
    #[tokio::test]
    async fn t_cas_return_rejects_absolute_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let escape_target = tmp.path().join("escape").join("evil");
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": escape_target.to_str().unwrap(), "urn": "urn:baoclaw:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !escape_target.exists(),
            "absolute deliverable path must not write outside the workspace"
        );
    }

    /// 24E E2 review: a pre-existing symlink at the deliverable path must not
    /// be written through — the bytes stay inside the workspace.
    #[tokio::test]
    async fn t_cas_return_rejects_symlinked_dest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::os::unix::fs::symlink(&outside, cwd.join("link.txt")).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "link.txt", "urn": "urn:baoclaw:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !outside.exists() && !outside.is_file(),
            "symlinked dest must not be written through"
        );
        assert!(
            !cwd.join("link.txt").is_file(),
            "the symlink itself must not be replaced by a regular file landing"
        );
    }

    /// 24E E2 review: the per-dispatch deliverable cap bounds the leg — a
    /// manifest larger than MAX_CAS_DELIVERABLES lands only the capped count.
    #[tokio::test]
    async fn t_cas_return_manifest_capped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"capped";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let entries: Vec<serde_json::Value> = (0..MAX_CAS_DELIVERABLES + 5)
            .map(|i| {
                serde_json::json!({
                    "path": format!("out-{i}.txt"),
                    "urn": format!("urn:baoclaw:artifact:proj-x:c{i}"),
                    "sha256": sha256_hex(content)
                })
            })
            .collect();
        let data: serde_json::Value = serde_json::json!({ "deliverables": entries });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        let landed = std::fs::read_dir(&cwd)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("out-"))
            .count();
        assert_eq!(
            landed, MAX_CAS_DELIVERABLES,
            "excess deliverables must be skipped at the cap"
        );
    }

    /// 24E E2: the happy path — a sha-verified cache file lands at
    /// `cwd/<path>` with byte-identical content.
    #[tokio::test]
    async fn t_cas_return_happy_path_lands_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"genuine artifact bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:baoclaw:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        let landed = tokio::fs::read(cwd.join("sub/out.md")).await.unwrap();
        assert_eq!(landed, content, "landed bytes must match the artifact");
    }

    /// Issue #160 item 5 e2e (in one process): the worker-side publish helper
    /// content-addresses a produced file into a real [`CasStore`], the
    /// manifest it returns drives [`run_cas_return_leg`] through a dispatcher
    /// backed by that same store, and the bytes land at `cwd/<path>`.
    #[tokio::test]
    async fn t_cas_publish_then_return_leg_lands_file() {
        use crate::mesh::cas::{CasStore, CAS_MAX_TRANSFER_BYTES};
        use crate::mesh::cas_publish;

        let tmp = tempfile::TempDir::new().unwrap();
        let store = Arc::new(CasStore::new(tmp.path().join("cas")).unwrap());
        let exec_dir = tmp.path().join("exec");
        let content = b"genuine worker artifact";
        std::fs::create_dir_all(exec_dir.join("out")).unwrap();
        std::fs::write(exec_dir.join("out/deliver.md"), content).unwrap();

        let manifest = cas_publish::publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/deliver.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "e2e-call",
        )
        .await;
        assert_eq!(manifest.len(), 1, "publish happy path: {manifest:?}");
        assert!(store.contains(&manifest[0].sha256));

        let sha256 = manifest[0].sha256.clone();
        let data = serde_json::json!({ "deliverables": manifest });
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(store.cache_path(&sha256))).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        let landed = tokio::fs::read(cwd.join("out/deliver.md")).await.unwrap();
        assert_eq!(landed, content, "published bytes must round-trip home");
    }
}
