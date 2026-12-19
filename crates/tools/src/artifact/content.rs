use super::{invalid, ArtifactContent, ArtifactInfo};
use opencode_core::{now_millis, secret_redaction::Redactor, ToolError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) const MAX_FILES: usize = 64;
pub(super) const MAX_FILE_BYTES: usize = 64 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 256 * 1024;
pub(super) const MAX_SESSION_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARTIFACTS: usize = 32;
const MAX_VERSIONS: u32 = 64;
const MAX_REVISIONS: usize = 128;

pub(super) fn validate_id(id: &str) -> Result<(), ToolError> {
    let valid = id.strip_prefix("art_").is_some_and(|value| {
        Uuid::parse_str(value).is_ok_and(|uuid| !uuid.is_nil() && uuid.to_string() == value)
    });
    if valid {
        Ok(())
    } else {
        Err(invalid("invalid artifact ID"))
    }
}

fn protected(component: &str) -> bool {
    let lower = component.to_ascii_lowercase();
    let base = lower.split('.').next().unwrap_or_default().trim_end();
    matches!(
        base,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "node_modules"
            | "credentials"
            | "secrets"
            | "secret"
            | "id_rsa"
            | "id_ed25519"
            | "id_dsa"
            | "id_ecdsa"
            | "env"
    ) || base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"))
        .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
        || matches!(
            lower.as_str(),
            "artifact.json"
                | "authorized_keys"
                | "known_hosts"
                | "desktop.ini"
                | "auth.toml"
                | "auth.json"
                | "auth.yaml"
                | "auth.yml"
                | "auth.ini"
        )
        || lower.split('.').any(|part| {
            matches!(
                part,
                "env" | "key" | "pem" | "p12" | "pfx" | "jks" | "kdbx" | "credentials" | "secrets"
            )
        })
}

/// File names are virtual keys, never host paths. Use the same portable
/// subset on every OS so a future explicit export cannot create aliases.
pub(super) fn validate_path(path: &str) -> Result<(), ToolError> {
    if path.len() > 180
        || path.split('/').count() > 12
        || path.split('/').any(|component| {
            component.is_empty()
                || component.starts_with(['.', ' '])
                || component.ends_with(['.', ' '])
                || !component
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_ .+@()".contains(&c))
                || protected(component)
        })
    {
        return Err(invalid(
            "use portable relative file names without dotfiles, credentials or device names",
        ));
    }
    Ok(())
}

fn validate_title(title: &str) -> Result<(), ToolError> {
    if title.trim().is_empty()
        || title.len() > 160
        || title.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(invalid(
            "artifact title must contain 1 to 160 bytes of visible text",
        ));
    }
    Ok(())
}

pub(super) fn validate_files(files: &BTreeMap<String, String>) -> Result<usize, ToolError> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(invalid("supply between 1 and 64 artifact files"));
    }
    let mut total = 0;
    let mut paths = BTreeSet::new();
    for (path, contents) in files {
        validate_path(path)?;
        if !paths.insert(path.to_ascii_lowercase()) {
            return Err(invalid("artifact paths must be unique ignoring case"));
        }
        if contents.len() > MAX_FILE_BYTES || total + contents.len() > MAX_TOTAL_BYTES {
            return Err(invalid(
                "artifact limit is 64 KiB per file and 256 KiB per revision",
            ));
        }
        if contents
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(invalid("artifact files must contain plain UTF-8 text"));
        }
        total += contents.len();
    }
    if paths.iter().any(|path| {
        path.match_indices('/')
            .any(|(i, _)| paths.contains(&path[..i]))
    }) {
        return Err(invalid("an artifact file cannot also be a directory"));
    }
    Ok(total)
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Create,
    Update { expected: Option<u32> },
}

pub(super) struct Revision {
    pub id: String,
    pub title: Option<String>,
    pub entry: Option<String>,
    pub files: BTreeMap<String, String>,
    pub change: Change,
}

impl Revision {
    pub(super) fn scrub(&mut self, redactor: &Redactor) -> Result<(), ToolError> {
        validate_id(&self.id)?;
        validate_files(&self.files)?;
        if let Some(entry) = &self.entry {
            if !self.files.contains_key(entry) {
                return Err(invalid("entry must name one of the supplied files"));
            }
        }
        if let Some(title) = &mut self.title {
            validate_title(title)?;
            *title = redactor.redact(title.trim());
        }
        redact_files(&mut self.files, redactor)
    }
}

