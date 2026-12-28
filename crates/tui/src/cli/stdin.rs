//! Explicit headless prompt input, read before opening the session database.

use std::io::{self, IsTerminal, Read};

use super::{CliError, FlagError};

pub(super) const MAX_BYTES: usize = 1024 * 1024;

/// A byte-order mark or whitespace alone does not make a prompt. Leave
/// every character of nonblank input intact for history and the provider.
pub(super) fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{feff}')
}

pub(super) fn validate_source(terminal: bool) -> Result<(), FlagError> {
    if terminal {
        return Err(FlagError::new(
            "stdin",
            "--stdin requires a pipe or a redirected file.",
        ));
    }
    Ok(())
}

pub(super) fn read_prompt(prefix: Option<String>) -> Result<String, CliError> {
    let stdin = io::stdin();
    validate_source(stdin.is_terminal())?;
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(CliError::Message("--stdin exceeds the 1 MiB limit.".into()));
    }
    let input = String::from_utf8(bytes)
        .map_err(|_| CliError::Message("--stdin requires valid UTF-8 text.".into()))?;
    if input.contains('\0') {
        return Err(CliError::Message("--stdin contains a NUL byte.".into()));
    }
    if is_blank(&input) {
        return Err(CliError::Message("--stdin requires nonempty text.".into()));
    }
    match prefix {
        Some(mut prompt) if !prompt.is_empty() => {
            prompt.push('\n');
            prompt.push_str(&input);
            Ok(prompt)
        }
        _ => Ok(input),
    }
}
