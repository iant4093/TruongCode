//! Completed answers are independent of event delivery and stream lag.
//! Never publish a fragment, previous message, tool result or worker text.
use super::{
    attachments, output_schema::OutputSchema, transfer::OutputTarget, CliError, RunArgs,
    SqliteRepository, TurnOutcome, TurnStopReason,
};
use std::io::{self, Write};

pub(super) struct RunOutput {
    pub(super) file: Option<OutputTarget>,
    pub(super) final_stdout: bool,
    pub(super) schema: Option<OutputSchema>,
}

pub(super) fn completed_answer<'a>(
    repository: &SqliteRepository,
    outcome: &'a TurnOutcome,
) -> Result<&'a str, CliError> {
    let missing = || CliError::Message("The run did not produce a completed answer.".into());
    let id = outcome
        .final_message_id
        .filter(|_| outcome.reason == TurnStopReason::Completed)
        .ok_or_else(missing)?;
    // The last persisted row is the tail after automatic output
    // continuation. Only the runner can bind the preceding pieces
    // to this answer and discard text preceding another tool call.
    let last = repository
        .assistant_answer(outcome.session_id, id)?
        .ok_or_else(missing)?;
    outcome
        .final_text
        .as_deref()
        .filter(|text| text.ends_with(&last))
        .ok_or_else(missing)
}

impl RunOutput {
    pub(super) fn load(args: &RunArgs) -> Result<Self, CliError> {
        let file = args
            .output_last_message
            .as_deref()
            .map(OutputTarget::select_answer)
            .transpose()?;
        // Resolve the caller's file before opening a session, launching MCP,
        // reading stdin or changing worktrees. Keep this exact schema through
        // validation, even if a later tool changes the file.
        let schema = if let Some(path) = args.output_schema.as_deref() {
            let bytes = attachments::read_bounded(path, 32 * 1024).map_err(|_| {
                CliError::Message(
                    "--output-schema requires a readable local JSON file up to 32 KiB.".into(),
                )
            })?;
            Some(
                OutputSchema::parse(&bytes)
                    .map_err(|why| CliError::Message(format!("Invalid --output-schema. {why}")))?,
            )
        } else {
            None
        };
        Ok(Self {
            file,
            schema,
            final_stdout: args.format == Some(super::RunFormat::Final),
        })
    }

    pub(super) fn requested(&self) -> bool {
        self.final_stdout || self.file.is_some() || self.schema.is_some()
    }

    pub(super) fn deliver(
        self,
        repository: &SqliteRepository,
        outcome: &TurnOutcome,
        file_only: bool,
    ) -> Result<(), CliError> {
        let body = completed_answer(repository, outcome)?;
        if let Some(schema) = &self.schema {
            schema
                .validate(body)
                .map_err(|why| CliError::Message(format!("Invalid structured answer. {why}")))?;
        }
        if let Some(file) = self.file {
            file.write_new(body.as_bytes())?;
        }
        // A machine stream already owns stdout, or the progress writer failed.
        // Neither should receive an extra successful answer.
        if file_only {
            return Ok(());
        }
        if self.final_stdout && self.schema.is_none() {
            // Apply the same terminal filtering and line ending as --format
            // text. An explicit answer file above retains the original bytes.
            let shown = super::display::prose(body);
            super::TextStream::default().send(|out| {
                out.write_all(shown.as_bytes())?;
                if !shown.is_empty() && !shown.ends_with('\n') {
                    out.write_all(b"\n")?;
                }
                Ok(())
            })?;
        } else if self.schema.is_some() {
            // Preserve the original numeric literals and property order.
            let mut out = io::stdout().lock();
            let result = writeln!(out, "{}", body.trim()).and_then(|()| out.flush());
            if let Err(e) = result {
                if e.kind() != io::ErrorKind::BrokenPipe {
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }
}
