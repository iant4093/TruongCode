//! Read-only decoder for a user-selected OpenCode auth export. Never
//! discover a source file, follow a URL, or use an exported provider route.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    Accounts, AuthProvider, AuthRevision, AuthStore, Backup, ConfigError, ImportMode, ModelCatalog,
};
use crate::config::load_model_catalog;

const INVALID: &str = "Invalid OpenCode export. Choose a JSON array from auth export with unique record IDs and valid API keys.";
const ROUTE: &str = "Choose an unchanged bundled provider that accepts saved API keys. Custom endpoints and environment-only providers cannot receive OpenCode profiles.";
const EMPTY: &str = "The export has no API keys for the selected provider.";
const INACTIVE: &str =
    "A new provider needs one active API key in the export. No profiles changed.";
const MAX_RECORDS: usize = 2048;
const MAX_PROFILES: usize = 128;

// Borrow identity fields and keys from the bounded, zeroized source.
// Unknown data, including credentials of other kinds, is never retained.
// Labels and optional metadata are not trusted local profile names.
#[derive(Deserialize)]
struct Record<'a> {
    id: &'a str,
    #[serde(rename = "integrationID")]
    provider: &'a str,
    #[serde(rename = "label", deserialize_with = "label")]
    _label: (),
    active: bool,
    #[serde(borrow)]
    value: Value<'a>,
}

fn label<'de, D: serde::Deserializer<'de>>(de: D) -> Result<(), D::Error> {
    // A label may contain arbitrary escaped Unicode, unlike a record ID.
    let _label = zeroize::Zeroizing::new(String::deserialize(de)?);
    Ok(())
}

#[derive(Deserialize)]
struct Value<'a> {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(borrow)]
    key: Option<&'a str>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Key,
    Oauth,
    External,
}

// Preserve identity across reordered exports, changed labels and repeat
// imports. A profile name never includes an externally supplied string.
fn profile(id: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(id.as_bytes()));
    format!("opencode-{}", &digest[..24])
}

fn decode(
    bytes: &[u8],
    provider: &str,
    existing: bool,
) -> Result<(AuthProvider, usize), &'static str> {
    if bytes.is_empty() || bytes.len() > AuthStore::BACKUP_MAX_BYTES {
        return Err(INVALID);
    }
    let rows: Vec<Record<'_>> = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if rows.is_empty() || rows.len() > MAX_RECORDS {
        return Err(INVALID);
    }
    let mut seen = BTreeSet::new();
    let mut keys = BTreeMap::new();
    let mut selected = None;
    for row in &rows {
        if row.id.is_empty()
            || row.id.len() > 256
            || !row.id.bytes().all(|b| b.is_ascii_graphic())
            || row.provider.is_empty()
            || !row.provider.bytes().all(|b| b.is_ascii_graphic())
            || !seen.insert(row.id)
        {
            return Err(INVALID);
        }
        if row.value.kind != Kind::Key {
            continue;
        }
        let key = row.value.key.ok_or(INVALID)?;
        if key.is_empty() || key.len() > 16384 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(INVALID);
        }
        if row.provider != provider {
            continue;
        }
        let name = profile(row.id);
        if row.active && selected.replace(name.clone()).is_some() {
            return Err(INVALID);
        }
        if keys.len() >= MAX_PROFILES || keys.insert(name, key).is_some() {
            return Err(INVALID);
        }
    }
    let ignored = rows.len() - keys.len();
    let first = keys.keys().next().ok_or(EMPTY)?;
    // For an existing provider merge_profiles always retains its local
    // selection. No inactive account is promoted in the destination.
    let active = match selected {
        Some(name) => name,
        None if existing => first.clone(),
        None => return Err(INACTIVE),
    };
    let api_key = keys.remove(&active).ok_or(INVALID)?.to_owned();
    Ok((
        AuthProvider {
            api_key,
            active_profile: Some(active),
            inactive_profiles: keys
                .into_iter()
                .map(|(name, key)| (name, key.to_owned()))
                .collect(),
        },
        ignored,
    ))
}

impl AuthStore {
    /// Count new profiles, existing profiles and unrelated entries for
    /// one explicitly selected OpenCode integration. No file is created.
    pub fn preview_opencode_if_current(
        &self,
        catalog: &ModelCatalog,
        provider: &str,
        bytes: &[u8],
        reviewed: &BTreeMap<String, AuthRevision>,
    ) -> Result<(usize, usize, usize), ConfigError> {
        self.merge_opencode(catalog, provider, bytes, reviewed, ImportMode::Preview)
    }

