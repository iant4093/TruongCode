//! Per-invocation log selection. Logs share no stream with a terminal,
//! a JSON response, or a subprocess. Failure to open the log is non-fatal.
use super::Cli;
use crate::{
    local_context::file,
    worktrees::{checked_user_directory, WorkspaceDirectory},
};
use clap::{CommandFactory, ValueEnum};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};
use tracing_subscriber::{
    filter::filter_fn, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter,
};

/// Minimum event severity for the current command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LogLevel {
    #[value(alias = "all")]
    Trace,
    Debug,
    Info,
    #[value(alias = "warning")]
    Warn,
    #[value(alias = "fatal")]
    Error,
    #[value(alias = "off")]
    None,
}

impl LogLevel {
    fn directive(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::None => "off",
        }
    }
}

// The root also accepts an implicit TUI directory, so Clap stops recognizing
// subcommands after a root flag. Move a leading level past the *command path*
// only, for both direct and wizard launches. Never inspect a prompt or argv
// following "--" as a subcommand.
pub(super) fn position_level(args: &mut [OsString]) {
    if !args.iter().skip(1).take_while(|s| *s != "--").any(|s| {
        s.to_str()
            .is_some_and(|s| s == "--log-level" || s.starts_with("--log-level="))
    }) {
        return;
    }
    let root = Cli::command();
    let mut node = &root;
    let mut i = 1;
    while let Some(word) = args.get(i).and_then(|s| s.to_str()) {
        let len = if word == "--log-level" {
            if args.get(i + 1).is_none_or(|s| s == "--") {
                break;
            }
            2
        } else if word.starts_with("--log-level=") {
            1
        } else {
            0
        };
        let Some(child) = args
            .get(i + len)
            .and_then(|s| s.to_str())
            .and_then(|s| node.find_subcommand(s))
        else {
            break;
        };
        args[i..=i + len].rotate_right(1);
        node = child;
        i += 1;
    }
}

fn permitted(target: &str, explicit: bool) -> bool {
    let root = target.split("::").next().unwrap_or_default();
    // Editor frames may contain unsaved buffers. Keep them out even
    // under explicit OPENCODE_RS_LOG directives.
    !matches!(root, "tungstenite" | "tokio_tungstenite")
        && (!explicit
            || matches!(
                root,
                "opencode_rs"
                    | "opencode_tui"
                    | "opencode_core"
                    | "opencode_storage"
                    | "opencode_integrations"
                    | "opencode_tools"
                    | "opencode_providers"
            ))
}

pub(super) fn init(level: Option<LogLevel>) {
    if level == Some(LogLevel::None) {
        return;
    }
    let Some(file) =
        opencode_storage::snapshots::default_state_root().and_then(|root| open_log(&root))
    else {
        return;
    };
    let filter = match level {
        Some(level) => EnvFilter::new(level.directive()),
        None => {
            EnvFilter::try_from_env("OPENCODE_RS_LOG").unwrap_or_else(|_| EnvFilter::new("info"))
        }
    };
    let explicit = level.is_some();
    let installed = tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(move |meta| permitted(meta.target(), explicit)))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file)
                .with_ansi(false),
        )
        .try_init();
    if explicit && installed.is_ok() {
        tracing::debug!("Local CLI diagnostics enabled");
    }
}

fn open_log(root: &Path) -> Option<File> {
    let dir = checked_user_directory(&root.join("opencode-rs")).ok()?;
    // Check the existing prefix before creating any missing directories.
    // A linked app directory or a changed directory disables this writer.
    let existing = dir
        .ancestors()
        .find(|p| !matches!(fs::symlink_metadata(p),Err(e) if e.kind()==io::ErrorKind::NotFound))?;
    let owner = WorkspaceDirectory::open(existing).ok()?;
    if existing != dir {
        let mut options = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            options.mode(0o700);
        }
        options.recursive(true).create(&dir).ok()?;
    }
    let parent = WorkspaceDirectory::open(&dir).ok()?;
    if !owner.is_current() {
        return None;
    }
    let path = dir.join("debug.log");
    let mut options = OpenOptions::new();
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            file::stamp(&path, false).ok()?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let log = options.open(&path).ok()?;
    file::verify(&path, &log, file::stamp(&path, false).ok()?).ok()?;
    parent.is_current().then_some(log)
}

#[cfg(test)]
mod tests;
