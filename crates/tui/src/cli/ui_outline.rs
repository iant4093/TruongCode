//! Offline authoring tools for inert assistant UI previews. No workspace,
//! provider, transcript, or configuration needs to be opened to run them.
use std::io::{self, Read, Write};
use std::path::Path;

const MAX_NOTE: usize = 1024 * 1024;
const MAX_OUTLINE: usize = 64 * 1024;
const MAX_LINE: usize = 2048;
const MAX_ISSUES: usize = 32;

// Keep this catalog aligned with uiOutline.ts. Both validators exercise
// tests/cassettes/ui/outlines.json, including nested callouts and Unicode.
const GUIDE: &[(&str, &str, &str)] = &[
    (
        "row",
        "Arrange alternatives horizontally where space permits.",
        "row\n  box New\n  arrow\n  box Ready",
    ),
    (
        "col",
        "Stack the parts of one column.",
        "row\n  col\n    title Next\n    text Review the patch",
    ),
    (
        "box",
        "Group related details in a titled panel.",
        "box Index\n  item {done} Updated",
    ),
    (
        "screen",
        "Show a desktop window.",
        "screen Display\n  toggle {on} Wrap long lines",
    ),
    (
        "phone",
        "Show a compact mobile layout.",
        "phone Messages\n  from Alex\n  say Alex: Ready to review?",
    ),
    (
        "arrow",
        "Connect two steps.",
        "row\n  box Draft\n  arrow\n  box Approved",
    ),
    ("title", "Name a section.", "title Downloads"),
    (
        "text",
        "Show a short line of plain text.",
        "text The local branch is up to date.",
    ),
    (
        "item",
        "Show a status with an optional detail.",
        "item {working} Indexing · 63 files",
    ),
    (
        "kv",
        "Separate a label and value with a colon.",
        "kv Build: {done} Passed · 4 minutes",
    ),
    (
        "say",
        "Add a speaker, optional delivery tag, and message.",
        "say You {voice}: Run the checks.",
    ),
    (
        "tools",
        "List tools below a chat message.",
        "say Alex: Checked the patch.\n  tools read, grep",
    ),
    (
        "from",
        "Name the contact in a phone mockup.",
        "phone\n  from Ada",
    ),
    (
        "toggle",
        "Sketch an on or off switch.",
        "toggle {off} Record history",
    ),
    (
        "button",
        "Label a visual button. Use {primary} for emphasis.",
        "button {primary} Continue",
    ),
    (
        "field",
        "Show a field with optional placeholder text.",
        "field Search by name",
    ),
    (
        "chips",
        "Draw a comma-separated set of tags.",
        "chips Rust, tests, docs",
    ),
    (
        "rule",
        "Divide sections.",
        "title Source\nrule\ntext Local checkout",
    ),
];
fn print_guide(mut out: impl Write, name: Option<&str>) -> io::Result<()> {
    if name.is_none() {
        writeln!(out,"---\nname: ui-mockup\ndescription: Show small, static interface sketches and comparisons in TruongCode replies.\n---\n\n# UI mockups\n")?;
        writeln!(out,"Use a fenced ui block in an assistant reply. Everything inside is a non-interactive illustration. Write labels as plain text. Keep instructions or links outside the block.\n")?;
        writeln!(out,"Start at the left edge. Use two spaces per level. Only row, col, box, screen and phone hold other parts. A say line may also contain tools. Limit each sketch to 120 parts, four nested frames, 32 words per line, 2 KiB per line and 64 KiB total.\n")?;
        writeln!(out,"Status tags include {{done}}, {{risk}}, {{proposal}}, {{working}} and {{accent}}. Use a middle dot between spaces to add a detail. Check a reply with opencode-rs --check-ui FILE or pass - to read stdin.\n")?;
    }
    for (part, about, example) in GUIDE {
        if name.is_none_or(|input| input == *part) {
            writeln!(out, "## {part}\n\n{about}\n\n~~~ui\n{example}\n~~~\n")?;
        }
    }
    Ok(())
}

