//! Ephemeral file navigation. A gesture can act only on a target emitted by
//! the last interactive draw of this review. Coordinate input never reads a
//! repository or resolves paths again.
use super::{parse::unsafe_text, Menu};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Painted {
    pub(in crate::tui) rows: Vec<(Rect, usize)>,
    pub(in crate::tui) selected: Option<usize>,
    pub(in crate::tui) hit: bool,
    pub(in crate::tui) review: Option<usize>,
    pub(in crate::tui) draft: Option<uuid::Uuid>,
    pub(in crate::tui) image: Option<(Rect, usize)>,
    pub(in crate::tui) viewport: Option<Rect>,
    pub(in crate::tui) action: Option<(Rect, usize)>,
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Filter {
    pub(in crate::tui) query: String,
    pub(in crate::tui) matches: Vec<usize>,
    pub(in crate::tui) cursor: usize,
}

impl Filter {
    pub(super) fn confirmed(&self, painted: &Painted) -> Option<usize> {
        painted
            .selected
            .filter(|i| Some(i) == self.matches.get(self.cursor))
    }

    pub(super) fn key<'a>(
        &mut self,
        key: KeyEvent,
        page: usize,
        labels: impl Iterator<Item = &'a str>,
    ) {
        use KeyCode::*;
        let plain = key.modifiers.is_empty();
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, Char('u' | 'U')) {
            self.query.clear();
            self.update(labels);
        } else if plain || key.modifiers == KeyModifiers::SHIFT {
            match key.code {
                Up | BackTab => self.step(false, 1),
                Down | Tab => self.step(true, 1),
                PageUp | PageDown => self.step(key.code == PageDown, page.max(1)),
                Home | End => self.step(key.code == End, usize::MAX),
                Backspace => {
                    self.query.pop();
                    self.update(labels);
                }
                Char(ch) => self.edit(&ch.to_string(), labels),
                _ => {}
            }
        }
    }

    fn update<'a>(&mut self, labels: impl Iterator<Item = &'a str>) {
        let query = self.query.to_lowercase();
        self.matches = labels
            .enumerate()
            .filter_map(|(i, label)| {
                let path = label.to_lowercase();
                query
                    .split_whitespace()
                    .all(|word| path.contains(word))
                    .then_some(i)
            })
            .collect();
        self.cursor = 0;
    }

    fn step(&mut self, down: bool, distance: usize) {
        self.cursor = if down {
            self.cursor
                .saturating_add(distance)
                .min(self.matches.len().saturating_sub(1))
        } else {
            self.cursor.saturating_sub(distance)
        };
    }

    fn edit<'a>(&mut self, text: &str, labels: impl Iterator<Item = &'a str>) {
        if self.query.len().saturating_add(text.len()) <= 128
            && !unsafe_text(text)
            && !text.chars().any(char::is_control)
        {
            self.query.push_str(text);
            self.update(labels);
        }
    }
}

impl Menu {
    pub(in crate::tui) fn invalidate_files(&mut self) {
        self.image_press = None;
        self.painted = Painted::default();
        self.visible_choice = None;
        self.chat.invalidate();
        self.page = 0;
        self.confirm = None;
    }

    pub(in crate::tui) fn filter_paste(&mut self, text: &str) {
        if self.find.is_some() {
            self.paste_find(text);
        } else if let Some(picker) = &mut self.bases {
            picker
                .filter
                .edit(text, picker.items.iter().map(|i| i.label.as_str()));
        } else if let Some(filter) = &mut self.filter {
            filter.edit(text, self.files.iter().map(|f| f.path.as_str()));
        }
        self.painted = Painted::default();
    }

    fn open_file(&mut self, index: usize, review: bool) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        if review && file.hidden != 0 {
            return;
        }
        self.filter = None;
        self.select(index);
        self.confirm = review.then_some(index);
    }

    fn confirm_file(&mut self, visible: Option<usize>) {
        if let Some(index) = self
            .confirm
            .take()
            .filter(|i| Some(*i) == visible && *i == self.selected)
        {
            if let Some(file) = self.files.get_mut(index).filter(|f| f.hidden == 0) {
                file.reviewed = !file.reviewed;
            }
        }
    }

    pub(in crate::tui) fn file_pointer(&mut self, event: MouseEvent) -> bool {
        if self.review_confirmation().is_some() {
            return true;
        }
        if self.bases.is_some() {
            return false;
        }
        let MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Right)) = event.kind
        else {
            return false;
        };
        if !event.modifiers.is_empty() {
            return false;
        }
        let at = Position::new(event.column, event.row);
        if self.confirm.is_some() {
            let visible = self
                .painted
                .action
                .filter(|(area, _)| button == MouseButton::Left && area.contains(at));
            self.confirm_file(visible.map(|(_, index)| index));
        } else {
            let Some((_, index)) = self.painted.rows.iter().find(|(area, _)| area.contains(at))
            else {
                return false;
            };
            self.open_file(*index, button == MouseButton::Right);
        }
        self.painted = Painted::default();
        true
    }

    pub(super) fn file_key(&mut self, key: KeyEvent) -> bool {
        use KeyCode::*;
        let painted = std::mem::take(&mut self.painted);
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty();
        if let Some(filter) = &mut self.filter {
            if plain && press && key.code == Esc {
                self.filter = None;
            } else if plain && press && key.code == Enter {
                if let Some(index) = filter.confirmed(&painted) {
                    self.open_file(index, false);
                }
            } else {
                filter.key(
                    key,
                    painted.rows.len().max(1),
                    self.files.iter().map(|f| f.path.as_str()),
                );
            }
            return true;
        }
        if self.confirm.is_some() {
            if plain && press {
                match key.code {
                    Esc | Char('q') => self.confirm = None,
                    Enter => self.confirm_file(painted.action.map(|(_, i)| i)),
                    _ => {}
                }
            }
            return true;
        }
        if !press
            || self.help
            || self.choice.is_some()
            || self.pending.is_some()
            || self.loading.is_some()
            || self.files.is_empty()
        {
            return false;
        }
        if plain && key.code == Char('/') {
            self.filter = Some(Filter {
                query: String::new(),
                matches: (0..self.files.len()).collect(),
                cursor: self.selected,
            });
        } else if ((plain && key.code == Char('M'))
            || key.modifiers == KeyModifiers::SHIFT && matches!(key.code, Char('m' | 'M')))
            && self.page != 0
        {
            self.open_file(self.selected, true);
        } else {
            return false;
        }
        self.first_g = false;
        true
    }

    pub(super) fn scroll_files(&mut self, down: bool, distance: usize) -> bool {
        self.painted = Painted::default();
        if self.find.is_some() {
            return true;
        }
        if let Some(picker) = &mut self.bases {
            picker.filter.step(down, distance);
            return true;
        }
        if let Some(filter) = &mut self.filter {
            filter.step(down, distance);
            return true;
        }
        self.confirm.is_some() || self.review_confirmation().is_some()
    }
}
