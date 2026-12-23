//! Summarize recording resources without exposing source locations,
//! untrusted type parameters, metadata or base64 to saved text.
use super::{
    limits::MAX_RESOURCE_CONTENTS,
    protocol::assistant_content,
    resources::{app_part, inline_resource},
};
use opencode_core::{
    agent::RecordingAttachment,
    recording::{
        recording_kind, tool_recording_size, MAX_TURN_TOOL_RECORDINGS,
        MAX_TURN_TOOL_RECORDING_BYTES,
    },
    PermissionAction, RecordingInput, ToolContext, ToolError, ToolOutput,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// Map only supported aliases. Providers never see an arbitrary MIME value.
pub(super) fn mime(value: &str) -> Option<String> {
    let name = super::images::bare_mime(value)?.to_ascii_lowercase();
    let canonical = match name.as_str() {
        "audio/x-wav" | "audio/wave" => "audio/wav",
        "audio/mp3" => "audio/mpeg",
        "audio/m4a" | "audio/x-m4a" => "audio/mp4",
        "audio/x-flac" => "audio/flac",
        "video/mov" => "video/quicktime",
        _ => &name,
    };
    recording_kind(canonical).map(|_| canonical.to_owned())
}

/// This is a withholding rule, never authorization to attach a file. Avoid
/// downgrading a recognizable container with missing MIME to a blob preview.
pub(super) fn looks_like(mime: Option<&str>, blob: Option<&str>) -> bool {
    if mime.is_some_and(|m| {
        m.trim_start().get(..6).is_some_and(|kind| {
            kind.eq_ignore_ascii_case("audio/") || kind.eq_ignore_ascii_case("video/")
        })
    }) {
        return true;
    }
    let Some(header) = blob
        .and_then(|b| b.trim_start().get(..16))
        .and_then(|prefix| opencode_core::decode_base64(prefix).ok())
    else {
        return false;
    };
    header.starts_with(b"OggS")
        || header.starts_with(b"fLaC")
        || header.starts_with(b"ID3")
        || header.starts_with(b"\x1A\x45\xDF\xA3")
        || (header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WAVE"))
        || header.get(4..8) == Some(b"ftyp")
}

/// A short-lived borrow into a checked result. Remote identifiers are
/// used only for a separate resource permission, never as a filename.
struct Candidate<'a> {
    media_type: String,
    data: &'a str,
    additional_read: Option<&'a str>,
}

fn inline(part: &Value) -> Option<Candidate<'_>> {
    if !assistant_content(part) || app_part(part.as_object()?) {
        return None;
    }
    match part["type"].as_str()? {
        "audio" => {
            let kind = mime(part["mimeType"].as_str()?)?;
            if !kind.starts_with("audio/")
                || ["blob", "text", "uri", "resource"]
                    .iter()
                    .any(|key| part.get(*key).is_some())
            {
                return None;
            }
            Some(Candidate {
                media_type: kind,
                data: part["data"].as_str()?,
                additional_read: None,
            })
        }
        "resource" => {
            let (uri, file) = inline_resource(part)?;
            Some(Candidate {
                media_type: mime(file["mimeType"].as_str()?)?,
                data: file["blob"].as_str()?,
                additional_read: Some(uri),
            })
        }
        _ => None,
    }
}

pub(super) async fn from_call(
    server: &str,
    tool: &str,
    result: &Value,
    input: RecordingInput,
    ctx: &ToolContext,
    out: &mut ToolOutput,
) -> Result<(), ToolError> {
    if !assistant_content(result)
        || result.as_object().is_some_and(app_part)
        || result.get("isError").is_some_and(|flag| flag != false)
    {
        return Ok(());
    }
    let Some(parts) = result["content"].as_array() else {
        return Ok(());
    };
    let clips = parts.iter().take(MAX_RESOURCE_CONTENTS).filter_map(inline);
    review(server, tool, clips, input, ctx, out).await
}