pub(super) fn guide(name: Option<&str>) -> i32 {
    if name.is_some_and(|n| !known(n)) {
        eprintln!("Unknown UI part. Run --ui-skill to list the supported names.");
        return 1;
    }
    match print_guide(io::stdout().lock(), name) {
        Ok(()) => 0,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(_) => {
            eprintln!("Could not write the UI guide.");
            1
        }
    }
}

#[derive(Debug)]
struct Issue {
    line: usize,
    why: String,
}

fn report(issues: &mut Vec<Issue>, line: usize, why: impl Into<String>) {
    if issues.len() < MAX_ISSUES {
        issues.push(Issue {
            line,
            why: why.into(),
        });
    }
}

fn known(part: &str) -> bool {
    GUIDE.iter().any(|(name, _, _)| part == *name)
}

/// One-letter spelling suggestions only. Bound both work and output and
/// never reflect any part of the input in a terminal diagnostic.
fn unknown(part: &str) -> String {
    let similar = |name: &str| {
        if !part.is_ascii() || part.len().abs_diff(name.len()) > 1 {
            return false;
        }
        let (long, short) = if part.len() > name.len() {
            (part, name)
        } else {
            (name, part)
        };
        let first = long
            .bytes()
            .zip(short.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        if first == long.len() {
            return true;
        }
        long[first + 1..] == short[first + usize::from(long.len() == short.len())..]
    };
    match GUIDE.iter().find(|(name, _, _)| similar(name)) {
        Some((name, _, _)) => format!("Unknown UI part. Did you mean {name}?"),
        None => "Unknown UI part. See --ui-skill for the supported names.".into(),
    }
}

fn tone(text: &str) -> (&str, &str) {
    if let Some((tag, rest)) = text.strip_prefix('{').and_then(|s| s.split_once('}')) {
        if tag.len() <= 32 && !tag.trim().is_empty() && !tag.contains('{') {
            return (tag.trim(), rest.trim_start());
        }
    }
    ("", text)
}

fn check_label(kind: &str, body: &str) -> Result<(), &'static str> {
    let (key, value) = match kind {
        "kv" => body.split_once(':').ok_or("Use kv Label: value.")?,
        "say" => body
            .split_once(": ")
            .or_else(|| body.strip_suffix(':').map(|s| (s, "")))
            .ok_or("Add a speaker with say Name: message.")?,
        _ => ("", body),
    };
    let mut key = key.trim();
    if kind == "say" {
        if let Some(start) = key.find('{') {
            let (how, rest) = tone(&key[start..]);
            if how.is_empty() || !rest.is_empty() {
                return Err("Use say Name {delivery}: message.");
            }
            key = key[..start].trim_end();
        }
        if key.is_empty() {
            return Err("Add a speaker after say.");
        }
    }
    let value = value.trim_start();
    let (tag, words, detail) = if matches!(kind, "tools" | "chips" | "say") {
        ("", value, "")
    } else {
        let (tag, rest) = tone(value);
        let (words, detail) = rest.split_once(" · ").unwrap_or((rest, ""));
        (tag, words.trim_end(), detail.trim_start())
    };
    match kind {
        "toggle" if !matches!(tag, "on" | "off") => {
            return Err("Use toggle {on} or toggle {off} with a label.")
        }
        "kv" if key.is_empty() || words.is_empty() => return Err("Use kv Label: value."),
        "arrow" | "rule" if !body.is_empty() => {
            return Err("Leave arrow and rule lines unlabeled.")
        }
        "title" | "text" | "item" | "tools" | "from" | "chips" if words.is_empty() => {
            return Err("Add a label to this part.")
        }
        _ => {}
    }
    if [key, words, detail]
        .iter()
        .map(|t| t.split_whitespace().count())
        .sum::<usize>()
        > 32
    {
        return Err("Keep a line to 32 words or fewer.");
    }
    Ok(())
}

