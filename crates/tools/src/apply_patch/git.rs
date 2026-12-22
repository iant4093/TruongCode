//! Git metadata belongs to exactly one section. A rename authorizes a
//! second path, so require agreement between all spellings and reject
//! incomplete or unsupported sections before authorizing any operations.
use super::{classify_headers, malformed, strip_cr, Body, FileAction, FilePatch, ToolError};

fn invalid_name() -> ToolError {
    malformed("invalid or ambiguous Git path".into())
}

// Git core.quotePath escapes UTF-8 as octal bytes. Never interpret a
// control, encoded separator or backslash as part of another path.
fn quoted(raw: &str) -> Result<(String, &str), ToolError> {
    let bytes = raw.as_bytes();
    let mut at = 1;
    let mut out = Vec::new();
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        match byte {
            b'"' => {
                return Ok((
                    String::from_utf8(out).map_err(|_| invalid_name())?,
                    &raw[at..],
                ))
            }
            b'\\' => match bytes.get(at) {
                Some(b'"') => {
                    out.push(b'"');
                    at += 1;
                }
                Some(b'2'..=b'3') => {
                    let digits = bytes.get(at..at + 3).ok_or_else(invalid_name)?;
                    if !digits.iter().all(|n| matches!(n, b'0'..=b'7')) {
                        return Err(invalid_name());
                    }
                    out.push((digits[0] - b'0') * 64 + (digits[1] - b'0') * 8 + (digits[2] - b'0'));
                    at += 3;
                }
                _ => return Err(invalid_name()),
            },
            _ => out.push(byte),
        }
    }
    Err(invalid_name())
}

fn name(raw: &str) -> Result<String, ToolError> {
    let path = if raw.starts_with('"') {
        let (path, rest) = quoted(raw)?;
        if !rest.is_empty() {
            return Err(invalid_name());
        }
        path
    } else {
        raw.to_owned()
    };
    if path.trim().is_empty() || path.contains(char::is_control) {
        return Err(invalid_name());
    }
    Ok(path)
}

fn timestamp(stamp: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some(prefix) = stamp.get(..19) else {
        return false;
    };
    if !prefix
        .bytes()
        .zip(b"0000-00-00 00:00:00")
        .all(|(b, &format)| {
            if format == b'0' {
                b.is_ascii_digit()
            } else {
                b == format
            }
        })
    {
        return false;
    }
    let (fraction, zone) = stamp[19..]
        .split_once(' ')
        .map_or((&stamp[19..], None), |(f, z)| (f, Some(z)));
    (fraction.is_empty() || fraction.strip_prefix('.').is_some_and(digits))
        && zone.is_none_or(|z| z.len() == 5 && z.strip_prefix(['+', '-']).is_some_and(digits))
}

pub(super) fn file_name(raw: &str, prefix: &str) -> Result<String, ToolError> {
    // Git terminates an unquoted name containing spaces with a tab.
    // Traditional diff may append its timestamp after that delimiter.
    // Never silently rename a literal tab and suffix to its prefix.
    let raw = match raw.split_once('\t') {
        None => raw,
        Some((path, "")) => path,
        Some((path, stamp)) if timestamp(stamp) => path,
        Some(_) => return Err(invalid_name()),
    };
    let path = name(raw)?;
    if let Some(inner) = path.strip_prefix(prefix) {
        if inner.is_empty() || inner.starts_with('/') {
            return Err(invalid_name());
        }
        Ok(inner.to_owned())
    } else {
        Ok(path)
    }
}

// Spaces in unquoted Git names are literal. Check the pair against the
// independently supplied names instead of splitting on whitespace.
fn consume<'a>(input: &'a str, expected: &str) -> Option<&'a str> {
    if input.starts_with('"') {
        let (path, tail) = quoted(input).ok()?;
        (path == expected).then_some(tail)
    } else {
        input.strip_prefix(expected)
    }
}

fn matches_pair(input: &str, old: &str, new: &str) -> bool {
    consume(input, old)
        .and_then(|tail| tail.strip_prefix(' '))
        .and_then(|tail| consume(tail, new))
        == Some("")
}

#[derive(Default)]
pub(super) struct Headers<'a> {
    pair: Option<&'a str>,
    from: Option<String>,
    to: Option<String>,
    similarity: Option<u8>,
    file_mode: Option<FileAction>,
    index: bool,
}

