//! A remote terminal may not share loopback with the browser. Accept only
//! the redirect for the running MCP sign-in, while echo is disabled.
use crate::cli::masked::Editor;
use crate::tui::terminal::Prompt;
use crossterm::{
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    style::Print,
};
use opencode_integrations::mcp::oauth::RedirectPrompt;
use std::io::{self, Write};
use zeroize::Zeroizing;

pub(super) fn read(request: &mut RedirectPrompt<'_>) -> io::Result<()> {
    Prompt::run(
        || execute!(io::stderr(), DisableBracketedPaste, Print("\r\n")),
        |input| {
            execute!(io::stderr(), EnableBracketedPaste)?;
            write!(
                io::stderr(),
                "Open this link on your other device and sign in there.\r\n{}\r\n\
                 The browser may say it cannot connect. Copy its full local redirect URL.\r\n\
                 Paste the URL here and press Enter. Input is hidden. Esc cancels.\r\n",
                request.authorization_url()
            )?;
            io::stderr().flush()?;
            loop {
                let mut editor = Editor::new(RedirectPrompt::MAX_BYTES);
                let mut invalid = false;
                loop {
                    match input.read_for(request.remaining())? {
                        Event::Paste(text) => {
                            let text = Zeroizing::new(text);
                            // A paste is text only. It cannot submit itself, inject
                            // an edit key or split into a second answer.
                            if text.len() > RedirectPrompt::MAX_BYTES
                                || !text.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
                            {
                                invalid = true;
                            } else if !invalid {
                                for c in text.chars() {
                                    editor.handle(KeyEvent::new(
                                        KeyCode::Char(c),
                                        KeyModifiers::NONE,
                                    ))?;
                                }
                            }
                        }
                        Event::Key(key) if key.kind != KeyEventKind::Release => {
                            if key.kind == KeyEventKind::Press
                                && key.modifiers == KeyModifiers::CONTROL
                                && matches!(key.code, KeyCode::Char('u' | 'U'))
                            {
                                editor = Editor::new(RedirectPrompt::MAX_BYTES);
                                invalid = false;
                            } else if editor.handle(key)? && key.kind == KeyEventKind::Press {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if !invalid && editor.finish().is_ok_and(|value| request.submit(&value)) {
                    return Ok(());
                }
                write!(io::stderr(),"URL did not match this sign-in. Paste the full redirect URL again or press Esc.\r\n")?;
                io::stderr().flush()?;
            }
        },
    )
}
