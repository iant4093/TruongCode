//! A proxy alias may balance requests across multiple deployments. Keep the
//! strictest limit and only advertise capabilities common to every route.
use super::{routers::Gateway, DiscoveredModel, DiscoveryError, Preview, Source};
use opencode_core::ReasoningEffort;
use serde_json::Value;
use std::collections::btree_map::{BTreeMap, Entry};

#[derive(Default)]
pub(super) struct Collector {
    router: Gateway,
    pub(super) count: usize,
    entries: BTreeMap<String, Option<DiscoveredModel>>,
}

fn name<'a>(raw: &'a Value, key: &str) -> Option<&'a str> {
    let id = raw.as_str()?;
    if id.is_empty()
        || id.len() > 200
        || id.contains("..")
        || id.contains("//")
        || !id.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '~' | '@'))
        || !id.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '+' | '@' | '~')
        })
        || (!key.is_empty() && id.contains(key))
        || id.split('/').any(|part| {
            ["sk-", "sk_", "ghp_", "github_pat_", "xoxb-", "AIza"]
                .iter()
                .any(|prefix| part.starts_with(prefix))
        })
    {
        return None;
    }
    Some(id)
}

fn is_chat(id: &str, info: &Value) -> bool {
    chat_route(info).unwrap_or_else(|| !non_chat_id(id))
}

// A catalog can expose the same ID through multiple APIs. Prefer declared
// language support over spelling, but never offer a route that cannot
// return text. A transcription or vector endpoint is not a chat API even
// when it consumes or returns text.
fn chat_route(info: &Value) -> Option<bool> {
    let mut language = false;
    if let Some(mode) = info["mode"].as_str() {
        if !matches!(mode, "chat" | "responses") {
            return Some(false);
        }
        language = true;
    }
    for field in ["object", "type", "task"] {
        if matches!(
            info[field].as_str(),
            Some(
                "embedding"
                    | "embeddings"
                    | "feature-extraction"
                    | "image"
                    | "audio"
                    | "rerank"
                    | "reranker"
                    | "reranking"
                    | "realtime"
                    | "extraction"
                    | "evaluation"
                    | "speech"
                    | "transcription"
                    | "audio_transcription"
                    | "automatic-speech-recognition"
                    | "text-to-speech"
                    | "image_generation"
                    | "audio_generation"
                    | "video_generation"
                    | "text-to-image"
                    | "text-to-video"
                    | "moderation"
                    | "video"
            )
        ) {
            return Some(false);
        }
    }
    for outputs in [
        &info["architecture"]["output_modalities"],
        &info["output_modalities"],
        &info["modalities"]["output"],
    ] {
        if let Some(items) = outputs.as_array() {
            if !items.iter().any(|item| item == "text") {
                return Some(false);
            }
            language = true;
        }
    }
    language.then_some(true)
}

// OpenAI-style /models often supplies only an ID. Keep unknown aliases,
// including multimodal language models. Match specialized families only
// on the last path component, ignoring a gateway routing tag.
fn non_chat_id(id: &str) -> bool {
    let leaf = id.rsplit('/').next().unwrap_or(id);
    let raw = leaf
        .split_once(':')
        .map_or(leaf, |(base, _)| base)
        .to_ascii_lowercase();
    if matches!(
        raw.as_str(),
        "bge-m3"
            | "codestral-embed"
            | "mistral-embed"
            | "voyage-4"
            | "voyage-code-4"
            | "kokoro-82m"
            | "sonic-3"
            | "gemini-omni-1.2-flash"
            | "minimax-h3-image"
            | "minimax-h3-video"
            | "minimax-h3-highspeed"
            | "minimax-h3-lite"
    ) || (raw.starts_with("gemini-") && raw.ends_with("-tts"))
    {
        return true;
    }
    [
        "cohere-embed-",
        "gemini-embedding-",
        "qwen3-embedding-",
        "gemini-transcribe-",
        "gpt-transcribe",
        "grok-voice-transcribe-",
        "grok-voice-tts-",
        "voxtral-mini-transcribe-",
        "voxtral-small-transcribe-",
        "voxtral-tts-",
        "grok-imagine-image-",
        "grok-imagine-video-",
        "muse-image-",
        "muse-video-",
        "seedance-",
        "seedream-",
        "embedding",
        "text-embedding",
        "textembedding",
        "embed-",
        "nomic-embed-",
        "bge-reranker-",
        "multimodalembedding",
        "audio-generation",
        "rerank",
        "whisper",
        "tts-",
        "gpt-4o-mini-tts",
        "gpt-4o-mini-transcribe",
        "gpt-4o-transcribe",
        "dall-e",
        "gpt-image",
        "omni-moderation",
        "text-moderation",
        "sora-",
        "imagen-",
        "veo-",
    ]
    .iter()
    .any(|prefix| raw.starts_with(prefix))
}

pub(super) fn count(v: &Value) -> Option<u32> {
    let number = u32::try_from(v.as_u64()?).ok()?;
    (number > 0).then_some(number)
}

pub(super) fn price(v: &Value) -> Option<f64> {
    let price = v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok())? * 1_000_000.0;
    (price >= 0.0 && price.is_finite()).then_some(price)
}

