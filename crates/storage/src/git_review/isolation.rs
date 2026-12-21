//! Only Git's built-in readers are needed for a review. In particular,
//! --no-ext-diff does not disable a clean filter used by status or diff.
use super::{GitRunner, SnapshotError};
use std::process::Command;

pub(super) fn harden(command: &mut Command) {
    command.env_clear();
    for name in [
        "PATH",
        "TMPDIR",
        "TEMP",
        "TMP",
        "SystemRoot",
        "WINDIR",
        "PATHEXT",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "status.submoduleSummary=false",
            "-c",
            "status.verbose=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ]);
}

fn unsafe_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "include.path"
            | "core.worktree"
            | "core.alternaterefscommand"
            | "extensions.worktreeconfig"
            | "extensions.partialclone"
    ) || key.starts_with("includeif.") && key.ends_with(".path")
        || key.starts_with("remote.") && key.ends_with(".promisor")
        || key.starts_with("filter.")
            && [".clean", ".smudge", ".process"]
                .iter()
                .any(|s| key.ends_with(s))
}

fn refused() -> SnapshotError {
    SnapshotError::Git("Cannot verify read-only Git settings for this checkout.".to_owned())
}

impl GitRunner {
    /// Never rely on an inherited repository or config source. Read keys
    /// only, without expanding includes. Missing/invalid output is a refusal.
    pub(super) fn check_config(&self) -> Result<(), SnapshotError> {
        let output = self.run_command(
            &[
                "config",
                "--local",
                "--no-includes",
                "--null",
                "--name-only",
                "--list",
            ],
            128 * 1024,
        )?;
        if !output.success || output.truncated || !output.stderr.is_empty() {
            return Err(refused());
        }
        let keys = std::str::from_utf8(&output.stdout).map_err(|_| refused())?;
        if keys.split('\0').any(unsafe_key) {
            return Err(refused());
        }
        Ok(())
    }
}
