//! Global permission edits. A main-window review is bound to the displayed
//! runtime and the exact ordered rules, including aliases. Never authorize a
//! replacement by the displayed default or the pattern count alone.
use super::{AppRuntime, Runtime, SettingsOverview};
use crate::settings::{
    add_permission_rule, apply_permission, canonical_action, canonical_effect,
    check_single_permission_key, permission_setting, remove_permission_rule,
};
use opencode_integrations::config::opencode_settings::read_source;
use serde::Deserialize;
use std::{
    path::Path,
    sync::{atomic::Ordering, Arc, Weak},
};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "Could not confirm these permission rules. Refresh Settings and review them again.";
const BUSY: &str = "Cannot change permissions while a turn is running. Finish active work first.";
const INVALID: &str = "Could not safely change this permission. Check the rules and try again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DefaultEdit {
    workspace_path: String,
    revision: String,
    action: String,
    effect: String,
    replace_patterns: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleEdit {
    workspace_path: String,
    revision: String,
    action: String,
    pattern: String,
    effect: String,
}

#[derive(Clone)]
pub(super) struct Review {
    owner: Weak<Runtime>,
    window: u64,
    rules: blake3::Hash,
    revision: String,
}

// Serializing the TOML table directly keeps declared rule order. Only a
// random identifier goes over IPC. No hash of a private pattern is exposed.
fn fingerprint(raw: &toml::Table) -> Option<blake3::Hash> {
    serde_json::to_vec(&raw.get("permissions"))
        .ok()
        .map(|data| blake3::hash(&data))
}

pub(super) fn issue(
    slot: &mut Option<Review>,
    runtime: &Arc<Runtime>,
    window: u64,
    raw: &toml::Table,
) -> Option<String> {
    let rules = fingerprint(raw)?;
    let owner = Arc::downgrade(runtime);
    if let Some(current) = slot
        .as_ref()
        .filter(|item| item.window == window && item.rules == rules && item.owner.ptr_eq(&owner))
    {
        return Some(current.revision.clone());
    }
    let revision = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    *slot = Some(Review {
        owner,
        window,
        rules,
        revision: revision.clone(),
    });
    Some(revision)
}

enum Change<'a> {
    // Trusted native callers explicitly request replacement. Legacy IPC can
    // only change a simple default. Reviewed IPC must match the table shape.
    Default(Option<bool>),
    Add(&'a str),
    Remove(&'a str),
}

impl Change<'_> {
    fn apply(&self, raw: &mut toml::Table, action: &str, effect: &str) -> Result<bool, String> {
        match self {
            Self::Add(pattern) => add_permission_rule(raw, action, pattern, effect),
            Self::Remove(pattern) => {
                remove_permission_rule(raw, action, pattern, effect).map(|()| true)
            }
            Self::Default(replace) => {
                let current = permission_setting(raw, action);
                if replace.is_some_and(|confirmed| confirmed != current.has_pattern_rules) {
                    return Err(CHANGED.into());
                }
                if !current.has_pattern_rules {
                    if let Some(rules) = raw.get("permissions").and_then(toml::Value::as_table) {
                        check_single_permission_key(rules, action)?;
                    }
                    if current.effect == effect {
                        return Ok(false);
                    }
                }
                apply_permission(raw, action, effect)?;
                Ok(true)
            }
        }
    }
}

fn original(path: &Path) -> Result<Option<String>, &'static str> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => read_source(path)
            .map(|text| Some(text.to_string()))
            .map_err(|_| INVALID),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(INVALID),
    }
}

// Update only the affected keys. Keep comments, quoted keys, order, and
// unrelated tables in the user's document, including inline permissions.
fn assign(map: &mut dyn TableLike, key: &str, effect: &str) {
    if let Some(value) = map.get_mut(key).and_then(Item::as_value_mut) {
        if value.as_str() == Some(effect) {
            return;
        }
        let mut next = Value::from(effect);
        *next.decor_mut() = value.decor().clone();
        *value = next;
    } else {
        map.insert(key, toml_edit::value(effect));
    }
}

