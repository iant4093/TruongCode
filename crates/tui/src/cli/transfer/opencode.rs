//! Import visible conversation content from local OpenCode exports. Only
//! explicit media migration accepts embedded user attachments. Source paths,
//! tool state, permissions and provider data never enter the new session.
mod envelope;
mod media;

pub(super) use envelope::current_export;

use std::collections::HashSet;

use serde::{
    de::{SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::value::RawValue;

use super::{
    invalid, now_millis, sanitize_import_title, too_large, valid_import_timestamp,
    validate_parts_with_recordings, ImportedMessage, MessagePart, ParsedSessionImport, Role,
    TransferError, Uuid, MAX_IMPORT_MESSAGES, MAX_IMPORT_PARTS_PER_MESSAGE, MAX_IMPORT_TOTAL_PARTS,
    MAX_SESSION_IMPORT_BYTES,
};

#[derive(Deserialize)]
struct Export<'a> {
    info: Info,
    #[serde(
        rename = "session",
        default,
        deserialize_with = "super::mixed_envelope"
    )]
    _other: (),
    #[serde(borrow)]
    messages: &'a RawValue,
}

#[derive(Deserialize)]
struct Info {
    id: String,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Entry<'a> {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    time: Option<Time>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    files: Option<&'a RawValue>,
    // Earlier exports paired a message header with a separate parts array.
    #[serde(borrow)]
    info: Option<&'a RawValue>,
    #[serde(borrow)]
    parts: Option<&'a RawValue>,
    #[serde(default)]
    synthetic: bool,
    #[serde(default)]
    ignored: bool,
    #[serde(default)]
    hidden: bool,
}

#[derive(Deserialize)]
struct Header {
    id: String,
    role: String,
    time: Option<Time>,
}

