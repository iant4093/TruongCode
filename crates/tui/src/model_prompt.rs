//! Model-aware system prompt optimization for the shared runtime.
//!
//! OpenCode optimizes its session system prompt per model before sending it
//! (`packages/core/src/plugin/optimize.ts`). TruongCode mirrors that behavior
//! for the Meta (Muse) models exposed in the bundled catalog:
//!
//! * `muse-ember*` — inserts the Muse Ember scope/communication addendum after
//!   the first line of the base prompt, then appends the Meta truthfulness,
//!   verification and tool-use addendum. OpenCode applies both matching Meta
//!   rules for Muse Ember, in that order;
//! * other `muse*` ids — appends only the Meta addendum;
//! * every other model id — the base prompt is returned unchanged.
//!
//! The addenda are tracked runtime product assets under `config/model_prompts/`
//! and are compiled into the binary with [`include_str!`], like the bundled
//! `config/system_prompt.md`. They are adapted from OpenCode's MIT-licensed
//! prompt optimization assets (`packages/core/src/plugin/system-prompt/`:
//! `meta-ember.txt` and `meta.txt`), with tool names aligned to this harness
//! (`bash` instead of `shell`, `old_string` instead of `oldString`).
//!
//! Rules are independent matchers evaluated in declaration order, matching
//! OpenCode's `applyRules` reducer. Adding another model-family prompt (for
//! example GPT, Anthropic or Claude) is a matter of appending a
//! [`ModelPromptRule`] with its addendum and [`PromptCombineMode`]; non-matching
//! models keep the base prompt byte-for-byte.
//!
//! The optimization is pure: the runtime calls it once while building
//! [`Runtime::system_prompt`](crate::runtime::Runtime::system_prompt), and
//! [`compose_system_prompt`](crate::runtime::compose_system_prompt) appends
//! `AGENTS.md` instructions afterwards so model addenda always come before
//! project instructions.

/// Prompt fragment inserted after the first line of a Muse Ember prompt.
///
/// Adapted from OpenCode's `meta-ember.txt`; see the [module docs](self) for
/// attribution.
pub const MUSE_EMBER_ADDENDUM: &str = include_str!("../../../config/model_prompts/muse-ember.md");

/// Prompt fragment appended for Muse model ids, including `muse-ember*` ids,
/// where it is appended after the inserted Ember addendum.
///
/// Adapted from OpenCode's `meta.txt`; see the [module docs](self) for
/// attribution.
pub const META_ADDENDUM: &str = include_str!("../../../config/model_prompts/meta.md");

/// How a model-specific prompt addendum combines with the prompt text
/// accumulated so far.
///
/// Mirrors OpenCode's `Override`, `append` and `after-first-line` combine
/// modes so future model-family prompts can use any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptCombineMode {
    /// Replace the prompt text outright with the addendum.
    Override,
    /// Append the addendum as a new block after the trimmed prompt text.
    Append,
    /// Insert the addendum after the prompt's first line, dropping blank lines
    /// that directly follow that first line.
    AfterFirstLine,
}

/// One model-id match paired with the addendum it activates and the mode used
/// to combine them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPromptRule {
    /// Lowercase model-id substring to look for in `model_id.to_lowercase()`.
    pub model_id_contains: &'static str,
    /// Addendum text composed into the prompt when this rule matches.
    pub addendum: &'static str,
    /// How the addendum is combined with the prompt text so far.
    pub mode: PromptCombineMode,
}

/// Ordered model prompt rules.
///
/// Every matching rule is applied in declaration order (OpenCode's `applyRules`
/// behavior), so a Muse Ember id matches both the Ember rule and the generic
/// Muse rule: the Ember addendum is inserted after the first line, then the
/// Meta addendum is appended to the combined text. Other Muse ids match only
/// the generic rule. Future GPT/Anthropic/Claude prompts can be added here as
/// additional entries; ids that match no rule keep the base prompt unchanged.
pub const MODEL_PROMPT_RULES: &[ModelPromptRule] = &[
    ModelPromptRule {
        model_id_contains: "muse-ember",
        addendum: MUSE_EMBER_ADDENDUM,
        mode: PromptCombineMode::AfterFirstLine,
    },
    ModelPromptRule {
        model_id_contains: "muse",
        addendum: META_ADDENDUM,
        mode: PromptCombineMode::Append,
    },
];

