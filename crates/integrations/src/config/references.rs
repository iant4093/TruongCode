//! User-initiated local references. Loading metadata never visits a reference
//! directory, contacts a remote, reads instructions or changes agent access.
//! Resolving a name is not authority to open its target.

use super::{fs_util, ConfigPaths, ConfigScope};
use opencode_core::resolve_path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use thiserror::Error;
use zeroize::Zeroizing;

const MAX_ENTRIES: usize = 256;

/// Failure to inspect the config. Keep TOML excerpts and paths out of UI
/// errors because the rest of a config can contain credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ReferenceError {
    #[error("Could not read local references. Check your configuration.")]
    Unavailable,
    #[error("Too many references. Use at most 256 aliases per configuration file.")]
    TooMany,
}

/// A local alias. Never log, serialize or pass its source path to the model.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalReference {
    pub name: String,
    pub description: Option<String>,
    pub scope: ConfigScope,
    pub hidden: bool,
    directory: PathBuf,
}

impl LocalReference {
    /// Lexical path only. The user-facing attachment picker must recheck
    /// ancestry, permissions and file identity before reading any data.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

/// A snapshot of the two config layers. Hidden aliases require an exact
/// user spelling. Neither hidden nor unsupported suggestions are enumerated.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ReferenceCatalog {
    entries: BTreeMap<String, LocalReference>,
    omitted: usize,
    // Editing a visible key must never make another spelling or layer take over.
    names: HashSet<String>,
    ambiguous: HashSet<String>,
    unsupported_edits: HashSet<String>,
    global_count: usize,
    revision: ReferenceRevision,
}

/// Opaque, process-local comparison of both source documents, including
/// unrelated settings. Never serialize this or send it to a WebView.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ReferenceRevision {
    global: Option<[u8; 32]>,
    project: Option<[u8; 32]>,
}

/// Path-free view for a user-facing picker or offline CLI. No serialization
/// is implemented for the underlying catalog, which knows private paths.
#[derive(Clone, Serialize)]
pub struct ReferenceList {
    pub references: Vec<ReferenceInfo>,
    pub omitted: usize,
}

#[derive(Clone, Serialize)]
pub struct ReferenceInfo {
    pub name: String,
    pub description: Option<String>,
    pub scope: ConfigScope,
}

impl ReferenceCatalog {
    pub fn revision(&self) -> ReferenceRevision {
        self.revision
    }

    pub fn can_add(&self, name: &str) -> bool {
        valid_name(name)
            && self.global_count < MAX_ENTRIES
            && !self.names.contains(&name.to_lowercase())
    }

