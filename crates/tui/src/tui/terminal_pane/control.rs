use super::{paint, Intent, Mode, Panel, Phase, Window};
use crossterm::event::{
    Event, KeyCode as Key, KeyEvent, KeyEventKind as Kind, KeyModifiers as Mods, MouseButton,
    MouseEvent, MouseEventKind,
};
use opencode_tools::terminal::allowed_shell_ids;
use ratatui::layout::{Position, Rect};

impl Panel {
    /// True asks the host to prepare a new, unapproved shell. Nothing in
    /// this path can start a process, write to one, or terminate it.
    pub(in crate::tui) fn command(&mut self, action: Option<&str>) -> Result<bool, &'static str> {
        match action {
            Some("hide") => self.hide(),
            Some("new") => return Ok(true),
            Some(shell) if allowed_shell_ids().contains(&shell) => return Ok(true),
            None if self.visible() => self.hide(),
            None if self.sessions.is_empty() => return Ok(true),
            _ if self.sessions.is_empty() => {
                return Err("No terminals yet. Use /terminal to start one.")
            }
            Some("focus") => self.focus(self.active),
            Some("list") => self.switch(Mode::Menu),
            Some("close") => self.switch(Mode::Close),
            Some(which) => {
                let Some(slot) = which
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .filter(|&i| i < self.sessions.len())
                else {
                    return Err("Use /terminal list to choose an open terminal.");
                };
                self.focus(slot);
            }
            None => self.focus(self.active),
        }
        Ok(false)
    }

    pub(super) fn word(&self) -> &'static str {
        if self.mode == Mode::Open {
            "OPEN"
        } else {
            "CLOSE"
        }
    }

    fn on_review(&mut self, key: KeyEvent) -> Intent {
        if key.kind != Kind::Press || !(key.modifiers - Mods::SHIFT).is_empty() {
            return Intent::Taken;
        }
        let word = self.word();
        match key.code {
            Key::Enter if key.modifiers.is_empty() && self.typed == word.len() => {
                if self.mode == Mode::Open {
                    return Intent::Open;
                }
                self.remove();
            }
            Key::Char(ch)
                if word
                    .as_bytes()
                    .get(self.typed)
                    .is_some_and(|&b| ch == char::from(b)) =>
            {
                self.typed += 1;
                if self.typed == word.len() {
                    // Require a fresh Enter after showing exactly which
                    // operation is about to run. Drain queued Enter first.
                    self.barrier = true;
                    self.armed = false;
                }
            }
            Key::Backspace => self.typed = self.typed.saturating_sub(1),
            _ => self.typed = 0,
        }
        Intent::Taken
    }

    fn select_row(&mut self, row: usize) -> Intent {
        if row < self.sessions.len() {
            self.focus(row);
        } else if row == self.sessions.len() && self.can_add() {
            self.invalidate();
            return Intent::New;
        }
        Intent::Taken
    }

    fn on_menu(&mut self, key: KeyEvent) -> Intent {
        if key.kind != Kind::Press || !key.modifiers.is_empty() {
            return Intent::Taken;
        }
        let Some(menu) = &self.menu else {
            return Intent::Taken;
        };
        let count = usize::from(menu.rows.height);
        let shown = menu.selected == self.selected;
        let Some(code) = self.menu_keys.code(key) else {
            return Intent::Taken;
        };
        match code {
            _ if count == 0 => self.hide(),
            Key::Char('n') => return self.select_row(self.sessions.len()),
            Key::Char('x') if shown && self.selected < self.sessions.len() => {
                self.switch(Mode::Close)
            }
            Key::Down => self.selected = (self.selected + 1) % count,
            Key::Up => self.selected = (self.selected + count - 1) % count,
            Key::Enter if shown => return self.select_row(self.selected),
            Key::F(2) if shown && self.selected < self.sessions.len() => self.focus(self.selected),
            Key::Char(ch) => {
                if let Some(i) = ch.to_digit(10).and_then(|n| n.checked_sub(1)) {
                    if (i as usize) < self.sessions.len() {
                        self.focus(i as usize);
                    }
                }
            }
            _ => {}
        }
        Intent::Taken
    }

    fn menu_pointer(&mut self, mouse: MouseEvent, point: Position) -> Intent {
        let Some(menu) = &mut self.menu else {
            return Intent::Taken;
        };
        let pressed = menu.pressed.take();
        if !mouse.modifiers.is_empty() || !menu.rows.contains(point) {
            return Intent::Taken;
        }
        let row = usize::from(point.y - menu.rows.y);
        match mouse.kind {
            MouseEventKind::Moved => self.selected = row,
            MouseEventKind::Down(MouseButton::Left) => {
                self.selected = row;
                menu.pressed = Some(point);
            }
            MouseEventKind::Up(MouseButton::Left) if pressed == Some(point) => {
                return self.select_row(row);
            }
            _ => {}
        }
        Intent::Taken
    }

    fn on_shell(&mut self, key: KeyEvent, area: Rect) {
        self.notice = None;
        match (key.code, key.modifiers) {
            (Key::F(2), Mods::NONE) if key.kind == Kind::Press => self.switch(Mode::Menu),
            (Key::F(3), Mods::NONE) if key.kind == Kind::Press => {
                if paint::split(area) {
                    self.switch(Mode::Docked);
                } else {
                    self.hide();
                }
            }
            (Key::F(2 | 3 | 12), _) => {}
            (Key::PageUp | Key::PageDown, Mods::SHIFT) => {
                if let Some(session) = self.current() {
                    let rows = paint::body(area).height.saturating_sub(1).max(1) as isize;
                    session.scroll(if key.code == Key::PageUp { rows } else { -rows });
                }
            }
            _ if self.phase == Some(Phase::Live) => {
                if let Some(session) = self.sessions.get_mut(self.active) {
                    self.notice = session.key(key).err();
                }
            }
            _ => {}
        }
    }

    fn pointer(&mut self, mouse: MouseEvent, area: Rect) -> Intent {
        let point = Position::new(mouse.column, mouse.row);
        if self.mode == Mode::Menu {
            return self.menu_pointer(mouse, point);
        }
        if !matches!(self.mode, Mode::Focused | Mode::Docked) {
            return Intent::Taken;
        }
        if !paint::pane(area).contains(point) {
            if self.mode == Mode::Docked {
                return Intent::Pass;
            }
            if mouse.modifiers.is_empty()
                && mouse.kind == MouseEventKind::Down(MouseButton::Left)
                && self.chat_area(area).contains(point)
                && paint::split(area)
            {
                self.switch(Mode::Docked);
            }
            return Intent::Taken;
        }
        if !mouse.modifiers.is_empty() {
            return Intent::Taken;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if self.mode == Mode::Docked => {
                self.focus(self.active)
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if paint::body(area).contains(point) =>
            {
                if let Some(session) = self.current() {
                    session.scroll(if mouse.kind == MouseEventKind::ScrollUp {
                        3
                    } else {
                        -3
                    });
                }
            }
            _ => {}
        }
        Intent::Taken
    }

    pub(in crate::tui) fn input(&mut self, event: &Event, window: Window) -> Intent {
        if !self.private() {
            return Intent::Pass;
        }
        match event {
            Event::FocusLost => {
                self.hide();
                return Intent::Pass;
            }
            Event::FocusGained | Event::Resize(..) => {
                self.invalidate();
                return Intent::Pass;
            }
            _ => {}
        }
        if matches!(event, Event::Key(key) if key.kind==Kind::Press &&
            (key.code == Key::F(12) && key.modifiers.is_empty()
                || matches!(self.mode,Mode::Menu|Mode::Open|Mode::Close)
                    && (key.code == Key::Esc || (key.modifiers==Mods::CONTROL && key.code==Key::Char('c')))))
        {
            self.hide();
            return Intent::Taken;
        }
        self.poll();
        if self.painted != Some(window) || self.barrier || !self.armed {
            if !self.barrier && self.painted != Some(window) {
                self.invalidate();
            }
            return Intent::Taken;
        }
        let area = Rect::new(0, 0, window.width, window.height);
        if let Event::Mouse(mouse) = event {
            return self.pointer(*mouse, area);
        }
        if let Some(menu) = self.menu.as_mut() {
            menu.pressed = None;
        }
        if self.mode == Mode::Docked {
            if matches!(event,Event::Key(key) if key.kind==Kind::Press && key.code==Key::F(3) && key.modifiers.is_empty())
            {
                self.focus(self.active);
                return Intent::Taken;
            }
            return Intent::Pass;
        }
        match event {
            Event::Key(key) if key.kind != Kind::Release => match self.mode {
                Mode::Menu => return self.on_menu(*key),
                Mode::Open | Mode::Close => return self.on_review(*key),
                Mode::Focused => self.on_shell(*key, area),
                _ => {}
            },
            Event::Paste(text) => {
                self.typed = 0;
                if self.mode == Mode::Focused && self.phase == Some(Phase::Live) {
                    if let Some(session) = self.sessions.get_mut(self.active) {
                        self.notice = session.paste(text).err();
                    }
                }
            }
            _ => {}
        }
        Intent::Taken
    }
}
