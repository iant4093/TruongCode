//! Extract a narrow, non-sensitive count hint from a confirmed media rejection.
//! Never copy raw text, model names, or unbounded strings into a private error.
use super::{lower_detail, InputLimit};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::agent) struct CountBound {
    pub(in crate::agent) maximum: usize,
    pub(in crate::agent) scoped: bool,
}

fn kind(word: &str) -> Option<InputLimit> {
    match word {
        "images" | "image" => Some(InputLimit::Images),
        "pdfs" | "pdf" | "document" | "documents" => Some(InputLimit::Documents),
        "audio" | "audios" => Some(InputLimit::Audio),
        "video" | "videos" => Some(InputLimit::Video),
        _ => None,
    }
}

fn number(word: &str) -> Option<usize> {
    if word == "one" {
        return Some(1);
    }
    if word.is_empty() || word.len() > 4 || !word.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    word.parse().ok().filter(|n| *n <= 1024)
}

fn bound_after(words: &[&str], media: InputLimit) -> Option<usize> {
    let words = words.strip_prefix(&["allowed"]).unwrap_or(words);
    let words = words.strip_prefix(&["number", "of"]).unwrap_or(words);
    let named = words.first().is_some_and(|w| kind(w) == Some(media));
    let rest = if named { &words[1..] } else { words };
    let rest = match rest {
        ["per", "message" | "turn" | "request", tail @ ..] => tail,
        _ => rest,
    };
    let rest = match rest {
        ["is" | "of" | "allowed", tail @ ..] => tail,
        _ => rest,
    };
    let value = number(rest.first()?)?;
    let tail = &rest[1..];
    let tail = tail.strip_prefix(&["new"]).unwrap_or(tail);
    if named
        || tail.first().is_some_and(|w| kind(w) == Some(media))
        || matches!(tail, [] | ["per", "message" | "turn" | "request"])
    {
        Some(value)
    } else {
        None
    }
}

impl InputLimit {
    /// A fixed diagnostic with only a validated, bounded media count, when
    /// available. Call after classifying the same provider rejection.
    pub fn diagnostic_with_count(self, message: &str) -> String {
        let Some(cap) = self.count_bound(message) else {
            return self.diagnostic().to_owned();
        };
        let noun = match self {
            Self::Images => "images",
            Self::Documents => "documents",
            Self::Audio => "audio recordings",
            Self::Video => "video recordings",
            _ => return self.diagnostic().to_owned(),
        };
        let scope = if cap.scoped { "message" } else { "request" };
        format!(
            "{} (at most {} {noun} per {scope})",
            self.diagnostic(),
            cap.maximum
        )
    }

