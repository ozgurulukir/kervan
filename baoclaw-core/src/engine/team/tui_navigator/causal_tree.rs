//! Causal tree view for WhyExplanation and provenance graph.

use crate::engine::catalog::history::WhyExplanation;

/// Represents a selectable node or line in the causal tree view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeItem {
    pub display_text: String,
    pub target_urn: Option<String>,
    pub is_root_cause: bool,
}

/// Convert a WhyExplanation into a flat list of renderable tree items.
pub fn build_tree_items(explanation: &WhyExplanation) -> Vec<TreeItem> {
    let mut items = Vec::new();

    // 1. Root target header
    let status_tag = if explanation.is_stale {
        "[STALE]"
    } else {
        "[FRESH]"
    };
    items.push(TreeItem {
        display_text: format!("{} {}", status_tag, explanation.target_urn),
        target_urn: Some(explanation.target_urn.clone()),
        is_root_cause: false,
    });

    // 2. Direct / Root Cause banner if stale
    if explanation.is_stale {
        if let Some(ref root) = explanation.root_cause {
            let seq_str = explanation
                .root_seq
                .map(|s| format!(" (at seq {})", s))
                .unwrap_or_default();
            items.push(TreeItem {
                display_text: format!("💥 Root Cause: {}{}", root, seq_str),
                target_urn: None,
                is_root_cause: true,
            });
        }
    }

    // 3. Chain items
    let chain_len = explanation.chain.len();
    for (i, step) in explanation.chain.iter().enumerate() {
        let is_last = i + 1 == chain_len;
        let prefix = if is_last { "└── " } else { "├── " };
        let seq_str = step
            .seq
            .map(|s| format!("[seq {:>3}] ", s))
            .unwrap_or_default();

        // brand-literal (Phase B): raw namespace prefix dispatch.
        let node_urn = if step.node.starts_with("urn:baoclaw:") {
            Some(step.node.clone())
        } else {
            None
        };

        items.push(TreeItem {
            display_text: format!(
                "{}{}{}: {} ({})",
                prefix, seq_str, step.relation, step.node, step.description
            ),
            target_urn: node_urn,
            is_root_cause: false,
        });
    }

    // 4. Notes
    for note in &explanation.notes {
        items.push(TreeItem {
            display_text: format!("ℹ️  {}", note),
            target_urn: None,
            is_root_cause: false,
        });
    }

    items
}

/// Render the visible slice of tree items.
pub fn render_causal_tree_slice(
    items: &[TreeItem],
    cursor: usize,
    width: usize,
    height: usize,
) -> Vec<String> {
    if items.is_empty() {
        return vec!["  (No causality steps available)".to_string()];
    }

    let total = items.len();
    let window_size = height.max(1);
    let start = if cursor >= window_size {
        cursor + 1 - window_size
    } else {
        0
    };
    let end = (start + window_size).min(total);

    let mut lines = Vec::with_capacity(end - start);
    for (i, item) in items[start..end].iter().enumerate() {
        let idx = start + i;
        let cursor_mark = if idx == cursor { "► " } else { "  " };
        let full = format!("{}{}", cursor_mark, item.display_text);
        lines.push(super::layout::truncate_chars(&full, width));
    }

    lines
}
