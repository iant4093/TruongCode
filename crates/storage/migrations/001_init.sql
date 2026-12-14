-- opencode-rs initial schema (Phase 0, T0.3).
-- All timestamps are Unix epoch milliseconds and all ids are hyphenated UUID strings.
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sessions (
    id             TEXT PRIMARY KEY NOT NULL,
    parent_id      TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    title          TEXT NOT NULL DEFAULT '',
    workspace_path TEXT NOT NULL,
    mode           TEXT NOT NULL DEFAULT 'build',
    model_id       TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_parent_id ON sessions(parent_id);
CREATE INDEX IF NOT EXISTS idx_sessions_updated_at ON sessions(updated_at DESC);

CREATE TABLE IF NOT EXISTS messages (
    id         TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    role       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_messages_session_seq ON messages(session_id, seq);

CREATE TABLE IF NOT EXISTS message_parts (
    id           TEXT PRIMARY KEY NOT NULL,
    message_id   TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    seq          INTEGER NOT NULL,
    kind         TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    UNIQUE(message_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_message_parts_message_seq ON message_parts(message_id, seq);

CREATE TABLE IF NOT EXISTS permission_approvals (
    id             TEXT PRIMARY KEY NOT NULL,
    workspace_path TEXT NOT NULL,
    action         TEXT NOT NULL,
    pattern        TEXT NOT NULL,
    effect         TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    UNIQUE(workspace_path, action, pattern)
);

CREATE INDEX IF NOT EXISTS idx_permission_approvals_workspace
    ON permission_approvals(workspace_path);

CREATE TABLE IF NOT EXISTS snapshots (
    id            TEXT PRIMARY KEY NOT NULL,
    session_id    TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_id    TEXT NOT NULL,
    git_tree_oid  TEXT NOT NULL,
    files_json    TEXT NOT NULL DEFAULT '[]',
    created_at    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_snapshots_session_created
    ON snapshots(session_id, created_at, id);

PRAGMA user_version = 1;
