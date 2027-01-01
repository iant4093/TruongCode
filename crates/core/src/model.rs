//! Data-driven model-catalog types.
//!
//! These mirror the shape of `config/models.toml`; the loader lives in
//! `opencode-integrations` (T2.G1) and may wrap or extend these types.

use crate::provider::ReasoningEffort;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroUsize},
};

/// Provider implementation kind for a `[[providers]]` catalog entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
}

/// A custom gateway format and the path to append to its configured base.
/// The format determines the request and response codecs independently of
/// the URL suffix. Absent overrides preserve the adapter's native routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "protocol",
    content = "path",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ProviderApi {
    Messages(String),
    ChatCompletions(String),
    Responses(String),
}

impl ProviderApi {
    /// Join a gateway path without replacing the host or discarding a base
    /// prefix. Only path segments are configurable here. The HTTP caller
    /// must also validate the base as an HTTP(S) URL before sending.
    pub fn endpoint(&self, base: &str) -> Option<String> {
        let path = match self {
            Self::Messages(path) | Self::ChatCompletions(path) | Self::Responses(path) => path,
        };
        let relative = path.strip_prefix('/').unwrap_or(path);
        if path.is_empty()
            || path.len() > 2048
            || base.is_empty()
            || base.contains(['?', '#', '\\'])
            || base.chars().any(|c| c.is_control() || c.is_whitespace())
            || relative.starts_with('/')
            || relative.contains("//")
            || relative
                .split('/')
                .any(|segment| matches!(segment, "." | ".."))
            || !relative.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b':')
            })
        {
            return None;
        }
        let base = base.trim_end_matches('/');
        if relative.is_empty() {
            return Some(base.to_owned());
        }
        Some(format!("{base}/{relative}"))
    }
}

/// One `[[providers]]` entry from `config/models.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub id: String,
    pub kind: ProviderKind,
    pub base_url: String,
    /// Optional custom inference route. This never changes the discovery URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ProviderApi>,
    pub api_key_env: String,
    /// Only use this route's environment binding and its known aliases.
    /// Never fall back to saved profiles or the keychain when absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub env_only: bool,
    /// Explicit local catalog ID to wire model ID for compatible gateways.
    /// Session history keeps the local ID, even when a different provider
    /// serves the very same upstream name. An empty map preserves legacy IDs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_aliases: BTreeMap<String, String>,
}

/// Allowed image formats on one exact model route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ImageInput {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
}

impl ImageInput {
    /// Canonical MIME type used for wire data and UI filtering.
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }
}

/// How the configured route accepts inline PDF documents. No mode
/// authorizes uploading a file to a separate storage endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfInput {
    /// The selected model takes inline documents.
    Native,
    /// A direct provider extracts document content before generation.
    Parsed,
    /// A gateway may use a separate paid parser.
    Gateway,
    /// This route does not accept inline documents.
    Unsupported,
}

/// Inline recording support inferred from a verified direct endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingInput {
    /// Direct Responses audio, excluding FLAC.
    Audio,
    /// Direct Gemini Interactions audio and video.
    AudioVideo,
}

impl RecordingInput {
    /// Check an exact MIME type, without accepting unrelated media types.
    pub fn permits(self, mime: &str) -> bool {
        match crate::recording::recording_kind(mime) {
            Some("audio") => self == Self::AudioVideo || mime != "audio/flac",
            Some("video") => self == Self::AudioVideo,
            _ => false,
        }
    }
}

/// Optional, route-specific limits. An unknown route never opts into
/// recordings. Legacy image and document defaults remain unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputMedia {
    /// Empty explicitly disables images. An absent list leaves support unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<BTreeSet<ImageInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf: Option<PdfInput>,
    /// Derived after provider overlays resolve. Omission disables recordings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recordings: Option<RecordingInput>,
    /// Maximum image count across user and tool messages in a single request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_images: Option<NonZeroUsize>,
    /// Inclusive upper bound for the sum of base64 image lengths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_encoded_image_bytes: Option<NonZeroUsize>,
}

impl InputMedia {
    /// Only routes with an explicit, supported protocol accept recordings.
    pub fn permits_recording(&self, mime: &str) -> bool {
        self.recordings.is_some_and(|input| input.permits(mime))
    }

    /// Does the catalog permit a supported, already-validated image format?
    pub fn permits_image(&self, mime: &str) -> bool {
        self.images
            .as_ref()
            .is_none_or(|allowed| allowed.iter().any(|format| format.mime() == mime))
    }
}

/// Which editing interface to present when all built-in editing tools are
/// available. Custom agent tool restrictions take precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditTools {
    /// One structured or unified patch for creation, updates and deletion.
    Patch,
    /// Separate targeted edit and whole-file write calls.
    EditWrite,
}

/// Optional display metadata. This has no role in routing or authentication.
/// A family is scoped to the serving provider, never inferred from the ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRelease {
    pub name: String,
    /// A zero-padded Gregorian date, so lexical order is chronological.
    pub released: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
}

