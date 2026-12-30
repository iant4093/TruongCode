//! Minimal frontmatter parser shared by the command, skill and custom-agent
//! loaders.
//!
//! Only the "simple frontmatter" described by the config contract is
//! supported: an optional block delimited by `---` lines at the very start of
//! the file, containing flat `key: value` lines and optional one-level
//! indented maps (`key:` followed by indented `child: value` lines, as used by
//! OpenCode's `tools:` / `permission:` agent frontmatter). Values may be
//! unquoted, double-quoted (with `\n`, `\t`, `\r`, `\"` and `\\` escapes) or
//! single-quoted (`''` escapes a single quote). Top-level prose also accepts
//! a leading label such as `[Team] Review` and indented text blocks. The
//! display fields are folded to one line. Inline YAML/TOML collections
//! (`key: [a, b]` / `key: {a: b}`) are rejected with a readable error; every
//! other malformed frontmatter block is also a typed
//! [`super::ConfigError::Parse`] error carrying the file path.

/// Parsed Markdown document: flat frontmatter entries plus the trimmed body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Document {
    /// Frontmatter entries in declaration order (duplicates allowed; the last
    /// one wins on lookup).
    pub(crate) frontmatter: Vec<(String, String)>,
    /// One-level indented maps in declaration order (`key:` with empty inline
    /// value followed by indented `child: value` lines). Deeper nesting is
    /// flattened into the same map so OpenCode `permission:` blocks with
    /// nested pattern rules still parse; consumers that do not understand a
    /// map simply ignore it.
    pub(crate) maps: Vec<(String, Vec<(String, String)>)>,
    /// Indented map blocks with their original nesting retained (T85). Each
    /// block is one `key:` block and its indented lines in declaration order,
    /// with the key unquoted, the original indentation and the raw line kept.
    /// Consumers that need one-level pattern maps under an action (custom
    /// agent `permission`) group the lines by indentation; everything else can
    /// keep using [`Document::get_map`].
    pub(crate) blocks: Vec<MapBlock>,
    /// Markdown body after the frontmatter block, with surrounding whitespace
    /// trimmed. Equals the whole (trimmed) file when there is no frontmatter.
    pub(crate) body: String,
}

/// One `key:` block whose indented lines are retained with their indentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapBlock {
    /// Unquoted top-level key that opened the block.
    pub(crate) key: String,
    /// Indented lines in declaration order (deeper nesting is not flattened).
    pub(crate) lines: Vec<MapBlockLine>,
}

/// One indented line inside a [`MapBlock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapBlockLine {
    /// Key with surrounding quotes removed and quoted escapes decoded.
    pub(crate) key: String,
    /// Parsed value (possibly empty when this line opens a nested map).
    pub(crate) value: String,
    /// Number of leading whitespace bytes (indentation depth).
    pub(crate) indent: usize,
    /// Original line without the trailing newline / carriage return.
    pub(crate) raw: String,
}

impl Document {
    /// Look up a frontmatter value by exact key; the last duplicate wins.
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.frontmatter
            .iter()
            .rev()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    }

    /// Look up the first present key among `keys` (used for kebab/snake aliases).
    pub(crate) fn get_any(&self, keys: &[&str]) -> Option<&str> {
        keys.iter().find_map(|key| self.get(key))
    }

    /// Look up the last one-level map declared under `key`.
    pub(crate) fn get_map(&self, key: &str) -> Option<&[(String, String)]> {
        self.maps
            .iter()
            .rev()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, entries)| entries.as_slice())
    }

    /// Look up the last indented map block declared under `key`.
    pub(crate) fn get_block(&self, key: &str) -> Option<&MapBlock> {
        self.blocks.iter().rev().find(|block| block.key == key)
    }

    /// Look up any non-empty inline value for `key` (ignoring empty values that
    /// opened a map), used to detect an ambiguous duplicate `tools` field.
    pub(crate) fn any_inline_value(&self, key: &str) -> Option<&str> {
        self.frontmatter
            .iter()
            .rev()
            .find(|(candidate, value)| candidate == key && !value.trim().is_empty())
            .map(|(_, value)| value.as_str())
    }
}

/// Parse a Markdown document with optional simple `---` frontmatter.
pub(crate) fn parse(source: &str) -> Result<Document, String> {
    parse_document(source, false)
}

/// Agent prompt blocks are instructions, not single-line display metadata.
/// Other Markdown readers retain their own existing frontmatter dialect.
pub(crate) fn parse_agent(source: &str) -> Result<Document, String> {
    parse_document(source, true)
}

