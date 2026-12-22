//! An explicit editor handoff never sends a prompt, invokes a shell, or writes
//! a prompt to the workspace. Only the draft is shared with the editor.
use std::ffi::OsStr;
#[cfg(any(unix, test))]
use std::fs;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use opencode_integrations::config::{provider_key_env_aliases, AuthFile, LoadedConfig};
use tempfile::TempDir;

const LIMIT: usize = 64 * 1024;
const TOO_LARGE: &str = "Editor drafts are limited to 64 KiB and 1,000 lines. Your draft was kept.";
const INVALID: &str = "Use a single executable and optional quoted arguments for VISUAL or EDITOR.";
const FILE_ERROR: &str = "Could not safely access the temporary prompt. Your draft was kept.";
const SECRET: &str =
    "The draft contains a saved secret. Use its environment variable name instead.";

/// Split arguments, including a quoted executable path. Preserve Windows
/// backslashes. No expansion, interpolation, pipes, or shell command strings.
fn arguments(command: &str) -> Result<Vec<String>, &'static str> {
    // A bare absolute editor path may itself contain spaces, particularly
    // when VISUAL is set by a Windows GUI. Never split an existing path.
    let path = Path::new(command.trim());
    if path.is_absolute() && !command.chars().any(char::is_control) && path.is_file() {
        return Ok(vec![command.trim().to_owned()]);
    }
    let mut parts = Vec::new();
    let mut chars = command.chars().peekable();
    let mut quote = None;
    let mut arg = String::new();
    let mut active = false;
    while let Some(ch) = chars.next() {
        if ch.is_control() {
            return Err(INVALID);
        }
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            if active {
                parts.push(std::mem::take(&mut arg));
                active = false;
            }
            continue;
        } else if ch == '\\'
            && quote != Some('\'')
            && chars
                .peek()
                .is_some_and(|&next| next == '"' || (quote.is_none() && matches!(next, ' ' | '\'')))
        {
            arg.push(chars.next().ok_or(INVALID)?);
        } else {
            arg.push(ch);
        }
        active = true;
    }
    if active {
        parts.push(arg);
    }
    if quote.is_some() || parts.first().is_none_or(String::is_empty) {
        return Err(INVALID);
    }
    Ok(parts)
}

fn executable(program: &Path, search: &OsStr, workspace: &Path) -> Option<PathBuf> {
    fn candidate(path: &Path) -> Option<PathBuf> {
        #[cfg(windows)]
        let path = {
            let extension = path.extension().and_then(OsStr::to_str);
            if extension.is_some_and(|ext| {
                !ext.eq_ignore_ascii_case("exe") && !ext.eq_ignore_ascii_case("com")
            }) {
                return None;
            }
            if extension.is_none() {
                path.with_extension("exe")
            } else {
                path.to_path_buf()
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if path.metadata().ok()?.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        path.is_file().then(|| path.to_path_buf())
    }

    let root = workspace.canonicalize().ok()?;
    if program.is_absolute() {
        // Do not synthesize C:\Program.exe from an unquoted absolute
        // path with arguments. Only bare PATH searches may append .exe.
        #[cfg(windows)]
        program.extension()?;
        let path = candidate(program)?;
        return (!path.canonicalize().ok()?.starts_with(&root)).then_some(path);
    }
    if program.file_name() != Some(program.as_os_str()) {
        return None;
    }
    // Resolve bare names before spawning. In particular, do not search the
    // project implicitly on Windows or honor empty / relative PATH entries.
    std::env::split_paths(search)
        .filter(|dir| dir.is_absolute())
        .filter_map(|dir| candidate(&dir.join(program)))
        .find(|path| {
            path.canonicalize()
                .is_ok_and(|resolved| !resolved.starts_with(&root))
        })
}

fn editor_command(workspace: &Path) -> Result<Command, &'static str> {
    let setting = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.trim().is_empty())
        .ok_or("Set VISUAL or EDITOR to open a prompt in an external editor.")?;
    let parts = arguments(&setting)?;
    let search = std::env::var_os("PATH").unwrap_or_default();
    let program = executable(Path::new(&parts[0]), &search, workspace)
        .ok_or("Editor unavailable. Set VISUAL or EDITOR to an executable outside this project.")?;
    let mut command = Command::new(program);
    // Only pass terminal, desktop session and user configuration variables.
    // No provider keys, MCP tokens or saved environment secrets.
    command.env_clear().args(&parts[1..]);
    for key in [
        "HOME",
        "PATH",
        "USER",
        "SHELL",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "TERM_PROGRAM",
        "COLORTERM",
        "TMPDIR",
        "TMP",
        "TEMP",
        "DISPLAY",
        "XAUTHORITY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "DBUS_SESSION_BUS_ADDRESS",
        "SystemRoot",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "HOMEPATH",
        "HOMEDRIVE",
        "PATHEXT",
        "COMSPEC",
        "WINDIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    Ok(command)
}

pub(super) struct PromptEditor {
    command: Command,
    directory: TempDir,
    file: PathBuf,
    secrets: ProtectedValues,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct ProtectedValues {
    credentials: AuthFile,
    values: Vec<String>,
}

pub(super) fn protected_values(
    config: &LoadedConfig,
    mut secrets: Vec<String>,
) -> Result<ProtectedValues, &'static str> {
    let credentials = config
        .auth_store()
        .load()
        .map_err(|_| "Unable to check credentials. Draft kept.")?;
    for provider in &config.catalog.providers {
        let names = std::iter::once(provider.api_key_env.as_str())
            .chain(provider_key_env_aliases(&provider.id).iter().copied());
        secrets.extend(names.filter_map(|name| std::env::var(name).ok()));
    }
    // Editor text and selected lines use LF even for Windows sources.
    for value in &mut secrets {
        if value.contains('\r') {
            *value = value.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
    Ok(ProtectedValues {
        credentials,
        values: secrets,
    })
}

impl PromptEditor {
    pub(super) fn prepare(
        config: &LoadedConfig,
        workspace: &Path,
        secrets: Vec<String>,
        draft: &str,
        slash: bool,
    ) -> Result<Self, &'static str> {
        let command = editor_command(workspace)?;
        Self::stage(command, protected_values(config, secrets)?, draft, slash)
    }

    fn stage(
        command: Command,
        secrets: ProtectedValues,
        draft: &str,
        slash: bool,
    ) -> Result<Self, &'static str> {
        let text = if slash {
            draft
                .split_once(char::is_whitespace)
                .map_or("", |(_, value)| value)
        } else {
            draft
        };
        validate(text, &secrets)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix("truongcode-draft-");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            builder.permissions(fs::Permissions::from_mode(0o700));
            options.mode(0o600);
        }
        let directory = builder.tempdir().map_err(|_| FILE_ERROR)?;
        let file = directory
            .path()
            .canonicalize()
            .map_err(|_| FILE_ERROR)?
            .join("prompt.md");
        options
            .open(&file)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|_| FILE_ERROR)?;
        Ok(Self {
            command,
            directory,
            file,
            secrets,
        })
    }

    pub(super) fn run(mut self) -> Result<String, &'static str> {
        // A private cwd keeps project-local editor settings and swap files
        // away from the prompt. The file is the sole argument we append.
        let status = self
            .command
            .current_dir(self.directory.path())
            .arg(&self.file)
            .status()
            .map_err(|_| "Could not launch VISUAL or EDITOR. Your draft was kept.")?;
        if !status.success() {
            return Err("Editor exited unsuccessfully. Your draft was kept.");
        }
        read_edit(&self.file, &self.secrets)
    }
}