/// Return the system prompt for `model_id`, composed from `base`.
///
/// `base` is whichever system prompt was loaded (the bundled
/// `config/system_prompt.md` or a global/project override). Model ids are
/// matched case-insensitively against [`MODEL_PROMPT_RULES`]; unmatched models
/// return `base` unchanged. The function is pure and idempotent: applying it
/// again to its own output neither duplicates nor reorders the addenda.
///
/// # Examples
///
/// ```
/// use opencode_tui::model_prompt::optimize_system_prompt;
///
/// let base = "Opening line.\n\n# Harness\n- Details.";
/// assert_eq!(optimize_system_prompt(base, "claude-sonnet-4-5"), base);
///
/// let optimized = optimize_system_prompt(base, "muse-ember-1.1");
/// assert!(optimized.starts_with("Opening line.\n\n# Behavior - Scope"));
/// assert!(optimized.contains("# Harness\n- Details."));
/// assert!(optimized.contains("# Behavior - Truthfulness"));
/// ```
pub fn optimize_system_prompt(base: &str, model_id: &str) -> String {
    let model_id = model_id.to_lowercase();
    let mut prompt = base.to_owned();
    let mut normalized = false;
    for rule in MODEL_PROMPT_RULES {
        if !model_id.contains(rule.model_id_contains) {
            continue;
        }
        if !normalized {
            // Windows checkouts / hand-edited prompts may contain CRLF. Normalize
            // only once a model rule matches, so non-Muse prompts stay
            // byte-for-byte unchanged as documented.
            prompt = normalize_newlines(&prompt);
            normalized = true;
        }
        prompt = combine_prompt(&prompt, rule.addendum, rule.mode);
    }
    prompt
}

/// Normalize CRLF/CR line endings to LF for prompt composition.
fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Apply `addendum` to `base` using the requested combine mode.
fn combine_prompt(base: &str, addendum: &str, mode: PromptCombineMode) -> String {
    let normalized_addendum;
    let addendum = if addendum.contains('\r') {
        normalized_addendum = normalize_newlines(addendum);
        normalized_addendum.as_str()
    } else {
        addendum
    };
    let addendum = addendum.trim();
    if addendum.is_empty() {
        return base.to_owned();
    }
    match mode {
        PromptCombineMode::Override => addendum.to_owned(),
        PromptCombineMode::Append => {
            if base.contains(addendum) {
                return base.to_owned();
            }
            append_block(base, addendum)
        }
        PromptCombineMode::AfterFirstLine => {
            if base.contains(addendum) {
                return base.to_owned();
            }
            insert_after_first_line(base, addendum)
        }
    }
}

/// Append `addendum` after `base` with a blank line between them, trimming
/// trailing whitespace from `base`. An empty base yields the addendum alone.
fn append_block(base: &str, addendum: &str) -> String {
    if base.trim().is_empty() {
        addendum.to_owned()
    } else {
        format!("{}\n\n{}", base.trim_end(), addendum)
    }
}