fn parse_document(source: &str, agent: bool) -> Result<Document, String> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);

    let Some(newline) = source.find('\n') else {
        return Ok(Document {
            frontmatter: Vec::new(),
            maps: Vec::new(),
            blocks: Vec::new(),
            body: source.trim().to_owned(),
        });
    };
    let first_line = &source[..newline];
    if first_line.trim_end() != "---" {
        return Ok(Document {
            frontmatter: Vec::new(),
            maps: Vec::new(),
            blocks: Vec::new(),
            body: source.trim().to_owned(),
        });
    }

    let rest = &source[newline + 1..];
    let mut consumed = 0usize;
    let mut closing = None;
    for line in rest.split_inclusive('\n') {
        let content_line = line.trim_end_matches(['\r', '\n']);
        if content_line.trim_end() == "---" {
            closing = Some((consumed, consumed + line.len()));
            break;
        }
        consumed += line.len();
    }
    let Some((frontmatter_end, body_start)) = closing else {
        return Err(
            "unterminated frontmatter: expected a closing `---` line at the start of the file"
                .to_owned(),
        );
    };

    let frontmatter_source = &rest[..frontmatter_end];
    let body = rest[body_start..].trim().to_owned();
    let mut frontmatter = Vec::new();
    let mut maps: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut blocks: Vec<MapBlock> = Vec::new();
    // Index into `maps` of the map currently accepting indented entries.
    let mut current_map: Option<usize> = None;
    // Index into `blocks` of the block currently accepting indented lines.
    let mut current_block: Option<usize> = None;
    let mut lines = frontmatter_source.lines().enumerate().peekable();
    while let Some((index, raw_line)) = lines.next() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let indented = raw_line.len() != raw_line.trim_start().len();
        if indented {
            let Some(map_index) = current_map else {
                return Err(format!(
                    "frontmatter line {}: unexpected indented line `{line}`",
                    index + 1
                ));
            };
            let Some((nested_key, nested_value)) = split_mapping_line(line) else {
                return Err(format!(
                    "frontmatter line {}: expected `key: value`, found `{line}`",
                    index + 1
                ));
            };
            let nested_key = nested_key.trim();
            if nested_key.is_empty() {
                return Err(format!(
                    "frontmatter line {}: empty map key `{line}`",
                    index + 1
                ));
            }
            let value = parse_value(nested_value.trim())
                .map_err(|message| format!("frontmatter `{nested_key}`: {message}"))?;
            let indent = raw_line.len() - raw_line.trim_start().len();
            let unquoted = unquote_key(nested_key);
            if let Some(block_index) = current_block {
                if let Some(block) = blocks.get_mut(block_index) {
                    block.lines.push(MapBlockLine {
                        key: unquoted,
                        value: value.clone(),
                        indent,
                        raw: raw_line.trim_end_matches('\r').to_owned(),
                    });
                }
            }
            if let Some((_, entries)) = maps.get_mut(map_index) {
                entries.push((nested_key.to_owned(), value));
            }
            continue;
        }
        current_map = None;
        current_block = None;
        let Some((key, raw_value)) = line.split_once(':') else {
            return Err(format!(
                "frontmatter line {}: expected `key: value`, found `{line}`",
                index + 1
            ));
        };
        let key = key.trim();
        if key.split('.').any(|part| {
            part.is_empty()
                || !part.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
                })
        }) {
            return Err(format!(
                "frontmatter line {}: invalid key `{key}`",
                index + 1
            ));
        }
        let raw_value = raw_value.trim();
        let value = if agent && matches!(key, "system" | "prompt") {
            parse_prompt(raw_value, &mut lines)
        } else {
            parse_field(key, raw_value, &mut lines)
        }
        .map_err(|message| format!("frontmatter `{key}`: {message}"))?;
        if value.is_empty() && raw_value.is_empty() {
            // `key:` with nothing after it opens a one-level map; indented
            // lines that follow belong to it (possibly none).
            maps.push((key.to_owned(), Vec::new()));
            current_map = Some(maps.len() - 1);
            blocks.push(MapBlock {
                key: key.to_owned(),
                lines: Vec::new(),
            });
            current_block = Some(blocks.len() - 1);
        }
        frontmatter.push((key.to_owned(), value));
    }

    Ok(Document {
        frontmatter,
        maps,
        blocks,
        body,
    })
}