    pub fn can_remove(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|entry| entry.scope == ConfigScope::Global && !entry.hidden)
            && !self.ambiguous.contains(&name.to_lowercase())
            && !self.unsupported_edits.contains(name)
    }

    /// Render a single global alias change against the exact source used to
    /// build this catalog. This is a preview only. The host checks the
    /// selected directory, permissions and both files before publication.
    pub fn edited_global(
        &self,
        original: Option<&str>,
        name: &str,
        folder: Option<&Path>,
    ) -> Option<Zeroizing<String>> {
        use toml_edit::{DocumentMut, Item, Table};

        let revision = original.map(|text| <[u8; 32]>::from(Sha256::digest(text.as_bytes())));
        if self.revision.global != revision {
            return None;
        }
        let text = original.unwrap_or_default();
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut doc = body.parse::<DocumentMut>().ok()?;
        if let Some(folder) = folder {
            if !self.can_add(name) || !folder.is_absolute() {
                return None;
            }
            let table = doc
                .entry("references")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()?;
            if table
                .insert(name, toml_edit::value(folder.to_str()?))
                .is_some()
            {
                return None;
            }
        } else {
            if !self.can_remove(name) {
                return None;
            }
            ["references", "reference"]
                .into_iter()
                .find_map(|key| doc.get_mut(key)?.as_table_like_mut()?.remove(name))?;
        }
        let rendered = Zeroizing::new(doc.to_string());
        // Match a consistently CRLF document when toml_edit normalizes
        // its line endings. Preserve a document without a final newline.
        let mut rendered = if text.contains("\r\n")
            && text
                .split_inclusive('\n')
                .all(|line| !line.ends_with('\n') || line.ends_with("\r\n"))
        {
            Zeroizing::new(rendered.replace("\r\n", "\n").replace('\n', "\r\n"))
        } else {
            rendered
        };
        if !text.is_empty() && !text.ends_with('\n') && rendered.ends_with('\n') {
            rendered.pop();
            if rendered.ends_with('\r') {
                rendered.pop();
            }
        }
        if body.len() != text.len() {
            rendered.insert(0, '\u{feff}');
        }
        Some(rendered)
    }

    /// Preview the exact global text to be written. The project layer is
    /// still read through the normal workspace guard.
    pub fn from_global(paths: &ConfigPaths, global: Option<&str>) -> Result<Self, ReferenceError> {
        let home = directories::BaseDirs::new();
        let project = fs_util::read_project_text(&paths.workspace_root, &paths.project_config)
            .map_err(|_| ReferenceError::Unavailable)?
            .map(Zeroizing::new);
        load(
            paths,
            home.as_ref().map(|base| base.home_dir()),
            global,
            project.as_ref().map(|s| s.as_str()),
        )
    }

    pub fn listing(&self) -> ReferenceList {
        ReferenceList {
            references: self
                .visible()
                .map(|entry| ReferenceInfo {
                    name: entry.name.clone(),
                    description: entry.description.clone(),
                    scope: entry.scope,
                })
                .collect(),
            omitted: self.omitted(),
        }
    }
    pub fn get(&self, name: &str) -> Option<&LocalReference> {
        self.entries.get(name)
    }
    pub fn visible(&self) -> impl Iterator<Item = &LocalReference> {
        self.entries.values().filter(|row| !row.hidden)
    }
    /// Invalid, unsupported and shadowed entries without disclosing values.
    pub fn omitted(&self) -> usize {
        self.omitted
    }
}

#[derive(Deserialize)]
struct Document {
    reference: Option<toml::Value>,
    references: Option<toml::Value>,
}

pub fn load_references(paths: &ConfigPaths) -> Result<ReferenceCatalog, ReferenceError> {
    let global = fs_util::read_optional_text(&paths.global_config)
        .map_err(|_| ReferenceError::Unavailable)?
        .map(Zeroizing::new);
    ReferenceCatalog::from_global(paths, global.as_ref().map(|s| s.as_str()))
}