fn render(source: &str, raw: &toml::Table, action: &str) -> Result<String, &'static str> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut doc = body.parse::<DocumentMut>().map_err(|_| INVALID)?;
    let expected = raw
        .get("permissions")
        .and_then(toml::Value::as_table)
        .ok_or(INVALID)?;
    let section = doc
        .entry("permissions")
        .or_insert(Item::Table(Table::new()));
    let inline = section.is_inline_table();
    let map = section.as_table_like_mut().ok_or(INVALID)?;
    if action == "shell" {
        if let Some(alias) = map.remove("bash") {
            if !map.contains_key(action) {
                map.insert(action, alias);
            }
        }
    }
    match expected.get(action) {
        None => {
            map.remove(action);
        }
        Some(toml::Value::String(effect)) => assign(map, action, effect),
        Some(toml::Value::Table(entries)) => {
            if !map.get(action).is_some_and(Item::is_table_like) {
                let value = if inline {
                    Item::Value(Value::InlineTable(InlineTable::new()))
                } else {
                    Item::Table(Table::new())
                };
                map.insert(action, value);
            }
            let rules = map
                .get_mut(action)
                .and_then(Item::as_table_like_mut)
                .ok_or(INVALID)?;
            let removed: Vec<_> = rules
                .iter()
                .filter(|(key, _)| !entries.contains_key(*key))
                .map(|(k, _)| k.to_owned())
                .collect();
            for key in removed {
                rules.remove(&key);
            }
            for (key, value) in entries {
                assign(rules, key, value.as_str().ok_or(INVALID)?);
            }
        }
        _ => return Err(INVALID),
    }
    let mut output = doc.to_string();
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        output = output.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    let parsed = output.parse::<toml::Table>().map_err(|_| INVALID)?;
    // Table equality ignores order. Check evaluation order independently.
    if &parsed != raw
        || crate::settings::permission_settings(&parsed)
            != crate::settings::permission_settings(raw)
    {
        return Err(INVALID);
    }
    if source.len() != body.len() {
        output.insert(0, '\u{feff}');
    }
    Ok(output)
}

impl AppRuntime {
    /// Explicitly replace the global rules for one permission, preserving
    /// the current chat, other actions and all project-level restrictions.
    pub async fn set_permission(
        &self,
        action: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.change_permission(action, effect, Change::Default(None), None)
            .await
    }

    pub(crate) async fn set_simple_permission(
        &self,
        action: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.change_permission(action, effect, Change::Default(Some(false)), None)
            .await
    }

    /// Add or update one global glob. A previous shorthand stays as the
    /// catch-all rule. A mixed shell and bash definition is ambiguous.
    pub async fn add_permission_rule(
        &self,
        action: &str,
        pattern: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.change_permission(action, effect, Change::Add(pattern), None)
            .await
    }

    /// Remove one exact pattern and effect without changing other actions.
    pub async fn remove_permission_rule(
        &self,
        action: &str,
        pattern: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.change_permission(action, effect, Change::Remove(pattern), None)
            .await
    }

    pub(crate) async fn set_permission_here(
        &self,
        request: DefaultEdit,
    ) -> Result<SettingsOverview, String> {
        self.change_permission(
            &request.action,
            &request.effect,
            Change::Default(Some(request.replace_patterns)),
            Some((&request.workspace_path, &request.revision)),
        )
        .await
        .map_err(|_| CHANGED.to_owned())
    }

    pub(crate) async fn edit_permission_rule_here(
        &self,
        request: RuleEdit,
        add: bool,
    ) -> Result<SettingsOverview, String> {
        let op = if add {
            Change::Add(&request.pattern)
        } else {
            Change::Remove(&request.pattern)
        };
        self.change_permission(
            &request.action,
            &request.effect,
            op,
            Some((&request.workspace_path, &request.revision)),
        )
        .await
        .map_err(|_| CHANGED.to_owned())
    }

