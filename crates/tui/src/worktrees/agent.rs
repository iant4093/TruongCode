//! Permission vetoes shared by the interactive worktree tools. Passing
//! these checks never replaces the one-time approval of a concrete preview.
use super::ManagedWorktree;
use opencode_core::{permission::engine::PermissionEngine, PermissionAction, PermissionEffect};

/// The checkout operation and its already-resolved native destination.
#[derive(Clone, Copy)]
pub enum WorktreeAccess<'a> {
    /// Read managed checkout names, branches, heads and status.
    Inspect,
    /// Create a managed checkout from the reviewed commit.
    Create { name: &'a str, destination: &'a str },
    /// Reassign a session without moving files or running project code.
    Move { name: &'a str, destination: &'a str },
    /// Remove a clean, unused managed checkout, keeping its branch.
    Remove { name: &'a str, destination: &'a str },
}

impl WorktreeAccess<'_> {
    /// Check the source checkout as well as the destination before an
    /// agent asks for the one-time worktree approval. A policy can name
    /// the root as "." or as the workspace's normalized absolute path.
    pub fn permitted_in(self, engine: &PermissionEngine, workspace: &str) -> bool {
        if !self.permitted(engine) {
            return false;
        }
        let name = match self {
            Self::Inspect | Self::Move { .. } => return true,
            Self::Create { name, .. } | Self::Remove { name, .. } => name,
        };
        let edit =
            |path: &str| engine.evaluate(PermissionAction::Edit, path) != PermissionEffect::Deny;
        let root = workspace.trim_end_matches('/');
        !workspace.is_empty()
            && edit(".")
            && edit(workspace)
            && edit(&format!("{root}/.git/worktrees/{name}"))
            && (!matches!(self, Self::Create { .. })
                || edit(&format!("{root}/.git/refs/heads/truongcode/{name}")))
    }

    /// Reject denied filesystem and Git operations before review and again
    /// at commit time, even if the user allowed session control generally.
    pub fn permitted(self, engine: &PermissionEngine) -> bool {
        use PermissionAction::{Edit, Read, Shell};
        let allowed =
            |action, target: &str| engine.evaluate(action, target) != PermissionEffect::Deny;
        if !allowed(Read, ".git/worktrees") || !allowed(Shell, "git worktree list") {
            return false;
        }
        let writable = |name: &str, destination: &str| {
            allowed(Edit, destination) && allowed(Edit, &format!(".git/worktrees/{name}"))
        };
        match self {
            Self::Inspect => true,
            Self::Move { name, destination } => {
                allowed(Read, &format!(".git/worktrees/{name}"))
                    && allowed(Read, destination)
                    && allowed(Edit, destination)
            }
            Self::Create { name, destination } => {
                writable(name, destination)
                    && allowed(Edit, &format!(".git/refs/heads/truongcode/{name}"))
                    && allowed(Shell, "git worktree add")
                    && allowed(Shell, &format!("git worktree add {name}"))
                    && allowed(Shell, &format!("git worktree add -- {destination}"))
            }
            Self::Remove { name, destination } => {
                writable(name, destination)
                    && allowed(Read, destination)
                    && allowed(Shell, "git worktree remove")
                    && allowed(Shell, &format!("git worktree remove {name}"))
                    && allowed(Shell, &format!("git worktree remove -- {destination}"))
            }
        }
    }
}

impl ManagedWorktree {
    /// A local review and provider response use exactly the same metadata.
    /// Never include host paths, hooks, Git stderr or arbitrary commit text.
    pub fn summary(&self) -> String {
        format!(
            "{} · {} · {}{}{}",
            self.name,
            self.branch,
            self.head,
            if self.is_current { " · current" } else { "" },
            if self.locked { " · locked" } else { "" }
        )
    }
}

fn safe(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= limit
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(c,
            '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
            '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

impl super::ReviewedWorktreeMove {
    /// Consent to offer a second review for the requesting chat. During
    /// the turn the original workspace remains active and untouched.
    pub fn current_chat_proposal(&self, id: uuid::Uuid, workspace: &str) -> Option<String> {
        let entry = self.entry();
        if workspace == self.destination()
            || ![
                workspace,
                self.repo_root(),
                self.destination(),
                &entry.name,
                &entry.branch,
                &entry.head,
            ]
            .into_iter()
            .all(|text| safe(text, 4096))
        {
            return None;
        }
        Some(format!(
            "Review moving this chat after the turn?\nChat {id}\nWorktree {}\nRepository {}\nBranch {}\nDestination {}\nCommit {}\nThis only opens a review after a successful turn. Nothing moves until you confirm there. Moving includes child chats and clears undo, redo, goals, working directories, effort overrides, worker names and completed shell logs. Files stay in place.",
            entry.name, self.repo_root(), entry.branch, self.destination(), entry.head
        ))
    }

    /// Apply the same Git and destination policy on every host.
    pub fn permitted(&self, engine: &PermissionEngine) -> bool {
        WorktreeAccess::Move {
            name: &self.entry().name,
            destination: self.destination(),
        }
        .permitted(engine)
    }

    /// Complete one-time disclosure shared by both interactive hosts.
    /// The caller still filters credentials before showing any text.
    pub fn agent_preview(
        &self,
        requester: uuid::Uuid,
        workspace: &str,
        family: &opencode_storage::repository::SessionMoveReview,
    ) -> Option<String> {
        fn title(value: &str) -> Option<&str> {
            if value.is_empty() {
                Some("(untitled)")
            } else {
                safe(value, 120).then_some(value)
            }
        }
        let entry = self.entry();
        let root = family.root();
        let children = family.sessions().skip(1).count();
        if children > 16
            || !family.is_independent()
            || root.id == requester
            || root.parent_id.is_some()
            || root.workspace_path != workspace
            || ![
                workspace,
                self.repo_root(),
                self.destination(),
                &entry.name,
                &entry.branch,
                &entry.head,
            ]
            .into_iter()
            .all(|text| safe(text, 4096))
        {
            return None;
        }
        let mut text=format!(
            "Move chat {}\nTitle {}\nRequested by {}\nWorktree {}\nRepository {}\nBranch {}\nDestination {}\nCommit {}\nChild chats {}",
            root.id,title(&root.title)?,requester,entry.name,self.repo_root(),entry.branch,self.destination(),entry.head,children
        );
        for child in family.sessions().skip(1) {
            text.push_str(&format!("\nChild {} · {}", child.id, title(&child.title)?));
        }
        let warning = "Messages and models stay with these chats. The move clears saved goals. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here.";
        text.push_str(&format!(
            "\nUndo snapshots {}\n{warning}",
            family.snapshot_count()
        ));
        Some(text)
    }
}