fn check_outline(source: &str, first: usize, issues: &mut Vec<Issue>) {
    if source.len() > MAX_OUTLINE {
        report(issues, first, "Keep a UI outline under 64 KiB.");
        return;
    }
    let mut count = 0;
    let mut stack: Vec<&str> = Vec::new();
    for (offset, raw) in source.lines().enumerate() {
        if issues.len() >= MAX_ISSUES {
            return;
        }
        let line = first + offset;
        if raw.len() > MAX_LINE {
            report(issues, line, "Keep a UI line to 2 KiB or less.");
            continue;
        }
        if raw.chars().any(|c| c.is_control()||matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')){
            report(issues,line,"Use spaces for indentation and remove control characters.");continue;
        }
        let text = raw.trim();
        if text.is_empty() {
            continue;
        }
        count += 1;
        if count > 120 {
            report(
                issues,
                line,
                "Split the sketch into groups of at most 120 parts.",
            );
            break;
        }
        let indent = raw.len() - raw.trim_start().len();
        let level = indent / 2;
        if !indent.is_multiple_of(2)
            || level > stack.len()
            || !raw.as_bytes()[..indent].iter().all(|&c| c == b' ')
        {
            report(
                issues,
                line,
                "Indent by two spaces per level, beginning at the left edge.",
            );
            continue;
        }
        let (kind, rest) = text.split_once(' ').unwrap_or((text, ""));
        stack.truncate(level);
        if !known(kind) {
            report(issues, line, unknown(kind));
            continue;
        }
        match stack.last().copied() {
            None | Some("row" | "col" | "box" | "phone" | "screen") => {}
            Some("say") if kind == "tools" => {}
            Some("say") => report(issues, line, "Only tools belongs beneath a chat message."),
            Some(_) => report(
                issues,
                line,
                "This part cannot have children. Put the group in a box.",
            ),
        }
        if level >= 4 && matches!(kind, "row" | "col" | "screen" | "box" | "phone") {
            report(issues, line, "Limit nested layout frames to four.");
        }
        if let Err(why) = check_label(kind, rest.trim_start()) {
            report(issues, line, why);
        }
        stack.push(kind);
    }
    if count == 0 && issues.len() < MAX_ISSUES {
        report(issues, first, "Add at least one UI part.");
    }
}

struct Fence {
    marker: u8,
    length: usize,
    indent: usize,
    first: usize,
    ui: bool,
}

impl Fence {
    fn open(line: &str, first: usize) -> Option<Self> {
        let tail = line.trim_start_matches(' ');
        let indent = line.len() - tail.len();
        let marker = *tail.as_bytes().first()?;
        if indent > 3 || !matches!(marker, 96 | b'~') {
            return None;
        }
        let length = tail.as_bytes().iter().take_while(|&&c| c == marker).count();
        let language = tail[length..].trim();
        if length < 3 || (marker == 96 && language.as_bytes().contains(&96)) {
            return None;
        }
        Some(Self {
            marker,
            length,
            indent,
            first,
            ui: language == "ui",
        })
    }
    fn closes(&self, line: &str) -> bool {
        let tail = line.trim_start_matches(' ');
        let ending = tail.trim_end_matches([' ', '\t']);
        line.len() - tail.len() <= 3
            && ending.len() >= self.length
            && ending.as_bytes().iter().all(|&c| c == self.marker)
    }
}

/// A fenced example inside an unrelated code block must remain literal.
fn validate(input: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut current: Option<Fence> = None;
    let mut body = String::new();
    let mut found = false;
    for (offset, line) in input.lines().enumerate() {
        if issues.len() >= MAX_ISSUES {
            break;
        }
        let Some(f) = current.as_ref() else {
            current = Fence::open(line, offset + 1);
            found |= current.as_ref().is_some_and(|f| f.ui);
            continue;
        };
        if f.closes(line) {
            if f.ui {
                check_outline(&body, f.first + 1, &mut issues);
                body.clear();
            }
            current = None;
        } else if f.ui {
            if offset > f.first {
                body.push('\n');
            }
            let skip = line
                .bytes()
                .take(f.indent)
                .take_while(|&b| b == b' ')
                .count();
            body.push_str(&line[skip..]);
        }
    }
    if let Some(f) = current.filter(|f| f.ui) {
        report(
            &mut issues,
            f.first,
            "Close the UI fence with its matching delimiter.",
        );
    } else if !found {
        check_outline(input, 1, &mut issues);
    }
    issues
}

