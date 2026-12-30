//! A terminal's private session pins remain independent of desktop pins.
//! Never write while opening a list. Reread under the lock for each explicit
//! add or remove so concurrent terminals preserve each other's choices.
use super::{workspace_host::directory_id, Host, Overlay, SessionRecord};
use crate::{
    tui::{
        preference_store::{self, StoreLock},
        sessions::SessionAction,
        state::{
            pins::{ChatPins, Intent, Pins, Scope, INVALID, STALE},
            PinSource,
        },
    },
    worktrees::WorkspaceDirectory,
};
use opencode_storage::{repository::MAX_CHAT_PINS as MAX_PINS, snapshots::workspace_hash};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::PathBuf};
use uuid::Uuid;

const MAX_BYTES: u64 = 128 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    session: Uuid,
    created_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileData {
    version: u8,
    workspace: String,
    device: u64,
    directory: u64,
    pins: Vec<Pin>,
}

struct Store {
    directory: PathBuf,
    name: String,
    scope: Scope,
    folder: WorkspaceDirectory,
    project: WorkspaceDirectory,
}

impl Store {
    fn open(host: &Host) -> Result<Self> {
        if !host.workspace_identity_matches() {
            return Err(STALE);
        }
        let root = &host.runtime.workspace_root;
        let directory = preference_store::history_directory(&host.runtime).ok_or(INVALID)?;
        let workspace = workspace_hash(root);
        Ok(Self {
            folder: WorkspaceDirectory::open(&directory).map_err(|_| INVALID)?,
            project: WorkspaceDirectory::open(root).map_err(|_| STALE)?,
            name: format!("tui-pins-{workspace}.json"),
            scope: Scope {
                workspace,
                project: directory_id(root).map_err(|_| STALE)?,
                store: directory_id(&directory).map_err(|_| INVALID)?,
            },
            directory,
        })
    }

    fn current(&self, host: &Host) -> bool {
        self.folder.is_current()
            && self.project.is_current()
            && directory_id(&self.directory).ok() == Some(self.scope.store)
            && directory_id(&host.runtime.workspace_root).ok() == Some(self.scope.project)
            && preference_store::history_directory(&host.runtime).as_ref() == Some(&self.directory)
    }

    fn read(&self) -> Result<FileData> {
        let Some(bytes) =
            preference_store::read_private(&self.directory.join(&self.name), MAX_BYTES)
                .map_err(|_| INVALID)?
        else {
            return Ok(FileData {
                version: 1,
                workspace: self.scope.workspace.clone(),
                device: self.scope.project.device,
                directory: self.scope.project.file,
                pins: Vec::new(),
            });
        };
        let data: FileData = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let mut seen = HashSet::new();
        if data.version != 1
            || data.workspace != self.scope.workspace
            || data.device != self.scope.project.device
            || data.directory != self.scope.project.file
            || data.pins.len() > MAX_PINS
            || data
                .pins
                .iter()
                .any(|pin| pin.session.is_nil() || pin.created_at < 0 || !seen.insert(pin.session))
        {
            return Err(INVALID);
        }
        Ok(data)
    }

    fn display(&self, data: FileData) -> Pins {
        Pins::new(
            self.scope.clone(),
            data.pins.into_iter().map(|p| (p.session, p.created_at)),
        )
    }

    fn load(host: &Host) -> Result<Pins> {
        let store = Self::open(host)?;
        let data = store.read()?;
        if !store.current(host) {
            return Err(STALE);
        }
        Ok(store.display(data))
    }

    fn save(host: &Host, intent: &Intent) -> Result<Pins> {
        let row = host.state.selected_session_record().ok_or(STALE)?;
        let store = Self::open(host)?;
        let current = || store.current(host) && host.pin_owner(intent, row);
        if store.scope != intent.scope || !current() {
            return Err(STALE);
        }
        let lock = StoreLock::acquire(&store.directory.join(format!(".{}.lock", store.name)))
            .map_err(|_| "Session pins are busy or unavailable. Try again.")?;
        preference_store::check_private(&lock.0).map_err(|_| INVALID)?;
        let mut data = store.read()?;
        // Prune deleted, replaced or moved IDs only during this explicit
        // update. Archives are reversible, so retain their place on disk.
        let existing: HashSet<_> = host
            .runtime
            .repository
            .list_sessions_for_workspace(&host.runtime.workspace_key, None)
            .map_err(|_| STALE)?
            .into_iter()
            .filter(|row| row.parent_id.is_none())
            .map(|row| (row.id, row.created_at))
            .collect();
        data.pins
            .retain(|pin| existing.contains(&(pin.session, pin.created_at)));
        if intent.enabled {
            if !data.pins.iter().any(|pin| pin.session == row.id) {
                if data.pins.len() >= MAX_PINS {
                    return Err("Session pin limit reached. Unpin another chat first.");
                }
                data.pins.push(Pin {
                    session: row.id,
                    created_at: row.created_at,
                });
            }
        } else {
            data.pins.retain(|pin| pin.session != row.id);
        }
        let bytes = serde_json::to_vec(&data).map_err(|_| INVALID)?;
        preference_store::replace_checked(
            &store.directory,
            &store.name,
            &bytes,
            MAX_BYTES,
            current,
        )
        .map_err(|_| INVALID)?;
        Ok(store.display(data))
    }
}

