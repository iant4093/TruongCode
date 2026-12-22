//! Explicit import of model choices and summary preferences. This module
//! never discovers files, expands placeholders or registers integrations.
//! Every candidate must be a scalar recognized by the existing local catalog
//! or by the local summary settings. Files and credentials stay with the host.

use super::{strip_jsonc, OPENCODE_MCP_IMPORT_MAX_BYTES};
use opencode_core::{agent::CompactionBuffer, ModelCatalog};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, io::Read, path::Path};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value as Scalar};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("Choose a readable local OpenCode JSON or JSONC configuration file.")]
    Unreadable,
    #[error("The configuration exceeds 2 MiB.")]
    TooLarge,
    #[error("The selected file must contain a valid JSON or JSONC object.")]
    InvalidSource,
    #[error("Cannot safely update these preferences in the current global configuration.")]
    InvalidTarget,
    #[error("The reviewed settings changed. Review the file again.")]
    Changed,
    #[error("Choose one or more available preferences from this review, each only once.")]
    Selection,
}

// Advertise only local files. Windows network paths and device aliases
// may cause observable side effects even on a metadata lookup.
#[cfg(windows)]
fn local_disk(path: &Path) -> bool {
    use std::{
        os::windows::fs::MetadataExt,
        path::{Component, Prefix},
    };
    let mut parts = path.components();
    if !matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    if !parts.all(|part| match part {
        Component::Normal(name) => {
            let Some(name) = name.to_str() else {
                return false;
            };
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !name.contains([':', '\\', '/', '\0'])
                && !name.ends_with(['.', ' '])
                && !matches!(
                    stem.as_str(),
                    "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !stem
                    .strip_prefix("LPT")
                    .or_else(|| stem.strip_prefix("COM"))
                    .is_some_and(|n| {
                        matches!(
                            n,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
        }
        Component::RootDir | Component::CurDir | Component::ParentDir => true,
        _ => false,
    }) {
        return false;
    }
    let parents: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|p| p.file_name().is_some())
        .collect();
    parents.into_iter().rev().all(|p| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
    })
}

/// Read only the chosen file. Do not block on devices, pipes or a swapped
/// link, and enforce the byte budget even if the file grows after opening.
pub fn read_source(path: &Path) -> Result<Zeroizing<String>, ImportError> {
    if !path.is_absolute() {
        return Err(ImportError::Unreadable);
    }
    #[cfg(windows)]
    if !local_disk(path) {
        return Err(ImportError::Unreadable);
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| ImportError::Unreadable)?;
    if !meta.is_file() {
        return Err(ImportError::Unreadable);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| ImportError::Unreadable)?;
    let meta = file.metadata().map_err(|_| ImportError::Unreadable)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(ImportError::Unreadable);
        }
    }
    if !meta.is_file() {
        return Err(ImportError::Unreadable);
    }
    if meta.len() > OPENCODE_MCP_IMPORT_MAX_BYTES as u64 {
        return Err(ImportError::TooLarge);
    }
    let mut text = Zeroizing::new(String::new());
    file.take(OPENCODE_MCP_IMPORT_MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| ImportError::Unreadable)?;
    if text.len() > OPENCODE_MCP_IMPORT_MAX_BYTES {
        return Err(ImportError::TooLarge);
    }
    Ok(text)
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub key: &'static str,
    pub value: String,
    pub current: Option<String>,
    pub ready: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Review {
    choices: Vec<Choice>,
    pub skipped: usize,
    pub unchanged: usize,
    #[serde(skip)]
    source: [u8; 32],
    #[serde(skip)]
    previous: [u8; 32],
}

const ROLES: [(&str, &str); 6] = [
    ("build", "build_model"),
    ("plan", "plan_model"),
    ("explore", "explore_model"),
    ("general", "general_model"),
    ("title", "title_model"),
    ("compaction", "compaction_model"),
];

fn destination(key: &str) -> Option<(&'static [&'static str], Option<&'static str>)> {
    Some(match key {
        "default_model" => (&["default_model"], None),
        "title_model" => (&["title_model"], None),
        "build_model" => (&["agents", "build", "model"], None),
        "plan_model" => (&["agents", "plan", "model"], None),
        "general_model" => (&["agents", "general", "model"], None),
        "explore_model" => (&["agents", "explore", "model"], None),
        "compaction_model" => (&["agents", "compaction", "model"], None),
        "automatic" => (&["compaction", "auto"], Some("auto_compaction")),
        "background" => (&["compaction", "background"], Some("background_compaction")),
        "keep_tokens" => (&["compaction", "keep", "tokens"], None),
        "buffer" => (&["compaction", "buffer"], None),
        _ => return None,
    })
}

