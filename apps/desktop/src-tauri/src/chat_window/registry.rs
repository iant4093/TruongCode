//! Per-window ownership. Only dirty signals and single-use close challenges
//! leave on a channel, never the draft or any session content.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Instant,
};

use opencode_core::AgentEvent;
use opencode_storage::repository::ChatWindowMessage;
use tauri::ipc::Channel;
use uuid::Uuid;

use super::{
    close::{Choice, Pending, Request},
    Owner, UNAVAILABLE,
};
use crate::{app::chat_window::Review, window_placement::Frame};

const LIMIT: usize = 10;

fn capacity(count: usize) -> Result<(), String> {
    if count >= LIMIT {
        return Err("Close a chat window before opening another.".into());
    }
    Ok(())
}

pub(super) struct Reading {
    pub(super) owner: Owner,
    pub(super) live: Option<ChatWindowMessage>,
    pub(super) lifetime: Weak<()>,
}

struct Entry {
    owner: Owner,
    updates: Option<Channel<Option<Uuid>>>,
    pending: Option<Pending>,
    notified: bool,
    live: Option<ChatWindowMessage>,
    frame: Option<Frame>,
    closing: bool,
    offer: Option<(Uuid, Review)>,
    lifetime: Arc<()>,
    sending: Weak<()>,
}

impl Entry {
    fn retire(&mut self) {
        self.pending = None;
        self.closing = true;
        self.lifetime = Arc::new(());
        self.offer = None;
    }
}

#[derive(Default)]
pub(crate) struct Bridge {
    pub(super) opening: tokio::sync::Mutex<()>,
    entries: Mutex<BTreeMap<String, Entry>>,
}

