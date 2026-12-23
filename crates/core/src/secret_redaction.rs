//! T107: best-effort scrubbing of configured env-secret values from
//! model-facing text.
//!
//! The env-secret store (`opencode_integrations::env_secrets`) injects
//! user-defined secrets into shell commands. Anything a command prints — a
//! foreground PTY result, a background shell tail, its full-log file and its
//! completion notice — is model-facing, so configured values must be replaced
//! before it leaves the process. This module is the shared, dependency-free
//! redaction primitive used by `opencode-tools` (foreground/background tools
//! and logs) and [`crate::background_shells`] (completion notices).
//!
//! # Replacement and thresholds
//!
//! Every match is replaced with [`REDACTED_VALUE`] (`***`). Secret values
//! shorter than [`MIN_REDACTED_SECRET_LEN`] (6 bytes, the same threshold
//! OpenCode uses) are **not** redacted — a one- or two-character secret would
//! otherwise shred every output — but they are still injected into the shell
//! environment. Values are matched longest-first at each position, so a longer
//! secret wins over a shorter secret that is its prefix.
//!
//! # Variants
//!
//! Besides the raw value, common accidental encodings are registered as
//! separate needles so `echo "$TOKEN" | base64`, JSON-escaped or URL-encoded
//! output is scrubbed too:
//!
//! * the raw value and its trimmed form (when different);
//! * standard and URL-safe base64 of the value and of `value + "\n"` (the
//!   common `echo` newline form);
//! * the JSON string-escaped form (when different);
//! * the percent-encoded form (both uppercase and lowercase hex, when
//!   different).
//!
//! # Streaming
//!
//! [`StreamingRedactor`] keeps the longest suffix that is a proper prefix of
//! any needle buffered until the next chunk arrives, so a secret split across
//! pipe reads is still redacted. Call [`StreamingRedactor::finish`] at EOF to
//! flush the remaining bytes (a partial prefix is not a secret and is emitted
//! unchanged). Whole strings use [`Redactor::redact`].
//!
//! # Boundaries (honest limits)
//!
//! Redaction is best-effort and exact-match based: any transformation not
//! listed above (compression, encryption, hex, a program splitting characters
//! with separators, or a value re-encoded in another charset) is not detected.
//! A secret split across the *start* of a trailing output window (the tail
//! begins mid-secret) is not detected in that window. Command text authored by
//! the model or user is not rewritten.

use std::sync::Arc;

/// Replacement written in place of a configured secret value.
pub const REDACTED_VALUE: &str = "***";

/// Minimum byte length of a secret value that is eligible for redaction.
///
/// Shorter values are still injected into shell commands; they are simply too
/// short to replace safely in free-form output.
pub const MIN_REDACTED_SECRET_LEN: usize = 6;

/// Immutable, cheaply cloneable set of secret needles and their matcher.
#[derive(Clone, Default)]
pub struct Redactor {
    needles: Arc<Needles>,
}

impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redactor")
            .field("active", &self.is_active())
            .finish_non_exhaustive()
    }
}

struct Needles {
    /// Longest-first, grouped by first byte (order preserved inside a group).
    by_first: Box<[Vec<Vec<u8>>; 256]>,
    max_len: usize,
    active: bool,
}

impl Default for Needles {
    fn default() -> Self {
        Self {
            by_first: Box::new(std::array::from_fn(|_| Vec::new())),
            max_len: 0,
            active: false,
        }
    }
}

