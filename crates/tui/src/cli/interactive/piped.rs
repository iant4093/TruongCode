//! Only Mini with interactive output accepts a redirected initial prompt.
//! Keep terminal setup separate from reading data and keyboard events.
use super::CliError;
use crate::cli::stdin::{is_blank, MAX_BYTES};
use std::io::{self, IsTerminal, Read};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(super) use unix::Keyboard;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::Keyboard;

fn unavailable(_: io::Error) -> CliError {
    CliError::Message("Mini needs a terminal for keyboard input after the pipe. Use opencode-rs run --stdin for scripts.".into())
}

pub(super) fn take(flag: Option<String>) -> Result<(Keyboard, Option<String>, usize), CliError> {
    // Check for a keyboard first. Don't consume an open pipe in a detached
    // process or wait forever for input when no terminal can take over.
    let console = Keyboard::open().map_err(unavailable)?;
    let (text, bytes) = merge(io::stdin().lock(), flag)?;
    let keys = Keyboard::install(console).map_err(unavailable)?;
    if !io::stdin().is_terminal() {
        return Err(unavailable(io::Error::other("console input unavailable")));
    }
    Ok((keys, text, bytes))
}

fn merge(reader: impl Read, flag: Option<String>) -> Result<(Option<String>, usize), CliError> {
    let mut bytes = Vec::new();
    reader.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(CliError::Message(
            "Mini input exceeds the 1 MiB limit.".into(),
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| CliError::Message("Mini requires UTF-8 text on stdin.".into()))?;
    if is_blank(&text) {
        return Ok((flag, 0));
    }
    let mut text = super::prompt(&text).map_err(|_| {
        CliError::Message("Mini cannot use terminal control codes in piped text.".into())
    })?;
    let count = text.len();
    if let Some(flag) = flag {
        text.push('\n');
        text.push_str(&flag);
    }
    Ok((Some(text), count))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mini_merges_data_before_flags_and_keeps_a_byte_boundary_after_normalization() {
        let (text, end) = merge("  文\t🙂\r\n".as_bytes(), Some("next".into())).unwrap();
        let text = text.unwrap();
        assert_eq!(text, "  文\t🙂\n\nnext");
        assert_eq!(&text[..end], "  文\t🙂\n");
        assert_eq!(merge(&b"abc"[..], None).unwrap(), (Some("abc".into()), 3));
        assert_eq!(merge(&b""[..], None).unwrap(), (None, 0));
        assert_eq!(
            merge(" \u{feff}\n".as_bytes(), Some("flag".into())).unwrap(),
            (Some("flag".into()), 0)
        );
    }
    #[test]
    fn mini_invalid_data_cannot_fall_back_to_sending_only_the_flag() {
        for input in [
            b"PRIVATE\xff".as_slice(),
            b"PRIVATE\0",
            b"PRIVATE\x1b]52;",
            "PRIVATE\u{202e}".as_bytes(),
        ] {
            let error = merge(input, Some("FLAG".into())).unwrap_err().to_string();
            assert!(!error.contains("PRIVATE") && !error.contains("FLAG"));
        }
        assert_eq!(
            merge(io::repeat(b'a').take(MAX_BYTES as u64), None)
                .unwrap()
                .1,
            MAX_BYTES
        );
        assert!(merge(io::repeat(b'a'), None).is_err());
    }
}