impl ModelRelease {
    fn valid_date(day: &str) -> bool {
        if day.len() != 10
            || day.as_bytes().get(4) != Some(&b'-')
            || day.as_bytes().get(7) != Some(&b'-')
            || !day
                .bytes()
                .enumerate()
                .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
        {
            return false;
        }
        let (Ok(year), Ok(month), Ok(date)) = (
            day[..4].parse::<u32>(),
            day[5..7].parse::<u32>(),
            day[8..].parse::<u32>(),
        ) else {
            return false;
        };
        let last = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if year.is_multiple_of(400)
                || (year.is_multiple_of(4) && !year.is_multiple_of(100)) =>
            {
                29
            }
            2 => 28,
            _ => return false,
        };
        year > 0 && (1..=last).contains(&date)
    }

    fn checked<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Self>, D::Error> {
        let value = Option::<Self>::deserialize(deserializer)?;
        let Some(release) = value.as_ref() else {
            return Ok(None);
        };
        let label = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.trim() == s
                && s.chars()
                    .all(|c| c.is_alphanumeric() || " -_.+()".contains(c))
        };
        if !label(&release.name)
            || !Self::valid_date(&release.released)
            || release
                .family
                .as_deref()
                .is_some_and(|f| !label(f) || f.contains(' '))
        {
            return Err(serde::de::Error::custom(
                "Model release needs a short display name, YYYY-MM-DD date and optional family ID.",
            ));
        }
        Ok(value)
    }
}

/// One `[[models]]` entry from `config/models.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    /// A human-readable identity for browsing. Legacy entries have none.
    #[serde(
        default,
        deserialize_with = "ModelRelease::checked",
        skip_serializing_if = "Option::is_none"
    )]
    pub release: Option<ModelRelease>,
    /// Matches [`ProviderSpec::id`].
    pub provider: String,
    /// Shared context available to both the prompt and the completion.
    pub context_window: u32,
    /// An independently published prompt limit. Absence leaves the
    /// shared context window as the only known bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input: Option<NonZeroU32>,
    pub max_output: u32,
    #[serde(default)]
    pub supports_thinking: bool,
    /// Explicit selectable levels for this route. An empty list means the
    /// provider chooses. Absence preserves the legacy catalog defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<ReasoningEffort>>,
    /// Retained for historical lookup only. The replacement is a suggestion
    /// and must never be substituted automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_replacement: Option<String>,
    /// File support at the configured provider endpoint, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_media: Option<InputMedia>,
    /// Explicit support for tool calls on this route. False disables all
    /// tools. Omission keeps the existing agent and mode defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    /// Omission keeps the full registered tool set for custom model routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_tools: Option<EditTools>,
    #[serde(default)]
    pub supports_caching: bool,
    #[serde(default)]
    pub input_cost_per_mtok: f64,
    #[serde(default)]
    pub output_cost_per_mtok: f64,
}

/// Deserialized `config/models.toml` document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    #[serde(default)]
    pub providers: Vec<ProviderSpec>,
    #[serde(default)]
    pub models: Vec<ModelSpec>,
}

impl ModelSpec {
    /// Largest known prompt window, before compaction headroom. Providers
    /// need not reserve their entire output allowance on every request.
    /// Zero denotes an unknown window, as for legacy catalogs.
    pub fn input_window(&self) -> u32 {
        match (self.context_window, self.max_input) {
            (context, None) => context,
            (0, Some(input)) => input.get(),
            (context, Some(input)) => context.min(input.get()),
        }
    }

    /// Explain a retired catalog entry before attempting a paid request.
    pub fn retirement_notice(&self) -> Option<String> {
        self.retired_replacement.as_ref().map(|replacement| {
            format!("Model `{}` has been retired by `{}`. Choose `{replacement}` or another available model.", self.id, self.provider)
        })
    }

    /// Whether this model has any controls beyond the provider default.
    pub fn supports_reasoning_effort(&self) -> bool {
        match &self.reasoning_efforts {
            Some(levels) => !levels.is_empty(),
            None => self.supports_thinking || self.provider == "meta",
        }
    }

    /// Ordered effort levels, then any explicitly declared special variant.
    ///
    /// The implicit Default always omits the effort from the request.
    /// Custom catalogs without explicit levels retain the original choices.
    pub fn reasoning_efforts(&self) -> Vec<ReasoningEffort> {
        use ReasoningEffort::{High, Low, Max, Medium, Minimal, Persistent, XHigh};
        let levels = [Minimal, Low, Medium, High, XHigh, Max];
        match &self.reasoning_efforts {
            Some(allowed) => levels
                .into_iter()
                .chain([Persistent])
                .filter(|level| allowed.contains(level))
                .collect(),
            None if self.supports_reasoning_effort() => levels[1..].to_vec(),
            None => Vec::new(),
        }
    }
}

impl ModelCatalog {
    /// Models available for new work, in catalog order. Historical model
    /// lookups and cost calculations still use the full catalog. A chat
    /// stores only its model ID, so offer exactly the record that model()
    /// would restore. Check the ID before filtering retirement.
    pub fn selectable_models(&self) -> impl Iterator<Item = &ModelSpec> {
        let mut seen = std::collections::HashSet::new();
        self.models.iter().filter(move |model| {
            seen.insert(model.id.as_str()) && model.retired_replacement.is_none()
        })
    }

    /// Look up a model by its stable id.
    pub fn model(&self, id: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|model| model.id == id)
    }

    /// Look up a provider by its stable id.
    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|provider| provider.id == id)
    }
}