impl Redactor {
    /// Build a redactor from secret values. Values shorter than
    /// [`MIN_REDACTED_SECRET_LEN`] are ignored; duplicates and needles shorter
    /// than the threshold (after expansion) are dropped.
    pub fn new<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut unique: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
        for value in values {
            let raw = value.as_ref();
            if raw.len() < MIN_REDACTED_SECRET_LEN {
                continue;
            }
            for variant in variants(raw) {
                if variant.len() >= MIN_REDACTED_SECRET_LEN {
                    unique.insert(variant.into_bytes());
                }
            }
        }
        Self::from_unique(unique)
    }

    fn from_unique(unique: std::collections::BTreeSet<Vec<u8>>) -> Self {
        let mut ordered: Vec<Vec<u8>> = unique.into_iter().collect();
        // Longest first; equal lengths keep a deterministic (lexicographic) order.
        ordered.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
        let max_len = ordered.first().map_or(0, Vec::len);
        let mut by_first: Box<[Vec<Vec<u8>>; 256]> = Box::new(std::array::from_fn(|_| Vec::new()));
        for needle in ordered {
            if let Some(first) = needle.first() {
                by_first[usize::from(*first)].push(needle);
            }
        }
        Self {
            needles: Arc::new(Needles {
                by_first,
                max_len,
                active: max_len > 0,
            }),
        }
    }

    /// Whether any needle is configured (an empty redactor is a no-op).
    pub fn is_active(&self) -> bool {
        self.needles.active
    }

    /// Longest configured needle length in bytes (0 when inactive).
    pub fn max_needle_len(&self) -> usize {
        self.needles.max_len
    }

    /// Replace every configured value in `text` with [`REDACTED_VALUE`].
    pub fn redact(&self, text: &str) -> String {
        if !self.needles.active || text.len() < MIN_REDACTED_SECRET_LEN {
            return text.to_owned();
        }
        String::from_utf8_lossy(&self.redact_bytes(text.as_bytes())).into_owned()
    }

    /// Byte-level variant of [`Redactor::redact`] for raw output buffers.
    pub fn redact_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if !self.needles.active || bytes.len() < MIN_REDACTED_SECRET_LEN {
            return bytes.to_vec();
        }
        self.replace_matches(bytes)
    }

    /// One-shot exact match for an interactive display, including very
    /// short literals. Replacements are never themselves scanned. This
    /// does not change the thresholds used by model and streaming output.
    pub fn redact_literals(text: &str, values: Vec<String>) -> String {
        let unique = values
            .into_iter()
            .filter(|value| !value.is_empty())
            .map(String::into_bytes)
            .collect();
        let matcher = Self::from_unique(unique);
        String::from_utf8_lossy(&matcher.replace_matches(text.as_bytes())).into_owned()
    }

    fn replace_matches(&self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if let Some(needle) = self.match_at(&bytes[index..]) {
                out.extend_from_slice(REDACTED_VALUE.as_bytes());
                index += needle.len();
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        }
        out
    }

    /// Create a stateful redactor that tolerates secrets split across chunks.
    pub fn streaming(&self) -> StreamingRedactor {
        StreamingRedactor {
            redactor: self.clone(),
            pending: Vec::new(),
        }
    }

    /// Match the longest needle at the start of `rest`, if any.
    fn match_at(&self, rest: &[u8]) -> Option<&[u8]> {
        let first = *rest.first()?;
        self.needles.by_first[usize::from(first)]
            .iter()
            .find(|needle| rest.starts_with(needle))
            .map(Vec::as_slice)
    }

    /// Whether `rest` is a proper prefix of some needle (more bytes are needed
    /// before a decision can be made).
    fn could_extend(&self, rest: &[u8]) -> bool {
        let Some(first) = rest.first() else {
            return false;
        };
        self.needles.by_first[usize::from(*first)]
            .iter()
            .any(|needle| needle.len() > rest.len() && needle.starts_with(rest))
    }
}

/// Chunk-safe redactor for streaming output (pipe reads, full-log writes).
///
/// Feed raw chunks with [`StreamingRedactor::push_bytes`]; the returned bytes
/// are safe to emit. A trailing suffix that could be the beginning of a secret
/// is held back until the next chunk; [`StreamingRedactor::finish`] flushes any
/// remainder at EOF.
#[derive(Default)]
pub struct StreamingRedactor {
    redactor: Redactor,
    pending: Vec<u8>,
}

