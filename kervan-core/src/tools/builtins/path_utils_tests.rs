//! Unit tests moved out to keep the production module inside the length budget.

use super::*;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

/// A regular in-boundary file, plus an out-of-boundary sibling tree to point
/// at when testing escapes.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/report.v1.md"), "v1").unwrap();
    std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
    std::fs::write(tmp.path().join("outside/secret.md"), "secret").unwrap();
    (tmp, root)
}

#[test]
fn plain_path_is_accepted_by_both_entry_points() {
    let (_tmp, root) = fixture();
    for resolved in [
        resolve_and_validate_path("docs/report.v1.md", &root, &[], BoundaryAccess::Write).unwrap(),
        resolve_and_validate_pointer("docs/report.v1.md", &root, &[]).unwrap(),
    ] {
        assert_eq!(resolved, root.join("docs/report.v1.md"));
    }
}

#[test]
fn out_of_cwd_target_only_fires_outside_the_boundary() {
    let (tmp, root) = fixture();
    // Inside cwd (relative or absolute): no grant target.
    assert_eq!(
        out_of_cwd_target("docs/report.v1.md", &root, BoundaryAccess::Read),
        None
    );
    assert_eq!(
        out_of_cwd_target(
            &root.join("docs/report.v1.md").to_string_lossy(),
            &root,
            BoundaryAccess::Read
        ),
        None
    );
    // Outside cwd: the lexical normalized target a grant covers. A plain
    // outside path is NOT canonicalized — on macOS `/etc` resolves to
    // `/private/etc`, and a canonical grant would never match the lexical
    // re-check (re-prompt every call; Windows verbatim prefixes likewise).
    let outside = tmp.path().join("outside/secret.md");
    assert_eq!(
        out_of_cwd_target(&outside.to_string_lossy(), &root, BoundaryAccess::Read),
        Some(outside.clone())
    );
    // Relative escape resolves lexically against cwd.
    assert_eq!(
        out_of_cwd_target("../outside/secret.md", &root, BoundaryAccess::Write),
        Some(tmp.path().join("outside/secret.md"))
    );
    // Empty / whitespace-only: no target (the tool's own validation reports it).
    assert_eq!(out_of_cwd_target("  ", &root, BoundaryAccess::Read), None);
}

#[test]
fn tool_writes_still_refuse_a_symlinked_final_component() {
    let (_tmp, root) = fixture();
    symlink("report.v1.md", root.join("docs/report.md")).unwrap();
    let error =
        resolve_and_validate_path("docs/report.md", &root, &[], BoundaryAccess::Write).unwrap_err();
    assert!(error.contains("symlink"), "unexpected error: {error}");
}

#[test]
fn pointer_resolves_through_a_link_the_workspace_owns() {
    let (_tmp, root) = fixture();
    // Exactly the shape record_deliverable_async leaves behind.
    symlink("report.v1.md", root.join("docs/report.md")).unwrap();
    let resolved = resolve_and_validate_pointer("docs/report.md", &root, &[]).unwrap();
    assert_eq!(resolved, root.join("docs/report.md"));
}

#[test]
fn pointer_to_a_not_yet_written_file_is_accepted() {
    let (_tmp, root) = fixture();
    let resolved = resolve_and_validate_pointer("docs/report.md", &root, &[]).unwrap();
    assert_eq!(resolved, root.join("docs/report.md"));
}

#[test]
fn pointer_escaping_the_boundary_is_refused() {
    let (tmp, root) = fixture();
    let outside = tmp.path().join("outside/secret.md");
    symlink(&outside, root.join("docs/report.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/report.md", &root, &[]).is_err());

    let relative = root.join("docs/report2.md");
    symlink("../../outside/secret.md", &relative).unwrap();
    assert!(resolve_and_validate_pointer("docs/report2.md", &root, &[]).is_err());
}

#[test]
fn pointer_that_points_at_another_link_is_refused() {
    let (_tmp, root) = fixture();
    symlink("report.v1.md", root.join("docs/hop.md")).unwrap();
    symlink("hop.md", root.join("docs/report.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/report.md", &root, &[]).is_err());
}

