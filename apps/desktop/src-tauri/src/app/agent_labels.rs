//! Project and global definitions are user-editable. Inspect only the fields
//! needed for read-only labels. The full source belongs to the agent editor.
use super::Runtime;
use crate::dto::CustomAgentSettingDto;
use opencode_core::agent::TaskTextCheck;
use opencode_tui::tui::state::agent_label_check;

pub(super) struct Labels(Option<TaskTextCheck>);

impl Labels {
    pub(super) fn read(runtime: &Runtime) -> Self {
        Self(agent_label_check(&runtime.loaded.paths))
    }

    pub(super) fn allows(&self, value: &str) -> bool {
        self.0.as_ref().is_some_and(|allowed| allowed(value))
    }

    pub(super) fn public_choice(&self, name: &str, model: Option<&str>) -> bool {
        self.allows(name) && model.is_none_or(|id| self.allows(id))
    }

    pub(super) fn filter(&self, rows: &mut Vec<CustomAgentSettingDto>) {
        rows.retain_mut(|row| {
            // The name is a selection key and the override participates in
            // attachment checks. Never substitute an alias or Automatic.
            if !self.public_choice(&row.name, row.model.as_deref()) {
                return false;
            }
            if !self.allows(&row.description) {
                row.description = "Custom agent".to_owned();
            }
            if !self.allows(&row.tools) {
                row.tools = "Details hidden".to_owned();
            }
            true
        });
    }
}
