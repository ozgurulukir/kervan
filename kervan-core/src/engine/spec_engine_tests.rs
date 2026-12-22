//! Regression tests for `TaskTracker::parse` (#1286).

use super::*;

#[test]
fn duplicate_blank_lines_still_start_postamble() {
    // The old `lines.iter().position(|l| std::ptr::eq(*l, *line))` returned
    // the FIRST identical blank line, so a later blank line's lookahead
    // wrongly saw checkboxes that came before it.
    let doc = TaskTracker::parse("- [ ] 1. First\n\n- [ ] 2. Second\n\nPostamble\n").unwrap();
    assert_eq!(doc.tasks.len(), 2);
    assert_eq!(doc.postamble, "\nPostamble\n");
}

#[test]
fn tab_indent_counts_as_four_visual_spaces() {
    let doc =
        TaskTracker::parse("- [ ] 1 Parent\n  - [ ] 1.1 Two spaces\n\t- [ ] 1.2 Tab\n").unwrap();
    assert_eq!(doc.tasks.len(), 1);
    assert_eq!(doc.tasks[0].children.len(), 1);
    let nested = &doc.tasks[0].children[0];
    assert_eq!(nested.id, "1.1");
    assert_eq!(nested.children.len(), 1);
    assert_eq!(nested.children[0].id, "1.2");
}

#[test]
fn requirement_ref_ignores_parenthesized_req_example() {
    let doc = TaskTracker::parse("- [ ] 1. Task (Req 3.1)\n").unwrap();
    assert_eq!(doc.tasks[0].requirement_ref, None);
    let doc = TaskTracker::parse("- [ ] 2. Task _Requirements: 1.2, 3.4_\n").unwrap();
    assert_eq!(doc.tasks[0].requirement_ref.as_deref(), Some("1.2, 3.4"));
}