fn redact_files(
    files: &mut BTreeMap<String, String>,
    redactor: &Redactor,
) -> Result<(), ToolError> {
    for (path, text) in files {
        if redactor.redact(path) != *path {
            return Err(invalid(
                "artifact names cannot contain configured secret values",
            ));
        }
        *text = redactor.redact(text);
    }
    Ok(())
}

/// The checksum detects partial writes and accidental edits. Access control
/// comes from the private storage directory and workspace/session checks.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    checksum: String,
    archive: Archive,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    schema: u8,
    workspace: String,
    session_id: Uuid,
    versions: BTreeMap<String, Vec<ArtifactContent>>,
}

fn corrupt() -> ToolError {
    invalid("local artifact archive is invalid or belongs to a different session")
}

impl Archive {
    pub(super) fn new(workspace: &str, session_id: Uuid) -> Self {
        Self {
            schema: 1,
            workspace: workspace.to_owned(),
            session_id,
            versions: BTreeMap::new(),
        }
    }

    fn checksum(&self) -> Result<String, ToolError> {
        let mut hash = blake3::Hasher::new();
        serde_json::to_writer(&mut hash, self).map_err(|_| corrupt())?;
        Ok(hash.finalize().to_hex().to_string())
    }

    pub(super) fn encode(self) -> Result<Vec<u8>, ToolError> {
        let envelope = Envelope {
            checksum: self.checksum()?,
            archive: self,
        };
        let bytes = serde_json::to_vec(&envelope).map_err(|_| corrupt())?;
        if bytes.len() > MAX_SESSION_BYTES {
            return Err(invalid("artifact session exceeds 8 MiB"));
        }
        Ok(bytes)
    }

    pub(super) fn decode(
        bytes: &[u8],
        workspace: &str,
        session_id: Uuid,
    ) -> Result<Self, ToolError> {
        let Envelope { checksum, archive } =
            serde_json::from_slice(bytes).map_err(|_| corrupt())?;
        if archive.schema != 1
            || archive.session_id != session_id
            || archive.workspace != workspace
            || archive.versions.len() > MAX_ARTIFACTS
            || archive.total() > MAX_REVISIONS
            || archive.checksum()? != checksum
        {
            return Err(corrupt());
        }
        for (id, versions) in &archive.versions {
            validate_id(id).map_err(|_| corrupt())?;
            let first = versions.first().ok_or_else(corrupt)?;
            let mut last = first.info.created_at;
            for (index, content) in versions.iter().enumerate() {
                let info = &content.info;
                validate_title(&info.title).map_err(|_| corrupt())?;
                if info.id != *id
                    || info.version as usize != index + 1
                    || info.version > MAX_VERSIONS
                    || info.created_at != first.info.created_at
                    || info.updated_at < last
                    || info.file_count != content.files.len()
                    || !content.files.contains_key(&info.entry)
                    || info.bytes != validate_files(&content.files).map_err(|_| corrupt())?
                {
                    return Err(corrupt());
                }
                last = info.updated_at;
            }
        }
        Ok(archive)
    }

    fn total(&self) -> usize {
        self.versions.values().map(Vec::len).sum()
    }

    pub(super) fn list(&self, redactor: &Redactor) -> Result<Vec<ArtifactInfo>, ToolError> {
        let mut entries = Vec::new();
        for versions in self.versions.values() {
            let mut info = versions.last().ok_or_else(corrupt)?.info.clone();
            info.title = redactor.redact(&info.title);
            if redactor.redact(&info.entry) != info.entry {
                return Err(invalid("artifact entry name contains a configured secret"));
            }
            entries.push(info);
        }
        entries.sort_by_key(|info| std::cmp::Reverse(info.updated_at));
        Ok(entries)
    }

    pub(super) fn read(
        &self,
        id: &str,
        version: Option<u32>,
        redactor: &Redactor,
    ) -> Result<ArtifactContent, ToolError> {
        let mut content = self
            .versions
            .get(id)
            .and_then(|versions| match version {
                Some(n) => versions.get(n.checked_sub(1)? as usize),
                None => versions.last(),
            })
            .cloned()
            .ok_or_else(|| ToolError::NotFound("artifact or version".into()))?;
        content.info.title = redactor.redact(&content.info.title);
        redact_files(&mut content.files, redactor)?;
        content.info.bytes = content.files.values().map(String::len).sum();
        Ok(content)
    }