fn selection(input: &Value) -> Option<(&str, &str)> {
    match input {
        Value::String(value) => value.split_once('/'),
        Value::Object(obj) if obj.len() == 2 => Some((
            obj.get("providerID")?.as_str()?,
            obj.get("model")?.as_str()?,
        )),
        _ => None,
    }
}

fn display(provider: &str, model: &str) -> Option<String> {
    if provider.is_empty()
        || provider.contains('/')
        || model.is_empty()
        || provider.len() + model.len() >= 256
    {
        return None;
    }
    let valid = |c: u8| c.is_ascii_alphanumeric() || b"._:/+-".contains(&c);
    (provider.bytes().all(valid) && model.bytes().all(valid)).then(|| format!("{provider}/{model}"))
}

fn choice_value(
    key: &str,
    input: &Value,
    catalog: &ModelCatalog,
    available: &impl Fn(&str, &str) -> Option<bool>,
) -> Option<(String, bool)> {
    if key.ends_with("_model") {
        let (provider, id) = selection(input)?;
        let model = catalog.model(id)?;
        if provider != model.provider
            || model.retired_replacement.is_some()
            || catalog.provider(provider).is_none()
        {
            return None;
        }
        return Some((display(provider, id)?, available(provider, id)?));
    }
    let value = match key {
        "automatic" | "background" => input.as_bool()?.to_string(),
        "buffer" if input.is_string() => {
            let value = input.as_str()?;
            if value.len() > 24 {
                return None;
            }
            CompactionBuffer::percentage(value)?;
            value.to_owned()
        }
        "buffer" | "keep_tokens" => u32::try_from(input.as_u64()?).ok()?.to_string(),
        _ => return None,
    };
    Some((value, true))
}

fn current(
    key: &str,
    saved: &toml::Table,
    catalog: &ModelCatalog,
    available: &impl Fn(&str, &str) -> Option<bool>,
) -> Option<String> {
    let (path, legacy) = destination(key)?;
    let mut value = saved.get(path[0]);
    for component in &path[1..] {
        value = value.and_then(|item| item.get(*component));
    }
    if let Some(old) = legacy.and_then(|name| saved.get(name)) {
        if value.is_none() || old.as_bool() == Some(false) {
            value = Some(old);
        }
    }
    let value = value?;
    let known = || -> Option<String> {
        if key.ends_with("_model") {
            let model = catalog.model(value.as_str()?)?;
            available(&model.provider, &model.id)?;
            return display(&model.provider, &model.id);
        }
        let raw = serde_json::to_value(value).ok()?;
        Some(choice_value(key, &raw, catalog, available)?.0)
    };
    Some(known().unwrap_or_else(|| "(other)".into()))
}

