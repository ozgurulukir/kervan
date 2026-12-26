//! Tool resolution by name or alias: fast pre-indexed map and zero-allocation fallback.

use std::sync::Arc;

use crate::tools::trait_def::*;
/// Pre-indexed tool lookup map providing O(1) resolution by tool name or alias (case-insensitive).
pub struct ToolMap<'a> {
    tools: &'a [Arc<dyn Tool>],
    index: std::collections::HashMap<String, usize>,
}

impl<'a> ToolMap<'a> {
    pub fn new(tools: &'a [Arc<dyn Tool>]) -> Self {
        let mut index = std::collections::HashMap::<String, usize>::with_capacity(tools.len() * 2);
        let mut warned_aliases = std::collections::HashSet::new();
        for (i, tool) in tools.iter().enumerate() {
            if !tool.is_enabled() {
                continue;
            }
            let primary = tool.name().to_ascii_lowercase();
            if let Some(&existing) = index.get(&primary) {
                let existing_name = tools.get(existing).expect("owner indexed").name();
                crate::log_lifecycle!(
                    warn,
                    "WARNING: Tool name collision: '{}' already registered by '{}', skipping duplicate from '{}'",
                    primary,
                    existing_name,
                    tool.name()
                );
            } else {
                index.insert(primary.clone(), i);
            }
            for alias in tool.aliases() {
                let lower = alias.to_ascii_lowercase();
                if let Some(&existing) = index.get(&lower) {
                    if existing != i && lower != primary && warned_aliases.insert(lower) {
                        let owner = tools.get(existing).expect("owner indexed").name();
                        crate::log_lifecycle!(
                            warn,
                            "WARNING: Tool alias collision: '{}' for '{}' already registered by '{}', skipping duplicate",
                            alias,
                            tool.name(),
                            owner
                        );
                    }
                } else {
                    index.insert(lower, i);
                }
            }
        }
        Self { tools, index }
    }

    #[inline]
    pub fn get(&self, name: &str) -> Option<&'a Arc<dyn Tool>> {
        let lower = name.to_ascii_lowercase();
        self.index.get(&lower).and_then(|&idx| self.tools.get(idx))
    }
}

/// Find a tool by name (case-insensitive, also checks aliases).
///
/// Zero heap allocations: compares names and aliases using `eq_ignore_ascii_case`.
pub fn find_tool<'a>(tools: &'a [Arc<dyn Tool>], name: &str) -> Option<&'a Arc<dyn Tool>> {
    tools.iter().find(|t| {
        if !t.is_enabled() {
            return false;
        }
        if t.name().eq_ignore_ascii_case(name) {
            return true;
        }
        t.aliases()
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(name))
    })
}
