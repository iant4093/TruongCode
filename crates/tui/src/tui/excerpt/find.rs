//! Local literal search over an already approved, formatted preview.
//! The search sees only the preview body. It never opens the source.
use std::ops::Range;

use super::{
    unsafe_character, AppState, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Overlay, Phase,
};
use crate::tui::find::Pattern;
use zeroize::Zeroizing;

const LIMIT: usize = 192;

#[derive(Clone, PartialEq, Eq, Default)]
pub(in crate::tui) struct Find {
    pub(in crate::tui) query: Zeroizing<String>,
    pub(in crate::tui) hit: Option<Range<usize>>,
    pub(in crate::tui) number: usize,
    pub(in crate::tui) count: usize,
    pub(in crate::tui) top: usize,
    anchor: usize,
}

impl Find {
    fn append(&mut self, text: &str) {
        if text.len() > LIMIT.saturating_sub(self.query.len()) || text.chars().any(unsafe_character)
        {
            return;
        }
        self.query.push_str(text);
        self.reset();
    }

    fn reset(&mut self) {
        self.hit = None;
        self.number = 0;
        self.count = 0;
    }

    fn step(&mut self, reverse: bool) {
        if self.count > 0 {
            let step = if reverse { self.count - 1 } else { 1 };
            self.number = (self.number + step) % self.count;
        }
    }

    fn key(&mut self, key: KeyEvent) {
        match (key.code, key.modifiers) {
            (KeyCode::Up, KeyModifiers::NONE)
            | (KeyCode::Enter | KeyCode::F(3), KeyModifiers::SHIFT) => self.step(true),
            (KeyCode::Down | KeyCode::Enter | KeyCode::F(3), KeyModifiers::NONE) => {
                self.step(false)
            }
            (KeyCode::Backspace, KeyModifiers::NONE) => {
                self.query.pop();
                self.reset();
            }
            (KeyCode::Char('u' | 'U'), KeyModifiers::CONTROL) => {
                self.query = Zeroizing::default();
                self.reset();
            }
            (KeyCode::Char(ch), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                self.append(ch.encode_utf8(&mut [0; 4]))
            }
            _ => {}
        }
    }

    /// Keep the original page anchored in text even if the window reflows.
    /// Only the active match and total count survive the scan.
    pub(in crate::tui) fn locate(
        &mut self,
        text: &str,
        rows: &[Range<usize>],
        page: usize,
    ) -> usize {
        let max = rows.len().saturating_sub(page);
        let row_at = |byte| {
            rows.partition_point(|row| row.start <= byte)
                .saturating_sub(1)
        };
        let original = row_at(self.anchor).min(max);
        self.count = 0;
        self.hit = None;
        if !self.query.trim().is_empty() {
            let pattern = Pattern::new(&self.query);
            for range in pattern.ranges(text) {
                if self.count == self.number {
                    self.hit = Some(range);
                }
                self.count += 1;
            }
        }
        self.top = self.hit.as_ref().map_or(original, |hit| {
            row_at(hit.start).saturating_sub(page / 3).min(max)
        });
        original
    }
}

impl AppState {
    /// Interruption hides the preview and blocks editing. A replaced
    /// owner or draft discards the private query and review altogether.
    pub(in crate::tui) fn check_excerpt_find(&mut self) -> bool {
        let Overlay::Excerpt(review) = &self.overlay else {
            return false;
        };
        if !self.prompt_available()
            || !matches!(review.phase, Phase::Preview(_) | Phase::Reference(_))
        {
            return false;
        }
        if review.ticket.current(self) {
            return true;
        }
        self.exit_excerpt();
        false
    }

    pub(super) fn excerpt_find_key(&mut self, key: KeyEvent) -> bool {
        let opening =
            matches!(key.code, KeyCode::Char('f' | 'F')) && key.modifiers == KeyModifiers::CONTROL;
        if !opening && !matches!(&self.overlay, Overlay::Excerpt(review) if review.find.is_some()) {
            return false;
        }
        if !self.check_excerpt_find() {
            return true;
        }
        let Overlay::Excerpt(review) = &mut self.overlay else {
            return true;
        };
        review.armed = None;
        if opening {
            if key.kind == KeyEventKind::Press && review.visible {
                if let Some(find) = review.find.take() {
                    review.offset = find.top;
                } else {
                    review.find = Some(Find {
                        anchor: review.page_start,
                        ..Default::default()
                    });
                }
                review.visible = false;
                self.suppress_repeat = true;
            }
        } else if matches!(
            (key.code, key.modifiers),
            (KeyCode::Esc, KeyModifiers::NONE) | (KeyCode::Char('c' | 'C'), KeyModifiers::CONTROL)
        ) {
            review.find = None;
            review.visible = false;
            self.suppress_repeat = true;
        } else if review.page >= 3 {
            if let Some(find) = &mut review.find {
                find.key(key);
            }
        }
        true
    }

    pub(in crate::tui) fn paste_excerpt_find(&mut self, text: &str) {
        if matches!(&self.overlay, Overlay::Excerpt(review) if review.find.is_some())
            && !self.check_excerpt_find()
        {
            return;
        }
        if let Overlay::Excerpt(review) = &mut self.overlay {
            if let Some(find) = review.find.as_mut().filter(|_| review.visible) {
                find.append(text);
            }
            review.armed = None;
            review.visible = false;
            review.grant_visible = None;
        }
    }
}
