//! Installed release details. Opening this panel never checks for updates.
use super::{
    markdown::{wrap_ranges, WrapMode},
    state::{AppState, NoticeKind, Overlay},
};
use crate::cli::highlights::{embedded, EMPTY};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    items: Vec<String>,
    rows: Vec<(usize, Range<usize>)>,
    width: usize,
    offset: usize,
    page: usize,
}

impl View {
    fn new(mut items: Vec<String>) -> Self {
        if items.is_empty() {
            items.push(EMPTY.to_owned());
        }
        Self {
            items,
            ..Default::default()
        }
    }

    pub(super) fn layout(&mut self, width: usize, page: usize) {
        self.page = page.max(1);
        if width != self.width && width > 0 {
            // Keep the first visible grapheme in view across a rewrap.
            let anchor = self
                .rows
                .get(self.offset)
                .map(|(item, span)| (*item, span.start));
            self.rows.clear();
            self.width = width;
            for (id, item) in self.items.iter().enumerate() {
                self.rows.extend(
                    wrap_ranges(item, width, WrapMode::Word)
                        .into_iter()
                        .map(|span| (id, span)),
                );
            }
            if let Some((id, start)) = anchor {
                self.offset = self.rows.partition_point(|(item, span)| {
                    *item < id || (*item == id && span.end <= start)
                });
            }
        }
        self.scroll(0);
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.offset = self
            .offset
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(self.page));
    }

    pub(super) fn lines(&self) -> impl Iterator<Item = (bool, &str)> {
        self.rows
            .iter()
            .skip(self.offset)
            .take(self.page)
            .map(|(id, range)| (range.start == 0, &self.items[*id][range.clone()]))
    }

    pub(super) fn position(&self) -> Option<(usize, usize)> {
        (self.rows.len() > self.page).then_some((self.offset + self.page, self.rows.len()))
    }
}

impl AppState {
    pub(super) fn open_highlights(&mut self, slash: bool) {
        self.suppress_repeat = true;
        if !self.prompt_available() || self.overlay.is_modal() {
            return;
        }
        if slash {
            let draft = self.composer.text();
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
                || self.has_files()
                || !draft.starts_with('/')
                || draft
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /highlights without arguments or Ctrl+P to keep this draft.",
                );
                return;
            }
            self.composer.clear();
        }
        self.reset_interrupt();
        self.overlay = Overlay::Highlights(Box::new(View::new(embedded().items)));
    }

    pub(super) fn highlights_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if (key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')))
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            if key.kind == KeyEventKind::Press {
                self.close_overlay();
                self.suppress_repeat = true;
                self.refresh_completion_overlay();
            }
            return;
        }
        let Overlay::Highlights(view) = &mut self.overlay else {
            return;
        };
        if !key.modifiers.is_empty() {
            return;
        }
        let n = view.page.max(1) as isize;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => view.scroll(-1),
            KeyCode::Down | KeyCode::Char('j') => view.scroll(1),
            KeyCode::PageUp => view.scroll(-n),
            KeyCode::PageDown | KeyCode::Char(' ') => view.scroll(n),
            KeyCode::Home => view.scroll(isize::MIN),
            KeyCode::End => view.scroll(isize::MAX),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::{
        completions::{tui_builtin_commands, SlashCommand},
        render,
    };
    use ratatui::{backend::TestBackend, Terminal};
    use std::time::Instant;

    fn chat() -> AppState {
        let mut s = AppState::new("workspace");
        s.session_id = Some(uuid::Uuid::new_v4());
        s
    }

    fn key(s: &mut AppState, code: KeyCode) {
        assert!(s
            .handle_key(KeyEvent::new(code, KeyModifiers::NONE), Instant::now())
            .is_empty());
    }

    fn paint(s: &mut AppState, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| render::draw_interactive(f, s)).unwrap();
        term.backend()
            .buffer()
            .content()
            .chunks(usize::from(w))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn highlights_stay_local_and_restore_the_palette_draft_even_with_custom_command() {
        for custom in [false, true] {
            let mut cmds = tui_builtin_commands();
            if custom {
                cmds.push(SlashCommand::custom(
                    "highlights",
                    "Project digest",
                    "NEVER SEND",
                ));
            }
            let mut s = chat().with_commands(cmds);
            s.composer.set_text("editable workspace prompt");
            s.composer.move_left();
            let cursor = s.composer.cursor();
            s.open_palette();
            s.edit_palette_query(Some("what's new"));
            assert!(s.accept_palette().is_empty());
            assert!(matches!(s.overlay, Overlay::Highlights(_)));
            assert!(paint(&mut s, 76, 24).contains("What's new"));
            key(&mut s, KeyCode::Esc);
            assert!(s.overlay.is_none());
            assert_eq!(s.composer.text(), "editable workspace prompt");
            assert_eq!(s.composer.cursor(), cursor);
            if custom {
                assert!(!s
                    .commands
                    .iter()
                    .any(|cmd| cmd.name == "highlights" && cmd.is_builtin()));
            }
        }
    }

    #[test]
    fn highlights_scroll_rewrap_and_end_at_the_last_message_without_markdown_rendering() {
        let mut s = chat();
        let mut items: Vec<_> = (0..35)
            .map(|i| format!("Change {i} • 修正 🪴 {i} repeated story"))
            .collect();
        items[0] = "**plain**".into();
        items.push("Last headline".into());
        s.overlay = Overlay::Highlights(Box::new(View::new(items)));
        assert!(paint(&mut s, 42, 14).contains("**plain**"));
        key(&mut s, KeyCode::PageDown);
        let first = paint(&mut s, 42, 14);
        assert!(!first.contains("**plain**"));
        let Overlay::Highlights(view) = &s.overlay else {
            panic!("missing release")
        };
        let (anchor, pos) = view.rows[view.offset].clone();
        let _ = paint(&mut s, 30, 17);
        let Overlay::Highlights(view) = &s.overlay else {
            panic!("missing release")
        };
        let (id, span) = &view.rows[view.offset];
        assert_eq!(*id, anchor);
        assert!(span.contains(&pos.start));
        key(&mut s, KeyCode::End);
        assert!(paint(&mut s, 30, 17).contains("Last headline"));
        s.move_overlay_selection(isize::MIN);
        assert!(paint(&mut s, 42, 14).contains("**plain**"));
        let _ = paint(&mut s, 11, 4);
        assert!(paint(&mut s, 70, 20).contains("**plain**"));
        key(&mut s, KeyCode::Enter);
        assert!(s.overlay.is_none());
    }

    #[test]
    fn highlights_reject_arguments_and_do_not_take_a_selected_prompt() {
        let mut s = chat();
        s.composer.set_text("/highlights extra");
        assert!(s.typed_navigation().unwrap().is_empty());
        assert_eq!(s.composer.text(), "/highlights extra");
        assert!(!matches!(s.overlay, Overlay::Highlights(_)));
        s.composer.set_text("/highlights");
        s.composer.move_left();
        s.open_highlights(true);
        assert_eq!(s.composer.text(), "/highlights");
        assert!(!matches!(s.overlay, Overlay::Highlights(_)));
        s.composer.set_text("/highlights");
        key(&mut s, KeyCode::Enter);
        assert!(matches!(s.overlay, Overlay::Highlights(_)));
        assert!(s.composer.text().is_empty());
    }
}
