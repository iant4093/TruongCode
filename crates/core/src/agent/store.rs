//! Conversation persistence boundary for the agent runtime.
//!
//! `opencode-core` cannot depend on `opencode-storage`, so the runner only
//! knows this two-method trait. The SQLite implementation is
//! `impl MessageStore for SqliteRepository` in `crates/storage/src/repository.rs`;
//! [`InMemoryMessageStore`] is a small, fully functional implementation used by
//! tests and embedders that do not need durable history.

use std::sync::Mutex;

use uuid::Uuid;

use crate::message::Message;

use super::AgentError;

/// Read/write access to a session's ordered conversation history.
///
/// Both methods are synchronous to match the natural implementations: the
/// SQLite repository (`SqliteRepository` in `opencode-storage`) is synchronous
/// and internally serialized, and a test store needs no async runtime. The
/// runner calls them from its async loop; a remote or slow store should keep
/// its own work off the async executor.
///
/// Implementations must preserve message order and treat [`Message::id`] as
/// the upsert key: saving a message with an existing id rewrites that message
/// in place instead of appending a duplicate (matching
/// `SqliteRepository::save_message`).
pub trait MessageStore: Send + Sync {
    /// Load every message stored for `session_id`, oldest first.
    ///
    /// An unknown session or a session without messages yields an empty
    /// vector; storage failures are reported as [`AgentError::Storage`].
    fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, AgentError>;

    /// Insert or rewrite `message` (keyed by [`Message::id`]).
    ///
    /// Rewriting an existing message preserves its position in the history.
    fn save_message(&self, message: &Message) -> Result<(), AgentError>;

    /// Rename the session (used by async titling, which lands in T1.D2).
    ///
    /// The default implementation is a no-op so stores without session
    /// metadata (such as [`InMemoryMessageStore`]) need not implement it.
    /// The `SqliteRepository` adapter delegates to its inherent
    /// `update_session_title` and maps `StorageError` into
    /// [`AgentError::Storage`].
    fn update_session_title(&self, _session_id: Uuid, _title: &str) -> Result<(), AgentError> {
        Ok(())
    }
}

/// In-memory [`MessageStore`] used by tests and non-durable embedders.
///
/// Messages are kept in insertion order in a single `Mutex<Vec<Message>>`.
/// [`MessageStore::save_message`] upserts by [`Message::id`]: an existing
/// message is replaced in place (order preserved), a new message is appended.
/// [`MessageStore::load_messages`] returns the messages whose `session_id`
/// matches, in insertion order. A poisoned lock is reported as
/// [`AgentError::Storage`] instead of panicking.
///
/// It stores no session metadata, so the default no-op
/// [`MessageStore::update_session_title`] is used.
#[derive(Debug, Default)]
pub struct InMemoryMessageStore {
    messages: Mutex<Vec<Message>>,
}

impl InMemoryMessageStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Vec<Message>>, AgentError> {
        self.messages.lock().map_err(|_| {
            AgentError::Storage("in-memory message store lock was poisoned".to_owned())
        })
    }
}

impl MessageStore for InMemoryMessageStore {
    fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, AgentError> {
        let messages = self.lock()?;
        Ok(messages
            .iter()
            .filter(|message| message.session_id == session_id)
            .cloned()
            .collect())
    }

    fn save_message(&self, message: &Message) -> Result<(), AgentError> {
        let mut messages = self.lock()?;
        match messages.iter_mut().find(|stored| stored.id == message.id) {
            Some(stored) => {
                if stored.session_id != message.session_id {
                    return Err(AgentError::Storage(format!(
                        "message {} already belongs to session {}, not {}",
                        message.id, stored.session_id, message.session_id
                    )));
                }
                *stored = message.clone();
            }
            None => messages.push(message.clone()),
        }
        Ok(())
    }
}
