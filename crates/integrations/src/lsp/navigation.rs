//! Bounded read-only LSP navigation. No raw response, URI or server command
//! leaves this adapter. Destination discovery is purely lexical. The runtime
//! authorizes files before we open them to check the returned positions.
pub(super) mod hierarchy;
use super::{
    document::Document,
    symbols::{self, unsafe_character, DocumentOutline, NavigationError, Position, Range, Source},
    uri::{canonical_file_uri, file_uri_to_path, navigation_uri_to_path},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
};

const MAX_HITS: usize = 128;
const MAX_TARGETS: usize = 8;
const MAX_VISITS: usize = 512;
const MAX_HOVER: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NavigationAction {
    DocumentSymbol,
    WorkspaceSymbol,
    PrepareCallHierarchy,
    IncomingCalls,
    OutgoingCalls,
    GoToDefinition,
    GoToImplementation,
    FindReferences,
    Hover,
}

#[derive(Default)]
pub(super) struct Capabilities {
    symbols: bool,
    workspace: bool,
    hierarchy: bool,
    definitions: bool,
    implementations: bool,
    references: bool,
    hover: bool,
}

impl Capabilities {
    pub(super) fn from_server(value: &Value) -> Self {
        if value.get("positionEncoding").is_some_and(|v| v != "utf-16") {
            return Self::default();
        }
        let enabled = |key: &str| value.get(key).is_some_and(|v| v == true || v.is_object());
        Self {
            symbols: enabled("documentSymbolProvider"),
            workspace: enabled("workspaceSymbolProvider"),
            hierarchy: enabled("callHierarchyProvider"),
            definitions: enabled("definitionProvider"),
            implementations: enabled("implementationProvider"),
            references: enabled("referencesProvider"),
            hover: enabled("hoverProvider"),
        }
    }