    pub(in crate::agent) fn count_bound(self, message: &str) -> Option<CountBound> {
        if !matches!(
            self,
            Self::Images | Self::Documents | Self::Video | Self::Audio
        ) || message.len() > 64 * 1024
        {
            return None;
        }
        if message.trim_start().starts_with(['{', '['])
            && !serde_json::from_str::<serde_json::Value>(message).is_ok_and(|v| v.is_object())
        {
            return None;
        }
        let detail = lower_detail(message);
        // Don't mistake a decimal or thousands separator for the end of a count.
        if detail
            .as_bytes()
            .windows(3)
            .any(|w| w[0].is_ascii_digit() && matches!(w[1], b'.' | b',') && w[2].is_ascii_digit())
        {
            return None;
        }
        let words: Vec<_> = detail
            .split(|c: char| {
                c.is_whitespace()
                    || matches!(c, '(' | ')' | ':' | ',' | '.' | ';' | '=' | '[' | ']')
            })
            .filter(|s| !s.is_empty())
            .take(129)
            .collect();
        if words.len() > 128
            || !words.iter().any(|w| kind(w) == Some(self))
            || words.iter().any(|w| {
                kind(w).is_some_and(|other| other != self)
                    || matches!(
                        *w,
                        "byte"
                            | "bytes"
                            | "kb"
                            | "kib"
                            | "mb"
                            | "mib"
                            | "gb"
                            | "gib"
                            | "token"
                            | "tokens"
                            | "pages"
                            | "page"
                            | "pixel"
                            | "pixels"
                            | "resolution"
                            | "height"
                            | "width"
                            | "dimensions"
                            | "seconds"
                            | "second"
                            | "minutes"
                            | "minute"
                            | "day"
                            | "hour"
                            | "duration"
                            | "rate"
                            | "quota"
                            | "requests"
                            | "schema"
                            | "prompt"
                            | "example"
                            | "examples"
                            | "input"
                            | "output"
                    )
            })
        {
            return None;
        }
        let mut bound = None;
        let mut scoped = words
            .windows(3)
            .any(|w| matches!(w, ["message" | "turn", "may", "include"]));
        for (i, word) in words.iter().enumerate() {
            let rest = &words[i + 1..];
            let candidate = match *word {
                "per" => {
                    match rest.first().copied() {
                        Some("message" | "turn") => scoped = true,
                        Some("request") => (),
                        _ => return None,
                    }
                    None
                }
                "at" if rest.first() == Some(&"most") => bound_after(&rest[1..], self),
                "may" if rest.first() == Some(&"include") => bound_after(&rest[1..], self),
                "maximum" | "max" | "limit" => bound_after(rest, self),
                ">" if i > 0
                    && (number(words[i - 1]).is_some() || kind(words[i - 1]) == Some(self)) =>
                {
                    number(rest.first()?)
                }
                _ => None,
            };
            if let Some(n) = candidate {
                if bound.is_some_and(|prev| prev != n) {
                    return None;
                }
                bound = Some(n);
            }
        }
        Some(CountBound {
            maximum: bound?,
            scoped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::InputLimit::{self, *};

    #[test]
    fn finite_media_counts_round_trip_without_echoing_error_context() {
        for (kind, raw, n, scoped) in [
            (Images, "Too many images: maximum 4", 4, false),
            (Images, "Too many images (15 > 9)", 9, false),
            (
                Images,
                "Maximum allowed number of images per turn is 3",
                3,
                true,
            ),
            (Documents, "A message may include one PDF", 1, true),
            (Documents, "at most 0 new documents per message", 0, true),
            (Audio, "At most 2 audio recordings per request", 2, false),
            (Video, "At most 3 videos", 3, false),
            (
                Video,
                r#"{"error":{"code":"too_many_videos","message":"limit of 2 videos PRIVATE"},"input":"max 67 PDFs"}"#,
                2,
                false,
            ),
        ] {
            assert_eq!(InputLimit::classify(400, raw), Some(kind), "{raw}");
            let limit = kind.count_bound(raw).unwrap();
            assert_eq!((limit.maximum, limit.scoped), (n, scoped), "{raw}");
            let safe = kind.diagnostic_with_count(raw);
            assert!(!safe.contains("PRIVATE"));
            assert_eq!(InputLimit::classify(400, &safe), Some(kind));
            assert_eq!(kind.count_bound(&safe), Some(limit));
        }
        assert_eq!(InputLimit::classify(400, "At most 3 videos"), Some(Video));
        assert_eq!(
            InputLimit::classify(422, "At most 2 audio files per message"),
            Some(Audio)
        );
    }

    #[test]
    fn a_server_cannot_poison_history_caps_with_non_count_or_conflicting_numbers() {
        for raw in [
            "Too many images PRIVATE-77",
            "Model v3.4 maximum 2 tokens per image",
            "Invalid image, max length 7",
            "Too many images maximum 1.5",
            "Too many images maximum 5,000",
            "Too many images maximum 10000000000000000000",
            "Too many images: max -3",
            "Too many images: limit of 3 MiB",
            "Too many images, max 3 per second",
            "Too many images, max 2 per model",
            "Too many images, max width 600",
            "Too many images (maximum 2 pages)",
            "Too many images, at most 2 images or 3 PDFs",
            "Too many images, at most 2 images maximum 3",
            r#"{"error":{"message":"Too many images"},"input":"at most 7 images"}"#,
            r#"{"input":"Too many images max 3"#,
            r#"["at most 3 images"]"#,
        ] {
            assert_eq!(Images.count_bound(raw), None, "{raw}");
            assert_eq!(
                Images.diagnostic_with_count(raw),
                Images.diagnostic(),
                "{raw}"
            );
        }
    }
}
