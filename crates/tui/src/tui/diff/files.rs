//! Ephemeral file navigation. A gesture can act only on a target emitted by
//! the last interactive draw of this review. Coordinate input never reads a
//! repository or resolves paths again.
use super::{bases::OptionRow, parse::unsafe_text, File, Menu};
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
    pub(in crate::tui) remaining: bool,
}

pub(super) enum Choices<'a> {
    Files(&'a [File], usize),
    Bases(&'a [OptionRow]),
}

impl Filter {
    pub(super) fn confirmed(&self, painted: &Painted) -> Option<usize> {
        painted
            .selected
            .filter(|i| Some(i) == self.matches.get(self.cursor))
    }

    pub(super) fn key(&mut self, key: KeyEvent, page: usize, choices: Choices<'_>) {
        use KeyCode::*;
        let plain = key.modifiers.is_empty();
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, Char('u' | 'U')) {
            self.query.clear();
            self.update(choices);
            // Explicit clear returns to the first match in the chosen scope.
            self.cursor = 0;
        } else if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, Char('r' | 'R'))
            && matches!(choices, Choices::Files(..))
        {
            self.remaining = !self.remaining;
            self.update(choices);
        } else if plain || key.modifiers == KeyModifiers::SHIFT {
            match key.code {
                Up | BackTab => self.step(false, 1),
                Down | Tab => self.step(true, 1),
                PageUp | PageDown => self.step(key.code == PageDown, page.max(1)),
                Home | End => self.step(key.code == End, usize::MAX),
                Backspace => {
                    self.query.pop();
                    self.update(choices);
                }
                Char(ch) => self.edit(&ch.to_string(), choices),
                _ => {}
            }
        }
    }

    fn update(&mut self, choices: Choices<'_>) {
        let query = self.query.to_lowercase();
        let matches = |label: &str| {
            let path = label.to_lowercase();
            query.split_whitespace().all(|word| path.contains(word))
        };
        match choices {
            Choices::Bases(rows) => {
                self.matches = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| matches(&row.label).then_some(i))
                    .collect();
                self.cursor = 0;
            }
            Choices::Files(files, selected) => {
                // Index the original occurrence, even if two writes have the same path.
                // If it drops out, advance to the next match and wrap once.
                let current = self.matches.get(self.cursor).copied().unwrap_or(selected);
                self.matches = files
                    .iter()
                    .enumerate()
                    .filter_map(|(i, file)| {
                        ((!self.remaining || !file.reviewed) && matches(&file.path)).then_some(i)
                    })
                    .collect();
                self.cursor = self.matches.iter().position(|&i| i >= current).unwrap_or(0);
            }
        }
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

    fn edit(&mut self, text: &str, choices: Choices<'_>) {
        if self.query.len().saturating_add(text.len()) <= 128
            && !unsafe_text(text)
            && !text.chars().any(char::is_control)
        {
            self.query.push_str(text);
            self.update(choices);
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
            picker.filter.edit(text, Choices::Bases(&picker.items));
        } else if let Some(filter) = &mut self.filter {
            filter.edit(text, Choices::Files(&self.files, self.selected));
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
        if self.filter.take().is_some() {
            self.invalidate_files();
        }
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
                self.invalidate_files();
            } else if plain && press && key.code == Enter {
                if let Some(index) = filter.confirmed(&painted) {
                    self.open_file(index, false);
                }
            } else {
                filter.key(
                    key,
                    painted.rows.len().max(1),
                    Choices::Files(&self.files, self.selected),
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
                remaining: false,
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
        let painted = std::mem::take(&mut self.painted);
        if self.find.is_some() {
            return true;
        }
        if let Some(picker) = &mut self.bases {
            picker.filter.step(down, distance);
            return true;
        }
        if let Some(filter) = &mut self.filter {
            if filter.confirmed(&painted).is_some() {
                filter.step(down, distance);
            }
            return true;
        }
        self.confirm.is_some() || self.review_confirmation().is_some()
    }
}