    pub(super) fn supports(&self, action: NavigationAction) -> bool {
        match action {
            NavigationAction::DocumentSymbol => self.symbols,
            NavigationAction::WorkspaceSymbol => self.workspace,
            NavigationAction::PrepareCallHierarchy
            | NavigationAction::IncomingCalls
            | NavigationAction::OutgoingCalls => self.hierarchy,
            NavigationAction::GoToDefinition => self.definitions,
            NavigationAction::GoToImplementation => self.implementations,
            NavigationAction::FindReferences => self.references,
            NavigationAction::Hover => self.hover,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NavigationQuery {
    action: NavigationAction,
    position: Option<Position>,
    search: String,
}

impl NavigationQuery {
    pub(super) fn symbols() -> Self {
        Self {
            action: NavigationAction::DocumentSymbol,
            position: None,
            search: String::new(),
        }
    }

    /// Positions in the tool interface are one-based UTF-16 coordinates.
    pub fn new(
        action: NavigationAction,
        line: Option<NonZeroU32>,
        character: Option<NonZeroU32>,
    ) -> Result<Self, NavigationError> {
        if matches!(
            action,
            NavigationAction::DocumentSymbol | NavigationAction::WorkspaceSymbol
        ) {
            return Ok(Self {
                action,
                ..Self::symbols()
            });
        }
        let (line, character) = line.zip(character).ok_or(NavigationError::Position)?;
        let position = ((line.get() - 1) as usize, (character.get() - 1) as usize);
        Ok(Self {
            action,
            position: Some(position),
            search: String::new(),
        })
    }

    /// An empty or omitted query asks for all symbols. Never forward
    /// control characters or an unbounded query through the RPC writer.
    pub fn with_search(mut self, query: Option<String>) -> Result<Self, NavigationError> {
        if let Some(value) = query {
            if self.action != NavigationAction::WorkspaceSymbol
                || value.len() > 512
                || value.chars().any(unsafe_character)
            {
                return Err(NavigationError::Query);
            }
            self.search = value;
        }
        Ok(self)
    }

    pub(super) fn action(&self) -> NavigationAction {
        self.action
    }

    pub(super) fn method(&self) -> &'static str {
        match self.action {
            NavigationAction::DocumentSymbol => "textDocument/documentSymbol",
            NavigationAction::WorkspaceSymbol => "workspace/symbol",
            NavigationAction::PrepareCallHierarchy
            | NavigationAction::IncomingCalls
            | NavigationAction::OutgoingCalls => "textDocument/prepareCallHierarchy",
            NavigationAction::GoToDefinition => "textDocument/definition",
            NavigationAction::GoToImplementation => "textDocument/implementation",
            NavigationAction::FindReferences => "textDocument/references",
            NavigationAction::Hover => "textDocument/hover",
        }
    }

    pub(super) fn params(&self, uri: &str, text: &str) -> Result<Value, NavigationError> {
        if self.action == NavigationAction::WorkspaceSymbol {
            return Ok(json!({"query":self.search}));
        }
        let mut params = json!({"textDocument":{"uri":uri}});
        if let Some((line, col)) = self.position {
            if !Source::new(text).valid_position((line, col)) {
                return Err(NavigationError::Position);
            }
            params["position"] = json!({"line":line,"character":col});
        }
        if self.action == NavigationAction::FindReferences {
            params["context"] = json!({"includeDeclaration":true});
        }
        Ok(params)
    }

    pub(super) fn project(
        self,
        raw: &Value,
        uri: &str,
        text: &str,
        document: &Document,
        root: &Path,
        origin: hierarchy::Origin,
    ) -> Result<NavigationReply, NavigationError> {
        match self.action {
            NavigationAction::DocumentSymbol => {
                Ok(NavigationReply::Symbols(symbols::outline(raw, uri, text)?))
            }
            NavigationAction::Hover => Ok(NavigationReply::Hover(hover(
                raw,
                text,
                self.position.ok_or(NavigationError::Position)?,
            )?)),
            action @ (NavigationAction::IncomingCalls | NavigationAction::OutgoingCalls) => {
                hierarchy::prepare(action, raw, document, root, text, origin)
                    .map(NavigationReply::Locations)
            }
            action => Ok(NavigationReply::Locations(PendingLocations::collect(
                raw,
                action,
                self.position,
                document,
                root,
                text,
            )?)),
        }
    }
}

/// A location response deliberately cannot be serialized before review.
pub enum NavigationReply {
    Symbols(DocumentOutline),
    Locations(PendingLocations),
    Hover(Hover),
}

impl NavigationReply {
    pub(super) fn into_symbols(self) -> Result<DocumentOutline, NavigationError> {
        match self {
            Self::Symbols(rows) => Ok(rows),
            _ => Err(NavigationError::Invalid),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Hover {
    pub text: String,
    pub truncated: bool,
}

/// Plain text only. Preserve Rust paths (File::open, Command::new) and
/// type annotations while dropping links and executable URI schemes.
fn has_link(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower.contains("://") || lower.contains("](") || lower.contains("www.") {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '-' | '.' | ':' | '/'))
        .any(|token| {
            let Some((scheme, remainder)) = token.split_once(':') else {
                return false;
            };
            !remainder.starts_with(':')
                && matches!(
                    scheme,
                    "file"
                        | "command"
                        | "data"
                        | "vscode"
                        | "vscode-insiders"
                        | "javascript"
                        | "mailto"
                        | "https"
                        | "http"
                        | "ssh"
                        | "sftp"
                        | "ftp"
                        | "tel"
                        | "blob"
                )
                && (!remainder.is_empty() || matches!(scheme, "command" | "javascript" | "file"))
        })
}

fn hover(raw: &Value, text: &str, position: Position) -> Result<Hover, NavigationError> {
    let mut answer = Hover {
        text: String::new(),
        truncated: false,
    };
    if raw.is_null() {
        return Ok(answer);
    }
    if let Some(range) = raw.get("range") {
        let (from, to) = Source::new(text)
            .range(range)
            .ok_or(NavigationError::Invalid)?;
        if !(from..=to).contains(&position) {
            return Err(NavigationError::Invalid);
        }
    }
    let contents = raw.get("contents").ok_or(NavigationError::Invalid)?;
    let blocks = contents
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(contents));
    answer.truncated = blocks.len() > 16;
    for block in blocks.iter().take(16) {
        let Some(value) = block.as_str().or_else(|| {
            // Legacy MarkedString or MarkupContent. Keep only text, discard
            // all metadata and omit links, terminal controls and bidi tricks.
            (block["language"].is_string()
                || matches!(block["kind"].as_str(), Some("plaintext" | "markdown")))
            .then(|| block["value"].as_str())
            .flatten()
        }) else {
            answer.truncated = true;
            continue;
        };
        let end = value.floor_char_boundary(value.len().min(MAX_HOVER));
        answer.truncated |= end != value.len();
        for line in value[..end].lines() {
            if line.chars().any(|c| c != '\t' && unsafe_character(c)) || has_link(line) {
                answer.truncated = true;
                continue;
            }
            let separator = usize::from(!answer.text.is_empty());
            if separator + line.len() + answer.text.len() > MAX_HOVER {
                let available = MAX_HOVER.saturating_sub(answer.text.len() + separator);
                if available > 0 {
                    if separator == 1 {
                        answer.text.push('\n');
                    }
                    answer
                        .text
                        .push_str(&line[..line.floor_char_boundary(available)]);
                }
                answer.truncated = true;
                return Ok(answer);
            }
            if separator != 0 {
                answer.text.push('\n');
            }
            answer.text.push_str(line);
        }
    }
    Ok(answer)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceLocation {
    /// Slash-normalized relative name inside the configured workspace.
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    #[serde(flatten)]
    label: Option<Label>,
    #[serde(flatten)]
    calls: Option<hierarchy::CallSites>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Label {
    name: String,
    kind: &'static str,
}

impl Label {
    fn from_row(row: &Value) -> Option<Self> {
        let (name, kind) = symbols::symbol_label(row)?;
        Some(Self {
            name: name.to_owned(),
            kind,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Locations {
    pub locations: Vec<SourceLocation>,
    pub truncated: bool,
}

fn raw_range(value: &Value) -> Option<Range> {
    let position = |p: &Value| {
        let line = usize::try_from(p["line"].as_u64()?).ok()?;
        let col = usize::try_from(p["character"].as_u64()?).ok()?;
        (line <= 2 * 1024 * 1024 && col <= 8192).then_some((line, col))
    };
    let from = position(&value["start"])?;
    let to = position(&value["end"])?;
    (from <= to).then_some((from, to))
}

/// Parsing is lexical, with no stat or canonicalization of a server URI.
/// Strip the decoded file root to handle Windows verbatim drive prefixes.
fn relative_file(root: &Path, raw: &str) -> Option<PathBuf> {
    if raw.len() > 16384 || raw.contains(['?', '#', '\\']) || raw.chars().any(unsafe_character) {
        return None;
    }
    let path = navigation_uri_to_path(raw)?;
    let relative = path.strip_prefix(root).ok()?;
    let text = relative.to_str()?;
    if text.is_empty()
        || text.len() > 4096
        || text.chars().any(unsafe_character)
        || text.contains(':')
        || cfg!(unix) && text.contains('\\')
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(relative.to_owned())
}

struct Hit {
    file: usize,
    outer: Range,
    selection: Range,
    label: Option<Label>,
    calls: Option<hierarchy::Ranges>,
}

struct Destination {
    path: PathBuf,
    relative: PathBuf,
}

/// Untrusted candidates. These are only for permission checks. Never
/// display the names directly or use them as paths for an unguarded read.
pub struct PendingLocations {
    root: PathBuf,
    revision: Revision,
    target: Option<Box<Revision>>,
    followup: Option<Box<hierarchy::PendingCall>>,
    files: Vec<Destination>,
    hits: Vec<Hit>,
    truncated: bool,
}

struct Revision {
    document: Document,
    digest: [u8; 32],
}

impl Revision {
    fn capture(document: &Document, text: &str) -> Self {
        Self {
            document: document.clone(),
            digest: Sha256::digest(text.as_bytes()).into(),
        }
    }

    async fn read(&self) -> Result<String, NavigationError> {
        let text = self.document.read().await.ok_or(NavigationError::Changed)?;
        let current: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        if self.digest != current {
            return Err(NavigationError::Changed);
        }
        Ok(text)
    }
}

impl Hit {
    fn valid(&self, source: &Source<'_>) -> bool {
        [
            self.outer.0,
            self.outer.1,
            self.selection.0,
            self.selection.1,
        ]
        .into_iter()
        .all(|point| source.valid_position(point))
    }
}

impl PendingLocations {
    fn collect(
        raw: &Value,
        action: NavigationAction,
        cursor: Option<Position>,
        document: &Document,
        root: &Path,
        text: &str,
    ) -> Result<Self, NavigationError> {
        let references = action == NavigationAction::FindReferences;
        let workspace = action == NavigationAction::WorkspaceSymbol;
        let hierarchy = matches!(
            action,
            NavigationAction::PrepareCallHierarchy
                | NavigationAction::IncomingCalls
                | NavigationAction::OutgoingCalls
        );
        let entries: &[Value] = match raw {
            Value::Null => &[],
            Value::Array(rows) => rows.as_slice(),
            Value::Object(_) if !references && !workspace && !hierarchy => {
                std::slice::from_ref(raw)
            }
            _ => return Err(NavigationError::Invalid),
        };
        let visible_root = canonical_file_uri(root)
            .and_then(|uri| file_uri_to_path(&uri))
            .ok_or(NavigationError::Document)?;
        let source = Source::new(text);
        let mut result = Self {
            root: root.to_owned(),
            revision: Revision::capture(document, text),
            target: None,
            followup: None,
            files: Vec::new(),
            hits: Vec::new(),
            truncated: entries.len() > MAX_VISITS,
        };
        let mut seen = BTreeSet::new();
        for value in entries.iter().take(MAX_VISITS) {
            if result.hits.len() >= MAX_HITS {
                result.truncated = true;
                break;
            }
            let item = (|| {
                let mut label = None;
                let mut calls = None;
                let (uri, outer, selection) = if hierarchy {
                    let (item, ranges, cut) = hierarchy::extract(action, value)?;
                    calls = ranges;
                    result.truncated |= cut;
                    label = Some(Label::from_row(item)?);
                    let outer = raw_range(&item["range"])?;
                    let selected = raw_range(&item["selectionRange"])?;
                    if selected.0 < outer.0 || selected.1 > outer.1 {
                        return None;
                    }
                    (item["uri"].as_str()?, outer, selected)
                } else if workspace {
                    label = Some(Label::from_row(value)?);
                    let location = value.get("location")?;
                    let range = raw_range(&location["range"])?;
                    (location["uri"].as_str()?, range, range)
                } else if let Some(raw_uri) = value.get("uri") {
                    if value.get("targetUri").is_some() {
                        return None;
                    }
                    let range = raw_range(&value["range"])?;
                    (raw_uri.as_str()?, range, range)
                } else if !references {
                    if let Some(origin) = value.get("originSelectionRange") {
                        let (from, to) = source.range(origin)?;
                        if !(from..=to).contains(&cursor?) {
                            return None;
                        }
                    }
                    let outer = raw_range(&value["targetRange"])?;
                    let selected = raw_range(&value["targetSelectionRange"])?;
                    if selected.0 < outer.0 || selected.1 > outer.1 {
                        return None;
                    }
                    (value["targetUri"].as_str()?, outer, selected)
                } else {
                    return None;
                };
                let relative = relative_file(&visible_root, uri)?;
                let file = match result.files.iter().position(|e| e.relative == relative) {
                    Some(index) => index,
                    None if result.files.len() < MAX_TARGETS => {
                        let path = root.join(&relative);
                        result.files.push(Destination { path, relative });
                        result.files.len() - 1
                    }
                    None => return None,
                };
                Some(Hit {
                    file,
                    outer,
                    selection,
                    label,
                    calls,
                })
            })();
            if let Some(hit) = item {
                if seen.insert((
                    hit.file,
                    hit.selection,
                    hit.label.clone(),
                    hit.calls.clone(),
                )) {
                    result.hits.push(hit);
                }
            } else {
                result.truncated = true;
            }
        }
        Ok(result)
    }

    /// Up to eight distinct local candidate paths in encounter order.
    pub fn destinations(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|file| file.path.as_path())
    }

    /// The caller has approved exactly these canonical paths. An omitted
    /// path will not be opened or included in the results. Preserve server
    /// order without retaining the text of every destination at once.
    pub async fn approved(self, paths: &[PathBuf]) -> Result<Locations, NavigationError> {
        if self.followup.is_some() {
            return Err(NavigationError::Invalid);
        }
        let mut rows = vec![None; self.hits.len()];
        let mut truncated = self.truncated;
        for (index, file) in self.files.iter().enumerate() {
            if !paths.contains(&file.path) {
                truncated = true;
                continue;
            }
            let Some(doc) = Document::resolve(&self.root, &file.path)
                .await
                .filter(|doc| doc.key == file.path)
            else {
                truncated = true;
                continue;
            };
            let Some(text) = doc.read().await else {
                truncated = true;
                continue;
            };
            let source = Source::new(&text);
            let name = opencode_core::normalize_path(&file.relative);
            for (slot, hit) in self
                .hits
                .iter()
                .enumerate()
                .filter(|(_, hit)| hit.file == index)
            {
                let ((line, col), (end, end_col)) = hit.selection;
                if !hit.valid(&source) {
                    truncated = true;
                    continue;
                }
                let calls = hit
                    .calls
                    .as_ref()
                    .map(|ranges| ranges.display(&name, &source, hit.outer, &mut truncated));
                rows[slot] = Some(SourceLocation {
                    path: name.clone(),
                    line: line + 1,
                    column: col + 1,
                    end_line: end + 1,
                    end_column: end_col + 1,
                    label: hit.label.clone(),
                    calls,
                });
            }
        }
        // Approval can take longer than the RPC and must not let a stale
        // cursor answer a question about a new revision of the original file.
        self.revision.read().await?;
        if let Some(target) = &self.target {
            target.read().await?;
        }
        Ok(Locations {
            locations: rows.into_iter().flatten().collect(),
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cursor_and_capabilities_obey_the_negotiated_encoding() {
        let params = |line, character| {
            NavigationQuery::new(
                NavigationAction::FindReferences,
                NonZeroU32::new(line),
                NonZeroU32::new(character),
            )
            .and_then(|query| query.params("uri", "a\r\n🪵\n"))
        };
        let value = params(2, 3).unwrap();
        assert_eq!(
            value,
            json!({"textDocument":{"uri":"uri"},"position":{"line":1,"character":2},"context":{"includeDeclaration":true}})
        );
        for coord in [
            (0, 1),
            (1, 0),
            (1, 3),
            (2, 2),
            (2, 4),
            (3, 2),
            (4, 1),
            (1, u32::MAX),
        ] {
            assert_eq!(params(coord.0, coord.1), Err(NavigationError::Position));
        }
        assert!(params(3, 1).is_ok());
        let mut caps = json!({"positionEncoding":"utf-8","definitionProvider":true,"hoverProvider":{},"implementationProvider":false,"referencesProvider":"true"});
        assert!(!Capabilities::from_server(&caps).supports(NavigationAction::GoToDefinition));
        caps["positionEncoding"] = json!("utf-16");
        let supported = Capabilities::from_server(&caps);
        assert!(supported.supports(NavigationAction::GoToDefinition));
        assert!(supported.supports(NavigationAction::Hover));
        assert!(!supported.supports(NavigationAction::GoToImplementation));
        assert!(!supported.supports(NavigationAction::FindReferences));
    }

    #[test]
    fn hover_respects_the_source_range_and_caps_plain_text_on_a_unicode_boundary() {
        let msg = |value: Value| hover(&value, "🪵 input", (0, 3));
        let range = json!({"start":{"line":0,"character":2},"end":{"line":0,"character":6}});
        let noisy = json!({"range":range,"contents":[
            "fn first()\n\u{1b}[31msecret\n\u{202e}secret\nFile::open(path)\r\nCommand::new(x)",
            {"language":"secret","value":"[shortcut](secret)\nVSCode:secret\nfile:/secret\nHTTPS://secret"},
            {"kind":"markdown","value":"Command:secret\nData:text/plain,secret\n📖 doc"},
            {"command":"secret","value":"secret"}
        ],"other":"secret"});
        assert_eq!(
            msg(noisy).unwrap(),
            Hover {
                text: String::from("fn first()\nFile::open(path)\nCommand::new(x)\n📖 doc"),
                truncated: true
            }
        );
        let docs = msg(json!({"contents":format!("a{}","🪵".repeat(MAX_HOVER))})).unwrap();
        assert_eq!(docs.text.len(), MAX_HOVER - 3);
        assert!(docs.truncated);
        let mut invalid = json!({"range":range,"contents":"ignored"});
        invalid["range"]["start"]["character"] = json!(1);
        assert_eq!(msg(invalid.clone()), Err(NavigationError::Invalid));
        invalid["range"]["start"]["character"] = json!(4);
        assert_eq!(msg(invalid), Err(NavigationError::Invalid));
        assert_eq!(
            msg(Value::Null).unwrap(),
            Hover {
                text: String::new(),
                truncated: false
            }
        );
    }

    #[test]
    fn server_file_uris_reject_unc_aliases_traversal_and_nonlocal_paths_before_io() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let base = canonical_file_uri(&root).unwrap();
        let plain = file_uri_to_path(&base).unwrap();
        let uri = base.as_str();
        let relative = |file: &str| relative_file(&plain, &format!("{uri}/{file}"));
        assert_eq!(
            relative("sub/lib%20file%23.rs"),
            Some(PathBuf::from("sub").join("lib file#.rs"))
        );
        for file in [
            "",
            "/x",
            "a/./b",
            "a/%2E/b",
            "../x",
            "a/%2e%2e/b",
            "a//x",
            "s%2Fx",
            "s%5cx",
            "a%3Ab",
            "s%00d",
            "x%0a",
            "x?z",
            "x#z",
            "x/",
            "a/%ef%bb%bf",
            "%FF",
        ] {
            assert_eq!(relative(file), None, "{file}");
        }
        let raw = uri.strip_prefix("file://").unwrap();
        for prefix in [
            "file://server",
            "file:///",
            "file:///%2F",
            "file:///%5C",
            "file://user@localhost",
            "https://localhost",
        ] {
            assert_eq!(
                relative_file(&plain, &format!("{prefix}{raw}/x")),
                None,
                "{prefix}"
            );
        }
    }

    fn range(start: usize, end: usize) -> Value {
        json!({"start":{"line":0,"character":start},"end":{"line":0,"character":end}})
    }

    #[tokio::test]
    async fn bounded_targets_are_lexical_until_approved_and_rechecked_in_server_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let text = "hello";
        let path = root.join("main.rs");
        fs::write(&path, text).unwrap();
        let doc = Document::resolve(&root, &path).await.unwrap();
        let base = canonical_file_uri(&root).unwrap();
        let collect = |rows: Vec<Value>| {
            PendingLocations::collect(
                &Value::Array(rows),
                NavigationAction::FindReferences,
                Some((0, 0)),
                &doc,
                &root,
                text,
            )
            .unwrap()
        };
        let hit = |index, col| json!({"uri":format!("{}/{index}.rs",base.as_str()),"range":range(col,col+1)});
        let mut pending = collect((0usize..10).map(|index| hit(index, 0usize)).collect());
        assert!(pending.truncated);
        assert_eq!(pending.destinations().count(), MAX_TARGETS);
        let files = pending
            .destinations()
            .map(Path::to_owned)
            .collect::<Vec<_>>();
        for path in &files {
            fs::write(path, "x").unwrap();
        }
        let rows = pending.approved(&files[..2]).await.unwrap();
        assert!(rows.truncated);
        assert_eq!(
            rows.locations
                .iter()
                .map(|r| r.path.as_str())
                .collect::<Vec<_>>(),
            ["0.rs", "1.rs"]
        );
        fs::write(&files[0], "x".repeat(MAX_HITS + 1)).unwrap();
        pending = collect((0..=MAX_HITS).map(|index| hit(0, index)).collect());
        let rows = pending.approved(&files).await.unwrap();
        assert!(rows.truncated);
        assert_eq!(rows.locations.len(), MAX_HITS);
        assert_eq!(rows.locations[MAX_HITS - 1].column, MAX_HITS);
        let mut many = vec![hit(1, 0); MAX_VISITS];
        many.push(hit(0, 0));
        pending = collect(many);
        assert!(pending.truncated);
        assert_eq!(pending.destinations().count(), 1);
        assert_eq!(pending.hits.len(), 1);
        let pending = collect(vec![hit(1, 0), hit(1, 1), hit(0, 3), hit(2, 2), hit(0, 2)]);
        let rows = pending.approved(&files).await.unwrap();
        assert!(rows.truncated);
        assert_eq!(
            rows.locations
                .iter()
                .map(|r| (r.path.as_str(), r.column))
                .collect::<Vec<_>>(),
            [("1.rs", 1), ("0.rs", 4), ("0.rs", 3)]
        );
    }
}
