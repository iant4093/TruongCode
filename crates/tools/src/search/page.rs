//! Keep the requested prefix in deterministic order without materializing
//! every matching path. Input controls an offset, never an allocation.
use super::{Page, PermissionAction, ToolContext, ToolError, ToolOutput, Value};
use crate::truncate::MAX_TOOL_OUTPUT_LINES;
use async_trait::async_trait;
use opencode_core::{Tool, ToolDefinition};
use std::collections::BinaryHeap;

const RETAINED_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct Ranked<T> {
    page: Page,
    rows: BinaryHeap<(T, usize)>,
    retained: usize,
    more: bool,
}

impl<T: Ord> Ranked<T> {
    pub(crate) fn new(page: Page) -> Self {
        Self {
            page,
            rows: BinaryHeap::new(),
            retained: 0,
            more: false,
        }
    }

    /// Lower ranks are better. When full, the root is the worst kept row.
    pub(crate) fn push(&mut self, key: T, path_bytes: usize) -> Result<(), ToolError> {
        let capacity = (self.page.offset - 1).saturating_add(self.page.limit);
        if self.rows.len() >= capacity {
            self.more = true;
            if self.rows.peek().is_some_and(|(worst, _)| key >= *worst) {
                return Ok(());
            }
            if let Some((_, size)) = self.rows.pop() {
                self.retained -= size;
            }
        }
        let size = path_bytes.saturating_add(std::mem::size_of::<(T, usize)>());
        self.retained = self.retained.saturating_add(size);
        if self.retained > RETAINED_BYTES {
            return Err(ToolError::InvalidInput(
                "Too many paths before this page. Narrow the search directory or pattern.".into(),
            ));
        }
        self.rows.push((key, size));
        Ok(())
    }

    pub(crate) fn select(mut self) -> (Vec<T>, bool) {
        let count = self.rows.len().saturating_sub(self.page.offset - 1);
        let mut page = Vec::with_capacity(count);
        for _ in 0..count {
            if let Some((key, _)) = self.rows.pop() {
                page.push(key);
            }
        }
        page.reverse();
        (page, self.more)
    }
}

/// The direct-call API historically accepts 200 names plus a notice.
/// Reserve the last runner line so the model sees every path on its page.
pub(crate) struct AgentPage<T>(pub(crate) T);
const MODEL_ROWS: usize = MAX_TOOL_OUTPUT_LINES - 1;

#[async_trait]
impl<T: Tool> Tool for AgentPage<T> {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn definition(&self) -> ToolDefinition {
        let mut definition = self.0.definition();
        definition.parameters["properties"]["limit"]["description"] = Value::String(format!(
            "Results per page, capped at {MODEL_ROWS}. Use the returned offset to continue."
        ));
        definition
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        self.0.permission_action()
    }
    fn is_read_only(&self) -> bool {
        self.0.is_read_only()
    }
    async fn execute(&self, mut args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if let Some(params) = args.as_object_mut() {
            let limit = params.entry("limit").or_insert(Value::Null);
            if limit.is_null()
                || limit
                    .as_u64()
                    .is_some_and(|value| value > MODEL_ROWS as u64)
            {
                *limit = Value::from(MODEL_ROWS);
            }
        }
        self.0.execute(args, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranked_pages_agree_with_full_order_even_past_the_end() {
        let rows: Vec<_> = (0..3007)
            .map(|i| ((167 * i) % 113, (53 * i) % 127, i))
            .collect();
        let mut reference = rows.clone();
        reference.sort_unstable();
        for (offset, limit) in [
            (1, 1),
            (1, 199),
            (671, 87),
            (3007, 2),
            (3008, 10),
            (usize::MAX, 200),
        ] {
            let mut actual = Ranked::new(Page { offset, limit });
            for row in &rows {
                actual.push(*row, 0).unwrap();
                assert!(actual.rows.len() <= offset.saturating_add(limit - 1));
            }
            let expected: Vec<_> = reference
                .iter()
                .skip(offset - 1)
                .take(limit)
                .copied()
                .collect();
            assert_eq!(
                actual.select(),
                (expected, reference.len() > offset.saturating_add(limit - 1))
            );
        }
    }

    #[test]
    fn rank_budget_counts_retained_paths_without_reserving_for_the_offset() {
        let mut page = Ranked::new(Page {
            offset: usize::MAX,
            limit: 200,
        });
        assert_eq!(page.rows.capacity(), 0);
        page.push(2, RETAINED_BYTES / 2).unwrap();
        assert!(matches!(
            page.push(3, RETAINED_BYTES / 2),
            Err(ToolError::InvalidInput(_))
        ));
        let mut small = Ranked::new(Page {
            offset: 1,
            limit: 1,
        });
        for i in (0..1000).rev() {
            small.push(i, RETAINED_BYTES - 128).unwrap();
        }
        small.push(1001, usize::MAX).unwrap();
        assert_eq!(small.select(), (vec![0], true));
    }
}