fn load(
    paths: &ConfigPaths,
    home: Option<&Path>,
    global: Option<&str>,
    project: Option<&str>,
) -> Result<ReferenceCatalog, ReferenceError> {
    let digest = |text: &str| Sha256::digest(text.as_bytes()).into();
    let mut catalog = ReferenceCatalog {
        revision: ReferenceRevision {
            global: global.map(digest),
            project: project.map(digest),
        },
        ..ReferenceCatalog::default()
    };
    let mut reserved = HashSet::new();
    for (scope, path, text) in [
        (ConfigScope::Global, &paths.global_config, global),
        (ConfigScope::Project, &paths.project_config, project),
    ] {
        let Some(text) = text else {
            continue;
        };
        let base = path.parent().ok_or(ReferenceError::Unavailable)?;
        let doc: Document = toml::from_str(text).map_err(|_| ReferenceError::Unavailable)?;
        let mut rows = BTreeMap::new();
        for section in [doc.reference, doc.references].into_iter().flatten() {
            let toml::Value::Table(table) = section else {
                return Err(ReferenceError::Unavailable);
            };
            if table.len() > MAX_ENTRIES {
                return Err(ReferenceError::TooMany);
            }
            for name in table.keys() {
                let key = name.to_lowercase();
                if !catalog.names.insert(key.clone()) {
                    catalog.ambiguous.insert(key);
                }
            }
            rows.extend(table);
            if rows.len() > MAX_ENTRIES {
                return Err(ReferenceError::TooMany);
            }
        }
        if scope == ConfigScope::Global {
            catalog.global_count = rows.len();
        }
        for (name, value) in rows {
            // Even a missing, invalid or unsupported global target reserves
            // its name. A checkout cannot redirect an existing attachment.
            let key = name.to_lowercase();
            if scope == ConfigScope::Global {
                reserved.insert(key);
                if value.as_table().is_some_and(|fields| {
                    fields
                        .keys()
                        .any(|k| !matches!(k.as_str(), "path" | "description" | "hidden"))
                }) {
                    catalog.unsupported_edits.insert(name.clone());
                }
            } else if reserved.contains(&key) {
                catalog.omitted += 1;
                continue;
            }
            if let Some(row) = parse(&name, &value, scope, base, &paths.workspace_root, home) {
                catalog.entries.insert(name, row);
            } else {
                catalog.omitted += 1;
            }
        }
    }
    Ok(catalog)
}

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Keep home-relative references local. A second separator, drive name
/// or alternate stream must never replace the base passed to Path::join.
fn home_tail(path: &str, windows: bool) -> Option<&str> {
    let relative = if let Some(relative) = path.strip_prefix("~/") {
        relative
    } else if windows {
        path.strip_prefix("~\\")?
    } else {
        return None;
    };
    if relative.is_empty()
        || relative.starts_with(['/', '\\'])
        || relative.contains(':')
        || (!windows && relative.contains('\\'))
    {
        return None;
    }
    Some(relative)
}