    pub(super) fn append(
        &mut self,
        change: Revision,
        redactor: &Redactor,
    ) -> Result<ArtifactInfo, ToolError> {
        if self.total() >= MAX_REVISIONS
            || (matches!(change.change, Change::Create) && self.versions.len() >= MAX_ARTIFACTS)
        {
            return Err(invalid("artifact session limit reached"));
        }
        let previous = self
            .versions
            .get(&change.id)
            .and_then(|versions| versions.last());
        let now = now_millis();
        let (title, entry, created_at, updated_at, version) = match (change.change, previous) {
            (Change::Create, None) => (
                change.title.ok_or_else(|| invalid("a title is required"))?,
                change.entry,
                now,
                now,
                1,
            ),
            (Change::Update { .. }, None) => return Err(ToolError::NotFound("artifact".into())),
            (Change::Update { expected }, Some(item))
                if expected.is_none_or(|value| value == item.info.version) =>
            {
                let old = &item.info;
                if old.version >= MAX_VERSIONS {
                    return Err(invalid("artifact version limit reached"));
                }
                let title = change.title.unwrap_or_else(|| redactor.redact(&old.title));
                let entry = change.entry.or_else(|| {
                    change
                        .files
                        .contains_key(&old.entry)
                        .then(|| old.entry.clone())
                });
                (
                    title,
                    entry,
                    old.created_at,
                    now.max(old.updated_at),
                    old.version + 1,
                )
            }
            _ => return Err(ToolError::StaleFile("artifact version".into())),
        };
        let entry = entry
            .or_else(|| {
                ["index.html", "index.md"]
                    .into_iter()
                    .find(|entry| change.files.contains_key(*entry))
                    .map(str::to_owned)
            })
            .or_else(|| {
                (change.files.len() == 1)
                    .then(|| change.files.keys().next().cloned())
                    .flatten()
            })
            .ok_or_else(|| invalid("specify an entry file for a multi-file artifact"))?;
        let info = ArtifactInfo {
            id: change.id,
            title,
            entry,
            version,
            created_at,
            updated_at,
            file_count: change.files.len(),
            bytes: change.files.values().map(String::len).sum(),
        };
        self.versions
            .entry(info.id.clone())
            .or_default()
            .push(ArtifactContent {
                info: info.clone(),
                files: change.files,
            });
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(id: &str, version: u32) -> Revision {
        Revision {
            id: id.to_owned(),
            title: Some("Revision".into()),
            files: BTreeMap::from([("report.txt".into(), "version".into())]),
            entry: None,
            change: if version == 1 {
                Change::Create
            } else {
                Change::Update {
                    expected: Some(version - 1),
                }
            },
        }
    }

    #[test]
    fn archive_limits_cover_artifacts_versions_session_revisions_and_serialized_bytes() {
        let session = Uuid::new_v4();
        let id = || format!("art_{}", Uuid::new_v4());
        let redactor = Redactor::default();
        let mut count = Archive::new("workspace", session);
        for _ in 0..MAX_ARTIFACTS {
            count.append(change(&id(), 1), &redactor).unwrap();
        }
        assert!(count.append(change(&id(), 1), &redactor).is_err());
        let mut full = Archive::new("workspace", session);
        for _ in 0..2 {
            let artifact = id();
            for version in 1..=MAX_VERSIONS {
                full.append(change(&artifact, version), &redactor).unwrap();
            }
            assert!(full
                .append(change(&artifact, MAX_VERSIONS + 1), &redactor)
                .is_err());
        }
        assert_eq!(full.total(), MAX_REVISIONS);
        assert!(full.append(change(&id(), 1), &redactor).is_err());
        let bytes = full.encode().unwrap();
        assert!(Archive::decode(&bytes, "workspace", session).is_ok());
        assert!(Archive::decode(&bytes, "other", session).is_err());
        let mut large = Archive::new("workspace", session);
        let artifact = id();
        for version in 1..=32 {
            let mut revision = change(&artifact, version);
            revision.entry = Some("0.txt".into());
            revision.files = (0..4)
                .map(|i| (format!("{i}.txt"), "x".repeat(MAX_FILE_BYTES)))
                .collect();
            large.append(revision, &redactor).unwrap();
        }
        assert!(large.encode().is_err());
    }
}