fn read(mut source: impl Read) -> Result<String, &'static str> {
    let mut bytes = Vec::new();
    Read::by_ref(&mut source)
        .take((MAX_NOTE + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the UI input.")?;
    if bytes.len() > MAX_NOTE {
        return Err("Limit UI input to 1 MiB.");
    }
    String::from_utf8(bytes).map_err(|_| "UI input must be UTF-8.")
}

fn load(path: &Path) -> Result<String, &'static str> {
    if path == Path::new("-") {
        return read(io::stdin().lock());
    }
    if !path.is_file() {
        return Err("Provide an existing regular file or - for stdin.");
    }
    let file = std::fs::File::open(path).map_err(|_| "Could not open the UI file.")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("UI input must be a regular file.");
    }
    read(file)
}

pub(super) fn check(path: &Path) -> i32 {
    let input = match load(path) {
        Ok(s) => s,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let issues = validate(&input);
    if issues.is_empty() {
        return 0;
    }
    let mut out = io::stdout().lock();
    for issue in issues {
        if writeln!(out, "line {}: {}", issue.line, issue.why).is_err() {
            break;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_and_cli_agree_on_all_ui_examples_and_error_lines() {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            source: String,
            error: usize,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../../../tests/cassettes/ui/outlines.json"))
                .unwrap();
        for case in cases {
            let issues = validate(&case.source);
            assert_eq!(
                issues.first().map_or(0, |i| i.line),
                case.error,
                "{} {issues:?}",
                case.name
            );
        }
        assert!(validate(crate::runtime::MOCKUP_HINT).is_empty());
        for (_, _, example) in GUIDE {
            assert!(validate(example).is_empty(), "{example}");
        }
        let mut doc = Vec::new();
        print_guide(&mut doc, None).unwrap();
        assert!(validate(std::str::from_utf8(&doc).unwrap()).is_empty());
    }
    #[test]
    fn ui_markdown_handles_mixed_fences_indentation_and_human_line_numbers() {
        let doc =
            "Intro\n~~~~js\n~~~ui\nunknown\n~~~\n~~~~\n   ~~~ui\n   box\n     text Hi\n   ~~~\n";
        assert!(validate(doc).is_empty());
        let ticks = char::from(96).to_string().repeat(3);
        let issues = validate(&format!(
            "{doc}\n{ticks}ui\nbox\n  togle {{on}} Foo\n{ticks}\n~~~ui\nbox\n"
        ));
        assert_eq!(issues.iter().map(|i| i.line).collect::<Vec<_>>(), [14, 16]);
        assert!(issues[0].why.contains("toggle"));
        assert!(issues[1].why.contains("Close"));
    }
    #[test]
    fn ui_limits_are_bounded_by_bytes_parts_and_words() {
        assert!(validate(&"rule\n".repeat(120)).is_empty());
        assert_eq!(validate(&"rule\n".repeat(121))[0].line, 121);
        let line = format!("text {}", "界".repeat(681));
        assert_eq!(line.len(), MAX_LINE);
        assert!(validate(&line).is_empty());
        assert!(!validate(&format!("{line}A")).is_empty());
        assert!(!validate(&format!("{line}\n").repeat(33)).is_empty());
        assert!(validate(&format!("text {}", "😀 ".repeat(32))).is_empty());
        assert!(!validate(&format!("text {}", "😀 ".repeat(33))).is_empty());
        assert_eq!(validate(&"bad\n".repeat(5000)).len(), MAX_ISSUES);
        assert!(read(std::io::repeat(b'x')).is_err());
        assert!(read(&[255_u8][..]).is_err());
    }
}