impl Review {
    /// The host decides which catalog entries can be displayed and used.
    /// None hides a sensitive identifier, false marks a missing credential.
    pub fn parse(
        source: &str,
        previous: &str,
        catalog: &ModelCatalog,
        available: impl Fn(&str, &str) -> Option<bool>,
    ) -> Result<Self, ImportError> {
        if source.len() > OPENCODE_MCP_IMPORT_MAX_BYTES {
            return Err(ImportError::TooLarge);
        }
        let raw = Zeroizing::new(strip_jsonc(source).map_err(|_| ImportError::InvalidSource)?);
        let root: Value = serde_json::from_str(&raw).map_err(|_| ImportError::InvalidSource)?;
        let fields = root.as_object().ok_or(ImportError::InvalidSource)?;
        let saved =
            toml::from_str::<toml::Table>(previous).map_err(|_| ImportError::InvalidTarget)?;
        let mut review = Self {
            choices: Vec::new(),
            skipped: fields
                .keys()
                .filter(|key| {
                    !matches!(
                        key.as_str(),
                        "$schema"
                            | "model"
                            | "agent"
                            | "agents"
                            | "mode"
                            | "small_model"
                            | "compaction"
                    )
                })
                .count(),
            unchanged: 0,
            source: Sha256::digest(source.as_bytes()).into(),
            previous: Sha256::digest(previous.as_bytes()).into(),
        };
        let mut add = |key: &'static str, input: Option<&Value>| {
            let Some(input) = input else {
                return;
            };
            let Some((value, ready)) = choice_value(key, input, catalog, &available) else {
                review.skipped += 1;
                return;
            };
            let current = current(key, &saved, catalog, &available);
            if current.as_ref() == Some(&value) {
                review.unchanged += 1;
            } else {
                review.choices.push(Choice {
                    key,
                    value,
                    current,
                    ready,
                });
            }
        };
        add("default_model", root.get("model"));
        for (name, key) in ROLES {
            let mut candidate = if name == "title" {
                root.get("small_model")
            } else {
                None
            };
            let mut disabled = false;
            // Native definitions take precedence over mode and agent aliases.
            for section in ["agent", "mode", "agents"] {
                if let Some(row) = root[section].get(name) {
                    if let Some(model) = row.get("model") {
                        candidate = Some(model);
                    }
                    if let Some(flag) = row.get(if section == "agents" {
                        "disabled"
                    } else {
                        "disable"
                    }) {
                        disabled = flag.as_bool() != Some(false);
                    }
                }
            }
            if !disabled {
                add(key, candidate);
            }
        }
        if let Some(c) = root.get("compaction") {
            add("automatic", c.get("auto"));
            add("background", c.get("background"));
            add("buffer", c.get("buffer").or_else(|| c.get("reserved")));
            add(
                "keep_tokens",
                c.get("keep")
                    .and_then(|k| k.get("tokens"))
                    .or_else(|| c.get("preserve_recent_tokens")),
            );
        }
        Ok(review)
    }

    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }

    /// Validate an edited global layer under the same project overrides
    /// as a normal launch, before a host stages it for atomic installation.
    pub fn proposal(
        &self,
        paths: &super::ConfigPaths,
        previous: &str,
        selected: &[String],
    ) -> Result<(Zeroizing<String>, super::Config), ImportError> {
        let next = Zeroizing::new(self.edit(previous, selected)?);
        let config = super::settings::load_with_global(paths, Some(next.to_string()))
            .map_err(|_| ImportError::InvalidTarget)?;
        Ok((next, config))
    }

    /// Generate a TOML candidate only for rows that were reviewed and
    /// enabled. The host must re-check the source, authority and destination
    /// before committing it through its existing configuration transaction.
    pub fn edit(&self, previous: &str, selected: &[String]) -> Result<String, ImportError> {
        if self.previous != <[u8; 32]>::from(Sha256::digest(previous.as_bytes())) {
            return Err(ImportError::Changed);
        }
        if selected.is_empty() || selected.len() > self.choices.len() {
            return Err(ImportError::Selection);
        }
        let body = previous.strip_prefix('\u{feff}').unwrap_or(previous);
        let mut doc = body
            .parse::<DocumentMut>()
            .map_err(|_| ImportError::InvalidTarget)?;
        for (i, key) in selected.iter().enumerate() {
            if selected[..i].contains(key) {
                return Err(ImportError::Selection);
            }
            let choice = self
                .choices
                .iter()
                .find(|row| row.ready && row.key == key)
                .ok_or(ImportError::Selection)?;
            let (path, legacy) = destination(key).ok_or(ImportError::Selection)?;
            let value = if key.ends_with("_model") {
                Scalar::from(
                    choice
                        .value
                        .split_once('/')
                        .ok_or(ImportError::Selection)?
                        .1,
                )
            } else if choice.value.ends_with('%') {
                Scalar::from(choice.value.as_str())
            } else if let Ok(v) = choice.value.parse::<bool>() {
                Scalar::from(v)
            } else {
                Scalar::from(
                    choice
                        .value
                        .parse::<i64>()
                        .map_err(|_| ImportError::Selection)?,
                )
            };
            if let Some(old) = legacy.filter(|k| doc.contains_key(k)) {
                put(doc.as_table_mut(), &[old], value.clone())?;
                if doc.get("compaction").and_then(|t| t.get(path[1])).is_none() {
                    continue;
                }
            }
            put(doc.as_table_mut(), path, value)?;
        }
        let mut next = doc.to_string();
        // toml_edit emits LF even for a CRLF source. Keep a consistent
        // existing line ending and a UTF-8 marker on Windows-created files.
        if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
            next = next.replace("\r\n", "\n").replace('\n', "\r\n");
        }
        if body.len() != previous.len() {
            next.insert(0, '\u{feff}');
        }
        toml::from_str::<toml::Table>(&next).map_err(|_| ImportError::InvalidTarget)?;
        Ok(next)
    }
}

fn put(table: &mut dyn TableLike, path: &[&str], mut value: Scalar) -> Result<(), ImportError> {
    let Some((&key, rest)) = path.split_first() else {
        return Err(ImportError::InvalidTarget);
    };
    if !rest.is_empty() {
        if !table.contains_key(key) {
            let mut child = Table::new();
            child.set_implicit(true);
            table.insert(key, Item::Table(child));
        }
        let child = table
            .get_mut(key)
            .and_then(Item::as_table_like_mut)
            .ok_or(ImportError::InvalidTarget)?;
        return put(child, rest, value);
    }
    if let Some(old) = table.get_mut(key) {
        let old = old.as_value_mut().ok_or(ImportError::InvalidTarget)?;
        *value.decor_mut() = old.decor().clone();
        *old = value;
    } else {
        table.insert(key, Item::Value(value));
    }
    Ok(())
}