impl Host {
    /// Load only the active project's trusted preferences. Another
    /// project's recent rows never authorize a read of its pin store.
    pub(super) fn chat_pins(&self) -> Option<ChatPins> {
        let store = Store::open(self).ok()?;
        let data = store.read().ok()?;
        if data.pins.is_empty()
            || !self.history_input_ready()
            || self.state.active_agent != self.active_agent
            || self.state.model_id != self.runner.config().model.id
            || !self.directory_policy_current()
        {
            return None;
        }
        let access = crate::tui::saved_search::scan::Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        let keys: Vec<_> = data
            .pins
            .into_iter()
            .filter(|pin| access.permits(pin.session))
            .map(|pin| (pin.session, pin.created_at))
            .collect();
        (!keys.is_empty() && store.current(self)).then_some(ChatPins {
            scope: store.scope,
            keys,
        })
    }

    fn pin_owner(&self, intent: &Intent, row: &SessionRecord) -> bool {
        self.state.can_change_session_scope()
            && self.state.local_scope.as_ref().map(|view| view.ticket) == intent.lookup_ticket
            && self
                .state
                .local_scope
                .as_ref()
                .is_none_or(|view| view.painted == Some(row.id))
            && self.active_job.is_none()
            && self.turn_runner.is_none()
            && self
                .prompt_owner(intent.owner)
                .is_some_and(|current| current.created_at == intent.owner_created)
            && row.id == intent.target
            && row.parent_id.is_none()
            && row.workspace_path == self.runtime.workspace_key
            && row.created_at == intent.created_at
            && row.updated_at == intent.updated_at
            && !self.state.session_is_archived(row.id)
            && self.state.session_pinned(row) != intent.enabled
            && self
                .runtime
                .repository
                .get_session(row.id)
                .is_ok_and(|found| found.as_ref() == Some(row))
            && self
                .runtime
                .repository
                .session_archives()
                .is_ok_and(|flags| flags.get(&row.id) != Some(&true))
    }

    fn pin_destination(
        &self,
        owner: Uuid,
        slot: usize,
        source: PinSource,
    ) -> std::result::Result<(SessionRecord, SessionRecord), String> {
        if slot >= 9
            || owner != self.session_id
            || self.state.session_id != Some(owner)
            || !self.state.tab_switch_ready()
        {
            return Err(STALE.into());
        }
        let pins = Store::load(self)?;
        let (rows, markers) = self.session_rows().map_err(|_| INVALID)?;
        let archives = markers.archived;
        let current = rows.iter().find(|row| row.id == owner).ok_or(STALE)?;
        if current.parent_id != self.state.worker_parent
            || archives.contains(&current.parent_id.unwrap_or(owner))
            || !self
                .state
                .tabs
                .find(owner)
                .is_some_and(|tab| tab.owns(current))
        {
            return Err(STALE.into());
        }
        let id = pins
            .slots(&rows, &archives)
            .get(slot)
            .copied()
            .ok_or_else(|| match self.state.keymap.session_pin_hint() {
                Some(key) => {
                    format!("No chat at this pin. Open /sessions and press {key} to pin a chat.")
                }
                None => "No chat at this pin. Set a pin shortcut in /settings keys.".to_owned(),
            })?;
        let target = rows.iter().find(|row| row.id == id).ok_or(STALE)?;
        match (source, &self.state.overlay) {
            (PinSource::Shortcut, Overlay::None) => {}
            (PinSource::Command, Overlay::None) if self.state.current_pin_command(slot) => {}
            (
                PinSource::Picker(expected),
                Overlay::Sessions {
                    action: SessionAction::Browse,
                    pins: shown,
                    matches,
                    sessions,
                    ..
                },
            ) if expected == id
                && **shown == pins
                && self.state.pin_slots().get(slot) == Some(&id)
                && matches.iter().any(|&i| sessions.get(i) == Some(target)) => {}
            _ => return Err(STALE.into()),
        }
        Ok((current.clone(), target.clone()))
    }

    pub(super) async fn open_pin(&mut self, owner: Uuid, slot: usize, source: PinSource) {
        let (current, target) = match self.pin_destination(owner, slot, source) {
            Ok(rows) => rows,
            Err(message) => {
                self.state.sessions_refresh_failed(message);
                return;
            }
        };
        let picker = std::mem::replace(&mut self.state.overlay, Overlay::None);
        let command = if source == PinSource::Command {
            let input = self.state.composer.clone();
            self.state.composer.clear();
            Some(input)
        } else {
            None
        };
        let visit = match self.check_tab_origin(owner) {
            Ok(()) => self.visit_tab(&current, &target).await,
            Err(message) => Err(message),
        };
        self.state.suppress_repeat = true;
        if let Err(message) = visit {
            if self.session_id == owner && self.state.session_id == Some(owner) {
                if let Some(input) = command.filter(|_| self.state.composer.is_empty()) {
                    self.state.composer = input;
                }
                if self.state.overlay.is_none() && self.state.prompt_available() {
                    self.state.overlay = picker;
                }
            }
            self.state.sessions_refresh_failed(message.to_owned());
        }
    }

    pub(super) fn load_session_pins(&mut self, preserve: bool) {
        match Store::load(self) {
            Ok(pins) => self.state.set_session_pins(pins, preserve),
            Err(message) => {
                self.state.set_session_pins(Pins::default(), preserve);
                if matches!(&self.state.overlay, Overlay::Sessions { error: None, .. }) {
                    self.state.sessions_refresh_failed(message.into());
                }
            }
        }
    }

    pub(super) fn set_session_pin(&mut self, ticket: Uuid) {
        let Some(intent) = self.state.take_session_pin(ticket) else {
            return;
        };
        match Store::save(self, &intent) {
            Ok(pins) => {
                self.state.set_session_pins(pins, true);
                if let Overlay::Sessions { error, .. } = &mut self.state.overlay {
                    *error = None;
                }
            }
            Err(message) => self.state.sessions_refresh_failed(message.into()),
        }
    }
}