#[test]
fn pointer_that_resolves_to_a_directory_is_refused() {
    let (_tmp, root) = fixture();
    std::fs::create_dir_all(root.join("docs/archive")).unwrap();
    symlink("archive", root.join("docs/latest")).unwrap();
    let error = resolve_and_validate_pointer("docs/latest", &root, &[]).unwrap_err();
    assert!(error.contains("regular file"), "unexpected error: {error}");
}

#[test]
fn pointer_under_a_symlinked_directory_is_refused() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    assert!(resolve_and_validate_pointer("linked/secret.md", &root, &[]).is_err());
}

/// #1003: a symlinked dir inside cwd escaping to an outside dir must
/// surface the true canonical outside target, not the inside-looking
/// lexical path — otherwise the boundary prompt and the recorded grant
/// misdescribe what approval actually covers.
#[test]
fn out_of_cwd_target_shows_true_path_through_symlinked_dir() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    let canon_outside = tmp.path().canonicalize().unwrap().join("outside/secret.md");
    // The validator still refuses the symlink spelling...
    assert!(
        resolve_and_validate_path("linked/secret.md", &root, &[], BoundaryAccess::Read).is_err()
    );
    // ...but the grant target is the real outside path.
    assert_eq!(
        out_of_cwd_target("linked/secret.md", &root, BoundaryAccess::Read),
        Some(canon_outside.clone())
    );
    assert_ne!(
        out_of_cwd_target("linked/secret.md", &root, BoundaryAccess::Read),
        Some(root.join("linked/secret.md"))
    );
    // #1010: a grant recorded under the canonical target admits the
    // invoked symlink spelling by rewriting it to the approved canonical
    // path — the grant is actionable without following the link.
    assert_eq!(
        resolve_and_validate_path(
            "linked/secret.md",
            &root,
            std::slice::from_ref(&canon_outside),
            BoundaryAccess::Read,
        )
        .unwrap(),
        canon_outside
    );
}

/// #1010: admission is grant-scoped — a directory grant covering the
/// canonical target admits (and rewrites), a sibling-file grant does not.
#[test]
fn symlink_spelling_admitted_only_under_a_covering_grant() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    let canon_dir = tmp.path().canonicalize().unwrap().join("outside");
    let canon_outside = canon_dir.join("secret.md");
    // Directory grant over the canonical outside dir.
    assert_eq!(
        resolve_and_validate_path(
            "linked/secret.md",
            &root,
            std::slice::from_ref(&canon_dir),
            BoundaryAccess::Read,
        )
        .unwrap(),
        canon_outside
    );
    // Sibling-file grant: exact-file grants never widen to siblings.
    let sibling = canon_dir.join("other.md");
    assert!(resolve_and_validate_path(
        "linked/secret.md",
        &root,
        std::slice::from_ref(&sibling),
        BoundaryAccess::Read,
    )
    .is_err());
}

/// #1010: the rewrite also applies to a not-yet-created tail and to a
/// dangling final symlink, matching the targets `out_of_cwd_target`
/// surfaces for those shapes.
#[test]
fn symlink_spelling_rewrite_covers_nonexistent_tail_and_dangling_link() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    let expected = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("outside/newfile.md");
    assert_eq!(
        resolve_and_validate_path(
            "linked/newfile.md",
            &root,
            std::slice::from_ref(&expected),
            BoundaryAccess::Write,
        )
        .unwrap(),
        expected
    );

    let dangling_target = tmp.path().join("outside/not-yet-created.md");
    symlink(&dangling_target, root.join("docs/link.md")).unwrap();
    let expected = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("outside/not-yet-created.md");
    assert_eq!(
        resolve_and_validate_path(
            "docs/link.md",
            &root,
            std::slice::from_ref(&expected),
            BoundaryAccess::Write,
        )
        .unwrap(),
        expected
    );
}