// Also suppress common credential-bearing lines from tools which print
// keys, authentication headers or URLs unknown to the configured stores.
pub(crate) fn sensitive_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "authorization",
        "bearer ",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "private key",
        "secret",
        "cookie",
        "token",
        "sk-",
        "ghp_",
        "github_pat_",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || (line.contains("://") && line.contains('@'))
}

impl ProtectedValues {
    /// A unified diff prefixes every source line independently. A multiline
    /// shell secret may therefore occur in pieces across unrelated rows.
    pub(super) fn contains_diff_value(&self, text: &str) -> bool {
        self.contains(text)
            || self
                .values
                .iter()
                .filter(|value| value.contains('\n'))
                .any(|value| {
                    value
                        .lines()
                        .any(|line| !line.trim().is_empty() && text.contains(line))
                })
    }

    #[cfg(test)]
    pub(super) fn from_values(values: Vec<String>) -> Self {
        Self {
            credentials: AuthFile::default(),
            values,
        }
    }

    pub(super) fn output_redactor(&self) -> opencode_core::secret_redaction::Redactor {
        self.credentials.output_redactor(&self.values)
    }

    pub(super) fn contains(&self, text: &str) -> bool {
        self.credentials.contains_saved_key(text)
            || self
                .values
                .iter()
                .any(|value| !value.is_empty() && text.contains(value))
    }
}

pub(super) fn validate(text: &str, secrets: &ProtectedValues) -> Result<(), &'static str> {
    if text.len() > LIMIT || text.lines().count() > 1000 {
        return Err(TOO_LARGE);
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return Err("Editor text contains control characters. Your draft was kept.");
    }
    if secrets.contains(text) {
        return Err(SECRET);
    }
    Ok(())
}

