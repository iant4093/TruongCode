//! Only the top-level terminal opt-in can change. Keep the original bytes
//! private while a review is open and verify both configuration layers again
//! under the same lock used for the first-run model preference.
use std::path::{Path, PathBuf};

use opencode_integrations::config::{load_config, LoadedConfig};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::{
    tui::{
        global_settings::{destination, GlobalWrite, WriteError},
        preference_store,
    },
    worktrees::WorkspaceDirectory,
};

const LIMIT: u64 = 1024 * 1024;
const INVALID:&str="Cannot safely review terminal handoffs. Check the global and project settings, then use /reload.";
const CHANGED: &str =
    "The chat or settings changed. Nothing was saved. Use /reload and review /handoffs again.";
const SAVE: &str = "Could not save the global setting. Check access and try again.";

type Bytes = Zeroizing<Vec<u8>>;

#[derive(Deserialize)]
struct Flags {
    terminal_session_control: Option<toml::Spanned<bool>>,
    session_control: Option<bool>,
}

impl Flags {
    fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        toml::from_str(std::str::from_utf8(raw).map_err(|_| INVALID)?).map_err(|_| INVALID)
    }

    fn terminal(&self) -> Option<bool> {
        self.terminal_session_control.as_ref().map(|v| *v.get_ref())
    }
}

fn replace(bytes: &[u8], value: bool) -> Result<Bytes, &'static str> {
    let flags = Flags::parse(bytes)?;
    let mut next = Zeroizing::new(Vec::with_capacity(bytes.len() + 40));
    let (bom, body) = bytes.split_at(if bytes.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    });
    next.extend_from_slice(bom);
    let word: &[u8] = if value { b"true" } else { b"false" };
    if let Some(flag) = flags.terminal_session_control {
        // A parser span avoids guessing at quoted keys, multiline strings,
        // inline comments, lookalike entries in tables and UTF-8 offsets.
        let range = flag.span();
        if !matches!(body.get(range.clone()), Some(b"true" | b"false")) {
            return Err(INVALID);
        }
        next.extend_from_slice(&body[..range.start]);
        next.extend_from_slice(word);
        next.extend_from_slice(&body[range.end..]);
    } else {
        next.extend_from_slice(b"terminal_session_control = ");
        next.extend_from_slice(word);
        if body.windows(2).any(|pair| pair == b"\r\n") {
            next.extend_from_slice(b"\r\n");
        } else {
            next.push(b'\n');
        }
        next.extend_from_slice(body);
    }
    if next.len() as u64 > LIMIT || Flags::parse(&next)?.terminal() != Some(value) {
        return Err(INVALID);
    }
    Ok(next)
}

fn read(path: &Path) -> Result<Option<Bytes>, &'static str> {
    preference_store::read(path, LIMIT)
        .map(|value| value.map(Zeroizing::new))
        .map_err(|_| INVALID)
}

#[derive(PartialEq)]
pub(super) struct Snapshot {
    path: PathBuf,
    directory: WorkspaceDirectory,
    original: Option<Bytes>,
    project: Option<Bytes>,
    pub(super) enabled: bool,
    pub(super) veto: bool,
}

impl Snapshot {
    pub(super) fn review(loaded: &LoadedConfig) -> Result<Self, &'static str> {
        let (path, directory) = destination(&loaded.paths).map_err(|_| INVALID)?;
        let original = read(&path)?;
        let project = read(&loaded.paths.project_config)?;
        let global = Flags::parse(original.as_deref().map_or(&[], Vec::as_slice))?;
        let local = Flags::parse(project.as_deref().map_or(&[], Vec::as_slice))?;
        let veto = local.terminal() == Some(false) || local.session_control == Some(false);
        let enabled = global.terminal() == Some(true);
        if !directory.is_current()
            || loaded.config.terminal_session_control != (enabled && !veto)
            || !load_config(&loaded.paths).is_ok_and(|now| now == loaded.config)
        {
            return Err(CHANGED);
        }
        Ok(Self {
            path,
            directory,
            original,
            project,
            enabled,
            veto,
        })
    }

    pub(super) fn save(
        &self,
        loaded: &LoadedConfig,
        owner: impl Fn() -> bool,
    ) -> Result<(), &'static str> {
        if self.veto && !self.enabled {
            return Err(INVALID);
        }
        let current = || {
            owner()
                && self.directory.is_current()
                && Self::review(loaded).is_ok_and(|now| {
                    now.path == self.path
                        && now.original == self.original
                        && now.project == self.project
                })
        };
        let new = replace(
            self.original.as_deref().map_or(&[], Vec::as_slice),
            !self.enabled,
        )?;
        let mut expected = loaded.config.clone();
        expected.terminal_session_control = !self.enabled && !self.veto;
        let problem = |error| match error {
            WriteError::Save => SAVE,
            WriteError::Changed => CHANGED,
        };
        let stage = GlobalWrite::stage(&self.path, &loaded.paths, &expected, &[&new], current)
            .map_err(problem)?;
        stage
            .install(&self.path, self.original.is_none(), current)
            .map_err(problem)
    }
}