impl<'a> Headers<'a> {
    pub(super) fn parse(lines: &[&'a str], index: &mut usize) -> Result<Self, ToolError> {
        let mut h = Self::default();
        let invalid = || malformed("incomplete or conflicting Git metadata".into());
        if let Some(pair) = strip_cr(lines[*index]).strip_prefix("diff --git ") {
            h.pair = Some(pair);
            *index += 1;
        }
        while let Some(&raw) = lines.get(*index) {
            let line = strip_cr(raw);
            if let Some(s) = line.strip_prefix("rename from ") {
                if h.pair.is_none() || h.from.is_some() || h.file_mode.is_some() {
                    return Err(invalid());
                }
                h.from = Some(name(s)?);
            } else if let Some(s) = line.strip_prefix("rename to ") {
                if h.from.is_none() || h.to.is_some() {
                    return Err(invalid());
                }
                h.to = Some(name(s)?);
            } else if let Some(s) = line.strip_prefix("similarity index ") {
                let value = s
                    .strip_suffix('%')
                    .and_then(|n| n.parse::<u8>().ok())
                    .filter(|n| *n <= 100)
                    .ok_or_else(invalid)?;
                if h.similarity.replace(value).is_some() {
                    return Err(invalid());
                }
            } else if let Some(s) = line.strip_prefix("index ") {
                let mut fields = s.split_whitespace();
                if h.index
                    || !fields.next().is_some_and(|v| v.contains(".."))
                    || !matches!(fields.next(), None | Some("100644" | "100755"))
                    || fields.next().is_some()
                {
                    return Err(invalid());
                }
                h.index = true;
            } else if matches!(
                line,
                "new file mode 100644" | "deleted file mode 100644" | "deleted file mode 100755"
            ) {
                if h.from.is_some() || h.file_mode.is_some() {
                    return Err(invalid());
                }
                h.file_mode = Some(if line.starts_with("new ") {
                    FileAction::Create
                } else {
                    FileAction::Delete
                });
            } else if [
                "copy from ",
                "copy to ",
                "Binary files ",
                "GIT binary patch",
                "old mode ",
                "new mode ",
                "new file mode ",
                "deleted file mode ",
            ]
            .iter()
            .any(|p| line.starts_with(p))
            {
                return Err(malformed("unsupported binary, copy or mode change".into()));
            } else {
                break;
            }
            *index += 1;
        }
        if h.from.is_some() != h.to.is_some() || h.similarity.is_some() && h.from.is_none() {
            return Err(invalid());
        }
        Ok(h)
    }

    fn verify(&self, old: &str, new: &str) -> Result<(), ToolError> {
        if let Some(pair) = self.pair {
            if old.contains('\\')
                || new.contains('\\')
                || !matches_pair(pair, &format!("a/{old}"), &format!("b/{new}"))
                    && !matches_pair(pair, old, new)
            {
                return Err(malformed("Git paths disagree with the file headers".into()));
            }
        }
        Ok(())
    }

    pub(super) fn pure_move(self) -> Result<Option<FilePatch>, ToolError> {
        let (Some(from), Some(to)) = (&self.from, &self.to) else {
            return Ok(None);
        };
        if self.similarity != Some(100) || self.index {
            return Err(malformed(
                "a Git rename without hunks needs 100% similarity".into(),
            ));
        }
        let (from, to) = (from.clone(), to.clone());
        let (action, path, move_to) = self.resolve(from, to)?;
        Ok(Some(FilePatch {
            action,
            path,
            move_to,
            body: Body::Unified(Vec::new()),
        }))
    }

    pub(super) fn resolve(
        self,
        old: String,
        new: String,
    ) -> Result<(FileAction, String, Option<String>), ToolError> {
        if let (Some(from), Some(to)) = (&self.from, &self.to) {
            self.verify(from, to)?;
            if from != &old || to != &new || old == new || old == "/dev/null" || new == "/dev/null"
            {
                return Err(malformed("conflicting Git rename paths".into()));
            }
            return Ok((FileAction::Modify, old, Some(new)));
        }
        let (action, path) = classify_headers(&old, &new)?;
        if self.file_mode.is_some_and(|expected| expected != action) {
            return Err(malformed("Git file mode does not match the change".into()));
        }
        self.verify(&path, &path)?;
        Ok((action, path, None))
    }
}