/// #1010: an explicit grant on the true target admits even an
/// in-boundary final symlink (rewritten to the target); without the
/// grant the strict refusal stands (see
/// `tool_writes_still_refuse_a_symlinked_final_component`).
#[test]
fn granted_final_symlink_inside_cwd_rewrites_to_true_target() {
    let (_tmp, root) = fixture();
    symlink("report.v1.md", root.join("docs/report.md")).unwrap();
    let target = root.canonicalize().unwrap().join("docs/report.v1.md");
    assert_eq!(
        resolve_and_validate_path(
            "docs/report.md",
            &root,
            std::slice::from_ref(&target),
            BoundaryAccess::Write,
        )
        .unwrap(),
        target
    );
}

/// #1010: a grant recorded under a different lexical spelling of the
/// canonical directory (here via a second symlinked prefix) admits
/// the canonical target — the canonical arm of `granted_covers`,
/// mirroring `is_within_canonical_boundaries`.
#[test]
fn symlink_spelling_admitted_under_canonicalized_grant_spelling() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    symlink(tmp.path(), root.join("tmpalias")).unwrap();
    let alias_grant = root.join("tmpalias/outside");
    let expected = tmp.path().canonicalize().unwrap().join("outside/secret.md");
    assert_eq!(
        resolve_and_validate_path(
            "linked/secret.md",
            &root,
            std::slice::from_ref(&alias_grant),
            BoundaryAccess::Read,
        )
        .unwrap(),
        expected
    );
}

/// #1010: a dangling chain longer than the resolver's hop bound
/// canonicalizes to a truncated path that still contains a live link
/// (the final target does not exist, so kernel canonicalization
/// cannot finish the resolution either). Even a grant on exactly
/// that prompt-shown target must refuse — admitting it would open
/// through the remaining links. A symlink loop lands in the same
/// truncated shape and is refused by the same check.
#[test]
fn symlink_spelling_refuses_truncated_overlong_dangling_chain() {
    let (tmp, root) = fixture();
    // d0 -> d1 -> ... -> d9 -> outside/newdir (nonexistent): every
    // hop is dangling, so resolution stops at the 8-hop bound and
    // the result still contains live links.
    symlink(tmp.path().join("outside/newdir"), root.join("docs/d9")).unwrap();
    for i in (0..9).rev() {
        symlink(format!("d{}", i + 1), root.join(format!("docs/d{i}"))).unwrap();
    }
    let prompt_target = out_of_cwd_target("docs/d0/file.md", &root, BoundaryAccess::Write)
        .expect("overlong chain must surface a grant target");
    // The prompt target is the truncated spelling, still containing a link.
    assert!(
        super::super::path_symlink::has_symlink_component(&prompt_target),
        "fixture must exercise the truncated-chain shape, got {prompt_target:?}"
    );
    assert!(resolve_and_validate_path(
        "docs/d0/file.md",
        &root,
        std::slice::from_ref(&prompt_target),
        BoundaryAccess::Write,
    )
    .is_err());
    // A directory grant over the prompt target's truncated parent
    // must not admit it either.
    let prompt_parent = prompt_target.parent().unwrap().to_path_buf();
    assert!(resolve_and_validate_path(
        "docs/d0/file.md",
        &root,
        std::slice::from_ref(&prompt_parent),
        BoundaryAccess::Write,
    )
    .is_err());
}

#[test]
fn out_of_cwd_target_symlinked_dir_with_nonexistent_tail() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    let expected = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("outside/newfile.md");
    assert_eq!(
        out_of_cwd_target("linked/newfile.md", &root, BoundaryAccess::Write),
        Some(expected)
    );
}

#[test]
fn out_of_cwd_target_shows_true_path_through_final_symlink() {
    let (tmp, root) = fixture();
    symlink(
        tmp.path().join("outside/secret.md"),
        root.join("docs/link.md"),
    )
    .unwrap();
    let expected = tmp.path().canonicalize().unwrap().join("outside/secret.md");
    assert_eq!(
        out_of_cwd_target("docs/link.md", &root, BoundaryAccess::Read),
        Some(expected)
    );
}

