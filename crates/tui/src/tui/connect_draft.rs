//! Accept literal draft edits while trusted MCP servers initialize.
//!
//! The receipt moves the original terminal reader, including any pending
//! read, straight into the host. No key replay and no session until ready.

use super::{
    continue_draft::{draw_connecting, edit_connecting, Review},
    display::TranscriptDisplay,
    fork_picker::unsafe_character,
    state::{AppState, NoticeKind},
    terminal::{input::Input, ExitSignals, TuiTerminal},
    theme::colors::ColorOverride,
    Runtime, RuntimeError, TuiError, TuiOptions,
};
use std::{future::Future, io, time::Duration};

pub(crate) struct Draft {
    input: Input,
    signals: ExitSignals,
    state: Box<AppState>,
}

impl Draft {
    pub(crate) fn new(options: &TuiOptions, measurement: Option<Review>) -> io::Result<Self> {
        // Only the optional measurement owns the terminal before this
        // editor starts. Keep its guard but start the reader after the reply.
        let signals = match measurement {
            Some(guard) => guard.into_signals(),
            None => ExitSignals::listen()?,
        };
        let mut state = Box::new(
            AppState::new(&options.workspace_root)
                .with_mode(options.mode)
                .with_model("Connecting MCP"),
        );
        state.workspace_name = state
            .workspace_name
            .replace(|c: char| c.is_control() || unsafe_character(c), " ");
        state.session_title = "Unsent draft".into();
        state.auto_approve = options.auto_approve;
        state.colors = options.colors;
        state.mini_replay = options.mini_replay;
        state.mini_quiet = options.mini_quiet;
        if let Some(paths) = &options.paths {
            state.view = TranscriptDisplay::load(&paths.data_dir);
        }
        if let Some(wide) = options.wide_emoji {
            state.view.wide_emoji = wide;
        }
        state.view.prompt_hints = true;
        Ok(Self {
            signals,
            input: Input::new()?,
            state,
        })
    }

    pub(crate) fn exit_code(&self) -> i32 {
        self.signals.received().map_or(0, |signal| 128 + signal)
    }

    pub(crate) async fn wait(
        &mut self,
        terminal: &mut TuiTerminal,
        building: impl Future<Output = Result<Runtime, RuntimeError>>,
    ) -> Result<Option<Runtime>, TuiError> {
        let mut colors = ColorOverride::default();
        colors.apply(self.state.colors, self.state.view.colors);
        let mut build = Box::pin(building);
        let delay = tokio::time::sleep(Duration::from_millis(120));
        tokio::pin!(delay);
        let mut visible = false;
        loop {
            // Fast connections go directly to the finished workbench.
            // The first edit can reveal the composer before that delay.
            let leader = self.state.leader_deadline();
            tokio::select! {
                biased;
                _=self.signals.wait()=>return Ok(None),
                result=&mut build=>{
                    let runtime=result?;
                    if self.signals.received().is_some(){
                        runtime.shutdown().await;
                        return Ok(None);
                    }
                    return Ok(Some(runtime));
                }
                _=&mut delay, if !visible=>{},
                _=async {if let Some(end)=leader{tokio::time::sleep_until(end.into()).await;}}, if leader.is_some()=>{
                    self.state.leader_at=None;
                }
                event=self.input.next()=>{
                    let Some(event)=event else{return Ok(None)};
                    if edit_connecting(&mut self.state,event?){return Ok(None)}
                }
            }
            visible = true;
            terminal.draw(|frame| draw_connecting(frame, &mut self.state))?;
        }
    }

    pub(super) fn attach(self, target: &mut AppState) -> (ExitSignals, Input) {
        // Move the editor itself. Re-parsing its text would strip folded
        // paste ranges, provenance, selection and credential suppression.
        target.composer = self.state.composer;
        target.quit_armed = self.state.quit_armed;
        target.last_interrupt_at = self.state.last_interrupt_at;
        target.leader_at = self.state.leader_at;
        if target.composer.rejected_setup {
            target.push_notice(
                NoticeKind::Warning,
                "Inline values discarded. Press Esc to resume editing.",
            );
        }
        // Keys queued before the live prompt first paints can continue
        // editing, but cannot submit the unsent draft or grant approval.
        target.clipboard_barrier = true;
        (self.signals, self.input)
    }
}