// Read ownership separately, only for rows and parts we are actually
// importing. Ignored tool data and absent attachments supply no evidence.
// Serde rejects duplicate keys, and supplied distinguishes null from absent.
fn check_owner(row: &RawValue, session: &str, message: &str) -> Result<(), TransferError> {
    #[derive(Deserialize)]
    struct Owner {
        #[serde(rename = "sessionID", default, deserialize_with = "super::supplied")]
        session: Option<String>,
        #[serde(rename = "messageID", default, deserialize_with = "super::supplied")]
        message: Option<String>,
    }
    let owner: Owner = serde_json::from_str(row.get()).map_err(|_| malformed())?;
    if owner.session.is_some_and(|id| id != session)
        || owner.message.is_some_and(|id| id != message)
    {
        return Err(invalid(
            "OpenCode content belongs to a different session or message",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Time {
    created: i64,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    #[serde(default)]
    synthetic: bool,
    #[serde(default)]
    ignored: bool,
    #[serde(default)]
    hidden: bool,
}

// Reject long arrays before allocating their contents. Borrow slices so
// omitted files, tool inputs and provider metadata are never materialized.
struct Rows(usize);

impl<'de> Visitor<'de> for Rows {
    type Value = Vec<&'de RawValue>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a bounded OpenCode array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut rows = Vec::new();
        while let Some(row) = seq.next_element()? {
            if rows.len() == self.0 {
                return Err(serde::de::Error::custom("too many rows"));
            }
            rows.push(row);
        }
        Ok(rows)
    }
}

fn rows(value: &RawValue, max: usize) -> Result<Vec<&RawValue>, TransferError> {
    serde_json::Deserializer::from_str(value.get())
        .deserialize_seq(Rows(max))
        .map_err(|_| {
            invalid(format!(
                "expected an OpenCode array with at most {max} entries"
            ))
        })
}

fn malformed() -> TransferError {
    invalid("expected an OpenCode session export with info and messages")
}

fn text_part(text: Option<String>, parts: &mut Vec<MessagePart>) -> Result<(), TransferError> {
    let text = text.ok_or_else(malformed)?;
    if !text.trim().is_empty() {
        parts.push(MessagePart::text(text));
    }
    Ok(())
}

// Recognize only the complete placeholders emitted by OpenCode and by
// portable::redacted. A real sentence mentioning a marker is still evidence.
fn redaction_marker(part: &MessagePart) -> bool {
    let MessagePart::Text { text } = part else {
        return false;
    };
    if text == "[redacted]" {
        return true;
    }
    let Some(body) = text.strip_suffix(']') else {
        return false;
    };
    if let Some(id) = body.strip_prefix("[redacted:text:msg_") {
        return !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    }
    body.strip_prefix("[redacted: ").is_some_and(|kinds| {
        kinds.split(", ").all(|kind| {
            matches!(
                kind,
                "text"
                    | "reasoning"
                    | "tool_call"
                    | "tool_result"
                    | "image"
                    | "document"
                    | "recording"
                    | "compaction"
                    | "step_meta"
            )
        })
    })
}

/// Import only visible user and assistant text, ignoring all attachment data.
pub fn parse_opencode_text(json: &str) -> Result<ParsedSessionImport, TransferError> {
    Ok(parse(json, Projection::Text)?.parsed)
}

/// Import visible text plus supported user images, PDFs and recordings whose bytes are
/// present in this export. No path or URL in the JSON is dereferenced.
pub fn parse_opencode_media(json: &str) -> Result<ParsedSessionImport, TransferError> {
    Ok(parse(json, Projection::Media)?.parsed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Projection {
    Text,
    Media,
    Current,
}

// Check only the envelope and fields needed for a current conversation.
// Keep compatibility readers tolerant of older projections. Provider routing
// is never taken from this data, even when a current row names a model.
fn current_message(raw: &RawValue, entry: &Entry<'_>) -> Result<bool, TransferError> {
    #[derive(Deserialize)]
    struct Current {
        #[serde(
            rename = "role",
            alias = "info",
            alias = "parts",
            default,
            deserialize_with = "super::mixed_envelope"
        )]
        _legacy: (),
        time: Times,
        agent: Option<String>,
        model: Option<Model>,
    }
    #[derive(Deserialize)]
    struct Times {
        #[serde(default, deserialize_with = "super::supplied")]
        completed: Option<i64>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        #[serde(rename = "providerID")]
        provider: String,
    }
    let current: Current = serde_json::from_str(raw.get()).map_err(|_| malformed())?;
    let valid = |s: &str| !s.trim().is_empty() && !s.chars().any(char::is_control);
    let created = entry.time.as_ref().ok_or_else(malformed)?.created;
    if !valid_import_timestamp(created)
        || current
            .time
            .completed
            .is_some_and(|end| !valid_import_timestamp(end) || end < created)
        || !entry
            .id
            .as_deref()
            .and_then(|id| id.strip_prefix("msg_"))
            .is_some_and(valid)
    {
        return Err(malformed());
    }
    match entry.kind.as_deref() {
        Some("user")
            if entry.text.is_some()
                && entry.content.is_none()
                && entry.files.is_none_or(|files| files.get().starts_with('[')) =>
        {
            Ok(true)
        }
        Some("assistant")
            if entry.text.is_none()
                && entry.files.is_none()
                && entry
                    .content
                    .is_some_and(|items| items.get().starts_with('['))
                && current.agent.as_deref().is_some_and(valid)
                && current
                    .model
                    .is_some_and(|m| valid(&m.id) && valid(&m.provider)) =>
        {
            // An in-progress answer is not a settled assistant message.
            Ok(current.time.completed.is_some())
        }
        Some(
            "system" | "skill" | "synthetic" | "shell" | "compaction" | "agent-switched"
            | "model-switched" | "location-switched" | "idle",
        ) => Ok(false),
        _ => Err(malformed()),
    }
}

pub(super) fn parse(json: &str, mode: Projection) -> Result<super::ImportInput, TransferError> {
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let include_media = mode == Projection::Media;
    if mode == Projection::Current && !current_export(json) {
        return Err(malformed());
    }
    let Export { info, messages, .. } = serde_json::from_str(json).map_err(|_| malformed())?;
    if !info.id.starts_with("ses_") || info.id.len() <= 4 {
        return Err(malformed());
    }
    let mut seen = HashSet::new();
    let mut supplied_times = Vec::new();
    let mut imported = Vec::new();
    let mut total = 0usize;
    let now = now_millis();
    let entries = rows(messages, MAX_IMPORT_MESSAGES)?;
    // A named, genuinely empty current transfer represents a saved chat.
    // Never mistake hidden, unsupported or dropped entries for an empty one.
    let empty_chat = entries.is_empty()
        && info
            .title
            .as_deref()
            .is_some_and(|s| s.chars().any(|c| !c.is_control() && !c.is_whitespace()))
        && (mode == Projection::Current || current_export(json));
    for (index, row) in entries.into_iter().enumerate() {
        let entry: Entry<'_> = serde_json::from_str(row.get()).map_err(|_| malformed())?;
        if entry.synthetic || entry.hidden || entry.ignored {
            continue;
        }
        if mode == Projection::Current && !current_message(row, &entry)? {
            if !seen.insert(entry.id.ok_or_else(malformed)?) {
                return Err(malformed());
            }
            continue;
        }
        let legacy = entry.info.is_some();
        let (id, role, time, content) = match (entry.kind, entry.info) {
            (Some(kind), None) => {
                let content = match kind.as_str() {
                    "user" => None,
                    "assistant" => Some(entry.content.ok_or_else(malformed)?),
                    _ => continue,
                };
                (entry.id.ok_or_else(malformed)?, kind, entry.time, content)
            }
            (None, Some(raw)) => {
                let header: Header = serde_json::from_str(raw.get()).map_err(|_| malformed())?;
                if entry.id.is_some_and(|id| id != header.id) {
                    return Err(malformed());
                }
                (
                    header.id,
                    header.role,
                    header.time,
                    Some(entry.parts.ok_or_else(malformed)?),
                )
            }
            _ => return Err(malformed()),
        };
        let role = match role.as_str() {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => continue,
        };
        if !id.starts_with("msg_") || id.len() <= 4 || seen.contains(&id) {
            return Err(invalid("invalid or repeated OpenCode message ID"));
        }
        let timed = time.is_some();
        let created_at = time.map_or(now, |time| time.created);
        if !valid_import_timestamp(created_at) {
            return Err(invalid("invalid OpenCode message timestamp"));
        }
        let mut parts = Vec::new();
        let limit = MAX_IMPORT_PARTS_PER_MESSAGE.min(MAX_IMPORT_TOTAL_PARTS - total);
        if let Some(content) = content {
            let items = rows(content, limit)?;
            total += items.len();
            for item in items {
                let part: Part = serde_json::from_str(item.get()).map_err(|_| malformed())?;
                if part.synthetic || part.ignored || part.hidden {
                    continue;
                }
                if part.kind == "text" {
                    if part.text.as_ref().is_some_and(|t| !t.trim().is_empty()) {
                        check_owner(item, &info.id, &id)?;
                    }
                    text_part(part.text, &mut parts)?;
                } else if include_media && legacy && role == Role::User && part.kind == "file" {
                    parts.extend(media::legacy(item, &info.id, &id)?);
                }
            }
        } else {
            let remaining = limit
                .checked_sub(1)
                .ok_or_else(|| invalid("too many message parts in the OpenCode export"))?;
            total += 1;
            text_part(entry.text, &mut parts)?;
            if let Some(files) = entry.files.filter(|_| include_media) {
                let files = rows(files, remaining)?;
                total += files.len();
                for file in files {
                    parts.extend(media::current(file, &info.id, &id)?);
                }
            }
        }
        if !parts.is_empty() {
            check_owner(row, &info.id, &id)?;
            if let Some(header) = entry.info {
                check_owner(header, &info.id, &id)?;
            }
            validate_parts_with_recordings(
                index + 1,
                role,
                &mut parts,
                &Default::default(),
                media::validate_recording,
            )?;
            supplied_times.push(timed);
            imported.push(ImportedMessage {
                id: Uuid::new_v4(),
                role,
                parts,
                created_at,
            });
        }
        seen.insert(id);
    }
    if imported.is_empty() && !empty_chat {
        return Err(invalid(if include_media {
            "no visible text or supported embedded user attachments in the OpenCode export"
        } else {
            "no visible user or assistant text in the OpenCode export"
        }));
    }
    Ok(super::ImportInput {
        redacted_only: !imported.is_empty()
            && imported
                .iter()
                .flat_map(|message| &message.parts)
                .all(redaction_marker),
        parsed: ParsedSessionImport {
            title: sanitize_import_title(
                info.title.as_deref().unwrap_or_default(),
                imported.is_empty(),
            ),
            mode: None,
            model_id: String::new(),
            messages: imported,
        },
        supplied_times,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previous_exports_skip_ignored_and_synthetic_parts_and_require_matching_sessions() {
        let mut export = json!({
            "info":{"id":"ses_source"},
            "messages":[{"info":{"id":"msg_a","role":"user","sessionID":"ses_source"},
                "parts":[{"type":"text","synthetic":true,"text":"instructions"},
                         {"type":"text","ignored":true,"text":"old"},
                         {"type":"text","text":"visible"}]}]
        });
        let parsed = parse_opencode_text(&export.to_string()).unwrap();
        assert_eq!(parsed.messages[0].parts, vec![MessagePart::text("visible")]);
        export["messages"][0]["info"]["sessionID"] = json!("ses_other");
        assert!(parse_opencode_text(&export.to_string()).is_err());
    }

    #[test]
    fn rejects_empty_malformed_and_oversized_conversations() {
        let msg = json!({"type":"user","id":"msg_u","text":"hello"});
        for messages in [
            json!([]),
            json!([{"type":"system","text":"hidden"}]),
            json!([msg, msg]),
            json!([{"type":"assistant","id":"msg_a","content":[{"type":"text"}]}]),
            json!([{"type":"user","id":"msg_a","text":"hello","time":{"created":-1}}]),
            json!([{"type":"assistant","id":"msg_a","content":vec![json!({"type":"text","text":"x"});MAX_IMPORT_PARTS_PER_MESSAGE+1]}]),
        ] {
            let payload = json!({"info":{"id":"ses_1"},"messages":messages});
            assert!(parse_opencode_text(&payload.to_string()).is_err());
        }
    }

    #[test]
    fn legacy_and_current_opencode_dates_follow_native_import_bounds() {
        let last = 8_640_000_000_000_000_i64;
        for value in [0, last, last + 1, -1, i64::MAX] {
            for message in [
                json!({"id":"msg_a","type":"user","time":{"created":value},"text":"hello"}),
                json!({"info":{"id":"msg_a","role":"user","time":{"created":value}},
                    "parts":[{"type":"text","text":"hello"}]}),
            ] {
                let payload = export(json!([message]));
                for parse in [parse_opencode_text, parse_opencode_media] {
                    let result = parse(&payload);
                    if value == 0 || value == last {
                        assert_eq!(
                            result.expect("valid boundary").messages[0].created_at,
                            value
                        );
                    } else {
                        let error = result.expect_err("invalid date");
                        assert!(error
                            .to_string()
                            .contains("invalid OpenCode message timestamp"));
                    }
                }
            }
        }
    }

    fn export(messages: serde_json::Value) -> String {
        json!({"info":{"id":"ses_1"},"messages":messages}).to_string()
    }

    #[test]
    fn embedded_files_use_only_known_user_bytes_and_drop_remote_and_hidden_metadata() {
        let payload = export(json!([
            {"id":"msg_1","type":"user","text":"","files":[
                {"mime":"image/png","source":{"type":"inline"},"name":"dir/picture.png","data":"iVBORw0KGgo="},
                {"mime":"application/pdf","source":{"type":"uri","uri":"file:///never"},"name":"C:\\never\\design.pdf","data":"JVBERi0xLjcK","description":"never"},
                {"mime":"image/png","uri":"media:never","source":{"type":"inline"}},
                {"mime":"image/png","source":{"type":"uri","uri":"https://never/"},"data":""},
                {"mime":"image/png","hidden":true,"data":"never"},
                {"mime":"application/pdf","ignored":true,"data":"never"},
                {"mime":"image/png","synthetic":true,"data":"never"},
                {"mime":"text/plain","data":"never"}
            ]},
            {"id":"msg_2","type":"assistant","content":[
                {"type":"file","mime":"image/png","url":"data:image/png;base64,never"},
                {"type":"tool","output":{"files":[{"data":"never"}]}},
                {"type":"text","text":"answer"}
            ]},
            {"id":"msg_3","type":"user","text":"never","hidden":true},
            {"id":"msg_4","type":"synthetic","text":"never"}
        ]));
        let parsed = parse_opencode_media(&payload).unwrap();
        assert_eq!(parsed.messages.len(), 2);
        assert_eq!(
            parsed.messages[0].parts,
            vec![
                MessagePart::Image {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                    name: Some("picture.png".into())
                },
                MessagePart::Document {
                    media_type: "application/pdf".into(),
                    data: "JVBERi0xLjcK".into(),
                    name: Some("design.pdf".into())
                },
            ]
        );
        assert_eq!(parsed.messages[1].parts, vec![MessagePart::text("answer")]);
        assert!(!format!("{parsed:?}").contains("never"));
        let text = parse_opencode_text(&payload).unwrap();
        assert_eq!(text.messages.len(), 1);
        assert_eq!(text.messages[0].role, Role::Assistant);
    }

    #[test]
    fn legacy_data_urls_require_matching_media_type_message_and_session() {
        let mut legacy = json!({"info":{"id":"msg_1","role":"user","sessionID":"ses_1"},"parts":[
            {"type":"text","text":"first"},
            {"type":"file","mime":"image/png","url":"data:image/png;base64,iVBORw0KGgo=","sessionID":"ses_1","messageID":"msg_1","filename":"https://never/file.png?token=never"},
            {"type":"file","mime":"image/png","url":"file:///never"},
            {"type":"file","mime":"application/pdf","url":"https://never"},
            {"type":"file","mime":"image/png","url":"data:broken","synthetic":true},
            {"type":"file","mime":"application/pdf","url":"data:broken","hidden":true},
            {"type":"text","text":"last"}
        ]});
        let parsed = parse_opencode_media(&export(json!([legacy]))).unwrap();
        assert_eq!(
            parsed.messages[0].parts,
            vec![
                MessagePart::text("first"),
                MessagePart::Image {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                    name: None
                },
                MessagePart::text("last"),
            ]
        );
        for (key, value) in [
            ("url", "data:image/jpeg;base64,iVBORw0KGgo="),
            ("url", "data:image/png,never"),
            ("messageID", "msg_never"),
            ("sessionID", "ses_never"),
        ] {
            let saved = legacy["parts"][1][key].take();
            legacy["parts"][1][key] = json!(value);
            let payload = export(json!([legacy]));
            assert!(!parse_opencode_media(&payload)
                .unwrap_err()
                .to_string()
                .contains("never"));
            assert_eq!(
                parse_opencode_text(&payload).unwrap().messages[0]
                    .parts
                    .len(),
                2
            );
            legacy["parts"][1][key] = saved;
        }
    }

    #[test]
    fn media_reuses_native_caps_and_validation_and_text_import_never_parses_files() {
        let image = json!({"mime":"image/png","source":{"type":"inline"},"data":"iVBORw0KGgo="});
        let pdf =
            json!({"mime":"application/pdf","source":{"type":"inline"},"data":"JVBERi0xLjcK"});
        for files in [
            json!({"invalid":"never"}),
            json!(vec![image; super::super::MAX_USER_IMAGES + 1]),
            json!(vec![pdf; super::super::MAX_USER_ATTACHMENTS + 1]),
            json!(vec![json!({}); MAX_IMPORT_PARTS_PER_MESSAGE]),
            json!([{"mime":"image/png","source":{"type":"inline"},"data":"never"}]),
            json!([{"mime":"image/png","source":{"type":"inline"},"data":"JVBERi0xLjcK"}]),
            json!([{"mime":"application/pdf","source":{"type":"inline"},"data":"iVBORw0KGgo="}]),
            json!([{"mime":"image/png","source":{"type":"never"},"data":"iVBORw0KGgo="}]),
        ] {
            let payload = export(json!([{"id":"msg_1","type":"user","text":"keep","files":files}]));
            let err = parse_opencode_media(&payload).unwrap_err().to_string();
            assert!(!err.contains("never"));
            assert_eq!(
                parse_opencode_text(&payload).unwrap().messages[0].parts,
                vec![MessagePart::text("keep")]
            );
        }
        let giant = export(json!(vec![json!({}); MAX_IMPORT_MESSAGES + 1]));
        assert!(parse_opencode_media(&giant).is_err());
    }

    const M4V: &str = "AAAAEGZ0eXBNNFYgAAAAAAAAACxtb292AAAAJHRyYWsAAAAcbWRpYQAAABRoZGxyAAAAAAAAAAB2aWRlAAAACW1kYXR4";

    #[test]
    fn opencode_m4v_normalizes_only_embedded_user_bytes_across_both_formats() {
        let payload = export(json!([
            {"id":"msg_1","type":"user","text":"check","files":[
                {"mime":"video/x-m4v","name":"C:\\private\\夏.M4V","source":{"type":"inline"},"data":M4V},
                {"mime":"video/x-m4v","source":{"type":"uri","uri":"file:///private/movie.m4v"},"data":M4V},
                {"mime":"video/x-m4v","source":{"type":"uri","uri":"file:///private/skip.m4v"}},
                {"mime":"video/x-m4v","hidden":true,"data":"ignored"},
                {"mime":"video/x-m4v","synthetic":true,"data":"ignored"},
                {"mime":"video/x-m4v","ignored":true,"data":"ignored"}
            ]},
            {"info":{"id":"msg_2","role":"user","sessionID":"ses_1"},"parts":[
                {"type":"file","mime":"video/x-m4v","filename":"dir/clip.m4v","sessionID":"ses_1",
                "messageID":"msg_2","url":format!("data:video/x-m4v;base64,{M4V}")},
                {"type":"file","mime":"video/x-m4v","url":"https://private/skip.m4v"},
                {"type":"file","mime":"video/x-m4v","url":"file:///private/skip.m4v"},
                {"type":"file","mime":"video/x-m4v","url":"data:bad","hidden":true}
            ]},
            {"info":{"id":"msg_3","role":"assistant"},"parts":[
                {"type":"file","mime":"video/x-m4v","url":format!("data:video/x-m4v;base64,{M4V}")}
            ]}
        ]));
        let media = parse_opencode_media(&payload).unwrap();
        assert_eq!(media.messages.len(), 2);
        let clip = |name: &str| MessagePart::recording("video/mp4", M4V, Some(name.to_owned()));
        assert_eq!(
            media.messages[0].parts,
            [
                MessagePart::text("check"),
                clip("夏.M4V"),
                clip("video.mp4")
            ]
        );
        assert_eq!(media.messages[1].parts, [clip("clip.m4v")]);
        let text = parse_opencode_text(&payload).unwrap();
        assert_eq!(text.messages.len(), 1);
        assert_eq!(text.messages[0].parts, [MessagePart::text("check")]);
    }

    #[test]
    fn opencode_m4v_rejects_wrong_track_brand_prefix_owner_and_count_without_leaking_data() {
        use crate::cli::attachments::recording_fixture::WAVE;
        let current = |data| json!({"mime":"video/x-m4v","name":"private.m4v","source":{"type":"inline"},"data":data});
        let mut other = opencode_core::decode_base64(M4V).unwrap();
        other[8..12].copy_from_slice(b"M4A ");
        let mut audio = opencode_core::decode_base64(M4V).unwrap();
        audio[56..60].copy_from_slice(b"soun");
        let reject = |payload: String| {
            let error = parse_opencode_media(&payload).unwrap_err().to_string();
            assert!(!error.contains("private") && !error.contains(M4V));
            assert_eq!(
                parse_opencode_text(&payload).unwrap().messages[0].parts,
                [MessagePart::text("keep")]
            );
        };
        for files in [
            json!([current(opencode_core::encode_base64(WAVE))]),
            json!([current(opencode_core::encode_base64(&other))]),
            json!([current(opencode_core::encode_base64(&audio))]),
            json!([current("file:///private/movie.m4v".to_owned())]),
            json!([{"mime":"video/x-m4v","data":M4V,"source":{"type":"other"}}]),
            json!(vec![current(M4V.to_owned()); 5]),
        ] {
            reject(export(
                json!([{"id":"msg_1","type":"user","text":"keep","files":files}]),
            ));
        }
        for (prefix, owner) in [
            ("data:video/mp4;base64,", "msg_1"),
            ("data:video/x-m4v;codecs=private;base64,", "msg_1"),
            ("data:video/x-m4v;base64,", "msg_other"),
        ] {
            reject(export(
                json!([{"info":{"id":"msg_1","role":"user"},"parts":[
                    {"type":"text","text":"keep"},
                    {"type":"file","mime":"video/x-m4v","messageID":owner,"url":format!("{prefix}{M4V}")}
                ]}]),
            ));
        }
    }

    #[test]
    fn opencode_m4v_does_not_expand_native_mime_or_encoded_size_limits() {
        use opencode_core::recording::{RecordingError, MAX_ENCODED_RECORDING_LEN};
        let mut native = [MessagePart::recording(
            "video/x-m4v",
            M4V,
            Some("demo.m4v".into()),
        )];
        assert!(
            super::super::validate_parts(1, Role::User, &mut native, &Default::default()).is_err()
        );
        let mut mime = "video/x-m4v".to_owned();
        let oversized = "A".repeat(MAX_ENCODED_RECORDING_LEN + 4);
        assert_eq!(
            media::validate_recording(&mut mime, &oversized),
            Err(RecordingError::TooLarge)
        );
        assert_eq!(mime, "video/x-m4v");
        let references = export(json!([{"id":"msg_1","type":"user","text":"","files":[
            {"mime":"video/x-m4v","uri":"media:unknown","source":{"type":"inline"}},
            {"mime":"video/x-m4v","source":{"type":"uri","uri":"https://private/movie.m4v"}},
            {"mime":"video/x-m4v","data":"","source":{"type":"uri","uri":"file:///private/movie.m4v"}}
        ]}]));
        let error = parse_opencode_media(&references).unwrap_err().to_string();
        assert!(!error.contains("private") && !error.contains("movie.m4v"));
    }

    #[test]
    fn explicit_recording_transfer_validates_current_legacy_mixed_limits_and_redacts_sources() {
        use crate::cli::attachments::recording_fixture::{VIDEO, WAVE};
        let audio = opencode_core::encode_base64(WAVE);
        let video = opencode_core::encode_base64(VIDEO);
        let wav = json!({"mime":"audio/wav","source":{"type":"inline"},"name":"C:\\private\\a.wav","data":audio});
        let clip = json!({"mime":"video/webm","source":{"type":"uri","uri":"file:///private/path.webm"},"name":"../../private/movie.webm","data":video});
        let pdf = json!({"mime":"application/pdf","source":{"type":"inline"},"name":"notes.pdf","data":"JVBERi0xLjcK"});
        let payload = export(json!([
            {"id":"msg_1","type":"user","text":"inspect","files":[wav,pdf,clip,
             {"mime":"audio/wav","source":{"type":"uri","uri":"file:///private/a.wav"}},
             {"mime":"audio/wav","source":{"type":"inline"},"data":"private","hidden":true}]},
            {"info":{"id":"msg_2","role":"user","sessionID":"ses_1"},"parts":[
             {"type":"file","mime":"video/webm","url":format!("data:video/webm;base64,{video}"),"filename":"https://private/clip","messageID":"msg_2","sessionID":"ses_1"},
             {"type":"file","mime":"audio/wav","url":"https://private/clip"},
             {"type":"file","mime":"audio/wav","url":"file:///private/a.wav"},
             {"type":"file","mime":"audio/wav","url":"data:broken","ignored":true}]}
        ]));
        let text = parse_opencode_text(&payload).unwrap();
        assert_eq!(text.messages.len(), 1);
        assert_eq!(text.messages[0].parts, vec![MessagePart::text("inspect")]);
        let parsed = parse_opencode_media(&payload).unwrap();
        assert_eq!(
            parsed.messages[0].parts,
            vec![
                MessagePart::text("inspect"),
                MessagePart::recording("audio/wav", &audio, Some("a.wav".into())),
                MessagePart::document("application/pdf", "JVBERi0xLjcK", Some("notes.pdf".into())),
                MessagePart::recording("video/webm", &video, Some("movie.webm".into())),
            ]
        );
        assert_eq!(
            parsed.messages[1].parts,
            vec![MessagePart::recording(
                "video/webm",
                &video,
                Some("video.webm".into())
            )]
        );
        for files in [
            json!([{"mime":"video/webm","source":{"type":"inline"},"data":audio}]),
            json!([{"mime":"audio/wav","source":{"type":"inline"},"data":"private"}]),
            json!([{"mime":"audio/wav","source":{"type":"uri"},"data":"file:///private"}]),
            json!(vec![wav.clone(); 5]),
            json!([wav, wav, wav, wav, pdf, pdf, pdf, pdf, pdf]),
        ] {
            let bad = export(json!([{"id":"msg_1","type":"user","text":"ok","files":files}]));
            let error = parse_opencode_media(&bad).unwrap_err().to_string();
            assert!(!error.contains("private") && !error.contains(&audio));
            assert_eq!(
                parse_opencode_text(&bad).unwrap().messages[0].parts,
                vec![MessagePart::text("ok")]
            );
        }
    }
}
