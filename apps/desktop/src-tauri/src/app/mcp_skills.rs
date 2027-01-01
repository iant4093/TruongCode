//! Opt in to MCP skill metadata for a saved global registration. This option
//! does not grant access to instructions, supporting files or any tool.
use super::{AppRuntime, McpAuthState, Runtime, SettingsOverview};
use crate::{dto::McpServerSettingDto, settings::validate_mcp_name};
use opencode_integrations::config::opencode_settings::read_source;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::{atomic::Ordering, Arc, Weak},
};
use toml_edit::{DocumentMut, Item, TableLike};
use uuid::Uuid;

pub(crate) const CHANGED: &str = "The MCP server changed. Refresh Settings and review it again.";
const BUSY: &str = "Finish active work and sign-ins before changing MCP skill discovery.";
const INVALID: &str =
    "Could not change MCP skill discovery. Check your saved server and try again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    workspace_path: String,
    name: String,
    revision: String,
    enabled: bool,
}

pub(super) struct Review {
    runtime: Weak<Runtime>,
    window: u64,
    registration: blake3::Hash,
    revision: String,
}

fn registration(raw: &toml::Table, name: &str) -> Option<blake3::Hash> {
    let entry = raw.get("mcp")?.get("servers")?.get(name)?.as_table()?;
    // A legacy or disabled registration may still have a stale flag. Let
    // the user revoke it by exact key, without allowing an opt-in there.
    if name.is_empty()
        || name.len() > 256
        || name.trim() != name
        || !name.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return None;
    }
    let opted_in = entry.get("skills").and_then(toml::Value::as_bool) == Some(true);
    if !opted_in {
        if validate_mcp_name(name).ok()?.as_str() != name
            || !crate::settings::mcp_registration_enabled(entry)
            || entry
                .get("skills")
                .is_some_and(|v| v.as_bool() != Some(false))
        {
            return None;
        }
        match entry.get("transport")?.as_str()? {
            "stdio" => {
                let command = entry.get("command")?.as_str()?;
                if command.trim().is_empty() || command.chars().any(char::is_control) {
                    return None;
                }
            }
            "http" | "streamable_http" => {
                let value = entry.get("url")?.as_str()?;
                let url = tauri::Url::parse(value).ok()?;
                if !matches!(url.scheme(), "https" | "http")
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || value.chars().any(char::is_control)
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    // Cover the exact server table, including hidden header, environment and
    // OAuth settings. The fingerprint never crosses the IPC boundary.
    toml::to_string(entry)
        .ok()
        .map(|data| blake3::hash(data.as_bytes()))
}

pub(super) fn issue(
    slots: &mut BTreeMap<String, Review>,
    runtime: &Arc<Runtime>,
    window: u64,
    raw: &toml::Table,
    rows: &mut [McpServerSettingDto],
) {
    let mut previous = std::mem::take(slots);
    let owner = Arc::downgrade(runtime);
    for row in rows {
        let Some(registration) = registration(raw, &row.name) else {
            continue;
        };
        let review = previous
            .remove(&row.name)
            .filter(|review| {
                review.window == window
                    && review.runtime.ptr_eq(&owner)
                    && review.registration == registration
            })
            .unwrap_or_else(|| Review {
                runtime: owner.clone(),
                window,
                registration,
                revision: Uuid::new_v4().simple().to_string(),
            });
        row.skills_revision = Some(review.revision.clone());
        slots.insert(row.name.clone(), review);
    }
}

// Change one literal key. Keep comments, table order, dotted names and
// unrelated registrations, including inline tables.
fn render(
    source: &str,
    name: &str,
    enabled: bool,
    expected: blake3::Hash,
) -> Result<String, &'static str> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut raw = body.parse::<toml::Table>().map_err(|_| CHANGED)?;
    if registration(&raw, name) != Some(expected) {
        return Err(CHANGED);
    }
    let mut doc = body.parse::<DocumentMut>().map_err(|_| INVALID)?;
    let mut section: &mut dyn TableLike = doc.as_table_mut();
    let mut target = &mut raw;
    for key in ["mcp", "servers", name] {
        section = section
            .get_mut(key)
            .and_then(Item::as_table_like_mut)
            .ok_or(CHANGED)?;
        target = target
            .get_mut(key)
            .and_then(toml::Value::as_table_mut)
            .ok_or(CHANGED)?;
    }
    if enabled == (target.get("skills").and_then(toml::Value::as_bool) == Some(true)) {
        return Err(CHANGED);
    }
    if enabled {
        if let Some(old) = section.get_mut("skills").and_then(Item::as_value_mut) {
            let mut next = toml_edit::Value::from(true);
            *next.decor_mut() = old.decor().clone();
            *old = next;
        } else {
            section.insert("skills", toml_edit::value(true));
        }
        target.insert("skills".to_owned(), toml::Value::Boolean(true));
    } else {
        section.remove("skills");
        target.remove("skills");
    }
    let mut output = doc.to_string();
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        output = output.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if output.parse::<toml::Table>().map_err(|_| INVALID)? != raw {
        return Err(INVALID);
    }
    if source.len() != body.len() {
        output.insert(0, '\u{feff}');
    }
    Ok(output)
}

impl AppRuntime {
    pub(crate) async fn set_mcp_server_skills(
        &self,
        edit: Edit,
    ) -> Result<SettingsOverview, String> {
        let window = self.review_window.load(Ordering::Acquire);
        let (runtime, registration, _update) = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance()
                || state.aside.is_some()
                || state
                    .mcp_auth_overrides
                    .values()
                    .any(|status| status.state == McpAuthState::Pending)
            {
                return Err(BUSY.into());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            let current = state.mcp_skill_reviews.get(&edit.name).ok_or(CHANGED)?;
            if edit.workspace_path != runtime.workspace_key
                || current.window != window
                || current.revision != edit.revision
                || !current.runtime.ptr_eq(&Arc::downgrade(&runtime))
            {
                return Err(CHANGED.into());
            }
            let registration = current.registration;
            let update = self.try_lock_update().ok_or(BUSY)?;
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            state.mcp_skill_reviews.remove(&edit.name);
            (runtime, registration, update)
        };
        let result: Result<(), String> = async {
            let previous = read_source(&runtime.loaded.paths.global_config).map_err(|_| CHANGED)?;
            let next = render(&previous, &edit.name, edit.enabled, registration)?;
            if self.review_window.load(Ordering::Acquire) != window {
                return Err(CHANGED.into());
            }
            self.rebuild_with_config(
                &runtime,
                Some(&previous),
                Some(&next),
                "MCP skill discovery change",
            )
            .await
            .map_err(|_| INVALID.to_owned())
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview()
            .await
            .map_err(|_| CHANGED.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };

    fn digest(source: &str) -> Option<blake3::Hash> {
        registration(&source.parse::<toml::Table>().unwrap(), "docs")
    }

    #[test]
    fn mcp_skills_preserve_inline_dotted_and_quoted_toml_and_reject_unreviewed_replacements() {
        for source in [
            "[mcp.servers.'docs']\r\ntransport='stdio'\r\ncommand='node'\r\nenv={ KEY='first' } # keep\r\n",
            "mcp.servers.docs = {transport='stdio',command='node',args=['first']} # keep\n",
            "mcp.servers.docs.transport='stdio'\nmcp.servers.docs.command='node'\nmcp.servers.docs.args=['first'] # keep\n",
            "[mcp.servers.docs]\ntransport='streamable_http'\nurl='https://local.test/mcp'\nskills=false\noauth={client_secret='first'} # keep\n",
        ] {
            let revision = digest(source).unwrap();
            for altered in [source.replace("first","replaced"),source.replace("node","new").replace("local.test","other.test")] {
                assert!(render(&altered,"docs",true,revision).is_err());
            }
            assert!(render(source,"docs",false,revision).is_err());
            let enabled = render(source,"docs",true,revision).unwrap();
            assert!(enabled.contains("# keep"));
            assert!(enabled.contains("'first'"));
            if source.contains("\r\n") {
                assert!(!enabled.replace("\r\n","").contains('\n'));
            }
            assert_ne!(digest(&enabled),Some(revision));
            let reset = render(&enabled,"docs",false,digest(&enabled).unwrap()).unwrap();
            assert!(reset.contains("# keep"));
            assert!(!reset.contains("skills"));
        }
    }

    #[test]
    fn mcp_skills_only_enable_on_saved_unambiguous_registrations() {
        for entry in [
            "transport='stdio'\ncommand='node'\nenabled=false",
            "transport='stdio'\ncommand='node'\ndisabled=true",
            "transport='stdio'\ncommand='node'\nenabled=true\ndisabled=true",
            "transport='stdio'\ncommand='node'\ndisabled='bad'",
            "transport='stdio'\ncommand='node'\nskills='yes'",
            "transport='stdio'\ncommand=''",
            "transport='http'\nurl='file:///workspace/foo'",
            "transport='http'\nurl='https://user:private@example.test/'",
            "command='missing transport'",
        ] {
            assert_eq!(digest(&format!("[mcp.servers.docs]\n{entry}")), None);
        }
        for name in ["Docs", "older.docs", " docs", "docs ", "文档", "a#b"] {
            let entry = format!("[mcp.servers.'{name}']\ntransport='stdio'\ncommand='node'");
            assert_eq!(registration(&entry.parse().unwrap(), name), None);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_skills_do_not_change_during_hidden_work_or_authentication() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let path = &fixture.paths().global_config;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let source = "[mcp.servers.docs]\ntransport='stdio'\ncommand='never-run'\nenabled=false\nskills=true\n";
        std::fs::write(path, source).unwrap();
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let runtime = host.require_runtime().await.unwrap();
        let overview = host.settings_overview().await.unwrap();
        let edit = || Edit {
            workspace_path: runtime.workspace_key.clone(),
            name: "docs".into(),
            revision: overview.mcp_servers[0].skills_revision.clone().unwrap(),
            enabled: false,
        };
        let id = Uuid::new_v4();
        host.inner.lock().await.pending_turns.insert(id);
        assert_eq!(host.set_mcp_server_skills(edit()).await.unwrap_err(), BUSY);
        {
            let mut state = host.inner.lock().await;
            state.pending_turns.remove(&id);
            state.mcp_auth_overrides.insert(
                "docs".to_owned(),
                super::super::McpAuthStatus::pending("waiting"),
            );
        }
        assert_eq!(host.set_mcp_server_skills(edit()).await.unwrap_err(), BUSY);
        assert_eq!(std::fs::read_to_string(path).unwrap(), source);
        assert!(provider.requests().is_empty());
        host.shutdown().await;
        provider.shutdown().await;
    }
}
