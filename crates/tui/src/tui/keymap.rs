//! Trusted, per-user bindings for the terminal. Keyboard configuration
//! chooses existing actions by name, never bytes to replay into another
//! mode. Invalid replacements do not displace a working keymap.
mod actions;
mod bindings;
mod help;
#[cfg(test)]
mod tests;

use self::bindings::Stroke;
use super::{display::TranscriptDisplay, preference_store};
use crossterm::event::KeyEvent;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::{fmt, path::Path};

pub(super) const FILE: &str = "tui-keys.json";
const MAX_BYTES: u64 = 16 * 1024;

macro_rules! actions {
    ($($action:ident => ($id:literal,$name:literal,$defaults:literal)),+ $(,)?) => {
        #[derive(Copy,Clone,Debug,PartialEq,Eq)]
        enum Action { $($action),+ }
        impl Action {
            const ALL:&'static [Self]=&[$(Self::$action),+];
            fn id(self)->&'static str {match self {$(Self::$action => $id),+}}
            fn label(self)->&'static str {match self {$(Self::$action => $name),+}}
            fn defaults(self)->&'static str {match self {$(Self::$action => $defaults),+}}
        }
    };
}
actions! {
    Leader => ("leader","Shortcut prefix","ctrl+x"),
    NextTab => ("session.tab.next","Next tab","ctrl+tab,<leader>]"),
    PreviousTab => ("session.tab.previous","Previous tab","ctrl+shift+tab,<leader>["),
    CloseTab => ("session.tab.close","Close tab","ctrl+shift+w,<leader>d"),
    ReopenTab => ("session.tab.reopen","Reopen tab","ctrl+shift+t,<leader>u"),
    Tabs => ("session.tab.list","Find tabs","<leader>t"),
    Sessions => ("session.list","Find sessions","ctrl+l,ctrl+r"),
    New => ("session.new","New session","ctrl+n"),
    Agent => ("agent.cycle","Next primary agent","shift+tab"),
    PreviousAgent => ("agent.cycle.reverse","Previous primary agent","f4"),
    Variant => ("variant.cycle","Cycle reasoning effort","ctrl+t"),
    Mode => ("mode.cycle","Toggle Build / Plan","tab"),
    Settings => ("settings.open","Display settings","f3"),
    Thinking => ("session.thinking.toggle","Toggle thinking","f6"),
    Tools => ("session.tool.details","Toggle tool details","f7"),
    LineStart => ("input.line.home","Logical line start","ctrl+a,home"),
    LineEnd => ("input.line.end","Logical line end","ctrl+e,end"),
    BufferStart => ("input.buffer.home","Draft start","none"),
    BufferEnd => ("input.buffer.end","Draft end","none"),
    NextWord => ("input.word.forward","Next word","ctrl+right,alt+right,alt+f"),
    PreviousWord => ("input.word.backward","Previous word","ctrl+left,alt+left,alt+b"),
    DropWord => ("input.delete.word.backward","Delete previous word","ctrl+w,alt+backspace,ctrl+backspace"),
    DeleteWord => ("input.delete.word.forward","Delete next word","ctrl+delete,alt+delete,alt+d"),
}

impl Action {
    fn editor(self) -> bool {
        self.id().starts_with("input.")
    }
    fn parse(self, raw: &str) -> Option<Vec<Stroke>> {
        if raw.trim().eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        let mut keys: Vec<Stroke> = Vec::new();
        for key in raw.split(',') {
            let key = Stroke::parse(key)?;
            if keys.len() >= 4
                || self == Self::Leader && key.leader
                || keys
                    .iter()
                    .any(|other| other.matches(key) || key.matches(*other))
            {
                return None;
            }
            keys.push(key);
        }
        Some(keys)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    action: Action,
    keys: Vec<Stroke>,
    previous: Vec<Stroke>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Keymap(Vec<Binding>);

impl Keymap {
    pub(super) fn read(directory: &Path, root: &Path) -> Option<Self> {
        let trusted = preference_store::trusted_directory(directory, root)?;
        match preference_store::read_owned(&trusted.join(FILE), MAX_BYTES).ok()? {
            None => Some(Self::default()),
            Some(bytes) => serde_json::from_slice(&bytes).ok(),
        }
    }

    fn get(&self, action: Action) -> Option<&Binding> {
        self.0.iter().find(|b| b.action == action)
    }

    fn bound(&self, stroke: Stroke) -> Option<Action> {
        self.0
            .iter()
            .find(|b| b.keys.iter().any(|key| key.matches(stroke)))
            .map(|b| b.action)
    }

    fn replaced(&self, stroke: Stroke) -> bool {
        self.0
            .iter()
            .any(|b| b.previous.iter().any(|key| key.matches(stroke)))
    }

    pub(super) fn is_leader(&self, view: TranscriptDisplay, key: KeyEvent) -> bool {
        let stroke = Stroke::pressed(key, false);
        match self.bound(stroke) {
            Some(action) => action == Action::Leader,
            None => self.get(Action::Leader).is_none() && view.leader_key(key),
        }
    }
}

impl<'de> Deserialize<'de> for Keymap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bindings;
        impl<'de> Visitor<'de> for Bindings {
            type Value = Keymap;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a terminal keymap")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut raw: A) -> Result<Keymap, A::Error> {
                let mut map = Keymap::default();
                let invalid = || de::Error::custom("invalid or conflicting shortcut");
                while let Some((name, value)) = raw.next_entry::<String, String>()? {
                    let action = Action::ALL
                        .iter()
                        .copied()
                        .find(|a| a.id() == name)
                        .ok_or_else(invalid)?;
                    let keys = action.parse(&value).ok_or_else(invalid)?;
                    if map.get(action).is_some()
                        || keys.iter().any(|key| {
                            // Mini owns Ctrl+L for clearing scrollback, and both
                            // modes always retain their leader help chord.
                            key.reserved()
                                || map.0.iter().any(|b| {
                                    (b.action == Action::Leader
                                        || action == Action::Leader
                                        || b.action.editor() == action.editor())
                                        && b.keys
                                            .iter()
                                            .any(|other| other.matches(*key) || key.matches(*other))
                                })
                        })
                    {
                        return Err(invalid());
                    }
                    let previous = action.parse(action.defaults()).ok_or_else(invalid)?;
                    map.0.push(Binding {
                        action,
                        keys,
                        previous,
                    });
                }
                // Just like the input popup, a focused prompt owns explicitly
                // bound editor keys before global session shortcuts.
                map.0.sort_by_key(|b| !b.action.editor());
                Ok(map)
            }
        }
        deserializer.deserialize_map(Bindings)
    }
}
