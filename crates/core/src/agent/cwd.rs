//! Session cwd is a per-step snapshot. Never change the process working directory.
use crate::{Message, MessagePart, Role, ToolError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Resolve the session's saved cwd, or its launch directory on first use.
pub type WorkingDirectoryResolver =
    dyn Fn(Uuid, &Path, &Path) -> Result<PathBuf, ToolError> + Send + Sync;
pub(super) type DirectoryGuidance = dyn Fn(&Path) -> Option<String> + Send + Sync;
pub(super) type DirectorySource = Arc<OnceLock<Arc<WorkingDirectoryResolver>>>;

pub(super) struct StepDirectory {
    pub(super) path: PathBuf,
    pub(super) unavailable: bool,
    pub(super) multiple_changes: bool,
}
impl StepDirectory {
    pub(super) fn resolve(
        source: &DirectorySource,
        session: Uuid,
        root: &Path,
        default: &Path,
    ) -> Self {
        let current = source.get().map_or_else(
            || Ok(default.to_owned()),
            |lookup| lookup(session, root, default),
        );
        let unavailable = current.is_err();
        Self {
            path: current.unwrap_or_else(|_| root.to_owned()),
            unavailable,
            multiple_changes: false,
        }
    }

    /// Use the same resolved path as this step's tools. An agent cd on
    /// the previous step may have made the prior folder inapplicable.
    pub(super) async fn describe_guidance(
        &self,
        root: &Path,
        source: Option<&Arc<DirectoryGuidance>>,
        submitted: Option<Uuid>,
        request: &mut crate::CompletionRequest,
    ) {
        let Some(source) = source else {
            return;
        };
        let active = if submitted.is_some()
            && !self.unavailable
            && self.path != root
            && request.tools.iter().any(|tool| tool.name == "read")
        {
            let path = self.path.clone();
            let source = source.clone();
            tokio::task::spawn_blocking(move || source(&path))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        project_cd_receipts(&mut request.messages, submitted, active.as_deref());
        if let Some(text) = active {
            request.system_prompt.push_str("\n\n");
            request.system_prompt.push_str(&text);
        }
    }

    pub(super) fn describe(&self, root: &Path, prompt: &mut String) {
        if self.unavailable {
            prompt.insert_str(0,"The saved working directory is unavailable. Call cd with path=null to reset or use an absolute workspace directory before continuing.\n\n");
        } else if self.path != root {
            let path = serde_json::Value::String(crate::normalize_path(&self.path));
            prompt.insert_str(0,&format!("Current working directory (path data): {path}\nRelative tool paths resolve here. The workspace boundary is unchanged.\n\n"));
        }
    }
}

// The cd tool can carry a one-shot read approved for this turn. Keep it
// when there is no matching active guidance. Never replay that automatic
// preface as current instructions in another turn. Work only on the cloned
// request, retaining the destination, the tool pairing and all saved data.
fn project_cd_receipts(messages: &mut [Message], submitted: Option<Uuid>, active: Option<&str>) {
    let mut this_turn = false;
    for message in messages {
        if message.role == Role::User && submitted == Some(message.id) {
            this_turn = true;
        }
        if message.role != Role::Tool {
            continue;
        }
        for part in &mut message.parts {
            let MessagePart::ToolResult {
                name,
                output,
                is_error: false,
                truncated: false,
                cancelled: false,
                ..
            } = part
            else {
                continue;
            };
            if name != "cd" {
                continue;
            }
            if let Some(start) = cd_receipt_start(output, this_turn, active) {
                output.replace_range(..start, "");
            }
        }
    }
}

fn cd_receipt_start(output: &str, this_turn: bool, active: Option<&str>) -> Option<usize> {
    let (tags, body) = output
        .strip_prefix("[Directory guidance ")?
        .split_once("]\n")?;
    if !tags
        .split(',')
        .all(|tag| tag.len() == 24 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let (guidance, receipt) = body.rsplit_once("\n[End directory guidance]\n")?;
    let path = receipt.strip_prefix("Working directory from the next step: ")?;
    if path.is_empty() || path.contains(char::is_control) {
        return None;
    }
    let (file, _) = guidance
        .strip_prefix("Instructions from ")?
        .split_once('\n')?;
    if file.is_empty() || file.contains(char::is_control) {
        return None;
    }
    if this_turn {
        // Multiple files can include parent guidance that the active
        // file does not cover. Preserve those on this turn.
        let (current, _) = active?
            .strip_prefix("Instructions from: ")?
            .split_once('\n')?;
        if tags.contains(',') || current != file {
            return None;
        }
    }
    Some(output.len() - receipt.len())
}

tokio::task_local! {
    pub(super) static MUTATION_BASE: PathBuf;
}

/// The step directory during synchronous `Tool::affected_paths` resolution.
/// Standalone tools may fall back to their usual process working directory.
pub fn mutation_base() -> Option<PathBuf> {
    MUTATION_BASE.try_with(Clone::clone).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECEIPT: &str = "Working directory from the next step: /work/dir";
    const TAG: &str = "0123456789abcdef01234567";

    fn cd_output() -> String {
        format!("[Directory guidance {TAG}]\nInstructions from dir/AGENTS.md\nBEFORE\n[End directory guidance]\n{RECEIPT}")
    }

    #[test]
    fn active_selection_keeps_per_request_access_and_distinct_ancestor_guidance() {
        let output = cd_output();
        assert!(cd_receipt_start(&output, true, None).is_none());
        assert!(cd_receipt_start(
            &output,
            true,
            Some("Instructions from: other/AGENTS.md\nBEFORE")
        )
        .is_none());
        let file = Some("Instructions from: dir/AGENTS.md\nAFTER");
        let index = cd_receipt_start(&output, true, file).unwrap();
        assert_eq!(&output[index..], RECEIPT);
        let several = output.replace(TAG, &format!("{TAG},{TAG}"));
        assert!(cd_receipt_start(&several, true, file).is_none());
        for invalid in [
            output.replace(TAG, "fake"),
            output.replace("[End directory guidance]", ""),
            format!("{output}\nmore"),
            output.replace(RECEIPT, "user content"),
        ] {
            assert!(cd_receipt_start(&invalid, false, None).is_none());
        }
    }

    #[test]
    fn automatic_directory_prefaces_expire_without_altering_explicit_reads_or_one_shot_results() {
        let session = Uuid::new_v4();
        let output = cd_output();
        let result =
            |name: &str, bad, cut| MessagePart::tool_result("call", name, &output, bad, cut);
        let cd = Message::new(session, Role::Tool, vec![result("cd", false, false)], 1);
        let user = Message::text(session, Role::User, &output, 2);
        let unrelated = Message::new(
            session,
            Role::Tool,
            vec![
                result("read", false, false),
                result("cd", true, false),
                result("cd", false, true),
            ],
            3,
        );
        let mut messages = vec![
            cd.clone(),
            user.clone(),
            unrelated.clone(),
            Message::new(session, Role::Tool, cd.parts.clone(), 4),
        ];
        let last = messages[3].clone();
        project_cd_receipts(&mut messages, Some(user.id), None);
        assert_eq!(messages[0].id, cd.id);
        assert_eq!(
            messages[0].parts,
            [MessagePart::tool_result(
                "call", "cd", RECEIPT, false, false
            )]
        );
        assert_eq!(messages[1], user);
        assert_eq!(messages[2], unrelated);
        assert_eq!(messages[3], last);
        project_cd_receipts(&mut messages, None, None);
        assert_eq!(messages[3].parts, messages[0].parts);
        assert_eq!(messages[2], unrelated);
    }
}