/// #1003 residual: a dangling final symlink (target not yet created) must
/// still surface its true outside target — canonicalize fails on the link
/// itself, so the helper resolves the link target instead of popping the
/// link name and reporting the inside-looking lexical path.
#[test]
fn out_of_cwd_target_shows_true_path_through_dangling_final_symlink() {
    let (tmp, root) = fixture();
    let dangling_target = tmp.path().join("outside/not-yet-created.md");
    symlink(&dangling_target, root.join("docs/link.md")).unwrap();
    // The validator still refuses the symlink spelling...
    assert!(resolve_and_validate_path("docs/link.md", &root, &[], BoundaryAccess::Write).is_err());
    // ...but the grant target is the real outside path, not the lexical one.
    let expected = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("outside/not-yet-created.md");
    assert_eq!(
        out_of_cwd_target("docs/link.md", &root, BoundaryAccess::Write),
        Some(expected)
    );
    assert_ne!(
        out_of_cwd_target("docs/link.md", &root, BoundaryAccess::Write),
        Some(root.join("docs/link.md"))
    );
}

#[test]
fn normalize_path_preserves_root_dir_on_excess_parent_dirs() {
    assert_eq!(normalize_path(Path::new("/a/../../b")), PathBuf::from("/b"));
    assert_eq!(
        normalize_path(Path::new("/../../../etc/passwd")),
        PathBuf::from("/etc/passwd")
    );
    assert_eq!(normalize_path(Path::new("/..")), PathBuf::from("/"));
}

/// #1181: a grant covering the canonical target must not admit a
/// symlinked spelling whose true target is protected (`.ssh`, `.env`,
/// `.git`) — the canonical-grant rewrite rechecks the deny.
#[test]
fn granted_symlink_to_protected_target_is_refused_for_write() {
    let (tmp, root) = fixture();
    let ssh_dir = tmp.path().join("outside/.ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    std::fs::write(ssh_dir.join("id_rsa"), "key").unwrap();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    let canon_outside = tmp.path().canonicalize().unwrap().join("outside");
    for target in [
        "linked/.ssh/id_rsa",
        "linked/.ssh/new_key",
        "linked/secret.md",
    ] {
        let result = resolve_and_validate_path(
            target,
            &root,
            std::slice::from_ref(&canon_outside),
            BoundaryAccess::Write,
        );
        if target.contains(".ssh") {
            let err = result.unwrap_err();
            assert!(
                err.contains("protected"),
                "{target}: unexpected error: {err}"
            );
        } else {
            // An ordinary granted target through the same link still admits.
            assert_eq!(result.unwrap(), canon_outside.join("secret.md"));
        }
    }
    // A protected final component reached through a granted dir link:
    // `linked` -> outside, target file is the outside `.env`.
    std::fs::write(tmp.path().join("outside/.env"), "SECRET=1").unwrap();
    let err = resolve_and_validate_path(
        "linked/.env",
        &root,
        std::slice::from_ref(&canon_outside),
        BoundaryAccess::Write,
    )
    .unwrap_err();
    assert!(err.contains("protected"), "unexpected error: {err}");
    // Reads are not the deny's scope: the same spelling under a covering
    // read grant still resolves (the write deny is unconditional, reads
    // stay operator-granted).
    assert!(resolve_and_validate_path(
        "linked/.ssh/id_rsa",
        &root,
        std::slice::from_ref(&canon_outside),
        BoundaryAccess::Read,
    )
    .is_ok());
}

#[test]
fn boundary_root_selects_deepest_matching_root() {
    let cwd = Path::new("/workspace");
    let nested = PathBuf::from("/workspace/sub/deep");
    let path = Path::new("/workspace/sub/deep/file.rs");
    assert_eq!(
        boundary_root(path, cwd, std::slice::from_ref(&nested)),
        Some(nested)
    );
}
