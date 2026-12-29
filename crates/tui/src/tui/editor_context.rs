//! Selection notifications are hints, never prompt material. The editor
//! supplies only the file and coordinates. The normal guarded excerpt review
//! reads the saved workspace file and requires a second decision to insert.
use std::{
    fmt,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::{
    excerpt::{self, Lines},
    state::{AppState, Effect, NoticeKind},
};

pub(super) mod connection;
const MAX_RANGES: usize = 16;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    line: u32,
    character: u32,
}

#[derive(Deserialize)]
struct Range {
    start: Position,
    end: Position,
}

#[derive(Deserialize)]
struct Region {
    selection: Range,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    file_path: PathBuf,
    selection: Option<Range>,
    ranges: Option<Vec<Region>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mention {
    file_path: PathBuf,
    line_start: u32,
    line_end: u32,
}

#[derive(PartialEq, Clone)]
pub(super) struct Incoming {
    file: PathBuf,
    ranges: Vec<Lines>,
}

enum Protocol {
    Ready,
    Context(Option<Incoming>),
    Other,
}

/// Ignore the editor's selected text, which can contain unsaved credentials
/// or instructions. Invalid selections clear the old hint instead of leaving
/// the previous document selected.
fn decode(text: &str) -> Protocol {
    let Ok(mut message) = serde_json::from_str::<Value>(text) else {
        return Protocol::Other;
    };
    if message.get("jsonrpc").is_some_and(|v| v != "2.0") {
        return Protocol::Other;
    }
    if message["id"] == 1
        && message["result"].is_object()
        && message.get("method").is_none()
        && message.get("error").is_none()
    {
        return Protocol::Ready;
    }
    if message.get("id").is_some() {
        return Protocol::Other;
    }
    let Some(params) = message.get_mut("params").map(Value::take) else {
        return Protocol::Other;
    };
    match message["method"].as_str() {
        Some("selection_changed") => Protocol::Context(parse_selection(params)),
        Some("at_mentioned") => Protocol::Context(parse_mention(params)),
        _ => Protocol::Other,
    }
}

fn parse_mention(params: Value) -> Option<Incoming> {
    let mention: Mention = serde_json::from_value(params).ok()?;
    Some(Incoming {
        file: mention.file_path,
        ranges: vec![Lines::bounded(mention.line_start, mention.line_end)?],
    })
}

pub(super) fn parse_selection(params: Value) -> Option<Incoming> {
    let data: Selection = serde_json::from_value(params).ok()?;
    let regions = match (data.selection, data.ranges) {
        (Some(selection), None) => vec![Region { selection }],
        (None, Some(list)) if !list.is_empty() && list.len() <= MAX_RANGES => list,
        _ => return None,
    };
    let mut ranges = Vec::with_capacity(regions.len());
    for Region {
        selection: Range { start, end },
    } in regions
    {
        if end < start {
            return None;
        }
        // Editor positions are zero based and the end is exclusive. A caret
        // names just its current line, including a caret in column zero.
        let first = start.line.checked_add(1)?;
        let last = if end.character == 0 && end.line > start.line {
            end.line
        } else {
            end.line.checked_add(1)?
        };
        let range = Lines::bounded(first, last)?;
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    Some(Incoming {
        file: data.file_path,
        ranges,
    })
}

impl Incoming {
    pub(super) fn resolve(self, root: &Path) -> Option<Context> {
        if !self.file.is_absolute() || self.file.as_os_str().len() > 8192 {
            return None;
        }
        let file = crate::runtime::strip_verbatim_prefix(self.file);
        let relative = file.strip_prefix(root).ok()?.to_str()?;
        #[cfg(windows)]
        let relative = &relative.replace('\\', "/");
        if !excerpt::valid_relative(relative) {
            return None;
        }
        Some(Context {
            id: Uuid::new_v4(),
            path: relative.to_owned(),
            ranges: self.ranges,
            selected: 0,
            leader: None,
        })
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Context {
    pub(super) id: Uuid,
    pub(super) path: String,
    ranges: Vec<Lines>,
    selected: usize,
    // A selection notification can replace the target between prefix and suffix.
    leader: Option<Instant>,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorContext")
            .field("range_count", &self.ranges.len())
            .finish_non_exhaustive()
    }
}

impl Context {
    pub(super) fn armed_for(&self, leader: Option<Instant>) -> bool {
        leader.is_some() && self.leader == leader
    }

    pub(super) fn lines(&self) -> Lines {
        self.ranges[self.selected]
    }
    pub(super) fn multiple(&self) -> bool {
        self.ranges.len() > 1
    }
    pub(super) fn hint(&self, state: &AppState) -> String {
        let file = self.path.rsplit('/').next().unwrap_or_default();
        let mut hint = format!(
            "Editor · {}{}",
            super::markdown::truncate_display(file, 48),
            self.lines().label()
        );
        if self.multiple() {
            hint.push_str(&format!(" · {}/{}", self.selected + 1, self.ranges.len()));
        }
        for (action, label) in [
            (Action::Next, "next"),
            (Action::Review, "review"),
            (Action::Clear, "clear"),
        ] {
            if action == Action::Next && !self.multiple() {
                continue;
            }
            if let Some(key) = state.editor_context_key(action) {
                hint.push_str(&format!(" · {key} {label}"));
            }
        }
        hint
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Review,
    Next,
    Clear,
}

impl AppState {
    pub(super) fn current_editor(&self) -> Option<&Context> {
        (self.view.file_context
            && self.worker_parent.is_none()
            && self.user_shell == super::state::UserShell::Off)
            .then_some(())?;
        self.editor_context.as_ref()
    }

    pub(super) fn arm_editor_context(&mut self, now: Instant) {
        let ready = self.editor_in_prompt().is_some() && self.prompt_shortcut_ready();
        if let Some(ctx) = self.editor_context.as_mut() {
            ctx.leader = ready.then_some(now);
        }
    }

    pub(super) fn clear_editor_shortcut(&mut self) -> Vec<Effect> {
        let Some(id) = self
            .editor_in_prompt()
            .map(|ctx| ctx.id)
            .filter(|_| self.prompt_shortcut_ready())
        else {
            return Vec::new();
        };
        self.editor_action(Action::Clear, Some(id))
    }

    pub(super) fn editor_action(&mut self, action: Action, id: Option<Uuid>) -> Vec<Effect> {
        self.suppress_repeat = true;
        if !self.overlay.is_none() || !self.prompt_available() {
            return vec![];
        }
        let Some(context) = self.current_editor().filter(|ctx| Some(ctx.id) == id) else {
            self.push_notice(
                NoticeKind::Info,
                "No current editor selection in this workspace.",
            );
            return vec![];
        };
        match action {
            Action::Clear => self.editor_context = None,
            Action::Next => {
                if let Some(ctx) = self.editor_context.as_mut() {
                    ctx.selected = (ctx.selected + 1) % ctx.ranges.len();
                    ctx.id = Uuid::new_v4();
                    ctx.leader = None;
                }
            }
            Action::Review => return vec![Effect::EditorLines(context.id)],
        }
        vec![]
    }
}

#[cfg(test)]
mod tests;
