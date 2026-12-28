//! Fit an output allowance to the actual provider-visible prompt. The model
//! catalog describes ceilings. On strict APIs the input and requested reply
//! share one window, even on the first turn.

use super::compaction::context_tokens;
use super::view::step_reports;
use crate::{CompletionRequest, Message, MessagePart, ModelSpec, Role};
use serde_json::Value;
use std::fmt::{self, Write};
use uuid::Uuid;

mod observations;
pub(super) use observations::reserve_reply;

// OpenCode session/model-request.ts and session/compaction.ts use these
// limits, a 1% turn reserve and a 15% margin on estimated input only.
const DEFAULT_OUTPUT: u32 = 32_000;
const MAX_OUTPUT: u32 = 256_000;
const MIN_OUTPUT: u64 = 1_024;
const SUMMARY_ALLOWANCE: u64 = 32_000;
const IMAGE_TOKENS: u64 = 1_500;
const PDF_TOKENS: u64 = 2_000;

fn recording_tokens(media_type: &str) -> u64 {
    if media_type.starts_with("video/") {
        16_384
    } else {
        4_096
    }
}

/// Native answer constraints consume input even though they are outside
/// messages and tool definitions. Compute the size once per foreground
/// turn. A title, subagent or compactor has a separate request.
#[derive(Clone, Copy)]
pub(super) struct RouteBudget<'a> {
    adapter: &'a str,
    pub(super) schema: u64,
}

impl<'a> RouteBudget<'a> {
    pub(super) fn new(adapter: &'a str, schema: Option<&Value>) -> Self {
        Self {
            adapter,
            schema: schema.map_or(0, |value| tokens(json_units(value)).saturating_add(32)),
        }
    }

