use super::tokenize;
use std::collections::HashSet;

#[test]
fn tokenize_preserves_order_stems_after_raw_and_deduplicates() {
    let text = "auth_services AuthServices validation running cached class auth_services cached";
    let tokens = tokenize(text);

    assert_eq!(
        tokens,
        vec![
            // Raw tokens in encounter order: coarse, snake/kebab/dot sub-splits, camelCase splits.
            "auth_services",
            "auth",
            "services",
            "authservices",
            "validation",
            "running",
            "cached",
            "class",
            // Stems appended strictly after all raw tokens, deduplicated against both sets.
            "auth_service",
            "service",
            "authservice",
            "validate",
            "valida",
            "runn",
            "cach",
        ]
    );

    let unique: HashSet<&str> = tokens.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), tokens.len());
}

#[test]
fn tokenize_deduplicates_stem_collisions_and_skips_existing_raw_terms() {
    // "cat" already appears as a raw token, so stemming "cats" must not emit a duplicate.
    // "running" stems to "runn"; repeating "running" must not repeat the stem.
    let tokens = tokenize("cats cat running Running validators validator");

    assert_eq!(
        tokens,
        vec!["cats", "cat", "running", "validators", "validator", "runn"]
    );
}

#[test]
fn tokenize_handles_large_input_with_duplicates_and_stems() {
    let mut parts = Vec::with_capacity(6_000);
    for i in 0..2_000 {
        parts.push(format!("service_{i}"));
        parts.push(format!("ActionHandler{i}"));
        parts.push(format!("validating_{i}"));
    }
    let text = parts.join(" ");

    let tokens = tokenize(&text);
    let unique: HashSet<&str> = tokens.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), tokens.len());
    assert!(tokens.contains(&"service_0".to_string()));
    assert!(tokens.contains(&"validating_1999".to_string()));
    assert!(tokens.contains(&"actionhandler1999".to_string()));
    assert!(tokens.contains(&"handler".to_string()));

    // Verify stems appear after raw tokens (e.g. "validat" from "validating" is after "validating_1999").
    let last_raw = tokens.iter().position(|t| t == "validating_1999").unwrap();
    let first_stem = tokens.iter().position(|t| t == "validat").unwrap();
    assert!(first_stem > last_raw);
}