fn parse_prompt<'a>(
    value: &str,
    lines: &mut std::iter::Peekable<impl Iterator<Item = (usize, &'a str)>>,
) -> Result<String, String> {
    let Some(mut indent) = block_indent(value) else {
        return parse_field("prompt", value, lines);
    };
    let folded = value.starts_with('>');
    let mut text = String::new();
    let mut blanks = 0;
    let mut previous_indented = false;
    while let Some((number, part)) =
        lines.next_if(|(_, part)| part.trim().is_empty() || part.starts_with([' ', '\t']))
    {
        if part.trim().is_empty() {
            blanks += 1;
            continue;
        }
        let depth = part.len() - part.trim_start_matches(' ').len();
        if indent == 0 {
            indent = depth;
        }
        if indent == 0 || depth < indent {
            return Err(format!(
                "line {}: insufficient prompt indentation",
                number + 1
            ));
        }
        let indented = depth > indent;
        if !text.is_empty() {
            // Fold only adjacent ordinary lines. Preserve the structure of
            // indented examples, literal text and paragraph boundaries.
            if folded && !indented && !previous_indented {
                if blanks == 0 {
                    text.push(' ');
                }
            } else {
                text.push('\n');
            }
            for _ in 0..blanks {
                text.push('\n');
            }
        }
        text.push_str(&part[indent..]);
        blanks = 0;
        previous_indented = indented;
    }
    Ok(text)
}

fn parse_field<'a>(
    key: &str,
    value: &str,
    lines: &mut std::iter::Peekable<impl Iterator<Item = (usize, &'a str)>>,
) -> Result<String, String> {
    if !prose_key(key) {
        return parse_value(value);
    }
    if tagged_prose(value) {
        return Ok(value.to_owned());
    }
    let Some(mut required) = block_indent(value) else {
        return parse_value(value);
    };
    // A line that looks like a setting inside a prose block is
    // text. Never pass it through the map or policy parser.
    let mut text = String::new();
    while let Some((number, part)) =
        lines.next_if(|(_, part)| part.trim().is_empty() || part.starts_with([' ', '\t']))
    {
        let content = part.trim();
        if content.is_empty() {
            continue;
        }
        let depth = part.len() - part.trim_start().len();
        if required == 0 {
            required = depth;
        }
        if depth < required {
            return Err(format!("line {}: insufficient indentation", number + 1));
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(content);
    }
    Ok(text)
}

/// Only display text and descriptive metadata can use prose repair. A
/// structured field such as `tools`, `model` or `permission` stays strict.
fn prose_key(key: &str) -> bool {
    matches!(
        key,
        "name"
            | "description"
            | "argument-hint"
            | "argument_hint"
            | "prompt"
            | "summary"
            | "note"
            | "hint"
            | "owner"
            | "title"
    )
}

/// A single balanced label followed by separate prose. A bare collection,
/// collection plus comment, nested collection or mapping remains an error.
fn tagged_prose(value: &str) -> bool {
    let (open, close) = match value.as_bytes().first() {
        Some(b'[') => ('[', ']'),
        Some(b'{') => ('{', '}'),
        _ => return false,
    };
    let Some((label, rest)) = value[1..].split_once(close) else {
        return false;
    };
    let label = label.trim();
    !label.is_empty()
        && !label.starts_with(['\'', '&', '*', '!'])
        && !label.contains(['[', ']', '{', '}', ',', '"', '#'])
        && (open == '[' || !label.contains(':'))
        && rest.starts_with(char::is_whitespace)
        && !rest.trim_start().starts_with(['#', ']', '}', ','])
        && !rest.trim().is_empty()
}

/// Recognize a literal or folded header with an optional chomping marker,
/// indentation digit and trailing comment. Zero means infer indentation.
fn block_indent(value: &str) -> Option<usize> {
    let suffix = value.strip_prefix(['|', '>'])?;
    let markers = match suffix.split_once(char::is_whitespace) {
        Some((markers, comment)) if comment.trim_start().starts_with('#') => markers,
        Some(_) => return None,
        None => suffix,
    };
    match markers.as_bytes() {
        [] | [b'+' | b'-'] => Some(0),
        [digit] | [digit, b'+' | b'-'] | [b'+' | b'-', digit]
            if digit.is_ascii_digit() && *digit != b'0' =>
        {
            Some(usize::from(*digit - b'0'))
        }
        _ => None,
    }
}

/// Split one indented `key: value` line.
///
/// A quoted key (`"git *": allow`, `"https://*": allow`) is scanned to its
/// closing quote so `:` inside the key is not treated as the separator; the
/// returned key keeps its quotes (callers unquote it). An unquoted key is split
/// at the first colon followed by whitespace or end of line (so a bare
/// `https://*: allow` pattern key still works), falling back to the first colon
/// for tight `key:value` lines like the rest of this minimal parser.
fn split_mapping_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let mut characters = trimmed.chars();
    let first = characters.next()?;
    if first == '"' || first == '\'' {
        let mut escaped = false;
        for (offset, character) in trimmed.char_indices().skip(1) {
            if first == '"' && escaped {
                escaped = false;
                continue;
            }
            if first == '"' && character == '\\' {
                escaped = true;
                continue;
            }
            if character != first {
                continue;
            }
            let key_end = offset + character.len_utf8();
            let after = trimmed[key_end..].trim_start();
            return after
                .strip_prefix(':')
                .map(|rest| (&trimmed[..key_end], rest.trim()));
        }
        return None;
    }
    let mut fallback: Option<usize> = None;
    for (offset, character) in trimmed.char_indices() {
        if character != ':' {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(offset);
        }
        let rest = &trimmed[offset + 1..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some((&trimmed[..offset], rest.trim()));
        }
    }
    fallback.map(|offset| (&trimmed[..offset], trimmed[offset + 1..].trim()))
}