    pub(super) fn schema_fills_window(self, request: &CompletionRequest, window: u32) -> bool {
        self.schema > 0
            && window > 0
            && self
                .schema
                .saturating_add(tokens(units(&request.system_prompt)))
                >= u64::from(window.saturating_sub(1))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Header {
    assistant: Uuid,
    tokens: u64,
}

struct Input {
    measured: u64,
    estimated: u64,
}

fn measured_step(
    request: &CompletionRequest,
    history: &[Message],
) -> Option<(usize, crate::TokenUsage)> {
    // Some compatible gateways omit usage intermittently. Keep the
    // earlier valid reading and estimate all unmeasured messages since.
    let (row, _, usage) = step_reports(history)
        .take_while(|(_, model, _)| *model == request.model_id)
        .find(|(row, _, usage)| {
            row.role == Role::Assistant
                && (usage.input_tokens != 0
                    || usage.cache_read_tokens != 0
                    || usage.cache_write_tokens != 0)
        })?;
    let index = request
        .messages
        .iter()
        .rposition(|message| message.id == row.id)?;
    Some((index, usage))
}

impl Input {
    fn whole(request: &CompletionRequest, header: u64) -> Self {
        Self {
            measured: 0,
            estimated: header.saturating_add(messages(&request.messages)),
        }
    }

    fn since_step(
        request: &CompletionRequest,
        history: &[Message],
        route: RouteBudget<'_>,
        current_header: u64,
        previous: Option<Header>,
        breakdown: Option<&mut ContextEstimate>,
    ) -> Option<Self> {
        let (index, usage) = measured_step(request, history)?;
        let row = &request.messages[index];
        let measured = context_tokens(route.adapter, usage);
        let prompt = measured.saturating_sub(u64::from(usage.output_tokens));
        // The previous prompt already included its instructions and tools.
        // Count additions (e.g. a mode switch or last-step reminder) once.
        // For a resumed session the only known upper bound on that earlier
        // header is the provider's measured prompt.
        // Never assume a resumed prompt already included the current
        // schema. The previous header is exact only within this turn.
        let added = match previous.filter(|header| header.assistant == row.id) {
            Some(known) => current_header.saturating_sub(known.tokens),
            None => current_header.saturating_sub(prompt).max(route.schema),
        };
        let mut tail = ContextEstimate::default();
        tail.add_messages(&request.messages[index + 1..]);
        let estimated = added.saturating_add(tail.total());
        if let Some(report) = breakdown {
            // The usage reading provides the cost of this prefix, not its
            // composition. Scan it only for a host that displays estimates.
            tail.add_messages(&request.messages[..=index]);
            tail.instructions = report.instructions;
            tail.tool_definitions = report.tool_definitions;
            *report = tail;
        }
        Some(Self {
            measured,
            estimated,
        })
    }

    fn fit(&self, window: u32, maximum: u32, summary: bool) -> u32 {
        if window == 0 {
            return maximum;
        }
        let window = u64::from(window);
        let usable = if summary { window } else { window * 99 / 100 };
        let padded = self.estimated.saturating_mul(115).div_ceil(100);
        let room = usable.saturating_sub(self.measured).saturating_sub(padded);
        // Near a full window, drop the estimate margin before squeezing
        // the useful reply floor. A strict provider may reject even the
        // floor itself, so also bound it to unpadded room when necessary.
        let raw = window
            .saturating_sub(self.measured)
            .saturating_sub(self.estimated);
        let floor = if summary {
            SUMMARY_ALLOWANCE
        } else {
            MIN_OUTPUT
        };
        room.max(raw.min(floor)).max(1).min(u64::from(maximum)) as u32
    }
}

fn ceiling(model: &ModelSpec, request: &CompletionRequest) -> u32 {
    let configured = match model.max_output {
        0 => DEFAULT_OUTPUT,
        value => value,
    };
    let requested = match request.max_tokens {
        0 => configured,
        value => value,
    };
    configured.min(requested).min(MAX_OUTPUT)
}

/// Reply tokens share the total context, but do not consume a separate
/// prompt allowance. Unknown totals place no additional bound on input.
pub(super) fn input_after_reserve(model: &ModelSpec, reply: u32) -> u32 {
    let input = model.input_window();
    match model.context_window {
        0 => input,
        context => input.min(context.saturating_sub(reply)),
    }
}

/// A brand-new text conversation has no earlier turns to summarize. Do
/// not open a stream if the required text alone exceeds a small prompt
/// limit, or leaves room for just one unrequested token in a shared
/// window. Never predict a provider rejection based on the
/// size of replay, media, tool schemas, or a measured earlier prompt.
pub(super) fn initial_limit(
    request: &CompletionRequest,
    model: &ModelSpec,
    adapter: &str,
    requested: u32,
) -> Option<String> {
    if adapter != "openai_compat" {
        return None;
    }
    // A separate prompt cap need not reduce the reply at all. Limit
    // estimate-based rejection to the same small windows as reserve_reply.
    let window = model.context_window;
    let input = model.input_window();
    let limited_input = matches!(input, 1..=12_288) && (window == 0 || input < window);
    let squeezed = matches!(window, 1..=12_288)
        && request.max_tokens == 1
        && requested != 1
        && model.max_output != 1;
    if !limited_input && !squeezed {
        return None;
    }
    let [user] = request.messages.as_slice() else {
        return None;
    };
    if user.role != Role::User
        || user
            .parts
            .iter()
            .any(|part| !matches!(part, MessagePart::Text { .. }))
    {
        return None;
    }
    let instructions = tokens(units(&request.system_prompt));
    let prompt = messages(&request.messages);
    let required = instructions.saturating_add(prompt);
    if limited_input && required > u64::from(input) {
        return Some(format!("The instructions and message need about {required} tokens, above this model’s {input}-token input limit. The prompt was saved locally. Choose a model with a larger input limit or shorten the message or project instructions and retry."));
    }
    if !squeezed || required < u64::from(window.saturating_sub(1)) {
        return None;
    }
    Some(format!("The {window}-token context leaves no room for a useful reply. The instructions need about {instructions} tokens and the message needs about {prompt}. The prompt was saved locally. Choose a model with a larger context or shorten the message or project instructions and retry."))
}

/// The returned header belongs only to a completed step. A pre-stream repair
/// must not replace the last successful measurement with a rejected request.
pub(super) fn fit_step(
    request: &mut CompletionRequest,
    model: &ModelSpec,
    route: RouteBudget<'_>,
    history: &[Message],
    previous: Option<Header>,
    assistant: Uuid,
    breakdown: Option<&mut ContextEstimate>,
) -> Header {
    let mut current = ContextEstimate::header(request);
    current.instructions = current.instructions.saturating_add(route.schema);
    let header = Header {
        assistant,
        tokens: current.total(),
    };
    let input = Input::since_step(
        request,
        history,
        route,
        header.tokens,
        previous,
        breakdown.is_some().then_some(&mut current),
    )
    .unwrap_or_else(|| {
        current.add_messages(&request.messages);
        Input {
            measured: 0,
            estimated: current.total(),
        }
    });
    if let Some(report) = breakdown {
        *report = current;
    }
    let maximum = ceiling(model, request);
    request.max_tokens = input.fit(model.context_window, maximum, false);
    // Manual Claude thinking needs at least 1,024 thinking tokens and one
    // answer token. Keep an otherwise valid budget from becoming a local
    // preflight failure, so the provider's normal context recovery can run.
    if route.adapter == "anthropic" && request.reasoning_effort.is_some() && maximum > 1_024 {
        request.max_tokens = request.max_tokens.max(1_025);
    }
    header
}

/// Fit one tool-free auxiliary question and a short text reply. The entire
/// reviewed message must be sent verbatim, so account for every UTF-8 byte
/// rather than clipping the prompt or relying on a provider tokenizer.
/// Keep framing space plus a useful answer (or a lower configured ceiling).
/// A missing model limit never enables a new billable request.
pub fn fit_auxiliary_text(
    model: &ModelSpec,
    system: &str,
    body: &str,
    ceiling: u32,
) -> Option<u32> {
    let maximum = ceiling.min(model.max_output);
    let input = system.len().checked_add(body.len())?.checked_add(256)?;
    let input = u32::try_from(input).ok()?;
    if input > model.input_window() {
        return None;
    }
    let room = model.context_window.checked_sub(input)?;
    let fitted = room.min(maximum);
    (fitted != 0 && fitted >= maximum.min(256)).then_some(fitted)
}

/// Summaries and titles have distinct instructions, tool sets and message
/// projections. Counts from a normal step cannot be used for either.
/// Return the estimated input excess above a useful summary reserve, so
/// a large tool result need not squeeze a summary down to a single token.
pub(super) fn fit_summary(request: &mut CompletionRequest, model: &ModelSpec) -> u64 {
    let input = Input::whole(request, header_tokens(request));
    let maximum = ceiling(model, request);
    let window = model.context_window;
    request.max_tokens = input.fit(window, maximum, true);
    let excess = model.max_input.map_or(0, |limit| {
        input.estimated.saturating_sub(u64::from(limit.get()))
    });
    if window == 0 {
        return excess;
    }
    // Match the 16k minimum in CompactionBuffer for 32k+ windows.
    // Smaller models need the transcript more than a fixed output floor.
    // Keep it intact whenever a summary fits. If there is no room at all,
    // use the same 15% fallback as the small-window compaction trigger.
    let reserve = if window >= 32_000 {
        maximum.min(16_000)
    } else if request.max_tokens == 1 {
        maximum.min(window * 15 / 100)
    } else {
        return excess;
    };
    excess.max(input.estimated.saturating_sub(u64::from(window - reserve)))
}

pub(super) fn fit_title(request: &mut CompletionRequest, model: &ModelSpec) {
    let input = Input::whole(request, header_tokens(request));
    request.max_tokens = input.fit(model.context_window, ceiling(model, request), false);
}

// Match the reference's rounded four UTF-16 units per token, without
// allocating another copy of a large transcript or any base64 payload.
fn units(text: &str) -> u64 {
    if text.is_ascii() {
        text.len() as u64
    } else {
        text.encode_utf16().count() as u64
    }
}

fn tokens(chars: u64) -> u64 {
    chars.saturating_add(2) / 4
}

fn json_units(value: &Value) -> u64 {
    struct Counter(u64);
    impl Write for Counter {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            self.0 = self.0.saturating_add(units(text));
            Ok(())
        }
    }
    let mut count = Counter(0);
    if write!(&mut count, "{value}").is_err() {
        return u64::MAX;
    }
    count.0
}

/// Estimated input tokens in the finalized request, using the same local
/// allowances as prompt fitting. This is independent of provider metering.
/// Only aggregate counts may leave the runner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContextEstimate {
    /// System prompt including current instructions.
    pub instructions: u64,
    /// Names, descriptions and input schemas of available tools.
    pub tool_definitions: u64,
    /// Chat text.
    pub conversation: u64,
    /// Model reasoning text, excluding replay signatures.
    #[serde(default, skip_serializing_if = "zero_tokens")]
    pub reasoning: u64,
    /// Previously emitted tool calls.
    pub tool_inputs: u64,
    /// Read, search, edit and language-server output.
    pub file_results: u64,
    /// Subagent and worker control output.
    pub worker_results: u64,
    /// Shell output, including background command controls.
    #[serde(default, skip_serializing_if = "zero_tokens")]
    pub shell_results: u64,
    /// Web searches and fetched pages.
    #[serde(default, skip_serializing_if = "zero_tokens")]
    pub web_results: u64,
    /// Explicitly loaded skills.
    #[serde(default, skip_serializing_if = "zero_tokens")]
    pub skill_results: u64,
    /// MCP resource discovery, subscription and read results.
    #[serde(default, skip_serializing_if = "zero_tokens")]
    pub resource_results: u64,
    /// Remaining results, including arbitrary server-defined tools.
    pub tool_results: u64,
    /// Allowances for attachments, including tool images.
    pub media: u64,
    /// Compaction summaries and native checkpoints.
    pub summaries: u64,
}