    async fn change_permission(
        &self,
        action: &str,
        effect: &str,
        change: Change<'_>,
        expected: Option<(&str, &str)>,
    ) -> Result<SettingsOverview, String> {
        let action = canonical_action(action)?;
        let effect = canonical_effect(effect)?;
        let window = self.review_window.load(Ordering::Acquire);
        let (runtime, review, _update) = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.into());
            }
            let runtime = state
                .runtime
                .clone()
                .ok_or_else(|| state.unavailable_error())?;
            let review = match expected {
                Some((workspace, revision)) => {
                    let current = state.permission_review.as_ref().ok_or(CHANGED)?;
                    if workspace != runtime.workspace_key
                        || current.window != window
                        || current.revision != revision
                        || !current.owner.ptr_eq(&Arc::downgrade(&runtime))
                    {
                        return Err(CHANGED.into());
                    }
                    Some(current.rules)
                }
                None => None,
            };
            let update = self.try_lock_update().ok_or(BUSY)?;
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (runtime, review, update)
        };
        let result: Result<(), String> = async {
            let path = &runtime.loaded.paths.global_config;
            let previous = original(path)?;
            let source = previous.as_deref().unwrap_or_default();
            let mut raw = source.parse::<toml::Table>().map_err(|_| INVALID)?;
            if review.is_some() && fingerprint(&raw) != review {
                return Err(CHANGED.into());
            }
            if !change.apply(&mut raw, action, effect)? {
                return Ok(());
            }
            let next = render(source, &raw, action)?;
            if self.review_window.load(Ordering::Acquire) != window {
                return Err(CHANGED.into());
            }
            // Commit under the same compare-and-write lock as the terminal,
            // including rollback on a failed reload.
            self.rebuild_with_config(
                &runtime,
                previous.as_deref(),
                Some(&next),
                "permission change",
            )
            .await
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };

    #[test]
    fn permission_settings_preserve_rule_order_inline_comments_and_crlf() {
        for data in [
            "permissions = { shell = 'ask', read = 'allow' } # unrelated\r\n",
            "permissions.shell = 'ask'\r\npermissions.read = 'allow' # unrelated\r\n",
            "[permissions]\r\nshell = 'ask'\r\nread = 'allow' # unrelated\r\n",
            "[permissions]\r\nbash = 'ask'\r\nread = 'allow' # unrelated\r\n",
            "[permissions]\r\nread = 'allow' # unrelated\r\n[permissions.shell]\r\n'*' = 'ask'\r\n",
        ] {
            let mut source = data.to_owned();
            let mut raw = data.parse::<toml::Table>().unwrap();
            for (op, effect) in [
                (Change::Add("echo *a"), "allow"),
                (Change::Add("echo a*"), "deny"),
                (Change::Add("echo *a"), "deny"),
                (Change::Remove("echo a*"), "deny"),
                (Change::Default(Some(true)), "ask"),
            ] {
                assert!(op.apply(&mut raw, "shell", effect).unwrap());
                source = render(&source, &raw, "shell")
                    .unwrap_or_else(|e| panic!("{e} with {source:?}"));
                assert!(source.contains("# unrelated\r\n"), "{source:?}");
                assert!(!source.replace("\r\n", "").contains('\n'));
                assert_eq!(source.parse::<toml::Table>().unwrap(), raw);
            }
        }
    }

    #[test]
    fn permission_settings_identify_reordering_and_do_not_hash_unrelated_options() {
        let revision = |text: &str| fingerprint(&text.parse::<toml::Table>().unwrap()).unwrap();
        let base = "[permissions.edit]\n'*.rs'='deny'\n'a.*s'='allow'\n";
        let changed = "[permissions.edit]\n'a.*s'='allow'\n'*.rs'='deny'\n";
        assert_ne!(revision(base), revision(changed));
        assert_eq!(
            revision(base),
            revision(&format!("auto_resume=false\n# unrelated\n{base}"))
        );
        let a = "[permissions.shell]\n'echo *'='ask'\n";
        let b = "[permissions.bash]\n'echo *'='deny'\n";
        assert_ne!(revision(&format!("{a}{b}")), revision(&format!("{b}{a}")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn permission_settings_block_hidden_work_reloaded_windows_and_update_install() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let runtime = host.require_runtime().await.unwrap();
        let revision = host
            .settings_overview()
            .await
            .unwrap()
            .permission_revision
            .unwrap();
        let request = || DefaultEdit {
            workspace_path: runtime.workspace_key.clone(),
            revision: revision.clone(),
            action: "edit".into(),
            effect: "deny".into(),
            replace_patterns: false,
        };
        let path = &runtime.loaded.paths.global_config;
        let before = std::fs::read(path).ok();
        let id = Uuid::new_v4();
        host.inner.lock().await.pending_turns.insert(id);
        assert!(host.set_permission_here(request()).await.is_err());
        host.inner.lock().await.pending_turns.remove(&id);
        let update = host.try_lock_update().unwrap();
        assert!(host.set_permission_here(request()).await.is_err());
        drop(update);
        host.disconnect_aside();
        assert!(host.set_permission_here(request()).await.is_err());
        assert_eq!(std::fs::read(path).ok(), before);
        assert_ne!(
            host.settings_overview().await.unwrap().permission_revision,
            Some(revision)
        );
        assert!(provider.requests().is_empty());
        host.shutdown().await;
        provider.shutdown().await;
    }
}