/// Remove surrounding quotes from a map key and decode escapes using the same
/// rules as values (`"git *"` → `git *`, `'it''s'` → `it's`).
pub(crate) fn unquote_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        return parse_value(trimmed).unwrap_or_else(|_| trimmed.to_owned());
    }
    trimmed.to_owned()
}

fn parse_value(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    if let Some(inner) = value.strip_prefix('"') {
        let Some(inner) = inner.strip_suffix('"') else {
            return Err("unterminated double-quoted value".to_owned());
        };
        return unescape_double_quoted(inner);
    }
    if let Some(inner) = value.strip_prefix('\'') {
        let Some(inner) = inner.strip_suffix('\'') else {
            return Err("unterminated single-quoted value".to_owned());
        };
        return Ok(inner.replace("''", "'"));
    }
    match value.chars().next() {
        Some('[' | '{') => Err(
            "nested collections are not supported in simple frontmatter; use a flat `key: value` line"
                .to_owned(),
        ),
        _ => Ok(value.to_owned()),
    }
}

fn unescape_double_quoted(inner: &str) -> Result<String, String> {
    let mut output = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        let Some(escaped) = characters.next() else {
            return Err("trailing escape in double-quoted value".to_owned());
        };
        match escaped {
            'n' => output.push('\n'),
            't' => output.push('\t'),
            'r' => output.push('\r'),
            '"' => output.push('"'),
            '\\' => output.push('\\'),
            other => {
                return Err(format!(
                    "unsupported escape `\\{other}` in double-quoted value"
                ))
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_frontmatter_and_trims_body() {
        let document =
            parse("---\ndescription: Review code\nargument-hint: \"<file>\"\n---\n\nBody line\n")
                .expect("parse document");
        assert_eq!(document.get("description"), Some("Review code"));
        assert_eq!(document.get("argument-hint"), Some("<file>"));
        assert_eq!(document.body, "Body line");
    }

    #[test]
    fn no_frontmatter_uses_whole_content() {
        let document = parse("\nJust a body\n").expect("parse document");
        assert!(document.frontmatter.is_empty());
        assert_eq!(document.body, "Just a body");
    }

    #[test]
    fn rejects_unterminated_and_malformed_frontmatter() {
        assert!(parse("---\ndescription: x\n").is_err());
        let error = parse("---\nnot a key value\n---\nbody").expect_err("malformed line");
        assert!(error.contains("expected `key: value`"));
        let error = parse("---\ndescription: \"unterminated\n---\nbody").expect_err("bad quote");
        assert!(error.contains("unterminated double-quoted value"));
    }

    #[test]
    fn parses_quotes_and_escapes() {
        let document = parse("---\na: \"line\\nnext\"\nb: 'it''s'\nc: plain: value\nd:\n---\nbody")
            .expect("parse document");
        assert_eq!(document.get("a"), Some("line\nnext"));
        assert_eq!(document.get("b"), Some("it's"));
        assert_eq!(document.get("c"), Some("plain: value"));
        assert_eq!(document.get("d"), Some(""));
    }

    #[test]
    fn crlf_and_bom_are_accepted() {
        let document =
            parse("\u{feff}---\r\ndescription: x\r\n---\r\nbody\r\n").expect("parse crlf document");
        assert_eq!(document.get("description"), Some("x"));
        assert_eq!(document.body, "body");
    }

    #[test]
    fn last_duplicate_wins() {
        let document = parse("---\nname: one\nname: two\n---\nbody").expect("parse document");
        assert_eq!(document.get("name"), Some("two"));
    }

    #[test]
    fn parses_one_level_maps_and_flattens_deeper_nesting() {
        let document = parse(
            "---\ndescription: Review\ntools:\n  read: true\n  write: false\npermission:\n  edit: deny\n  bash:\n    \"git *\": ask\n---\nBody",
        )
        .expect("parse map document");
        assert_eq!(document.get("description"), Some("Review"));
        assert_eq!(
            document.get_map("tools"),
            Some(
                &[
                    ("read".to_owned(), "true".to_owned()),
                    ("write".to_owned(), "false".to_owned()),
                ][..]
            )
        );
        let permission = document.get_map("permission").expect("permission map");
        assert!(permission.contains(&("edit".to_owned(), "deny".to_owned())));
        assert!(permission.contains(&("bash".to_owned(), String::new())));
        assert!(permission.contains(&("\"git *\"".to_owned(), "ask".to_owned())));
        assert_eq!(document.body, "Body");
    }

    #[test]
    fn rejects_indented_lines_without_a_parent_map() {
        let error = parse("---\n  read: true\n---\nbody").expect_err("orphan indented line");
        assert!(error.contains("unexpected indented line"));
    }

    #[test]
    fn map_blocks_keep_nesting_and_unquote_pattern_keys() {
        let document = parse(
            "---\npermission:\n  edit: deny\n  bash:\n    \"git *\": allow\n    \"https://*\": ask\n    '*': deny\n  webfetch: allow\n---\nBody",
        )
        .expect("parse permission block");
        let block = document.get_block("permission").expect("permission block");
        let summary: Vec<(&str, &str, usize)> = block
            .lines
            .iter()
            .map(|line| (line.key.as_str(), line.value.as_str(), line.indent))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("edit", "deny", 2),
                ("bash", "", 2),
                ("git *", "allow", 4),
                ("https://*", "ask", 4),
                ("*", "deny", 4),
                ("webfetch", "allow", 2),
            ]
        );
        assert_eq!(block.lines[2].raw, "    \"git *\": allow");
        assert_eq!(block.lines[3].key, "https://*");
        // The flattened one-level map still exists for existing consumers.
        let flattened = document.get_map("permission").expect("flattened map");
        assert!(flattened.contains(&("\"git *\"".to_owned(), "allow".to_owned())));
        assert!(flattened.contains(&("webfetch".to_owned(), "allow".to_owned())));
    }

    #[test]
    fn unquoted_pattern_keys_with_colons_and_tight_values_parse() {
        let document = parse(
            "---\npermission:\n  webfetch:\n    https://docs.rs/*: allow\n  edit:deny\n---\nBody",
        )
        .expect("parse pattern keys");
        let block = document.get_block("permission").expect("permission block");
        let summary: Vec<(&str, &str)> = block
            .lines
            .iter()
            .map(|line| (line.key.as_str(), line.value.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("webfetch", ""),
                ("https://docs.rs/*", "allow"),
                ("edit", "deny"),
            ]
        );
    }

    #[test]
    fn dotted_and_dashed_keys_are_literal_metadata_not_nested_permissions() {
        let document=parse("---\nargument-hint: file: path\ncustom.label-en: issue: 12\npermission.shell: allow\n---\nBody").unwrap();
        assert_eq!(document.get("argument-hint"), Some("file: path"));
        assert_eq!(document.get("custom.label-en"), Some("issue: 12"));
        assert_eq!(document.get("permission.shell"), Some("allow"));
        assert_eq!(document.get("permission"), None);
        assert!(document.maps.is_empty());
        for key in [
            ".",
            "..",
            ".leading",
            "trailing.",
            "bad..key",
            "bad key",
            "name/other",
        ] {
            assert!(
                parse(&format!("---\n{key}: value\n---\n")).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn top_level_colon_values_still_use_the_first_colon() {
        let document = parse("---\ndescription: a: b: c\n---\nbody").expect("parse");
        assert_eq!(document.get("description"), Some("a: b: c"));
    }
}
