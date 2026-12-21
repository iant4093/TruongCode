//! Per-window ownership. Channels only signal a dirty snapshot, so even a late
//! notification cannot deliver content to a closed or replaced webview.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
};

use opencode_core::AgentEvent;
use opencode_storage::repository::ChatWindowMessage;
use tauri::ipc::Channel;
use uuid::Uuid;

use super::{Owner, UNAVAILABLE};
use crate::{app::chat_window::Review, window_placement::Frame};

const LIMIT: usize = 10;

pub(super) struct Reading {
    pub(super) owner: Owner,
    pub(super) live: Option<ChatWindowMessage>,
    pub(super) lifetime: Weak<()>,
}

struct Entry {
    owner: Owner,
    updates: Option<Channel<()>>,
    notified: bool,
    live: Option<ChatWindowMessage>,
    frame: Option<Frame>,
    closing: bool,
    offer: Option<(Uuid, Review)>,
    lifetime: Arc<()>,
    sending: Weak<()>,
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

    pub(super) fn insert(&self, owner: Owner) -> Result<String, String> {
        let mut entries = self.entries()?;
        if entries.len() >= LIMIT {
            return Err("Close a chat window before opening another.".into());
        }
        let label = format!("chat-{}", Uuid::new_v4().simple());
        entries.insert(
            label.clone(),
            Entry {
                owner,
                updates: None,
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
                    entry.closing = true;
                    entry.lifetime = Arc::new(());
                    entry.offer = None;
                }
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
        updates: Option<Channel<()>>,
    ) -> Result<Reading, String> {
        let mut entries = self.entries()?;
        let entry = entries
            .get_mut(label)
            .filter(|e| !e.closing)
            .ok_or(UNAVAILABLE)?;
        let old = updates.and_then(|channel| {
            // A reloaded webview must not inherit a prior page's challenge.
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
            .filter(|e| !e.closing && e.sending.upgrade().is_none())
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
            let _ = channel.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
