//! Local diagnostic links. The webview supplies only the visible token,
//! terminal id and expected project key. Directory and lifetime come from
//! the live PTY. No shell expansion, URL invocation or process-wide chdir.

use super::TerminalManager;
use crate::workspace_files::{read_file, WorkspaceFileContent};
use opencode_core::normalize_path;
use opencode_tui::runtime::{canonicalize_workspace, Runtime};
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};

const STALE: &str = "This terminal is no longer available in the active project.";
const INVALID: &str = "Choose a local file inside the terminal's project.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalFileLink {
    id: String,
    workspace: String,
}

pub(super) struct LinkScope {
    project: Weak<Runtime>,
    directory: PathBuf,
}

impl TerminalManager {
    pub(super) fn bind_links(&self, id: &str, project: &Arc<Runtime>, directory: &Path) {
        let mut state = self.shared.lock_state();
        if let Some(session) = state.sessions.iter_mut().find(|s| s.info.id == id) {
            session.link_scope = Some(LinkScope {
                project: Arc::downgrade(project),
                directory: directory.to_owned(),
            });
        }
    }

    fn link_directory(
        &self,
        project: &Arc<Runtime>,
        link: &TerminalFileLink,
    ) -> Result<PathBuf, String> {
        let state = self.shared.lock_state();
        state
            .sessions
            .iter()
            .find(|session| session.info.id == link.id && session.pending.is_none())
            .and_then(|session| session.link_scope.as_ref())
            .filter(|scope| scope.project.ptr_eq(&Arc::downgrade(project)))
            .map(|scope| scope.directory.clone())
            .ok_or_else(|| STALE.to_owned())
    }

    pub(crate) fn read_link(
        &self,
        project: &Arc<Runtime>,
        root: &Path,
        link: &TerminalFileLink,
        raw: &str,
    ) -> Result<WorkspaceFileContent, String> {
        if root != project.workspace_root || link.workspace != normalize_path(root) {
            return Err(STALE.into());
        }
        let cwd = self.link_directory(project, link)?;
        // An earlier shell can remain live after switching chats. Only its
        // original working directory is authoritative for relative paths.
        if !cwd.starts_with(root)
            || canonicalize_workspace(root).map_err(|_| STALE)? != root
            || canonicalize_workspace(&cwd).map_err(|_| STALE)? != cwd
            || !cwd.is_dir()
        {
            return Err(STALE.into());
        }
        let path = relative_file(root, &cwd, raw)?;
        let file = read_file(root, &path)?;
        self.link_directory(project, link)?;
        Ok(file)
    }
}

fn relative_file(root: &Path, cwd: &Path, raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > 4096 || raw.trim() != raw || raw.starts_with('\\')
        || raw.chars().any(|ch| ch.is_control() ||
           matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err(INVALID.into());
    }
    let plain = raw.replace('\\', "/");
    // Reject every URI scheme, UNC/device prefix and alternate data stream.
    // Local drive-absolute references are only meaningful on Windows.
    let drive = cfg!(windows)
        && plain.as_bytes()[0].is_ascii_alphabetic()
        && plain.as_bytes().get(1..3) == Some(b":/");
    let rest = if drive { &plain[3..] } else { &plain };
    if rest.contains(':') || plain.contains("//") || plain.ends_with('/') {
        return Err(INVALID.into());
    }
    let input = Path::new(&plain);
    if input.components().any(|p| p == Component::ParentDir) {
        return Err(INVALID.into());
    }
    let full = cwd.join(input);
    let relative = full.strip_prefix(root).map_err(|_| INVALID)?;
    if relative
        .components()
        .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(INVALID.into());
    }
    let path = normalize_path(&relative.components().collect::<PathBuf>());
    if path.trim() != path || path.is_empty() || path.len() > 4096 {
        return Err(INVALID.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_paths_reject_remote_schemes_devices_and_traversal() {
        let root = if cfg!(windows) {
            Path::new("C:/demo")
        } else {
            Path::new("/demo")
        };
        let cwd = root.join("active");
        for bad in [
            "",
            " ",
            "\\\\server\\share\\x",
            "//server/x",
            "src/../../escape.rs",
            "http://example.com/x.rs",
            "file:///etc/passwd",
            "javascript:x",
            "C:boot.ini",
            "src\\..\\x",
            "\\\\?\\C:\\demo\\x",
            "x.rs:secret",
            "x.rs\u{202e}",
            "src/\0bad",
            "src//x.rs",
            "/outside/x.rs",
            "example.rs ",
        ] {
            assert!(relative_file(root, &cwd, bad).is_err(), "{bad}");
        }
        for raw in ["src/x.rs", "src\\x.rs", "./src/x.rs"] {
            assert_eq!(relative_file(root, &cwd, raw).unwrap(), "active/src/x.rs");
        }
        assert_eq!(
            relative_file(root, &cwd, root.join("one file.rs").to_str().unwrap()).unwrap(),
            "one file.rs"
        );
    }
}
