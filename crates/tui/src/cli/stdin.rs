//! Explicit headless prompt input, read before opening the session database.

use std::io::{self, IsTerminal, Read};

use super::CliError;

const MAX_BYTES: usize = 1024 * 1024;

pub(super) fn read_prompt(prefix: Option<String>) -> Result<String, CliError> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Err(CliError::Message(
            "--stdin requires a pipe or a redirected file.".into(),
        ));
    }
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
    if input.trim().is_empty() {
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
