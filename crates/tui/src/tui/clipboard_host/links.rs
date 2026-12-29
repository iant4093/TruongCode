//! Keyboard access to the same completed, visible references as a pointer.
//! Only the review can switch tabs, on a separate, fresh key after paint.
use super::{Destination, Host, KeyCode, KeyEvent, KeyEventKind, Link, NoticeKind, Overlay};
use crossterm::event::KeyModifiers;

impl Host {
    pub(super) fn reply_shortcut(&self, key: KeyEvent) -> bool {
        key.modifiers == KeyModifiers::ALT
            && matches!(key.code, KeyCode::Char('l' | 'L'))
            && self.state.chat_frame_ready()
            && self.state.keymap.unassigned(key)
            && !self.state.directory_blurred
            && !self.state.selection.active()
            && self.active_clipboard.is_none()
    }

    fn reply_review(&self) -> Option<Box<Link>> {
        let refs = self.state.selection.reply_references(&self.state)?;
        let epoch = self.state.transcript_epoch;
        if self.active_agent != self.state.active_agent
            || !self.workspace_identity_matches()
            || !self.reply_access()
        {
            return None;
        }
        // Validate the source before opening a review or looking up any
        // additional tab. A hidden title is not a cue to load a transcript.
        let mut candidates = refs
            .targets
            .into_iter()
            .filter_map(|id| Destination::capture(&self.state, id))
            .peekable();
        candidates.peek()?;
        // Creating the transcript review may itself write the revision
        // table. Capture the metadata fence after that, before the first
        // title check. Never reuse a label across an intervening write.
        let timeline = self.timeline_revision()?;
        let revision = self.runtime.repository.saved_search_revision().ok()?;
        let mut choices = Vec::new();
        for destination in candidates {
            let id = destination.target.id;
            let source = Link {
                destination,
                index: refs.index,
                message: refs.message,
                created: refs.created,
                reply: true,
                revision,
                epoch,
                screen: None,
                choices: Box::default(),
                visible_reply: None,
            };
            if self.link_source_current(&source) && self.reply_title_allowed(id) {
                choices.push(destination);
            }
        }
        let destination = *choices.first()?;
        let hash = refs
            .visible_reply
            .and_then(|hash| self.guarded_reply_projection(refs.index, hash, &choices));
        if self.runtime.repository.saved_search_revision().ok()? != revision {
            return None;
        }
        Some(Box::new(Link {
            destination,
            index: refs.index,
            message: refs.message,
            created: refs.created,
            reply: true,
            revision: timeline,
            epoch,
            screen: None,
            choices: choices.into_boxed_slice(),
            visible_reply: Some(crate::tui::tabs::ReplyContext { hash, revision }),
        }))
    }

    pub(super) async fn review_reply_links(&mut self) {
        let link = self.reply_review();
        self.state.selection.clear();
        self.state.suppress_repeat = true;
        if let Some(link) = link {
            self.inspect_link(link).await;
        } else {
            self.state.push_notice(
                NoticeKind::Info,
                "No visible links to open chats in the latest reply.",
            );
        }
    }

    // This is a bounded view of the referenced tabs, not a search. Do not
    // route rename, close, paste, filter or tab-number keys into this review.
    pub(super) fn reply_picker_key(&mut self, key: KeyEvent) -> bool {
        let Some(link) = self
            .state
            .tab_link
            .as_deref()
            .filter(|l| !l.choices.is_empty())
        else {
            return false;
        };
        if key.code == KeyCode::Esc
            || (matches!(key.code, KeyCode::Char('c' | 'C'))
                && key.modifiers == KeyModifiers::CONTROL)
            || !self.state.prompt_available()
        {
            return false;
        }
        let Overlay::Tabs {
            selected,
            matches,
            painted,
            closed: false,
            query,
            ..
        } = &self.state.overlay
        else {
            return false;
        };
        if !key.modifiers.is_empty()
            || key.kind != KeyEventKind::Press
            || link.screen.is_none()
            || self.state.directory_blurred
        {
            return true;
        }
        if !query.is_empty()
            || matches.get(*selected) != Some(&link.destination.target.id)
            || !matches
                .iter()
                .copied()
                .eq(link.choices.iter().map(|row| row.target.id))
        {
            self.state.close_overlay();
            return true;
        }
        let next = match key.code {
            KeyCode::Up => selected.saturating_sub(1),
            KeyCode::Down => (*selected + 1).min(matches.len() - 1),
            KeyCode::Enter if *painted == Some(link.destination.target.id) => {
                if self.reply_label_current(link.destination.target.id) {
                    return false; // Continue through linked_tab_key's durable source and owner checks.
                }
                self.state.close_overlay();
                self.state.clipboard_barrier = true;
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Mention changed or unavailable. Your draft was kept.",
                );
                return true;
            }
            _ => return true,
        };
        if next != *selected {
            if let (
                Some(link),
                Overlay::Tabs {
                    selected, painted, ..
                },
            ) = (&mut self.state.tab_link, &mut self.state.overlay)
            {
                link.destination = link.choices[next];
                link.screen = None;
                *selected = next;
                *painted = None;
                self.state.suppress_repeat = true;
            }
        }
        true
    }
}