    /// Import only after interactive review. Recheck the native route
    /// and the reviewed destination before a single atomic replacement.
    pub fn restore_opencode_if_current(
        &self,
        catalog: &ModelCatalog,
        provider: &str,
        bytes: &[u8],
        reviewed: &BTreeMap<String, AuthRevision>,
    ) -> Result<(usize, usize, usize), ConfigError> {
        self.merge_opencode(catalog, provider, bytes, reviewed, ImportMode::Restore)
    }

    fn merge_opencode(
        &self,
        catalog: &ModelCatalog,
        provider: &str,
        bytes: &[u8],
        reviewed: &BTreeMap<String, AuthRevision>,
        mode: ImportMode,
    ) -> Result<(usize, usize, usize), ConfigError> {
        let bundled = load_model_catalog(None)?;
        let mut matches = catalog.providers.iter().filter(|p| p.id == provider);
        let route = matches.next().ok_or_else(|| self.invalid(ROUTE))?;
        if route.env_only || matches.next().is_some() || bundled.provider(provider) != Some(route) {
            return Err(self.invalid(ROUTE));
        }
        let (profiles, ignored) = decode(bytes, provider, reviewed.contains_key(provider))
            .map_err(|reason| self.invalid(reason))?;
        let backup = Backup::from([(
            provider.to_owned(),
            Accounts {
                route: route.clone(),
                profiles,
            },
        )]);
        let (added, kept) = self.merge_profiles(catalog, backup, Some(reviewed), mode)?;
        Ok((added, kept, ignored))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value as Json};
    use std::fs;

    fn record(id: &str, active: bool, key: &str) -> Json {
        json!({"id": id, "label": "Synthetic\nlabel private", "integrationID": "openai",
            "active":active, "value": {"type":"key", "key": key,
            "configuration":{"region":"irrelevant"}, "metadata":{"org":"unused"}}})
    }

    fn sample() -> Vec<Json> {
        let mut other = record("cred_unrelated", true, "synthetic-other");
        other["integrationID"] = json!("anthropic");
        vec![
            json!({"id":"cred_subscription","label":"External","active":true,"integrationID":"openai",
                "value":{"type":"oauth","access":"unused","refresh":"unused","expires":1}}),
            record("cred_new", false, "synthetic-first"),
            record("cred_work", true, "synthetic-selected"),
            json!({"id":"cred_connector","label":"External","active":true,"integrationID":"server",
                "value":{"type":"external","methodID":"ignore"}}),
            other,
        ]
    }

