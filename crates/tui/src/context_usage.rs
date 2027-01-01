//! Present the estimator's counts separately from provider usage.
//! Labels are fixed and never derived from requests or tool names.
use opencode_core::agent::ContextEstimate;

pub(crate) fn rows(e: ContextEstimate) -> [(&'static str, u64); 14] {
    [
        ("Instructions", e.instructions),
        ("Tool schemas", e.tool_definitions),
        ("Conversation", e.conversation),
        ("Reasoning", e.reasoning),
        ("Tool inputs", e.tool_inputs),
        ("File results", e.file_results),
        ("Worker results", e.worker_results),
        ("Shell output", e.shell_results),
        ("Web results", e.web_results),
        ("Skills", e.skill_results),
        ("MCP resources", e.resource_results),
        ("Other tools", e.tool_results),
        ("Media", e.media),
        ("Summaries", e.summaries),
    ]
}

pub(crate) fn line(estimate: ContextEstimate) -> String {
    let mut line = format!("Estimated input · {} tokens", estimate.total());
    for (label, count) in rows(estimate) {
        if count != 0 {
            line.push_str(&format!(" · {label} {count}"));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_bucket_is_named_once_and_empty_groups_are_omitted() {
        let mut estimate = ContextEstimate {
            instructions: 1,
            tool_definitions: 2,
            conversation: 3,
            reasoning: 4,
            tool_inputs: 5,
            file_results: 6,
            worker_results: 7,
            shell_results: 8,
            web_results: 9,
            skill_results: 10,
            resource_results: 11,
            tool_results: 12,
            media: 13,
            summaries: 14,
        };
        assert_eq!(line(estimate),"Estimated input · 105 tokens · Instructions 1 · Tool schemas 2 · Conversation 3 · Reasoning 4 · Tool inputs 5 · File results 6 · Worker results 7 · Shell output 8 · Web results 9 · Skills 10 · MCP resources 11 · Other tools 12 · Media 13 · Summaries 14");
        estimate = ContextEstimate {
            instructions: u64::MAX,
            conversation: 1,
            ..Default::default()
        };
        assert_eq!(
            line(estimate),
            format!(
                "Estimated input · {} tokens · Instructions {} · Conversation 1",
                u64::MAX,
                u64::MAX
            )
        );
    }
}