// An unfinished output chunk may end with most of a credential.
impl std::fmt::Debug for StreamingRedactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingRedactor")
            .field("redactor", &self.redactor)
            .finish_non_exhaustive()
    }
}

impl StreamingRedactor {
    /// Redact one raw chunk, emitting everything that cannot be part of a
    /// secret that continues in a later chunk.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<u8> {
        if !self.redactor.needles.active {
            return chunk.to_vec();
        }
        self.pending.extend_from_slice(chunk);
        let mut out = Vec::with_capacity(self.pending.len());
        let mut index = 0;
        let total = self.pending.len();
        while index < total {
            let rest = &self.pending[index..];
            if let Some(needle) = self.redactor.match_at(rest) {
                out.extend_from_slice(REDACTED_VALUE.as_bytes());
                index += needle.len();
            } else if self.redactor.could_extend(rest) {
                // Keep the undecided suffix for the next chunk.
                break;
            } else {
                out.push(self.pending[index]);
                index += 1;
            }
        }
        self.pending.drain(..index);
        out
    }

    /// Redact one text chunk. (UTF-8 is handled lossily: the redactor operates
    /// on bytes so a secret is still matched across a multi-byte chunk split.)
    pub fn push_str(&mut self, chunk: &str) -> String {
        String::from_utf8_lossy(&self.push_bytes(chunk.as_bytes())).into_owned()
    }

    /// Flush held-back bytes at EOF. A partial prefix of a needle is not a
    /// secret and is emitted unchanged.
    pub fn finish(mut self) -> Vec<u8> {
        let pending = std::mem::take(&mut self.pending);
        self.redactor.redact_bytes(&pending)
    }

    /// Text variant of [`StreamingRedactor::finish`].
    pub fn finish_str(self) -> String {
        String::from_utf8_lossy(&self.finish()).into_owned()
    }
}

/// Build every needle candidate for one raw secret value.
fn variants(raw: &str) -> Vec<String> {
    let mut result = std::collections::BTreeSet::new();
    let mut add = |candidate: String| {
        if candidate.len() >= MIN_REDACTED_SECRET_LEN {
            result.insert(candidate);
        }
    };
    add(raw.to_owned());
    let trimmed = raw.trim();
    if trimmed != raw {
        add(trimmed.to_owned());
    }
    for newline in ["", "\n"] {
        let input = format!("{raw}{newline}");
        let standard = base64_encode(input.as_bytes(), false);
        add(standard.clone());
        let url_safe = base64_encode(input.as_bytes(), true);
        if url_safe != standard {
            add(url_safe);
        }
    }
    if let Ok(json) = serde_json::to_string(raw) {
        let escaped = json
            .strip_prefix('"')
            .and_then(|inner| inner.strip_suffix('"'))
            .unwrap_or(raw);
        if escaped != raw {
            add(escaped.to_owned());
        }
    }
    let encoded = percent_encode(raw);
    if encoded != raw {
        add(encoded.clone());
        // Uppercase percent hex (encodeURIComponent style) is canonical; a
        // lowercase-hex variant is only registered when it differs.
        let lower_hex = lowercase_percent_hex(&encoded);
        if lower_hex != encoded {
            add(lower_hex);
        }
    }
    result.into_iter().collect()
}