    #[test]
    fn opencode_import_is_provider_scoped_repeatable_and_never_switches_a_local_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let store = AuthStore::new(tmp.path().join("auth.toml"));
        let catalog = load_model_catalog(None).unwrap();
        let bytes = serde_json::to_vec(&sample()).unwrap();
        let empty = store.backup_revisions().unwrap();
        assert_eq!(
            store
                .preview_opencode_if_current(&catalog, "openai", &bytes, &empty)
                .unwrap(),
            (2, 0, 3)
        );
        assert!(!store.path().exists());
        assert_eq!(
            store
                .restore_opencode_if_current(&catalog, "openai", &bytes, &empty)
                .unwrap(),
            (2, 0, 3)
        );
        let auth = store.load().unwrap();
        assert_eq!(auth.providers.len(), 1);
        let entry = &auth.providers["openai"];
        assert_eq!(entry.active_profile(), profile("cred_work"));
        assert_eq!(entry.api_key, "synthetic-selected");
        assert_eq!(
            entry.inactive_profiles[&profile("cred_new")],
            "synthetic-first"
        );
        let saved = fs::read_to_string(store.path()).unwrap();
        for private in [
            "External",
            "private",
            "cred_work",
            "cred_new",
            "irrelevant",
            "unused",
            "synthetic-other",
        ] {
            assert!(!saved.contains(private));
        }
        store
            .save_profile("openai", "local", "synthetic-local")
            .unwrap();
        let current = store.backup_revisions().unwrap();
        let mut reordered = sample();
        reordered[2] = record("cred_work", false, "synthetic-replaced");
        reordered.push(record("cred_more", false, "synthetic-extra"));
        reordered.reverse();
        let next = serde_json::to_vec(&reordered).unwrap();
        assert_eq!(
            store
                .preview_opencode_if_current(&catalog, "openai", &next, &current)
                .unwrap(),
            (1, 2, 3)
        );
        assert_eq!(
            store
                .restore_opencode_if_current(&catalog, "openai", &next, &current)
                .unwrap(),
            (1, 2, 3)
        );
        let entry = &store.load().unwrap().providers["openai"];
        assert_eq!(entry.active_profile(), "local");
        assert_eq!(entry.api_key, "synthetic-local");
        assert_eq!(
            entry.inactive_profiles[&profile("cred_work")],
            "synthetic-selected"
        );
        assert_eq!(
            entry.inactive_profiles[&profile("cred_more")],
            "synthetic-extra"
        );
        let current = store.backup_revisions().unwrap();
        assert_eq!(
            store
                .restore_opencode_if_current(&catalog, "openai", &next, &current)
                .unwrap(),
            (0, 3, 3)
        );
    }

    #[test]
    fn opencode_import_rejects_invalid_ambiguous_or_inactive_records_without_echo_or_write() {
        let tmp = tempfile::tempdir().unwrap();
        let store = AuthStore::new(tmp.path().join("auth.toml"));
        let catalog = load_model_catalog(None).unwrap();
        let first = record("cred_a", true, "synthetic-first");
        let mut bad_kind = record("cred_b", false, "synthetic-invalid");
        bad_kind["value"]["type"] = json!("synthetic-secret");
        let mut bad_key = first.clone();
        bad_key["value"]["key"] = json!(42);
        let mut oversized = vec![first.clone()];
        oversized.extend(
            (0..MAX_PROFILES).map(|i| record(&format!("cred_{i}"), false, "synthetic-more")),
        );
        let mut cases=vec![
            b"[synthetic-unclosed".to_vec(), vec![b' '; AuthStore::BACKUP_MAX_BYTES+1],
            br#"[{"id":"a","id":"b","label":"L","integrationID":"openai","active":true,"value":{"type":"key","key":"synthetic-invalid"}}]"#.to_vec(),
        ];
        for input in [
            json!([]),
            json!([first, first]),
            json!([first, bad_kind]),
            json!([bad_key]),
            json!([first, record("cred_b", true, "synthetic-extra")]),
            json!([first, record("cred_b", false, "bad\nvalue")]),
            json!([record("cred_b", false, "synthetic-inactive")]),
            json!([sample()[0]]),
            json!(oversized),
        ] {
            cases.push(serde_json::to_vec(&input).unwrap());
        }
        for bytes in cases {
            let error = store
                .restore_opencode_if_current(&catalog, "openai", &bytes, &BTreeMap::new())
                .unwrap_err();
            let message = format!("{error:?} {error}");
            for hidden in ["synthetic", "private", "cred_a", "cred_b", "unused"] {
                assert!(!message.contains(hidden));
            }
            assert!(!store.path().exists());
        }
    }

    #[test]
    fn opencode_import_checks_exact_builtin_route_and_current_destination_before_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let store = AuthStore::new(tmp.path().join("auth.toml"));
        let catalog = load_model_catalog(None).unwrap();
        let bytes = serde_json::to_vec(&sample()).unwrap();
        let empty = store.backup_revisions().unwrap();
        for reason in ["route", "binding", "env_only", "missing", "duplicate"] {
            let mut altered = catalog.clone();
            let route = altered
                .providers
                .iter_mut()
                .find(|p| p.id == "openai")
                .unwrap();
            match reason {
                "route" => route.base_url = "https://example.invalid".into(),
                "binding" => route.api_key_env = "CUSTOM_API_KEY".into(),
                "env_only" => route.env_only = true,
                "missing" => route.id = "custom".into(),
                _ => {
                    let copy = route.clone();
                    altered.providers.push(copy);
                }
            }
            assert!(store
                .preview_opencode_if_current(&altered, "openai", &bytes, &empty)
                .is_err());
            assert!(store
                .restore_opencode_if_current(&altered, "openai", &bytes, &empty)
                .is_err());
            assert!(!store.path().exists());
        }
        store
            .save_profile("openai", "mine", "synthetic-local")
            .unwrap();
        let saved = fs::read(store.path()).unwrap();
        assert!(store
            .restore_opencode_if_current(&catalog, "openai", &bytes, &empty)
            .is_err());
        assert_eq!(fs::read(store.path()).unwrap(), saved);
    }
}