fn read_edit(file: &Path, secrets: &ProtectedValues) -> Result<String, &'static str> {
    // Many editors save with an atomic rename. Reopen the new regular file,
    // never a symlink, FIFO or Windows reparse point.
    if !file.symlink_metadata().is_ok_and(|meta| meta.is_file())
        || !file.canonicalize().is_ok_and(|actual| actual == file)
    {
        return Err(FILE_ERROR);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let handle = options.open(file).map_err(|_| FILE_ERROR)?;
    let meta = handle.metadata().map_err(|_| FILE_ERROR)?;
    if !meta.is_file() {
        return Err(FILE_ERROR);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(FILE_ERROR);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(FILE_ERROR);
        }
    }
    if meta.len() > LIMIT as u64 {
        return Err(TOO_LARGE);
    }
    let mut data = String::new();
    handle
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut data)
        .map_err(|_| FILE_ERROR)?;
    if data.len() > LIMIT {
        return Err(TOO_LARGE);
    }
    let mut text = data
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if text.ends_with('\n') && !text[..text.len() - 1].contains('\n') {
        text.pop();
    }
    validate(&text, secrets)?;
    if text.trim().is_empty() {
        return Err("Editor returned an empty prompt. Your draft was kept.");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_arguments_supports_quoted_paths_and_passes_metacharacters_literally() {
        assert_eq!(
            arguments(r#""C:\Program Files\Code.exe" --wait --profile="Big Project" "$HOME" ;"#)
                .unwrap(),
            [
                r"C:\Program Files\Code.exe",
                "--wait",
                "--profile=Big Project",
                "$HOME",
                ";"
            ]
        );
        assert_eq!(
            arguments(r"my\ editor 'file mode'").unwrap(),
            ["my editor", "file mode"]
        );
        for input in ["", "'' arg", "bad\nname", "'broken", "command \"broken"] {
            assert_eq!(arguments(input), Err(INVALID));
        }
    }

    #[test]
    fn editor_resolution_skips_workspace_and_relative_path_entries() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("Editor With Spaces.exe");
        fs::write(&spaced, b"placeholder").unwrap();
        assert_eq!(
            arguments(spaced.to_str().unwrap()).unwrap(),
            [spaced.to_str().unwrap()]
        );
        #[cfg(windows)]
        {
            let prefix = dir.path().join("Editor");
            fs::write(prefix.with_extension("exe"), b"wrong executable").unwrap();
            assert!(executable(&prefix, OsStr::new(""), dir.path()).is_none());
        }
        let workspace = dir.path().join("project");
        let other = dir.path().join("installed");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&other).unwrap();
        let file = if cfg!(windows) {
            "editor.exe"
        } else {
            "editor"
        };
        for location in [&workspace, &other] {
            let path = location.join(file);
            fs::write(&path, b"placeholder").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        let search = std::env::join_paths([Path::new("."), &workspace, &other]).unwrap();
        assert_eq!(
            executable(Path::new("editor"), &search, &workspace),
            Some(other.join(file))
        );
        assert!(executable(Path::new("./editor"), &search, &workspace).is_none());
        assert!(executable(&workspace.join(file), &search, &workspace).is_none());
        assert_eq!(
            executable(&other.join(file), &search, &workspace),
            Some(other.join(file))
        );
    }

    #[test]
    fn editor_readback_limits_utf8_controls_and_secrets_and_preserves_multiline_text() {
        let editor = PromptEditor::stage(
            Command::new("never-started"),
            ProtectedValues {
                values: vec!["hidden".into()],
                ..Default::default()
            },
            "/editor a λ",
            true,
        )
        .unwrap();
        let file = editor.file.clone();
        assert_eq!(fs::read_to_string(&file).unwrap(), "a λ");
        for (data, expected) in [
            ("one\r\n", "one"),
            ("one\n\n", "one\n\n"),
            ("\u{feff}α\r\nβ\r\n", "α\nβ\n"),
        ] {
            fs::write(&file, data).unwrap();
            assert_eq!(read_edit(&file, &editor.secrets).unwrap(), expected);
        }
        for bad in [
            vec![0xff],
            vec![b'a'; LIMIT + 1],
            vec![b'\n'; 1001],
            b"echo \x1b[2J".to_vec(),
            b"hidden".to_vec(),
            Vec::new(),
        ] {
            fs::write(&file, bad).unwrap();
            assert!(read_edit(&file, &editor.secrets).is_err());
        }
        assert!(matches!(
            PromptEditor::stage(
                Command::new("never-started"),
                ProtectedValues {
                    values: vec!["hidden".into()],
                    ..Default::default()
                },
                "hidden",
                false
            ),
            Err(SECRET)
        ));
        drop(editor);
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn editor_accepts_atomic_save_but_rejects_links_and_failed_child_and_cleans_up() {
        use std::os::unix::fs::PermissionsExt;
        let setup = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script, "probe"]);
            PromptEditor::stage(command, ProtectedValues::default(), "original", false).unwrap()
        };
        let editor = setup(r#"printf 'replacement\n' > saved && mv saved "$1""#);
        assert_eq!(
            editor.file.metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(
            editor
                .directory
                .path()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
        let path = editor.file.clone();
        assert_eq!(editor.run().unwrap(), "replacement");
        assert!(!path.parent().unwrap().exists());
        for script in [
            r#"mv "$1" old && ln -s old "$1""#,
            r#"ln "$1" other"#,
            r#"printf changed > "$1"; exit 10"#,
        ] {
            let editor = setup(script);
            let file = editor.file.clone();
            assert!(editor.run().is_err());
            assert!(!file.parent().unwrap().exists());
        }
    }
}