/// `encodeURIComponent`-style percent encoding: `A-Z a-z 0-9 - _ . ! ~ * ' ( )`
/// stay literal, every other byte becomes `%XX` (uppercase hex).
fn percent_encode(value: &str) -> String {
    const UNRESERVED: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if UNRESERVED.contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

/// Lowercase the hex digits of every `%XX` escape, leaving other characters
/// untouched.
fn lowercase_percent_hex(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            out.push('%');
            out.push(char::from(bytes[index + 1]).to_ascii_lowercase());
            out.push(char::from(bytes[index + 2]).to_ascii_lowercase());
            index += 3;
        } else {
            out.push(char::from(bytes[index]));
            index += 1;
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

/// Minimal base64 encoder (no external dependency): standard or URL-safe
/// alphabet, always padded.
fn base64_encode(input: &[u8], url_safe: bool) -> String {
    let table: &[u8; 64] = if url_safe {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(table[usize::from(b0 >> 2)]));
        out.push(char::from(
            table[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                table[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(table[usize::from(b2 & 0x3f)]));
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_literals_cover_short_unicode_overlap_and_never_rescan_replacements() {
        let values = || {
            ["", "a", "alpha", "a", "*", "雪"]
                .map(String::from)
                .to_vec()
        };
        assert_eq!(Redactor::redact_literals("a", values()), "***");
        assert_eq!(
            Redactor::redact_literals("alpha 雪 *", values()),
            "*** *** ***"
        );
        assert_eq!(Redactor::redact_literals("b", vec![String::new()]), "b");
        assert!(!Redactor::new(values()).is_active());
    }

    #[test]
    fn replaces_exact_values_and_longest_first() {
        let redactor = Redactor::new(["supersecret", "supersecret-longer", "needle-2"]);
        assert_eq!(
            redactor.redact("a supersecret-longer b supersecret c needle-2 d"),
            "a *** b *** c *** d"
        );
        assert!(redactor.is_active());
    }

    #[test]
    fn values_shorter_than_the_threshold_are_not_redacted() {
        let redactor = Redactor::new(["short", "12345", "ok-ok-ok"]);
        assert_eq!(redactor.redact("short 12345 ok-ok-ok"), "short 12345 ***");
        assert!(!Redactor::new(["abc", ""]).is_active());
    }

    #[test]
    fn empty_input_and_no_secrets_are_identity() {
        let empty = Redactor::default();
        assert_eq!(empty.redact("anything"), "anything");
        let redactor = Redactor::new(["secret-value"]);
        assert_eq!(redactor.redact(""), "");
        assert_eq!(redactor.redact("no secrets here"), "no secrets here");
    }

    #[test]
    fn adjacent_and_repeated_occurrences_are_all_replaced() {
        let redactor = Redactor::new(["tok-123456"]);
        assert_eq!(
            redactor.redact("tok-123456tok-123456 xtok-123456x"),
            "****** x***x"
        );
        assert_eq!(redactor.redact("tok-123456tok-123456"), "******");
    }

    #[test]
    fn overlapping_longer_needle_wins_at_the_same_position() {
        let redactor = Redactor::new(["abcdef", "abcdefgh"]);
        assert_eq!(redactor.redact("abcdefgh"), "***");
        // Leftmost match wins: "abcdef" starts first, so the overlapping
        // "bcdefgh" is not matched; "gh" stays.
        let redactor = Redactor::new(["bcdefgh", "abcdef"]);
        assert_eq!(redactor.redact("abcdefgh"), "***gh");
        // A needle that starts one byte later matches once the earlier
        // non-matching byte is emitted.
        let redactor = Redactor::new(["bcdefgh"]);
        assert_eq!(redactor.redact("abcdefgh"), "a***");
    }

    #[test]
    fn trims_only_a_variant_and_preserves_whitespace_secret() {
        let redactor = Redactor::new(["  padded-secret  "]);
        assert_eq!(redactor.redact("x  padded-secret  y"), "x***y");
        // The trimmed variant is also registered, so a trimmed echo is caught.
        assert_eq!(redactor.redact("x padded-secret y"), "x *** y");
    }

    #[test]
    fn encoded_variants_are_redacted() {
        let raw = "t107-live-token";
        let redactor = Redactor::new([raw]);
        let base64 = base64_encode(raw.as_bytes(), false);
        assert!(redactor.redact(&format!("echo {base64}")).contains("***"));
        let base64_nl = base64_encode(format!("{raw}\n").as_bytes(), false);
        assert_eq!(redactor.redact(&base64_nl), "***");
        let url = base64_encode(raw.as_bytes(), true);
        if url != base64 {
            assert_eq!(redactor.redact(&url), "***");
        }
        // Percent-encoded variants (spaces/slashes/plus are escaped; `-` is
        // unreserved and stays literal).
        let spaced = "t107 live/token+1";
        let redactor = Redactor::new([spaced]);
        assert_eq!(redactor.redact("t107%20live%2Ftoken%2B1"), "***");
        assert_eq!(redactor.redact("t107%20live%2ftoken%2b1"), "***");
    }

    #[test]
    fn json_escaped_variant_is_redacted() {
        let raw = "quote\"backslash\\secret";
        let redactor = Redactor::new([raw]);
        let json = serde_json::to_string(raw).unwrap_or_default();
        assert_eq!(redactor.redact(&json), "\"***\"");
    }

    #[test]
    fn non_secret_text_is_untouched() {
        let redactor = Redactor::new(["only-this-value"]);
        let text = "ordinary output: path=/tmp/x status=0\nUnicode: héllo 🌊\n";
        assert_eq!(redactor.redact(text), text);
    }

    #[test]
    fn debug_never_includes_secret_bytes_or_partial_matches() {
        let redactor = Redactor::new(["example-credential"]);
        let mut stream = redactor.streaming();
        assert!(stream.push_str("example-cred").is_empty());
        for output in [format!("{redactor:?}"), format!("{stream:?}")] {
            assert!(!output.contains("example"));
            assert!(!output.contains("101, 120, 97"));
            assert!(!output.contains("pending"));
            assert!(!output.contains("needles"));
        }
    }
    #[test]
    fn streaming_redacts_a_secret_split_across_every_boundary() {
        let secret = "split-secret-42";
        for split in 1..secret.len() {
            let redactor = Redactor::new([secret]);
            let mut stream = redactor.streaming();
            let mut out = stream.push_str("before ");
            out.push_str(&stream.push_str(&secret[..split]));
            out.push_str(&stream.push_str(&secret[split..]));
            out.push_str(&stream.push_str("after"));
            out.push_str(&stream.finish_str());
            assert_eq!(out, "before ***after", "split at {split}");
            assert!(!out.contains(secret));
        }
    }

    #[test]
    fn streaming_holds_a_partial_prefix_until_finish_then_emits_it() {
        let redactor = Redactor::new(["abcdef"]);
        let mut stream = redactor.streaming();
        assert_eq!(stream.push_str("xabc"), "x");
        // EOF: "abc" cannot be a full secret, so it is flushed unchanged.
        assert_eq!(stream.finish_str(), "abc");
    }

    #[test]
    fn streaming_multiple_chunks_and_repeats() {
        let redactor = Redactor::new(["secret-aaaa", "secret-bbbb"]);
        let mut stream = redactor.streaming();
        let mut out = String::new();
        for chunk in ["secret-", "aaaa|", "secret-b", "bbb|sec", "ret-aaaa"] {
            out.push_str(&stream.push_str(chunk));
        }
        out.push_str(&stream.finish_str());
        assert_eq!(out, "***|***|***");
    }

    #[test]
    fn streaming_bytes_handles_multibyte_output_around_secret() {
        let redactor = Redactor::new(["my-secret-value"]);
        let mut stream = redactor.streaming();
        let chunk = "héllo 🌊 my-sec".as_bytes();
        let mut out = stream.push_bytes(chunk);
        out.extend(stream.push_bytes("ret-value 🌊".as_bytes()));
        out.extend(stream.finish());
        assert_eq!(
            String::from_utf8(out).unwrap_or_default(),
            "héllo 🌊 *** 🌊"
        );
    }

    #[test]
    fn base64_helper_matches_known_vectors() {
        assert_eq!(base64_encode(b"", false), "");
        assert_eq!(base64_encode(b"f", false), "Zg==");
        assert_eq!(base64_encode(b"fo", false), "Zm8=");
        assert_eq!(base64_encode(b"foo", false), "Zm9v");
        assert_eq!(base64_encode(b"foobar", false), "Zm9vYmFy");
        assert_eq!(base64_encode(b"\xfb\xff", true), "-_8=");
    }
}