fn efforts(info: &Value) -> Option<Vec<ReasoningEffort>> {
    let mut out = Vec::new();
    for item in info["reasoning_effort_levels"].as_array()? {
        let Some(value) = item.as_str() else { continue };
        let effort = match value {
            "minimal" => ReasoningEffort::Minimal,
            "low" => ReasoningEffort::Low,
            "medium" => ReasoningEffort::Medium,
            "high" => ReasoningEffort::High,
            "xhigh" | "x_high" => ReasoningEffort::XHigh,
            "max" => ReasoningEffort::Max,
            _ => continue,
        };
        if !out.contains(&effort) {
            out.push(effort);
        }
    }
    Some(out)
}

fn project(id: &str, row: &Value, info: &Value, key: &str) -> DiscoveredModel {
    let upstream = [
        &row["litellm_params"]["model"],
        &row["litellm_params"]["base_model"],
        &info["base_model"],
        &row["base_model"],
        &row["model"],
    ]
    .into_iter()
    .filter_map(|v| name(v, key))
    .find(|v| *v != id)
    .map(str::to_owned);
    let supports = |field: &str, feature: &str| {
        info[field].as_bool().or_else(|| {
            info["architecture"]["input_modalities"]
                .as_array()
                .map(|m| m.iter().any(|value| value == feature))
        })
    };
    let parameter = |feature: &str| {
        info["supported_parameters"]
            .as_array()
            .map(|m| m.iter().any(|v| v == feature))
    };
    let reasoning = info["supports_reasoning"].as_bool().or_else(|| {
        parameter("reasoning").map(|flag| flag || parameter("reasoning_effort") == Some(true))
    });
    let max_input = count(&info["max_input_tokens"]);
    DiscoveredModel {
        id: id.to_owned(),
        upstream,
        context_window: count(&info["context_length"]).or(max_input),
        max_input,
        max_output: count(&info["max_output_tokens"])
            .or_else(|| count(&info["top_provider"]["max_completion_tokens"])),
        tools: info["supports_function_calling"]
            .as_bool()
            .or_else(|| parameter("tools")),
        vision: supports("supports_vision", "image"),
        pdf: supports("supports_pdf_input", "file"),
        reasoning,
        efforts: if reasoning == Some(false) {
            None
        } else {
            efforts(info)
        },
        input_cost_per_mtok: price(&info["input_cost_per_token"])
            .or_else(|| price(&info["pricing"]["prompt"])),
        output_cost_per_mtok: price(&info["output_cost_per_token"])
            .or_else(|| price(&info["pricing"]["completion"])),
    }
}

pub(super) fn least(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => a.or(b),
    }
}

fn common(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn combine(current: &mut DiscoveredModel, other: DiscoveredModel) {
    if current.upstream != other.upstream {
        current.upstream = None;
    }
    current.context_window = least(current.context_window, other.context_window);
    current.max_input = least(current.max_input, other.max_input);
    current.max_output = least(current.max_output, other.max_output);
    current.tools = common(current.tools, other.tools);
    current.vision = common(current.vision, other.vision);
    current.pdf = common(current.pdf, other.pdf);
    current.reasoning = common(current.reasoning, other.reasoning);
    current.efforts = match (current.efforts.take(), other.efforts) {
        (Some(mut a), Some(b)) => {
            a.retain(|item| b.contains(item));
            Some(a)
        }
        _ => None,
    };
    if current.input_cost_per_mtok != other.input_cost_per_mtok {
        current.input_cost_per_mtok = None;
    }
    if current.output_cost_per_mtok != other.output_cost_per_mtok {
        current.output_cost_per_mtok = None;
    }
}

impl Collector {
    pub(super) fn for_base(base: &str) -> Self {
        Self {
            router: Gateway::for_base(base),
            ..Self::default()
        }
    }

    pub(super) fn add(&mut self, row: Value, source: Source, key: &str) {
        self.count += 1;
        let (id, info) = match source {
            Source::ModelInfo => (&row["model_name"], &row["model_info"]),
            Source::LmStudio => (&row["key"], &row),
            Source::Models | Source::Fallback => (&row["id"], &row),
            // Ollama tags need separate local metadata before projection.
            Source::Ollama => return,
        };
        let Some(id) = name(id, key) else { return };
        let model = if source == Source::LmStudio {
            super::local::lmstudio_model(id, info)
        } else {
            is_chat(id, info)
                .then(|| project(id, &row, info, key))
                .and_then(|model| self.router.refine(model, source, info))
                .filter(|model| {
                    source != Source::ModelInfo
                        || !model.upstream.as_deref().is_some_and(non_chat_id)
                        || chat_route(info) == Some(true)
                })
        };
        // One non-chat deployment makes the entire alias unsuitable for
        // this coding harness. Later duplicates cannot re-enable it.
        let Some(mut model) = model else {
            self.entries.insert(id.to_owned(), None);
            return;
        };
        if source == Source::Models
            && matches!(info["owned_by"].as_str(), Some("vllm" | "vllm-frontend-rs"))
        {
            // vLLM reports total context, not a separate completion budget.
            model.context_window = model
                .context_window
                .or_else(|| count(&info["max_model_len"]));
        }
        match self.entries.entry(model.id.clone()) {
            Entry::Vacant(v) => {
                v.insert(Some(model));
            }
            Entry::Occupied(mut entry) => {
                if let Some(current) = entry.get_mut() {
                    combine(current, model)
                }
            }
        }
    }

    pub(super) fn finish(self, source: Source) -> Result<Preview, DiscoveryError> {
        if self.count > 0 && self.entries.is_empty() {
            return Err(DiscoveryError::InvalidList);
        }
        let models: Vec<_> = self.entries.into_values().flatten().collect();
        Ok(Preview {
            omitted: self.count - models.len(),
            models,
            source,
        })
    }
}