fn parse(
    name: &str,
    value: &toml::Value,
    scope: ConfigScope,
    base: &Path,
    workspace: &Path,
    home: Option<&Path>,
) -> Option<LocalReference> {
    if !valid_name(name) {
        return None;
    }
    let (path, description, hidden) = match value {
        toml::Value::String(path)
            if path.starts_with(['.', '/', '~']) || Path::new(path).is_absolute() =>
        {
            (path.as_str(), None, false)
        }
        toml::Value::Table(table)
            if !table.contains_key("repository") && !table.contains_key("branch") =>
        {
            let description = match table.get("description") {
                Some(value) => Some(value.as_str()?.trim())
                    .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(unsafe_char))
                    .map(str::to_owned),
                None => None,
            };
            let hidden = match table.get("hidden") {
                Some(value) => value.as_bool()?,
                None => false,
            };
            (table.get("path")?.as_str()?, description, hidden)
        }
        _ => return None,
    };
    if path.trim().is_empty()
        || path.len() > 4096
        || path.chars().any(unsafe_char)
        || path.starts_with("//")
        || path.starts_with("\\\\")
        || path.contains("://")
    {
        return None;
    }
    #[cfg(not(windows))]
    if path.contains(['\\', ':']) {
        return None;
    }
    #[cfg(windows)]
    if path.bytes().filter(|c| *c == b':').count() > 1
        || (path.contains(':')
            && !matches!(Path::new(path).components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_))))
        || (Path::new(path).has_root() && !Path::new(path).is_absolute())
        || (path.contains(':') && !Path::new(path).is_absolute())
    {
        return None;
    }
    let directory = if path.starts_with('~') {
        let relative = home_tail(path, cfg!(windows))?;
        let home = home?;
        if scope != ConfigScope::Global || !home.is_absolute() {
            return None;
        }
        #[cfg(windows)]
        if !matches!(home.components().next(), Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return None;
        }
        let resolved = resolve_path(home, Path::new(relative));
        resolved.strip_prefix(home).ok()?;
        resolved
    } else {
        resolve_path(base, Path::new(path))
    };
    if !directory.is_absolute() || directory.parent().is_none() {
        return None;
    }
    if scope == ConfigScope::Project {
        let inside = directory.strip_prefix(workspace).ok()?;
        if inside
            .iter()
            .any(|part| part.to_string_lossy().starts_with('.'))
        {
            return None;
        }
    }
    Some(LocalReference {
        name: name.to_owned(),
        description,
        scope,
        hidden,
        directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_require_the_original_source_and_keep_comments_and_native_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = ConfigPaths::from_roots(
            root.join("settings"),
            root.join("data"),
            root.join("project"),
        );
        let folder = root.join("folder");
        for marker in ["", "\u{feff}"] {
            let original =
                format!("{marker}# keep this\r\n[references]\r\none = './one' # original\r\n");
            let before = load(
                &paths,
                None,
                Some(&original),
                Some("[references]\nlocal='./src'\n"),
            )
            .unwrap();
            let proposed = |name: &str| before.edited_global(Some(&original), name, Some(&folder));
            assert!(proposed("one").is_none());
            assert!(proposed("LOCAL").is_none());
            assert!(proposed("bad/key").is_none());
            assert!(before
                .edited_global(Some(""), "two", Some(&folder))
                .is_none());
            assert!(before
                .edited_global(Some(&original), "new", Some(Path::new("relative")))
                .is_none());
            assert!(before
                .edited_global(Some(&original), "local", None)
                .is_none());
            let next = proposed("rust.api").unwrap();
            assert!(next.starts_with(&original));
            assert!(!next.replace("\r\n", "").contains('\n'));
            let after = load(&paths, None, Some(&next), None).unwrap();
            assert_eq!(after.get("rust.api").unwrap().directory(), folder);
            let back = after.edited_global(Some(&next), "rust.api", None).unwrap();
            assert_eq!(*back, original);
        }
    }

    #[test]
    fn tilde_resolves_only_with_an_explicit_home_under_global_authority() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let value = toml::Value::String("~/docs".into());
        let parse_for = |scope, home| parse("docs", &value, scope, base, base, home);
        assert_eq!(
            parse_for(ConfigScope::Global, Some(base))
                .unwrap()
                .directory(),
            base.join("docs")
        );
        assert!(parse_for(ConfigScope::Global, None).is_none());
        assert!(parse_for(ConfigScope::Project, Some(base)).is_none());
    }

    #[test]
    fn windows_tilde_accepts_local_separators_only_and_never_a_rooted_tail() {
        assert_eq!(home_tail(r"~\docs\guide", true), Some(r"docs\guide"));
        assert_eq!(home_tail("~/docs/guide", true), Some("docs/guide"));
        assert_eq!(home_tail(r"~\docs", false), None);
        for invalid in [
            "~",
            "~/",
            "~\\",
            "~user/docs",
            "~//host/share",
            r"~\\host\share",
            r"~/\host\share",
            r"~\/host/share",
            r"~\\?\C:\temp",
            r"~\\.\device",
            r"~\C:\docs",
            r"~\C:docs",
            "~/D:/docs",
            "~/file:stream",
            r"~\docs\D:more",
        ] {
            assert_eq!(home_tail(invalid, true), None, "{invalid}");
        }
    }

    #[test]
    fn home_references_obey_native_platform_and_global_scope() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let home = base.join("profile");
        let lookup = |path: &str, scope| {
            parse(
                "docs",
                &toml::Value::String(path.into()),
                scope,
                base,
                base,
                Some(&home),
            )
        };
        for path in [
            "~/../outside",
            r"~\..\outside",
            r"~\\host\share",
            r"~\C:\docs",
            "~/D:docs",
        ] {
            assert!(lookup(path, ConfigScope::Global).is_none(), "{path}");
        }
        assert!(lookup(r"~\docs", ConfigScope::Project).is_none());
        let native = lookup(r"~\docs\guide", ConfigScope::Global);
        #[cfg(windows)]
        {
            assert_eq!(native.unwrap().directory(), home.join("docs").join("guide"));
            for network in [
                r"\\server\share\user",
                r"\\?\UNC\server\share\user",
                r"\\.\device",
            ] {
                assert!(parse(
                    "docs",
                    &toml::Value::String(r"~\docs".into()),
                    ConfigScope::Global,
                    base,
                    base,
                    Some(Path::new(network))
                )
                .is_none());
            }
        }
        #[cfg(not(windows))]
        assert!(native.is_none());
    }
}
