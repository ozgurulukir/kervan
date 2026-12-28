//! #1437: one resolver serves every project surface, and every matching
//! stage fails closed on ambiguity with the candidate ids listed.

use super::*;

fn entry(id: &str, cwd: &str, description: &str) -> ProjectEntry {
    ProjectEntry {
        id: id.to_string(),
        cwd: cwd.to_string(),
        description: description.to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        last_accessed: None,
    }
}

/// Regression: an ambiguous id-prefix must error with candidate ids, never
/// fall through to the 1-based index or a later matching stage.
#[test]
fn ambiguous_id_prefix_errors_with_candidates_instead_of_falling_through() {
    let entries = vec![
        entry("1aaa0001", "/workspace/alpha", "Alpha service"),
        entry("1bbb0002", "/workspace/beta", "Beta service"),
        entry("zzzz0003", "/workspace/gamma", "1"),
    ];

    let err = resolve_project_query(&entries, "1").unwrap_err();
    assert!(err.contains("Ambiguous"), "{err}");
    assert!(err.contains("1aaa0001"), "candidate id listed: {err}");
    assert!(err.contains("1bbb0002"), "candidate id listed: {err}");
    assert!(
        !err.contains("zzzz0003"),
        "no silent fallthrough to exact description '1': {err}"
    );

    // An exact id wins over the ambiguous prefix.
    assert_eq!(
        resolve_project_query(&entries, "1aaa0001").unwrap().id,
        "1aaa0001"
    );
}

/// Regression: an ambiguous prefix must not fall through to a unique
/// description substring (the original `find_project` bug at projects.rs:155).
#[test]
fn ambiguous_prefix_does_not_fall_through_to_description_match() {
    let entries = vec![
        entry("abcd0001", "/workspace/one", "Alpha Core"),
        entry("abcd0002", "/workspace/two", "Beta Core"),
        entry("zzzz0003", "/workspace/three", "abcd"),
    ];

    let err = resolve_project_query(&entries, "abcd").unwrap_err();
    assert!(err.contains("Ambiguous project id prefix"), "{err}");
    assert!(
        err.contains("abcd0001") && err.contains("abcd0002"),
        "{err}"
    );
    assert!(!err.contains("zzzz0003"), "{err}");
}

#[test]
fn resolver_supports_every_query_form() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("backend-api");
    std::fs::create_dir_all(&real).unwrap();
    let canon = std::fs::canonicalize(&real)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let entries = vec![
        entry("a1110001", &canon, "Backend Core Service"),
        entry("b2220002", "/workspace/web-client", "Frontend React UI"),
    ];

    assert_eq!(
        resolve_project_query(&entries, "a111").unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, "a1110001").unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, &canon).unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, "backend-api/").unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, "BACKEND-API").unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, "React UI").unwrap().id,
        "b2220002"
    );
    assert_eq!(
        resolve_project_query(&entries, "frontend react ui")
            .unwrap()
            .id,
        "b2220002"
    );
    // 1-based display index (both entries have equal timestamps, so id order).
    assert_eq!(resolve_project_query(&entries, "1").unwrap().id, "a1110001");
    assert_eq!(resolve_project_query(&entries, "2").unwrap().id, "b2220002");
    // cwd identity hash prefix and full session id.
    let hash = crate::engine::transcript::cwd_identity_hash(&canon);
    assert_eq!(
        resolve_project_query(&entries, &hash[..8]).unwrap().id,
        "a1110001"
    );
    assert_eq!(
        resolve_project_query(&entries, &format!("{hash}-main"))
            .unwrap()
            .id,
        "a1110001"
    );

    assert!(resolve_project_query(&entries, "")
        .unwrap_err()
        .contains("cannot be empty"));
    assert!(resolve_project_query(&entries, "missing")
        .unwrap_err()
        .contains("No registered project"));
    assert!(resolve_project_query(&[], "anything")
        .unwrap_err()
        .contains("No projects registered"));
}

/// Every ambiguity stage names the candidate ids.
#[test]
fn ambiguity_at_name_description_canonical_and_hash_stages_lists_ids() {
    // Basename ambiguity ("api" in two directories).
    let names = vec![
        entry("aaaa0001", "/workspace/one/api", "One"),
        entry("bbbb0002", "/workspace/two/api", "Two"),
    ];
    let err = resolve_project_query(&names, "api").unwrap_err();
    assert!(err.contains("Ambiguous project name"), "{err}");
    assert!(
        err.contains("aaaa0001") && err.contains("bbbb0002"),
        "{err}"
    );

    // Description substring ambiguity ("Core" in two descriptions).
    let descriptions = vec![
        entry("cccc0001", "/workspace/c1", "Backend Core"),
        entry("dddd0002", "/workspace/c2", "Frontend Core"),
        entry("eeee0003", "/workspace/c3", "Unrelated"),
    ];
    let err = resolve_project_query(&descriptions, "Core").unwrap_err();
    assert!(err.contains("Ambiguous project description"), "{err}");
    assert!(
        err.contains("cccc0001") && err.contains("dddd0002"),
        "{err}"
    );
    assert!(!err.contains("eeee0003"), "{err}");

    // Canonical path ambiguity: two legacy rows share the canonical cwd, and
    // the query is a different spelling that canonicalizes to that cwd.
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("shared");
    std::fs::create_dir_all(&real).unwrap();
    let canon = std::fs::canonicalize(&real)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical = vec![
        entry("ffff0001", &canon, "One spelling"),
        entry("gggg0002", &canon, "Other spelling"),
    ];
    let err = resolve_project_query(&canonical, &format!("{canon}/./")).unwrap_err();
    assert!(err.contains("Ambiguous project canonical path"), "{err}");
    assert!(
        err.contains("ffff0001") && err.contains("gggg0002"),
        "{err}"
    );

    // cwd hash ambiguity: find two cwds whose FNV hashes share a 2-hex prefix
    // (guaranteed among 300 candidates by pigeonhole over 256 buckets).
    let mut colliding: Option<(String, String, String)> = None;
    let mut seen = std::collections::HashMap::<String, String>::new();
    for i in 0..300 {
        let cwd = format!("/workspace/collision-{i}");
        let hash = crate::engine::transcript::cwd_identity_hash(&cwd);
        let prefix = hash[..2].to_string();
        if let Some(previous) = seen.insert(prefix.clone(), cwd.clone()) {
            colliding = Some((previous, cwd, prefix));
            break;
        }
    }
    let (first, second, prefix) = colliding.expect("hash prefix collision exists");
    let hashes = vec![
        entry("hhhh0001", &first, "Hash one"),
        entry("iiii0002", &second, "Hash two"),
    ];
    let err = resolve_project_query(&hashes, &prefix).unwrap_err();
    assert!(err.contains("Ambiguous project cwd hash"), "{err}");
    assert!(
        err.contains("hhhh0001") && err.contains("iiii0002"),
        "{err}"
    );
}