/// Insert `addendum` after the first line of `base`, dropping blank lines that
/// directly follow that line. A single-line base behaves like [`append_block`].
fn insert_after_first_line(base: &str, addendum: &str) -> String {
    if base.trim().is_empty() {
        return addendum.to_owned();
    }
    let Some(newline) = base.find('\n') else {
        return append_block(base, addendum);
    };
    let head = &base[..newline];
    let rest = base[newline + 1..].trim_start_matches('\n');
    if rest.trim().is_empty() {
        format!("{}\n\n{}", base.trim_end(), addendum)
    } else {
        format!("{head}\n\n{addendum}\n\n{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str =
        "Opening line of the base prompt.\n\n# Harness\n- First rule.\n- Second rule.\n";

    fn ember_addendum() -> String {
        MUSE_EMBER_ADDENDUM.trim().to_owned()
    }

    fn meta_addendum() -> String {
        META_ADDENDUM.trim().to_owned()
    }

    #[test]
    fn non_muse_models_keep_the_base_prompt_unchanged() {
        for model_id in [
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
            "gpt-4.1",
            "gpt-6.2-sol",
            "gemini-2.5-pro",
            "fireworks/ember-1",
            "ember-1",
            "llama-3.3",
            "",
        ] {
            assert_eq!(
                optimize_system_prompt(BASE, model_id),
                BASE,
                "non-Muse model `{model_id}` must keep the base prompt byte-for-byte"
            );
        }
        assert_eq!(optimize_system_prompt("", "claude-sonnet-4-5"), "");
    }

    #[test]
    fn muse_ember_inserts_the_ember_addendum_after_the_first_line_and_appends_meta() {
        let optimized = optimize_system_prompt(BASE, "muse-ember-1.1");
        let expected = format!(
            "Opening line of the base prompt.\n\n{}\n\n# Harness\n- First rule.\n- Second rule.\n\n{}",
            ember_addendum(),
            meta_addendum()
        );
        assert_eq!(optimized, expected);
        assert!(optimized.starts_with("Opening line of the base prompt.\n\n# Behavior - Scope"));
        assert!(
            optimized.contains("# Harness\n- First rule.\n- Second rule."),
            "base prompt body must be preserved after the inserted Ember addendum"
        );
        assert_eq!(
            optimized.matches("# Behavior - Scope").count(),
            1,
            "the Ember addendum must appear exactly once"
        );
        assert_eq!(
            optimized.matches("# Behavior - Truthfulness").count(),
            1,
            "the Meta addendum must appear exactly once"
        );
        let ember_position = optimized
            .find("# Behavior - Scope")
            .expect("Ember addendum heading is present");
        let harness_position = optimized
            .find("# Harness")
            .expect("base prompt body is present");
        let meta_position = optimized
            .find("# Behavior - Truthfulness")
            .expect("Meta addendum heading is present");
        assert!(
            ember_position < harness_position && harness_position < meta_position,
            "order must be: first line, Ember addendum, base body, Meta addendum"
        );
    }

    #[test]
    fn muse_ember_matching_is_case_insensitive() {
        let expected = optimize_system_prompt(BASE, "muse-ember-1.1");
        for model_id in [
            "MUSE-EMBER-1.1",
            "Meta/Muse-Ember-1.1",
            "meta/muse-ember-1.0-free",
            "Muse-Ember-1-1",
        ] {
            assert_eq!(
                optimize_system_prompt(BASE, model_id),
                expected,
                "model id `{model_id}` must match case-insensitively"
            );
        }
    }

    #[test]
    fn other_muse_models_append_only_the_meta_addendum() {
        for model_id in [
            "muse-spark-1.3",
            "meta/muse-spark-1.2",
            "muse-wonder",
            "meta/muse-glimmer-30b",
            "MUSE-SPARK-1.3",
        ] {
            let optimized = optimize_system_prompt(BASE, model_id);
            assert_eq!(
                optimized,
                format!("{}\n\n{}", BASE.trim_end(), meta_addendum()),
                "model id `{model_id}` must append exactly the Meta addendum"
            );
            assert!(
                !optimized.contains("# Behavior - Scope"),
                "non-Ember Muse model `{model_id}` must not receive the Ember addendum"
            );
        }
    }

    #[test]
    fn blank_lines_after_the_first_line_are_trimmed_before_inserting() {
        let base = "Head\n\n\nBody first line.\nBody second line.\n";
        let optimized = optimize_system_prompt(base, "muse-ember-1.1");
        let expected = format!(
            "Head\n\n{}\n\nBody first line.\nBody second line.\n\n{}",
            ember_addendum(),
            meta_addendum()
        );
        assert_eq!(optimized, expected);
    }

    #[test]
    fn single_line_base_prompt_separates_the_addenda_with_blank_lines() {
        let single_line = "You are an AI agent.";
        let expected = format!(
            "You are an AI agent.\n\n{}\n\n{}",
            ember_addendum(),
            meta_addendum()
        );
        assert_eq!(
            optimize_system_prompt(single_line, "muse-ember-1.1"),
            expected
        );

        // A trailing newline still counts as a single-line prompt.
        assert_eq!(
            optimize_system_prompt("You are an AI agent.\n", "muse-ember-1.1"),
            expected
        );
        // Other Muse models append the Meta addendum after the single line.
        assert_eq!(
            optimize_system_prompt(single_line, "muse-spark-1.3"),
            format!("{single_line}\n\n{}", meta_addendum())
        );
    }

    #[test]
    fn empty_base_prompt_yields_only_the_applicable_addenda() {
        assert_eq!(
            optimize_system_prompt("", "muse-ember-1.1"),
            format!("{}\n\n{}", ember_addendum(), meta_addendum())
        );
        assert_eq!(
            optimize_system_prompt("   \n\n", "muse-ember-1.1"),
            format!("{}\n\n{}", ember_addendum(), meta_addendum())
        );
        assert_eq!(
            optimize_system_prompt("", "muse-spark-1.3"),
            meta_addendum()
        );
        assert_eq!(
            optimize_system_prompt("   \n\n", "muse-spark-1.3"),
            meta_addendum()
        );
        assert_eq!(optimize_system_prompt("", "claude-sonnet-4-5"), "");
    }

    #[test]
    fn optimization_is_idempotent_and_does_not_duplicate_addenda() {
        for (model_id, addenda) in [
            ("muse-ember-1.1", vec![ember_addendum(), meta_addendum()]),
            ("muse-spark-1.3", vec![meta_addendum()]),
        ] {
            let once = optimize_system_prompt(BASE, model_id);
            let twice = optimize_system_prompt(&once, model_id);
            assert_eq!(once, twice, "re-optimizing `{model_id}` must be a no-op");
            for addendum in addenda {
                assert_eq!(
                    once.matches(addendum.as_str()).count(),
                    1,
                    "`{model_id}` addendum must appear exactly once"
                );
            }
        }

        // A custom base prompt that already contains the Meta addendum only
        // receives the missing Ember addendum.
        let preoptimized = format!("{}\n\n{}", BASE.trim_end(), meta_addendum());
        let ember_only = optimize_system_prompt(&preoptimized, "muse-ember-1.1");
        assert_eq!(
            ember_only.matches("# Behavior - Truthfulness").count(),
            1,
            "Meta addendum must not be duplicated when the base already contains it"
        );
        assert_eq!(ember_only.matches("# Behavior - Scope").count(), 1);
        let ember_position = ember_only
            .find("# Behavior - Scope")
            .expect("Ember addendum");
        let harness_position = ember_only.find("# Harness").expect("base body");
        assert!(
            ember_position < harness_position,
            "the missing Ember addendum still goes after the first line"
        );
    }

    #[test]
    fn crlf_prompts_are_normalized_before_combining() {
        let base = "Opening line.\r\n\r\n# Harness\r\n- Rule.\r\n";
        let out = optimize_system_prompt(base, "muse-ember-1.1");
        assert!(!out.contains('\r'), "CRLF must normalize to LF: {out:?}");
        assert!(out.starts_with("Opening line.\n\n# Behavior - Scope"));
        assert!(out.contains("\n# Harness\n- Rule."));
        // Non-Muse prompts remain byte-for-byte unchanged.
        assert_eq!(optimize_system_prompt(base, "claude-sonnet-4-5"), base);
        let addendum = "  # Addendum\r\n- Rule.\r\n";
        assert_eq!(
            combine_prompt("Base", addendum, PromptCombineMode::Append),
            "Base\n\n# Addendum\n- Rule."
        );
    }

    #[test]
    fn combine_modes_match_opencode_semantics() {
        let addendum = "  # Addendum\n- Rule.  \n";
        assert_eq!(
            combine_prompt("Base", addendum, PromptCombineMode::Override),
            "# Addendum\n- Rule."
        );
        assert_eq!(
            combine_prompt("Base\n\n", addendum, PromptCombineMode::Append),
            "Base\n\n# Addendum\n- Rule."
        );
        assert_eq!(
            combine_prompt("Base", addendum, PromptCombineMode::AfterFirstLine),
            "Base\n\n# Addendum\n- Rule."
        );
        assert_eq!(
            combine_prompt(
                "Head\n\n\nBody\n",
                addendum,
                PromptCombineMode::AfterFirstLine
            ),
            "Head\n\n# Addendum\n- Rule.\n\nBody\n"
        );
        assert_eq!(
            combine_prompt("", addendum, PromptCombineMode::Append),
            "# Addendum\n- Rule."
        );
        // An empty addendum is a no-op in every mode.
        for mode in [
            PromptCombineMode::Override,
            PromptCombineMode::Append,
            PromptCombineMode::AfterFirstLine,
        ] {
            assert_eq!(combine_prompt("Base", "  \n", mode), "Base");
        }
    }

    #[test]
    fn addenda_keep_required_behaviors_and_use_truongcode_tool_names() {
        let ember = MUSE_EMBER_ADDENDUM;
        for required in [
            "A question or a request for advice gets an answer, not a change.",
            "Edit files only when the user asks for a change.",
            "build the smallest one that satisfies the request",
            "state the assumption in one line of your final answer",
            "Do not add tests, documentation, extra output formats, CLI entry points or configuration",
            "Lead with the direct answer or the outcome.",
            "about ten lines unless the user asks for depth",
        ] {
            assert!(
                ember.contains(required),
                "Muse Ember addendum is missing required guidance: {required}"
            );
        }

        let meta = META_ADDENDUM;
        for required in [
            "Focus on facts and problem-solving",
            "Avoid using emojis",
            "NEVER generate or guess URLs",
            "Professional objectivity",
            "Verify the correctness of your solution through execution",
            "Evidence before synthesis",
            "Inspect relevant files yourself before producing output",
            "inspect all reachable areas before answering",
            "Use specialized tools instead of `bash` commands when possible",
            "derive `old_string` from the current file content",
            "Read files in their entirety when this is required",
            "NEVER use comments as a place for long-winded chain-of-thought",
        ] {
            assert!(
                meta.contains(required),
                "Meta addendum is missing required guidance: {required}"
            );
        }

        for addendum in [ember, meta] {
            assert!(
                !addendum.contains("`shell`"),
                "addenda must not reference a nonexistent `shell` tool"
            );
            assert!(
                !addendum.contains("oldString") && !addendum.contains("newString"),
                "addenda must use TruongCode's `old_string` / `new_string` edit parameters"
            );
            assert!(
                !addendum.contains("${"),
                "addenda must not contain unrendered prompt template placeholders"
            );
        }
    }

    #[test]
    fn every_rule_has_a_lowercase_selector_and_nonempty_addendum() {
        for rule in MODEL_PROMPT_RULES {
            assert_eq!(
                rule.model_id_contains,
                rule.model_id_contains.to_lowercase(),
                "rule selectors must be lowercase because matching uses to_lowercase()"
            );
            assert!(
                !rule.addendum.trim().is_empty(),
                "rule `{}` has an empty addendum",
                rule.model_id_contains
            );
        }
        assert_eq!(
            MODEL_PROMPT_RULES
                .first()
                .map(|rule| rule.model_id_contains),
            Some("muse-ember"),
            "the Ember rule must run before the generic Muse rule"
        );
    }
}