// Older live events contain just the original nine counters. Missing
// categories have no separate attribution. Never infer them from history.
fn zero_tokens(count: &u64) -> bool {
    *count == 0
}

impl ContextEstimate {
    /// Sum for this request. Never used in place of a reported usage reading.
    pub fn total(&self) -> u64 {
        [
            self.instructions,
            self.tool_definitions,
            self.conversation,
            self.reasoning,
            self.tool_inputs,
            self.file_results,
            self.worker_results,
            self.shell_results,
            self.web_results,
            self.skill_results,
            self.resource_results,
            self.tool_results,
            self.media,
            self.summaries,
        ]
        .into_iter()
        .fold(0_u64, u64::saturating_add)
    }

    pub(super) fn header(request: &CompletionRequest) -> Self {
        let mut report = Self {
            instructions: tokens(units(&request.system_prompt)),
            ..Self::default()
        };
        for tool in &request.tools {
            report.tool_definitions = report.tool_definitions.saturating_add(tool_tokens(tool));
        }
        report
    }

    fn add_messages(&mut self, rows: &[Message]) {
        for row in rows {
            for part in &row.parts {
                let (bucket, count) = match part {
                    MessagePart::Text { text } => (&mut self.conversation, tokens(units(text))),
                    MessagePart::Reasoning { text, .. } => {
                        (&mut self.reasoning, tokens(units(text)))
                    }
                    MessagePart::Compaction { summary, .. } => {
                        (&mut self.summaries, tokens(units(summary)))
                    }
                    MessagePart::ToolCall {
                        name, arguments, ..
                    } => (
                        &mut self.tool_inputs,
                        tokens(units(name).saturating_add(json_units(arguments))),
                    ),
                    MessagePart::ToolResult {
                        name,
                        output,
                        images,
                        documents,
                        recordings,
                        ..
                    } => {
                        for clip in recordings {
                            self.media = self
                                .media
                                .saturating_add(recording_tokens(&clip.media_type));
                        }
                        self.media = self
                            .media
                            .saturating_add(PDF_TOKENS.saturating_mul(documents.len() as u64))
                            .saturating_add(IMAGE_TOKENS.saturating_mul(images.len() as u64));
                        let bucket = match name.as_str() {
                            "read" | "glob" | "grep" | "list" | "lsp" | "write" | "edit"
                            | "apply_patch" => &mut self.file_results,
                            "subagent" | "session_control" => &mut self.worker_results,
                            "bash" | "bash_output" | "bash_wait" | "bash_kill" => {
                                &mut self.shell_results
                            }
                            "webfetch" | "websearch" => &mut self.web_results,
                            "skill" => &mut self.skill_results,
                            "list_mcp_resources"
                            | "read_mcp_resource"
                            | "subscribe_mcp_resource"
                            | "unsubscribe_mcp_resource" => &mut self.resource_results,
                            _ => &mut self.tool_results,
                        };
                        (bucket, tokens(units(output)))
                    }
                    MessagePart::Image { .. } => (&mut self.media, IMAGE_TOKENS),
                    MessagePart::Document { .. } => (&mut self.media, PDF_TOKENS),
                    // Encoded bytes are not text. Reserve a rough allowance
                    // for each clip without decoding its potentially large body.
                    MessagePart::Recording { media_type, .. } => {
                        (&mut self.media, recording_tokens(media_type))
                    }
                    // Only a native checkpoint replaces ordinary visible text.
                    MessagePart::ProviderReplay(state) if super::view::native_row(row) => {
                        (&mut self.summaries, tokens(json_units(&state.data)))
                    }
                    MessagePart::StepMeta { .. } | MessagePart::ProviderReplay(_) => continue,
                };
                *bucket = bucket.saturating_add(count);
            }
        }
    }
}

