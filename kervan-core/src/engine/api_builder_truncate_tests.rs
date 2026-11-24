//! Budget arithmetic in `fit_truncated_body` must never hand a mid-codepoint
//! index to `String::truncate` (audit #665–#676 defect C). The warning marker
//! is measured first and then subtracted from the budget, so the resulting
//! target lands wherever the marker length happens to fall — including inside
//! a multi-byte char.

use super::fit_truncated_body;

#[test]
fn budget_arithmetic_never_splits_a_multibyte_char() {
    // 40 ASCII + 40 'é' = 120 bytes: sweeping the budget walks the computed
    // target across every offset inside and around the 'é' run.
    let content = format!("{}{}", "a".repeat(40), "é".repeat(40));
    let byte_len = content.len();
    for budget in 60..=120 {
        let body = fit_truncated_body(content.clone(), byte_len, budget);
        assert!(
            body.len() <= budget,
            "budget {budget} overshot at {} bytes",
            body.len()
        );
        assert!(
            body.is_char_boundary(body.len()),
            "budget {budget} produced a split codepoint"
        );
    }
}
