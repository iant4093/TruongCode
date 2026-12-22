//! A displayed MCP tool name is also its permission target. Assign it
//! to exactly one server namespace and original tool name until shutdown.
//! This includes names that disappear temporarily or become app-only.
use std::collections::{BTreeMap, BTreeSet};

use super::super::sanitize_tool_name;

const MAX_NAMES: usize = 16_384;
const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ToolNames {
    source_bytes: usize,
    assigned: BTreeMap<(String, String), String>,
    reserved: BTreeSet<String>,
    next: BTreeMap<String, usize>,
}

impl ToolNames {
    pub(super) fn for_tool(&mut self, namespace: &str, raw: &str) -> Option<String> {
        let key = (namespace.to_owned(), raw.to_owned());
        if let Some(existing) = self.assigned.get(&key) {
            return Some(existing.clone());
        }
        let total = self
            .source_bytes
            .checked_add(raw.len())?
            .checked_add(namespace.len())?;
        if self.assigned.len() >= MAX_NAMES || total > MAX_SOURCE_BYTES {
            return None;
        }
        let base = format!("{namespace}_{}", sanitize_tool_name(raw));
        let mut name = base.clone();
        if !self.reserved.insert(name.clone()) {
            let suffix = self.next.entry(base.clone()).or_insert(2);
            loop {
                name = format!("{base}_{suffix}");
                *suffix += 1;
                if self.reserved.insert(name.clone()) {
                    break;
                }
            }
        }
        self.source_bytes = total;
        self.assigned.insert(key, name.clone());
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_names_stay_with_the_raw_tool_across_reordering_and_removal() {
        let mut names = ToolNames::default();
        for (server, raw, expected) in [
            ("a", "b.c", "a_b_c"),
            ("a", "b_c_2", "a_b_c_2"),
            ("a", "b/c", "a_b_c_3"),
            ("a_b", "c", "a_b_c_4"),
            ("a", "b/c", "a_b_c_3"),
            ("a", "b.c", "a_b_c"),
            ("a", "b_c", "a_b_c_5"),
        ] {
            assert_eq!(names.for_tool(server, raw).as_deref(), Some(expected));
        }
        names.source_bytes = MAX_SOURCE_BYTES;
        assert_eq!(names.for_tool("a", "new"), None);
        assert_eq!(names.for_tool("a", "b.c").as_deref(), Some("a_b_c"));
    }
}
