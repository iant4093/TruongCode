//! Refresh live work on an active checkpoint. The saved summary, native
//! payload and auxiliary prompts never own live state. No historical output
//! or worker-provided markup is interpolated into this request header.

use crate::agent::{cwd::StepDirectory, subagent::SUBAGENT_TOOL_NAME, view, AgentRunner};
use crate::{background_shells, AgentMode, CompletionRequest, Role};
use uuid::Uuid;

const MAX_WORKERS: usize = 20;
const MAX_RESUMABLE: usize = 10;

impl AgentRunner {
    pub(in crate::agent) fn describe_checkpoint_work(
        &self,
        request: &mut CompletionRequest,
        mode: AgentMode,
        assistant_id: Uuid,
        directory: &StepDirectory,
    ) {
        if request.tools.is_empty()
            || !request.messages.first().is_some_and(|row| {
                row.session_id == self.session_id()
                    && row.role == Role::User
                    && view::summary_row(row)
            })
        {
            return;
        }

        let mut lines = Vec::new();
        if !directory.unavailable
            && request
                .tools
                .iter()
                .any(|tool| tool.name == SUBAGENT_TOOL_NAME)
        {
            if let Some(workers) = &self.checkpoint_workers {
                let ctx = self.step_context(assistant_id, String::new(), mode, directory);
                let rows = workers.checkpoint_threads(&ctx);
                let mut idle = 0;
                for (id, status) in rows.iter().take(MAX_WORKERS) {
                    if *status == "resumable" {
                        if idle == MAX_RESUMABLE {
                            break;
                        }
                        idle += 1;
                    }
                    lines.push(format!("Worker sessionID={id} ({status})"));
                }
                if rows.len() > lines.len() {
                    lines.push(
                        "For more workers, list subagents with include_session_ids=true."
                            .to_owned(),
                    );
                }
            }
        }
        if !mode.is_read_only()
            && request.tools.iter().any(|tool| {
                matches!(
                    tool.name.as_str(),
                    "bash_output" | "bash_wait" | "bash_kill"
                )
            })
        {
            let mut ids = background_shells::global()
                .list(self.session_id())
                .into_iter()
                .filter(|entry| {
                    entry.session_id() == self.session_id()
                        && entry.workspace_root() == self.config.workspace_root
                        && entry.status().is_running()
                        && background_shells::is_valid_shell_id(entry.id())
                })
                .map(|entry| entry.id().to_owned())
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                ids.sort_unstable();
                lines.push(format!("Running shell IDs: {}", ids.join(", ")));
            }
        }
        if !lines.is_empty() {
            let header = format!(
                "Current work after compaction (status only, no action requested)\n{}\n\n",
                lines.join("\n")
            );
            request.system_prompt.insert_str(0, &header);
        }
    }
}