pub(super) fn tool_tokens(tool: &crate::ToolDefinition) -> u64 {
    tokens(
        units(&tool.name)
            .saturating_add(units(&tool.description))
            .saturating_add(json_units(&tool.parameters)),
    )
}

fn header_tokens(request: &CompletionRequest) -> u64 {
    ContextEstimate::header(request).total()
}

/// Intermittent usage can leave us adding multiple subsequent turns to
/// an old prompt that still includes a much larger tool inventory. Only
/// for a reprojected plain-text chat, recheck a small reply against the
/// new complete request. Keep both the previous real measurement and a
/// padded fresh estimate as lower bounds on the space already occupied.
pub(super) fn recheck_catalog_reply(
    request: &mut CompletionRequest,
    model: &ModelSpec,
    history: &[Message],
    requested: u32,
    released: impl FnOnce(&[crate::ToolDefinition], u64) -> u64,
) {
    let window = model.context_window;
    let reserve = (window / 8)
        .min(512)
        .min(if requested == 0 { u32::MAX } else { requested })
        .min(if model.max_output == 0 {
            u32::MAX
        } else {
            model.max_output
        });
    if request.max_tokens >= reserve || !matches!(window, 1..=12_288) {
        return;
    }
    let Some((index, usage)) = measured_step(request, history) else {
        return;
    };
    if !request.messages[index + 1..]
        .iter()
        .any(|m| m.role == Role::Assistant)
        || request.messages.iter().any(|m| {
            !matches!(m.role, Role::User | Role::Assistant)
                || m.parts
                    .iter()
                    .any(|p| !matches!(p, MessagePart::Text { .. } | MessagePart::StepMeta { .. }))
        })
    {
        return;
    }
    let envelope = (request.tools.len() as u64)
        .saturating_mul(20)
        .saturating_add((request.messages.len() as u64).saturating_mul(12))
        .saturating_add(48);
    let whole = Input::whole(request, header_tokens(request).saturating_add(envelope));
    let growth = messages(&request.messages[index..]);
    let freed = released(&request.tools, growth);
    if freed == 0 {
        return;
    }
    // Only credit half the projected reduction. No previous tool list
    // is persisted, and a user may have changed the available tools.
    let tail = messages(&request.messages[index + 1..]).saturating_sub(freed / 2);
    let occupied = context_tokens("openai_compat", usage)
        .saturating_add(tail)
        .max(whole.estimated.saturating_mul(115).div_ceil(100));
    let remaining = (u64::from(window) * 99 / 100).saturating_sub(occupied);
    request.max_tokens = request
        .max_tokens
        .max(remaining.min(u64::from(reserve)) as u32);
}

