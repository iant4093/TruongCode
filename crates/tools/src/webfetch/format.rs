//! HTTP content negotiation, text validation and HTML rendering.
use htmd::HtmlToMarkdown;
use opencode_core::ToolError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    Text,
    #[default]
    Markdown,
    Html,
}

impl Format {
    pub(super) fn accept(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown;q=1.0, text/x-markdown;q=0.9, text/plain;q=0.8, text/html;q=0.7, */*;q=0.1",
            Self::Text => "text/plain;q=1.0, text/markdown;q=0.9, text/html;q=0.8, */*;q=0.1",
            Self::Html => "text/html;q=1.0, application/xhtml+xml;q=0.9, text/plain;q=0.8, text/markdown;q=0.7, */*;q=0.1",
        }
    }

    pub(super) fn render(self, body: Vec<u8>, kind: Content) -> Result<String, ToolError> {
        let text = String::from_utf8(body).map_err(|_| binary())?;
        // A text header alone is insufficient. Some file signatures (including
        // PDFs and GIFs) are ASCII, and binary data can be valid UTF-8.
        let prefix = text.trim_start_matches('\u{feff}').trim_start();
        if prefix.starts_with("%PDF-")
            || prefix.starts_with("GIF87a")
            || prefix.starts_with("GIF89a")
            || unsafe_controls(&text)
        {
            return Err(binary());
        }
        let html = match kind {
            Content::Html => true,
            Content::Text => false,
            Content::Unknown => {
                let prefix =
                    prefix[..prefix.floor_char_boundary(64.min(prefix.len()))].to_ascii_lowercase();
                prefix.starts_with("<!doctype html") || prefix.starts_with("<html")
            }
        };
        if !html || matches!(self, Self::Html) {
            return Ok(text);
        }
        let parser = HtmlToMarkdown::builder().skip_tags(SKIP.to_vec()).build();
        let parse_error = |_| ToolError::Other("Could not parse the HTML response.".into());
        let tree = parser.html_to_tree(&text).map_err(parse_error)?;
        let rendered = if matches!(self, Self::Text) {
            plain_text(&tree)
        } else if too_deep_for_markdown(&tree) {
            format!(
                "[Deeply nested HTML returned as plain text]\n\n{}",
                plain_text(&tree)
            )
        } else {
            parser.convert(&tree).map_err(parse_error)?
        };
        // Character references in HTML may introduce terminal controls that
        // weren't literally present in the original response.
        if unsafe_controls(&rendered) {
            return Err(binary());
        }
        Ok(rendered)
    }
}

fn unsafe_controls(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\x0c'))
}

fn binary() -> ToolError {
    ToolError::Other(
        "Response contains binary data or invalid UTF-8. Webfetch only supports text.".into(),
    )
}

pub(super) enum Content {
    Unknown,
    Text,
    Html,
}

impl Content {
    /// Check the MIME essence before reading the body. Only sniff HTML when
    /// no type was supplied, so a code sample in text/plain stays intact.
    pub(super) fn parse(header: &str) -> Result<Self, ToolError> {
        if header.trim().is_empty() {
            return Ok(Self::Unknown);
        }
        let essence = header
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let Some((family, subtype)) = essence.split_once('/') else {
            return Err(Self::unsupported());
        };
        if subtype.is_empty()
            || !subtype
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
        {
            return Err(Self::unsupported());
        }
        match (family, subtype) {
            ("text", "html") | ("application", "xhtml+xml") => Ok(Self::Html),
            ("text", _) | ("image", "svg+xml") => Ok(Self::Text),
            (
                "application",
                "json"
                | "xml"
                | "javascript"
                | "x-javascript"
                | "ecmascript"
                | "x-ndjson"
                | "yaml"
                | "x-yaml"
                | "toml"
                | "graphql"
                | "sql"
                | "x-www-form-urlencoded",
            ) => Ok(Self::Text),
            ("application", name) if name.ends_with("+json") || name.ends_with("+xml") => {
                Ok(Self::Text)
            }
            _ => Err(Self::unsupported()),
        }
    }

    pub(super) fn unsupported() -> ToolError {
        ToolError::Other("Unsupported response content type. Webfetch only supports text.".into())
    }
}

const SKIP: &[&str] = &[
    "script", "style", "noscript", "iframe", "object", "embed", "template",
];

/// htmd renders elements recursively. Keep its call stack bounded even
/// when a small response contains thousands of nested tags. The fallback
/// text walker below handles arbitrary nesting without recursion.
fn too_deep_for_markdown(tree: &htmd::node::Tree) -> bool {
    let mut pending = vec![(tree.root(), 0)];
    while let Some((node, depth)) = pending.pop() {
        if depth > 64 {
            return true;
        }
        if let Some(sibling) = node.next_sibling() {
            pending.push((sibling, depth));
        }
        if let Some(child) = node.first_child() {
            pending.push((child, depth + 1));
        }
    }
    false
}

const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "p",
    "pre",
    "section",
    "td",
    "th",
    "tr",
];

/// Traverse the same HTML5 tree as Markdown conversion, without recursing
/// into untrusted nesting or inserting spaces inside words split by tags.
fn plain_text(tree: &htmd::node::Tree) -> String {
    let mut output = String::new();
    let mut node = tree.root();
    let mut closing = false;
    loop {
        let tag = node.tag_name().unwrap_or_default();
        if BLOCKS.contains(&tag) && !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        if !closing && !SKIP.contains(&tag) {
            if let Some(text) = node.text() {
                output.push_str(&text);
            }
            if let Some(child) = node.first_child() {
                node = child;
                continue;
            }
        }
        if let Some(next) = node.next_sibling() {
            node = next;
            closing = false;
        } else if let Some(parent) = node.parent() {
            node = parent;
            closing = true;
        } else {
            break;
        }
    }
    output.truncate(output.trim_end().len());
    output.drain(..output.len() - output.trim_start().len());
    output
}