impl Bridge {
    fn entries(&self) -> Result<MutexGuard<'_, BTreeMap<String, Entry>>, String> {
        self.entries.lock().map_err(|_| UNAVAILABLE.into())
    }

    pub(super) fn find(&self, owner: &Owner) -> Result<Option<String>, String> {
        Ok(self
            .entries()?
            .iter()
            .find_map(|(key, row)| (row.owner == *owner).then(|| key.clone())))
    }

    pub(super) fn check_capacity(&self) -> Result<(), String> {
        capacity(self.entries()?.len())
    }

    pub(crate) fn guard_empty_cleanup(
        &self,
        keep: &mut Vec<String>,
    ) -> Result<Option<tokio::sync::MutexGuard<'_, ()>>, String> {
        let Ok(guard) = self.opening.try_lock() else {
            return Ok(None);
        };
        keep.extend(
            self.entries()?
                .values()
                .map(|entry| entry.owner.id.to_string()),
        );
        Ok(Some(guard))
    }

    pub(super) fn insert(&self, owner: Owner) -> Result<String, String> {
        let mut entries = self.entries()?;
        capacity(entries.len())?;
        let label = format!("chat-{}", Uuid::new_v4().simple());
        entries.insert(
            label.clone(),
            Entry {
                owner,
                updates: None,
                pending: None,
                notified: false,
                live: None,
                frame: None,
                closing: false,
                lifetime: Arc::new(()),
                offer: None,
                sending: Weak::new(),
            },
        );
        Ok(label)
    }

    pub(super) fn remove(&self, label: &str) {
        let entry = self.entries().ok().and_then(|mut map| map.remove(label));
        drop(entry);
    }

    pub(super) fn frame(&self, label: &str) -> Option<Frame> {
        self.entries().ok()?.get(label)?.frame
    }

    pub(super) fn observe_frame(&self, label: &str, frame: Option<Frame>, closing: bool) {
        if let Ok(mut all) = self.entries() {
            if let Some(entry) = all.get_mut(label) {
                entry.frame = frame.or(entry.frame);
                if closing {
                    entry.retire();
                }
            }
        }
    }

    pub(super) fn request_close(&self, label: &str, now: Instant) -> Request {
        let Ok(mut all) = self.entries() else {
            return Request::Wait;
        };
        let Some(entry) = all.get_mut(label) else {
            return Request::Allow;
        };
        if entry.closing {
            return Request::Wait;
        }
        // The page cannot edit until the first subscription. Never hold
        // the registry lock while notifying it or displaying a dialog.
        let Some(channel) = &entry.updates else {
            if entry.sending.upgrade().is_some() {
                return Request::Wait;
            }
            entry.retire();
            return Request::Allow;
        };
        Pending::request(&mut entry.pending, channel, now)
    }

    pub(super) fn fallback(&self, label: &str, request: Uuid) -> bool {
        self.entries()
            .ok()
            .and_then(|mut all| {
                all.get_mut(label)?
                    .pending
                    .as_mut()
                    .map(|p| p.fallback(request))
            })
            .unwrap_or(false)
    }

    pub(super) fn answer_close(
        &self,
        label: &str,
        request: Uuid,
        choice: Choice,
        native: bool,
    ) -> Result<bool, String> {
        let mut all = self.entries()?;
        let entry = all.get_mut(label).ok_or(UNAVAILABLE)?;
        let pending = entry
            .pending
            .as_mut()
            .filter(|p| p.accepts(request, native))
            .ok_or(UNAVAILABLE)?;
        match choice {
            Choice::Review => pending.review(),
            Choice::Keep => entry.pending = None,
            Choice::Discard => {
                if entry.sending.upgrade().is_some() {
                    entry.pending = None;
                    return Err(UNAVAILABLE.into());
                }
                entry.retire();
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn failed_close(&self, label: &str) {
        if let Ok(mut all) = self.entries() {
            if let Some(entry) = all.get_mut(label) {
                entry.closing = false;
            }
        }
    }

    /// Only a user close followed by destruction is eligible for recovery.
    /// Main reload and shutdown clear entries before destroying their windows.
    pub(super) fn dismissed(&self, label: &str) -> Option<(Owner, Option<Frame>)> {
        let entry = self.entries().ok()?.remove(label)?;
        entry.closing.then_some((entry.owner, entry.frame))
    }

    pub(super) fn contains(&self, label: &str) -> bool {
        self.entries().is_ok_and(|map| map.contains_key(label))
    }

    pub(super) fn clear(&self) -> Vec<String> {
        let Ok(mut entries) = self.entries() else {
            return vec![];
        };
        let all = std::mem::take(&mut *entries);
        drop(entries);
        all.into_keys().collect()
    }

    pub(super) fn read(
        &self,
        label: &str,
        updates: Option<Channel<Option<Uuid>>>,
    ) -> Result<Reading, String> {
        let mut entries = self.entries()?;
        let entry = entries
            .get_mut(label)
            .filter(|e| !e.closing)
            .ok_or(UNAVAILABLE)?;
        let old = updates.and_then(|channel| {
            // A reloaded webview must not inherit a prior page's challenge.
            entry.pending = None;
            entry.offer = None;
            entry.lifetime = Arc::new(());
            entry.updates.replace(channel)
        });
        entry.notified = false;
        let data = Reading {
            owner: entry.owner.clone(),
            live: entry.live.clone(),
            lifetime: Arc::downgrade(&entry.lifetime),
        };
        drop(entries);
        drop(old);
        Ok(data)
    }

    /// The challenge is native and scoped to this exact window. Repeated
    /// reads of the same view preserve it. No ID in the request selects a chat.
    pub(super) fn offer(
        &self,
        label: &str,
        lifetime: &Weak<()>,
        review: Option<Review>,
    ) -> Result<Option<Uuid>, String> {
        let mut entries = self.entries()?;
        let entry = entries
            .get_mut(label)
            .filter(|e| !e.closing && Weak::ptr_eq(lifetime, &Arc::downgrade(&e.lifetime)))
            .ok_or(UNAVAILABLE)?;
        let Some(review) = review.filter(|r| {
            r.owns(&entry.owner) && entry.sending.upgrade().is_none() && !entry.notified
        }) else {
            entry.offer = None;
            return Ok(None);
        };
        if let Some((token, existing)) = &entry.offer {
            if *existing == review {
                return Ok(Some(*token));
            }
        }
        let token = Uuid::new_v4();
        entry.offer = Some((token, review));
        Ok(Some(token))
    }

    pub(super) fn reserve(
        &self,
        label: &str,
        token: Uuid,
    ) -> Result<(Review, Weak<()>, Arc<()>), String> {
        let mut entries = self.entries()?;
        let entry = entries
            .get_mut(label)
            .filter(|e| !e.closing && e.pending.is_none() && e.sending.upgrade().is_none())
            .ok_or(UNAVAILABLE)?;
        let (_, review) = entry
            .offer
            .take_if(|(current, review)| *current == token && review.owns(&entry.owner))
            .ok_or(UNAVAILABLE)?;
        let pending = Arc::new(());
        entry.sending = Arc::downgrade(&pending);
        Ok((review, Arc::downgrade(&entry.lifetime), pending))
    }

    pub(super) fn observe(&self, event: &AgentEvent) {
        let id = match event {
            AgentEvent::SessionUpdated { session_id, .. }
            | AgentEvent::SessionHandoff { session_id, .. }
            | AgentEvent::ExternalPrompt { session_id, .. }
            | AgentEvent::TextDelta { session_id, .. }
            | AgentEvent::ToolCallStarted { session_id, .. }
            | AgentEvent::SteerInjected { session_id, .. }
            | AgentEvent::StepFinished { session_id, .. }
            | AgentEvent::ContextCompacted { session_id, .. }
            | AgentEvent::TurnFinished { session_id, .. }
            | AgentEvent::Error {
                session_id: Some(session_id),
                fatal: true,
                ..
            } => *session_id,
            _ => return,
        };
        self.update(id, Some(event));
    }

    pub(super) fn update(&self, id: Uuid, event: Option<&AgentEvent>) {
        let Ok(mut entries) = self.entries() else {
            return;
        };
        let mut wake = Vec::new();
        for entry in entries.values_mut().filter(|e| e.owner.id == id) {
            entry.offer = None;
            match event {
                Some(AgentEvent::TextDelta {
                    message_id, delta, ..
                }) => {
                    if entry.live.as_ref().is_none_or(|s| s.id != *message_id) {
                        entry.live = Some(ChatWindowMessage::streaming(*message_id));
                    }
                    if let Some(text) = &mut entry.live {
                        text.append(delta);
                    }
                }
                Some(
                    AgentEvent::StepFinished { .. }
                    | AgentEvent::TurnFinished { .. }
                    | AgentEvent::Error { .. },
                )
                | None => entry.live = None,
                _ => {}
            }
            if !entry.notified {
                if let Some(channel) = &entry.updates {
                    entry.notified = true;
                    wake.push(channel.clone());
                }
            }
        }
        drop(entries);
        for channel in wake {
            // A dead channel is replaced on reload. Never send user data here.
            let _ = channel.send(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_send_blocks_discard_and_shutdown_revokes_the_entire_review() {
        let bridge = Bridge::default();
        let label = bridge
            .insert(Owner {
                id: Uuid::new_v4(),
                workspace: "/sample".into(),
                created_at: 9,
            })
            .unwrap();
        let read = bridge.read(&label, Some(Channel::new(|_| Ok(())))).unwrap();
        let lease = Arc::new(());
        bridge.entries().unwrap().get_mut(&label).unwrap().sending = Arc::downgrade(&lease);
        let ticket = || {
            let Request::Ask(_, id) = bridge.request_close(&label, Instant::now()) else {
                panic!()
            };
            id
        };
        let sending = ticket();
        assert!(bridge
            .answer_close(&label, sending, Choice::Discard, false)
            .is_err());
        assert!(read.lifetime.upgrade().is_some());
        drop(lease);
        assert!(bridge
            .answer_close(&label, sending, Choice::Discard, false)
            .is_err());
        assert!(bridge
            .answer_close(&label, ticket(), Choice::Discard, false)
            .unwrap());
        bridge.failed_close(&label);
        assert!(bridge.read(&label, None).is_ok());
        let fallback = ticket();
        assert!(bridge.fallback(&label, fallback));
        assert!(bridge
            .answer_close(&label, fallback, Choice::Discard, false)
            .is_err());
        assert_eq!(bridge.clear(), vec![label.clone()]);
        assert!(bridge
            .answer_close(&label, fallback, Choice::Discard, true)
            .is_err());
        assert!(bridge.dismissed(&label).is_none());
        assert!(matches!(
            bridge.request_close(&label, Instant::now()),
            Request::Allow
        ));
    }

    #[test]
    fn only_user_closed_windows_can_be_restored_and_reloaded_labels_cannot_read_old_state() {
        let bridge = Bridge::default();
        let owner = Owner {
            id: Uuid::new_v4(),
            workspace: "/project".into(),
            created_at: 123,
        };
        let initial = bridge.insert(owner.clone()).unwrap();
        let frame: Frame = serde_json::from_value(serde_json::json!({
            "monitor":[100,22],"offset":[0,0],"client":[530,410],"chrome":[2,21],"maximized":true
        }))
        .unwrap();
        bridge.observe_frame(&initial, Some(frame), false);
        assert!(bridge.dismissed(&initial).is_none());
        let user = bridge.insert(owner.clone()).unwrap();
        assert_ne!(initial, user);
        bridge.observe_frame(&user, Some(frame), false);
        bridge.observe_frame(&user, None, true);
        let (id, geometry) = bridge.dismissed(&user).unwrap();
        assert!(id == owner);
        assert_eq!(geometry, Some(frame));
        assert!(bridge.dismissed(&user).is_none());
        let shutdown = bridge.insert(owner.clone()).unwrap();
        bridge.observe_frame(&shutdown, None, true);
        assert_eq!(bridge.clear(), vec![shutdown.clone()]);
        assert!(bridge.dismissed(&shutdown).is_none());
        for label in [&initial, &shutdown, &user] {
            assert!(bridge.read(label, None).is_err());
        }
        for _ in 0..LIMIT {
            bridge
                .insert(Owner {
                    id: Uuid::new_v4(),
                    ..owner.clone()
                })
                .unwrap();
        }
        assert!(bridge.insert(owner).is_err());
        assert_eq!(bridge.clear().len(), LIMIT);
    }
}