pub(super) fn messages(rows: &[Message]) -> u64 {
    let mut report = ContextEstimate::default();
    report.add_messages(rows);
    report.total()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProviderReplay, ReasoningEffort, ToolDefinition, ToolResultImage};
    use serde_json::json;

    fn row(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
        Message {
            id: Uuid::from_u128(id),
            session_id: Uuid::from_u128(42),
            role,
            parts,
            created_at: 0,
        }
    }

    fn request(messages: Vec<Message>) -> CompletionRequest {
        CompletionRequest {
            model_id: "model".into(),
            system_prompt: String::new(),
            messages,
            tools: Vec::new(),
            max_tokens: 0,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: Vec::new(),
        }
    }

    fn model(context_window: u32, max_output: u32) -> ModelSpec {
        serde_json::from_value(json!({
            "id":"model","provider":"mock","context_window":context_window,"max_output":max_output
        }))
        .unwrap()
    }

    #[test]
    fn initial_limit_checks_only_mandatory_text_with_an_unintended_one_token_reply() {
        let mut req = request(vec![row(
            12,
            Role::User,
            vec![MessagePart::text("content ".repeat(2200))],
        )]);
        let m = model(4096, 1024);
        req.max_tokens = 1;
        let limit = |req: &CompletionRequest| initial_limit(req, &m, "openai_compat", 1024);
        assert!(limit(&req).is_some());
        assert!(initial_limit(&req, &m, "openai_compat", 1).is_none());
        assert!(initial_limit(&req, &model(4096, 1), "openai_compat", 1024).is_none());
        for adapter in ["anthropic", "openai_responses", "google"] {
            assert!(initial_limit(&req, &m, adapter, 1024).is_none());
        }
        for window in [0, 16384] {
            assert!(initial_limit(&req, &model(window, 4096), "openai_compat", 4096).is_none());
        }
        req.max_tokens = 2;
        assert!(limit(&req).is_none());
        req.max_tokens = 1;
        req.messages
            .push(row(13, Role::Assistant, vec![MessagePart::text("reply")]));
        assert!(limit(&req).is_none());
        req.messages.pop();
        req.messages[0]
            .parts
            .push(MessagePart::image("image/png", "tiny", None));
        assert!(limit(&req).is_none());
        req.messages[0].parts = vec![MessagePart::text("question")];
        req.tools
            .push(ToolDefinition::new("test", "test ".repeat(6000), json!({})));
        assert!(limit(&req).is_none());
        req.system_prompt = "directions ".repeat(1700);
        assert!(limit(&req).is_some());
    }

    #[test]
    fn initial_input_limit_counts_only_the_first_mandatory_text_and_accepts_an_exact_fit() {
        let mut req = request(vec![row(
            12,
            Role::User,
            vec![MessagePart::text("task".repeat(1024))],
        )]);
        req.max_tokens = 4096;
        req.tools.push(ToolDefinition::new(
            "read",
            "description ".repeat(4000),
            json!({}),
        ));
        let mut m = model(131072, 4096);
        m.max_input = std::num::NonZeroU32::new(1024);
        let check =
            |req: &CompletionRequest, m: &ModelSpec| initial_limit(req, m, "openai_compat", 4096);
        assert_eq!(messages(&req.messages), 1024);
        assert!(check(&req, &m).is_none());
        req.system_prompt = "task".to_owned();
        let error = check(&req, &m).unwrap();
        assert!(error.contains("about 1025 tokens") && error.contains("1024-token input limit"));
        assert!(initial_limit(&req, &m, "anthropic", 4096).is_none());
        assert!(check(&req, &model(131072, 4096)).is_none());
        m.context_window = 0;
        assert!(check(&req, &m).is_some());
        m.context_window = 131072;
        req.messages
            .push(row(13, Role::Assistant, vec![MessagePart::text("ok")]));
        assert!(check(&req, &m).is_none());
        req.messages.pop();
        req.messages[0]
            .parts
            .push(MessagePart::image("image/png", "tiny", None));
        assert!(check(&req, &m).is_none());
    }

    #[test]
    fn independent_input_windows_keep_room_for_tools_schemas_and_full_auxiliary_replies() {
        let mut m = model(4000, 1024);
        m.max_input = std::num::NonZeroU32::new(2000);
        assert_eq!(input_after_reserve(&m, 512), 2000);
        assert_eq!(input_after_reserve(&m, 2100), 1900);
        assert_eq!(
            fit_auxiliary_text(&m, "abc", &"a".repeat(1741), 1024),
            Some(1024)
        );
        assert_eq!(fit_auxiliary_text(&m, "abc", &"a".repeat(1742), 1024), None);
        let schema = json!({"description":"z".repeat(8200)});
        let route = RouteBudget::new("openai_compat", Some(&schema));
        let req = request(Vec::new());
        assert!(route.schema_fills_window(&req, m.input_window()));
        assert!(!route.schema_fills_window(&req, m.context_window));
        m.context_window = 0;
        assert_eq!(input_after_reserve(&m, 512), 2000);
        assert_eq!(fit_auxiliary_text(&m, "a", "b", 512), None);
        m.max_input = None;
        assert_eq!(input_after_reserve(&m, 512), 0);
    }

    #[test]
    fn independent_input_excess_bounds_summaries_separately_from_output_fit() {
        let mut m = model(80_000, 2048);
        m.max_input = std::num::NonZeroU32::new(4096);
        for total in [80_000, 16_000, 0] {
            m.context_window = total;
            let mut req = request(vec![row(
                4,
                Role::User,
                vec![MessagePart::text("z".repeat(20_000))],
            )]);
            let expected = Input::whole(&req, header_tokens(&req)).estimated - 4096;
            assert!(expected > 0);
            assert_eq!(fit_summary(&mut req, &m), expected);
            assert_eq!(req.max_tokens, 2048);
        }
    }

    #[test]
    fn ceilings_caps_rounding_and_near_full_windows() {
        let mut req = request(vec![]);
        assert_eq!(ceiling(&model(0, 0), &req), 32_000);
        assert_eq!(ceiling(&model(0, 4_194_304), &req), 256_000);
        req.max_tokens = 2_048;
        assert_eq!(ceiling(&model(0, 0), &req), 2_048);
        assert_eq!(ceiling(&model(0, 512), &req), 512);
        let input = Input {
            measured: 2_000,
            estimated: 1_001,
        };
        assert_eq!(input.fit(0, 32_000, false), 32_000);
        assert_eq!(input.fit(10_001, 10_000, false), 6_748);
        assert_eq!(input.fit(10_001, 512, false), 512);
        assert_eq!(
            Input {
                measured: 0,
                estimated: 8_900
            }
            .fit(10_000, 10_000, false),
            1_024
        );
        assert_eq!(
            Input {
                measured: 9_990,
                estimated: 0
            }
            .fit(10_000, 10_000, false),
            10
        );
        assert_eq!(
            Input {
                measured: u64::MAX,
                estimated: u64::MAX
            }
            .fit(10_000, 10_000, false),
            1
        );
    }

    #[test]
    fn first_prompt_counts_wire_text_tools_and_media_without_copying_private_payloads() {
        let long = "x".repeat(128_000);
        let args = json!({"path":"λ/🌱","flags":[1,true,"a\\b"]});
        assert_eq!(json_units(&args), units(&args.to_string()));
        assert_eq!(units("X🌱"), 3);
        let mut req = request(vec![
            row(
                1,
                Role::User,
                vec![
                    MessagePart::text("abcd"),
                    MessagePart::image("image/png", &long, None),
                    MessagePart::document("application/pdf", &long, None),
                ],
            ),
            row(
                2,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("word", Some(long.clone())),
                    MessagePart::ProviderReplay(ProviderReplay {
                        provider: "opaque".into(),
                        data: json!({"secret":long}),
                    }),
                    MessagePart::tool_call("id", "read", args.clone()),
                ],
            ),
            row(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "id",
                    "read",
                    "done",
                    false,
                    false,
                    vec![ToolResultImage::new("image/png", &long, None)],
                )],
            ),
        ]);
        req.system_prompt = "code".repeat(20);
        req.tools
            .push(ToolDefinition::new("read", "file", args.clone()));
        let expected =
            20 + tokens(8 + json_units(&args)) + 3 + tokens(4 + json_units(&args)) + 5_000;
        let before = serde_json::to_value(&req.messages).unwrap();
        fit_step(
            &mut req,
            &model(100_000, 100_000),
            RouteBudget::new("mock", None),
            &[],
            None,
            Uuid::from_u128(4),
            None,
        );
        assert_eq!(
            u64::from(req.max_tokens),
            99_000 - (expected * 115).div_ceil(100)
        );
        assert_eq!(serde_json::to_value(&req.messages).unwrap(), before);
    }

    #[test]
    fn context_estimates_match_the_visible_request_without_affecting_the_budget() {
        let private = "private-payload".repeat(1000);
        let args = json!({"key":"visible argument"});
        let schema = json!({"type":"object","description":"private schema"});
        let rows = vec![
            row(
                1,
                Role::User,
                vec![MessagePart::compaction("done", Uuid::new_v4())],
            ),
            row(
                2,
                Role::User,
                vec![
                    MessagePart::text("🌱🌱"),
                    MessagePart::image("image/png", &private, None),
                    MessagePart::document("application/pdf", &private, None),
                ],
            ),
            row(
                3,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("text", Some(private.clone())),
                    MessagePart::ProviderReplay(ProviderReplay {
                        provider: "opaque".into(),
                        data: json!({"signature":private}),
                    }),
                    MessagePart::tool_call("call", "read", args.clone()),
                    MessagePart::step_meta("model", 4567, 21, 200, 100, 0.8),
                ],
            ),
            row(
                4,
                Role::Tool,
                vec![
                    MessagePart::tool_result_with_images(
                        "call",
                        "read",
                        "file".repeat(5),
                        false,
                        false,
                        vec![ToolResultImage::new("image/png", &private, None)],
                    ),
                    MessagePart::tool_result("worker", "subagent", "work".repeat(6), false, false),
                    MessagePart::tool_result("command", "bash", "tool".repeat(8), false, true),
                ],
            ),
            row(
                5,
                Role::User,
                vec![
                    MessagePart::recording("audio/wav", &private, None),
                    MessagePart::recording("video/mp4", &private, None),
                    MessagePart::text("ask!"),
                ],
            ),
        ];
        let empty = Vec::new();
        let expected = ContextEstimate {
            instructions: 12,
            tool_definitions: tokens(8 + json_units(&schema)),
            conversation: 2,
            reasoning: 1,
            tool_inputs: tokens(4 + json_units(&args)),
            file_results: 5,
            worker_results: 6,
            shell_results: 8,
            tool_results: 0,
            web_results: 0,
            skill_results: 0,
            resource_results: 0,
            media: 5_000 + 4_096 + 16_384,
            summaries: 1,
        };
        for history in [&empty, &rows] {
            let mut report = ContextEstimate {
                conversation: u64::MAX,
                ..ContextEstimate::default()
            };
            let mut inputs = Vec::new();
            for observer in [None, Some(&mut report)] {
                let mut req = request(rows.clone());
                req.system_prompt = "test".repeat(12);
                req.tools
                    .push(ToolDefinition::new("read", "file", schema.clone()));
                let header = fit_step(
                    &mut req,
                    &model(64000, 64000),
                    RouteBudget::new("openai_compat", None),
                    history,
                    None,
                    Uuid::from_u128(9),
                    observer,
                );
                assert_eq!(req.messages, rows);
                inputs.push((req.max_tokens, header.tokens));
                assert_eq!(expected.total(), messages(&rows) + header.tokens);
            }
            assert_eq!(inputs[0], inputs[1]);
            assert_eq!(report, expected);
            let wire = serde_json::to_value(report).unwrap();
            let counts = wire.as_object().unwrap();
            assert_eq!(report.conversation + report.reasoning, 3);
            assert_eq!(report.tool_results + report.shell_results, 8);
            assert_eq!(counts.len(), 11);
            assert!(counts.values().all(Value::is_u64));
            assert_eq!(counts["reasoning"], 1);
            assert_eq!(counts["shell_results"], 8);
            assert_eq!(
                serde_json::from_value::<ContextEstimate>(wire).unwrap(),
                report
            );
        }
        assert_eq!(
            ContextEstimate {
                media: u64::MAX,
                ..expected
            }
            .total(),
            u64::MAX
        );
    }

    #[test]
    fn context_estimates_preserve_legacy_numeric_counts_without_fabricating_sources() {
        let old = json!({
            "instructions": 11, "tool_definitions": 12, "conversation": 13, "tool_inputs": 14,
            "file_results": 15, "worker_results": 16, "tool_results": 17, "media": 18, "summaries": 19
        });
        let report = serde_json::from_value::<ContextEstimate>(old.clone()).unwrap();
        assert_eq!(report.total(), 135);
        let wire = serde_json::to_value(report).unwrap();
        let counts = wire.as_object().unwrap();
        assert_eq!(counts.len(), 9);
        assert!(counts.values().all(Value::is_u64));
        assert_eq!(wire, old);
    }

    #[test]
    fn context_estimates_assign_each_fitted_part_once_without_copying_names_or_signatures() {
        let tools = [
            "bash",
            "bash_output",
            "bash_wait",
            "bash_kill",
            "websearch",
            "webfetch",
            "skill",
            "read_mcp_resource",
            "list_mcp_resources",
            "subscribe_mcp_resource",
            "unsubscribe_mcp_resource",
            "project_websearch",
            "custom_bash",
            "server_read_mcp_resource",
            "artifacts",
        ];
        let mut report = ContextEstimate::default();
        let parts = tools
            .into_iter()
            .map(|name| MessagePart::tool_result("id", name, "data", false, false))
            .collect();
        report.add_messages(&[
            row(
                1,
                Role::Assistant,
                vec![
                    MessagePart::text("test"),
                    MessagePart::reasoning("plan", Some("private".repeat(1024))),
                ],
            ),
            row(2, Role::Tool, parts),
        ]);
        assert_eq!(report.total(), 17);
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            json!({
                "instructions": 0, "tool_definitions": 0, "conversation": 1, "reasoning": 1,
                "tool_inputs": 0, "file_results": 0, "worker_results": 0, "media": 0, "summaries": 0,
                "shell_results": 4, "web_results": 2, "skill_results": 1, "resource_results": 4,
                "tool_results": 4
            })
        );
        for count in [
            &mut report.shell_results,
            &mut report.web_results,
            &mut report.resource_results,
            &mut report.skill_results,
            &mut report.reasoning,
        ] {
            *count = u64::MAX;
        }
        assert_eq!(report.total(), u64::MAX);
    }

    #[test]
    fn projected_reply_only_rechecks_an_old_reading_for_a_smaller_plain_text_catalog() {
        let prior = |input| {
            row(
                1,
                Role::Assistant,
                vec![
                    MessagePart::text("answer"),
                    MessagePart::step_meta("model", input, 200, 0, 0, 0.0),
                ],
            )
        };
        let mut req = request(vec![
            prior(2700),
            row(2, Role::User, vec![MessagePart::text("next")]),
            row(3, Role::Assistant, vec![MessagePart::text("second answer")]),
            row(4, Role::User, vec![MessagePart::text("continue")]),
        ]);
        req.max_tokens = 93;
        let fit = |request: &CompletionRequest, limit: u32| {
            let mut test = request.clone();
            recheck_catalog_reply(
                &mut test,
                &model(4096, 1024),
                &request.messages,
                limit,
                |_, _| 1000,
            );
            test.max_tokens
        };
        assert_eq!(fit(&req, 1024), 512);
        assert_eq!(fit(&req, 150), 150);
        assert_eq!(fit(&req, 0), 512);
        let mut unchanged = req.clone();
        recheck_catalog_reply(
            &mut unchanged,
            &model(4096, 1024),
            &req.messages,
            1024,
            |_, _| 0,
        );
        assert_eq!(unchanged.max_tokens, 93);
        let mut restricted = req.clone();
        recheck_catalog_reply(
            &mut restricted,
            &model(4096, 130),
            &req.messages,
            1024,
            |_, _| 1000,
        );
        assert_eq!(restricted.max_tokens, 130);
        let mut latest = req.clone();
        latest.messages[2] = prior(2700);
        latest.messages[2].id = Uuid::from_u128(3);
        assert_eq!(fit(&latest, 1024), 93);
        let mut full = req.clone();
        full.messages[0] = prior(3896);
        assert_eq!(fit(&full, 1024), 93);
        let mut padded = req.clone();
        padded.system_prompt = "x".repeat(14_000);
        assert_eq!(fit(&padded, 1024), 93);
        req.messages[2].parts.push(MessagePart::reasoning(
            "signature",
            Some("protected".into()),
        ));
        assert_eq!(fit(&req, 1024), 93);
    }

    #[test]
    fn native_answer_schema_occupies_input_once_per_request_and_reappears_after_resume() {
        let schema = json!({"type":"object","description":"a".repeat(900)});
        let route = RouteBudget::new("openai_compat", Some(&schema));
        let mut req = request(vec![row(1, Role::User, vec![MessagePart::text("run")])]);
        let mut report = ContextEstimate::default();
        let header = fit_step(
            &mut req,
            &model(4096, 4096),
            route,
            &[],
            None,
            Uuid::from_u128(2),
            Some(&mut report),
        );
        assert!(route.schema > 225 && req.max_tokens < 3800);
        assert_eq!(report.instructions, route.schema);
        req.messages.push(row(
            2,
            Role::Assistant,
            vec![MessagePart::step_meta("model", 500, 20, 0, 0, 0.0)],
        ));
        let since = |previous| {
            Input::since_step(&req, &req.messages, route, route.schema, previous, None)
                .unwrap()
                .estimated
        };
        assert_eq!(since(Some(header)), 0);
        assert_eq!(since(None), route.schema);
        assert!(route.schema_fills_window(&req, 200));
        assert!(!route.schema_fills_window(&req, 0));
    }

    #[test]
    fn measured_usage_includes_output_adds_new_results_and_counts_cached_input_only_once() {
        let prior = row(
            1,
            Role::Assistant,
            vec![
                MessagePart::text("old".repeat(10_000)),
                MessagePart::step_meta("model", 4_000, 200, 1_500, 100, 0.0),
            ],
        );
        let history = vec![
            prior.clone(),
            row(
                2,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "call",
                    "read",
                    "file".repeat(100),
                    false,
                    false,
                )],
            ),
        ];
        let req = request(history.clone());
        for (adapter, measured) in [("openai_compat", 4_200), ("anthropic", 5_800)] {
            let input = Input::since_step(
                &req,
                &history,
                RouteBudget::new(adapter, None),
                500,
                Some(Header {
                    assistant: prior.id,
                    tokens: 200,
                }),
                None,
            )
            .unwrap();
            assert_eq!(input.measured, measured);
            assert_eq!(input.estimated, 400);
            let resumed = Input::since_step(
                &req,
                &history,
                RouteBudget::new(adapter, None),
                500,
                None,
                None,
            )
            .unwrap();
            assert_eq!(resumed.estimated, 100);
        }
    }

    #[test]
    fn stale_usage_after_compaction_model_switch_or_missing_input_is_ignored() {
        let anchor = row(
            2,
            Role::Assistant,
            vec![MessagePart::step_meta("model", 9_000, 80, 0, 0, 0.0)],
        );
        let old = row(1, Role::User, vec![MessagePart::text("prior")]);
        let summary = row(
            3,
            Role::User,
            vec![MessagePart::compaction("recap", old.id)],
        );
        let history = vec![old, anchor.clone(), summary];
        let mut req = request(crate::agent::view::provider_visible_messages(&history));
        assert_eq!(
            req.messages[1].id, anchor.id,
            "retained tail precedes the persisted summary"
        );
        assert!(Input::since_step(
            &req,
            &history,
            RouteBudget::new("mock", None),
            0,
            None,
            None
        )
        .is_none());
        req.model_id = "new-model".into();
        assert!(Input::since_step(
            &req,
            &[anchor],
            RouteBudget::new("mock", None),
            0,
            None,
            None
        )
        .is_none());
        req.messages = vec![row(
            4,
            Role::Assistant,
            vec![MessagePart::step_meta("new-model", 0, 99, 0, 0, 0.0)],
        )];
        assert!(Input::since_step(
            &req,
            &req.messages,
            RouteBudget::new("mock", None),
            0,
            None,
            None
        )
        .is_none());
    }

    #[test]
    fn missing_usage_estimates_the_unreported_reply_since_the_last_measurement() {
        let req = request(vec![
            row(
                1,
                Role::Assistant,
                vec![MessagePart::step_meta("model", 4_000, 100, 0, 0, 0.0)],
            ),
            row(2, Role::User, vec![MessagePart::text("next")]),
            row(
                3,
                Role::Assistant,
                vec![
                    MessagePart::text("word".repeat(30)),
                    MessagePart::step_meta("model", 0, 0, 0, 0, 0.0),
                ],
            ),
        ]);
        let estimate = Input::since_step(
            &req,
            &req.messages,
            RouteBudget::new("mock", None),
            0,
            None,
            None,
        )
        .unwrap();
        assert_eq!(estimate.measured, 4_100);
        assert_eq!(estimate.estimated, 31);
    }

    #[test]
    fn auxiliary_requests_keep_their_caps_and_do_not_reuse_main_step_usage() {
        let mut summary = request(vec![
            row(
                1,
                Role::User,
                vec![MessagePart::text("word".repeat(85_000))],
            ),
            row(
                2,
                Role::Assistant,
                vec![MessagePart::step_meta("model", 999, 10, 0, 0, 0.0)],
            ),
        ]);
        fit_summary(&mut summary, &model(100_000, 100_000));
        assert_eq!(summary.max_tokens, 15_000);
        let mut title = request(vec![row(
            3,
            Role::User,
            vec![MessagePart::text("word".repeat(180))],
        )]);
        title.max_tokens = 2_048;
        fit_title(&mut title, &model(1_500, 16_000));
        assert_eq!(title.max_tokens, 1_278);
        fit_title(&mut title, &model(1_500, 128));
        assert_eq!(title.max_tokens, 128);
    }

    #[test]
    fn explicit_anthropic_thinking_keeps_room_for_the_required_answer_token() {
        let mut req = request(vec![row(
            1,
            Role::User,
            vec![MessagePart::text("word".repeat(9_000))],
        )]);
        req.reasoning_effort = Some(ReasoningEffort::High);
        fit_step(
            &mut req,
            &model(10_000, 10_000),
            RouteBudget::new("anthropic", None),
            &[],
            None,
            Uuid::from_u128(2),
            None,
        );
        assert_eq!(req.max_tokens, 1_025);
    }
}