/// Additional parts may name a different resource from the one read.
/// Verify that identity independently before the transfer decision.
pub(super) async fn from_read(
    server: &str,
    requested: &str,
    parts: Vec<&Value>,
    input: RecordingInput,
    ctx: &ToolContext,
    out: &mut ToolOutput,
) -> Result<(), ToolError> {
    let candidates = parts.into_iter().filter_map(|item| {
        let uri = item["uri"].as_str()?;
        let additional_read = if uri == requested {
            None
        } else {
            Some(super::resources::reviewable_uri(uri)?)
        };
        Some(Candidate {
            media_type: mime(item["mimeType"].as_str()?)?,
            data: item["blob"].as_str()?,
            additional_read,
        })
    });
    let origin = format!("{server}:read_mcp_resource");
    review(server, &origin, candidates, input, ctx, out).await
}

async fn review<'a>(
    server: &str,
    origin: &str,
    clips: impl Iterator<Item = Candidate<'a>>,
    input: RecordingInput,
    ctx: &ToolContext,
    out: &mut ToolOutput,
) -> Result<(), ToolError> {
    let mut seen = BTreeSet::new();
    let mut bytes = 0;
    let mut files = Vec::new();
    let mut descriptions = Vec::new();
    let mut withheld = false;
    for clip in clips.take(2 * MAX_TURN_TOOL_RECORDINGS) {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if files.len() == MAX_TURN_TOOL_RECORDINGS {
            withheld = true;
            break;
        }
        let Some(size) = tool_recording_size(input, &clip.media_type, clip.data) else {
            withheld = true;
            continue;
        };
        if size > MAX_TURN_TOOL_RECORDING_BYTES - bytes {
            withheld = true;
            continue;
        }
        if let Some(uri) = clip.additional_read {
            if !seen.insert(uri) {
                withheld = true;
                continue;
            }
            match ctx.check_permission_with_description(
                PermissionAction::Read,
                format!("mcp resource: {server}:{uri}"),
                Some("Read the embedded recording for a separate transfer review. The tool has already run and no URL will be fetched.".into())
            ).await{
                Ok(())=>{},
                Err(ToolError::Cancelled)=>return Err(ToolError::Cancelled),
                Err(_)=>{withheld=true;break}
            }
        }
        bytes += size;
        descriptions.push(format!("{} ({size} bytes)", clip.media_type));
        files.push(clip);
    }
    if !files.is_empty() {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let review=format!("Send {} to the model for this turn, including the full recording and any embedded metadata. The MCP request has already run.",descriptions.join(", "));
        match ctx
            .check_permission_with_description(
                PermissionAction::Mcp,
                format!("mcp recording: {origin}"),
                Some(review),
            )
            .await
        {
            Ok(()) => {
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                out.recordings = files
                    .into_iter()
                    .map(|clip| RecordingAttachment {
                        media_type: clip.media_type,
                        data: clip.data.to_owned(),
                        name: None,
                    })
                    .collect();
            }
            Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
            Err(_) => withheld = true,
        }
    }
    if withheld {
        out.content
            .push_str("\n[One or more recordings withheld. The MCP request has already run.]");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_detection_cannot_authorize_untyped_or_unsupported_files() {
        use opencode_core::encode_base64;
        for header in [
            b"RIFF----WAVE",
            b"0000ftypisom",
            b"OggS........",
            b"ID3.........",
            b"fLaC........",
            b"\x1A\x45\xDF\xA3........",
        ] {
            assert!(looks_like(None, Some(&encode_base64(header))));
        }
        assert!(!looks_like(None, Some(&encode_base64(b"RIFF----WEBP"))));
        assert!(looks_like(Some(" VIDEO/unsupported"), None));
        for raw in [
            "audio/unknown",
            "audio/wav;",
            "video/mp4\rname",
            "image/png",
            "application/octet-stream",
        ] {
            assert_eq!(mime(raw), None);
        }
        for (raw, canonical) in [
            ("Audio/X-WAV; rate=8000", "audio/wav"),
            ("audio/mp3", "audio/mpeg"),
            ("video/MOV", "video/quicktime"),
        ] {
            assert_eq!(mime(raw).as_deref(), Some(canonical));
        }
    }
}
