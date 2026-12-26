//! Local filtering and selection for the primary-agent picker.
use super::{AgentChoice, AppState, Effect, Overlay};
use std::path::PathBuf;
use uuid::Uuid;

/// A private primary-agent filter. Identity is bound to the displayed
/// profile, never just to an ordinal in a list that can change on reload.
pub(in crate::tui) struct AgentMenu {
    owner: Option<Uuid>,
    workspace: PathBuf,
    original: Option<String>,
    pub(in crate::tui) query: zeroize::Zeroizing<String>,
    pub(in crate::tui) rows: Vec<usize>,
    selected: Option<[String; 4]>,
    pub(in crate::tui) invalid: bool,
    pub(in crate::tui) painted: bool,
    pub(in crate::tui) new_chat_visible: bool,
    pub(in crate::tui) page: usize,
}

impl std::fmt::Debug for AgentMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentMenu").finish_non_exhaustive()
    }
}

fn unsafe_agent_character(c: char) -> bool {
    crate::tui::palette::unsafe_character(c)
        || matches!(
            c,
            '\u{00ad}' | '\u{180e}' | '\u{200b}' | '\u{2060}'..='\u{2065}' | '\u{feff}'
        )
}

fn private_filter(text: &str) -> bool {
    // Common role IDs such as "task-guide" and "tokenizer" are safe
    // search terms even though they contain a credential marker.
    crate::tui::editor::sensitive_line(text)
        && (text.contains(['=', ':', '@'])
            || text
                .to_ascii_lowercase()
                .split_inclusive(char::is_whitespace)
                .any(|word| {
                    (word.ends_with(char::is_whitespace)
                        && matches!(
                            word.trim_end(),
                            "authorization"
                                | "bearer"
                                | "password"
                                | "passwd"
                                | "token"
                                | "secret"
                                | "cookie"
                                | "apikey"
                                | "api_key"
                                | "api-key"
                        ))
                        || ["sk-", "ghp_", "github_pat_"]
                            .iter()
                            .any(|prefix| word.starts_with(prefix))
                })
            || text.to_ascii_lowercase().contains("private key"))
}

impl AgentChoice {
    // Search only the same compact fields the user may inspect. Never
    // expand an agent file, system prompt, tool config or credential store.
    pub(in crate::tui) fn picker_fields(&self) -> Option<[&str; 4]> {
        fn safe(value: &str) -> bool {
            value.len() <= 4096 && !value.chars().any(unsafe_agent_character)
        }
        fn display(value: &str) -> &str {
            if safe(value) && !crate::tui::editor::sensitive_line(value) {
                value
            } else {
                "(hidden)"
            }
        }
        if !self.primary || !safe(&self.id) || private_filter(&self.id) || self.id.trim().is_empty()
        {
            return None;
        }
        Some([
            &self.id,
            display(&self.description),
            display(&self.model),
            display(&self.tools),
        ])
    }

    fn matches_picker(&self, query: &str) -> bool {
        let Some(fields) = self.picker_fields() else {
            return false;
        };
        if query.is_empty() {
            return true;
        }
        let fields = fields.map(str::to_lowercase);
        query.split_whitespace().all(|word| {
            fields.iter().any(|field| {
                field.contains(word)
                    || (field.len() <= 512
                        && field.len() >= word.len()
                        && crate::tui::completions::fuzzy_match(word, field).is_some())
            })
        })
    }
}

impl AgentMenu {
    fn position(&mut self, agents: &[AgentChoice], requested: usize) -> Overlay {
        let selected = requested.min(self.rows.len().saturating_sub(1));
        self.painted = false;
        self.selected = self
            .rows
            .get(selected)
            .and_then(|&index| agents.get(index))
            .and_then(AgentChoice::picker_fields)
            .map(|fields| fields.map(str::to_owned));
        Overlay::Agent { selected }
    }

    pub(super) fn open(state: &AppState) -> Option<(Box<Self>, usize)> {
        let rows: Vec<_> = state
            .agents
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.matches_picker("").then_some(index))
            .collect();
        let selected = rows
            .iter()
            .position(|&index| state.agents[index].id == state.active_agent_label())
            .unwrap_or(0);
        let agent = state.agents.get(*rows.get(selected)?)?;
        let menu = Self {
            owner: state.session_id,
            workspace: state.workspace_root.clone(),
            original: state.active_agent.clone(),
            query: Default::default(),
            selected: Some(agent.picker_fields()?.map(str::to_owned)),
            rows,
            invalid: false,
            painted: false,
            new_chat_visible: false,
            page: 1,
        };
        Some((Box::new(menu), selected))
    }
}

impl AppState {
    pub(in crate::tui) fn current_agent_menu(&self) -> Option<&AgentMenu> {
        let Overlay::Agent { selected } = self.overlay else {
            return None;
        };
        let menu = self.agent_menu.as_deref()?;
        if menu.owner != self.session_id
            || menu.workspace != self.workspace_root
            || menu.original != self.active_agent
            || self.worker_parent.is_some()
            || !self.tab_idle()
        {
            return None;
        }
        let row = menu
            .rows
            .get(selected)
            .and_then(|&index| self.agents.get(index))
            .and_then(AgentChoice::picker_fields);
        let expected = menu
            .selected
            .as_ref()
            .map(|fields| fields.each_ref().map(String::as_str));
        (row == expected).then_some(menu)
    }

    pub(in crate::tui) fn edit_agent_query(&mut self, text: Option<&str>) {
        if self.current_agent_menu().is_none() {
            return;
        }
        let Some(menu) = self.agent_menu.as_deref_mut() else {
            return;
        };
        menu.painted = false;
        // A stream of individual keys after a rejected private prefix
        // must not leave the remainder visible as a fresh search.
        if menu.invalid && text.is_some_and(|part| !part.is_empty()) {
            return;
        }
        menu.invalid = false;
        match text {
            Some("") => menu.query.clear(),
            Some(text) => {
                if text.len() > 512
                    || text.chars().any(unsafe_agent_character)
                    || menu.query.chars().count() + text.chars().count() > 128
                {
                    menu.invalid = true;
                    return;
                }
                menu.query.push_str(text);
                if private_filter(&menu.query) {
                    menu.query.clear();
                    menu.invalid = true;
                    return;
                }
            }
            None => {
                menu.query.pop();
            }
        }
        let query = menu.query.trim().to_lowercase();
        menu.rows = self
            .agents
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.matches_picker(&query).then_some(index))
            .collect();
        // Keep the highlighted identity across edits, except when the
        // user has typed one complete agent ID or reset to the active ID.
        let preferred = if query.is_empty() {
            self.active_agent.as_deref().unwrap_or("build")
        } else {
            menu.selected.as_ref().map_or("", |row| row[0].as_str())
        };
        let selected = menu
            .rows
            .iter()
            .position(|&index| self.agents[index].id.to_lowercase() == query)
            .or_else(|| {
                menu.rows
                    .iter()
                    .position(|&index| self.agents[index].id == preferred)
            })
            .unwrap_or(0);
        self.overlay = menu.position(&self.agents, selected);
    }

    pub(in crate::tui) fn position_agent(&mut self, position: usize) {
        if self.current_agent_menu().is_none() {
            return;
        }
        let Some(menu) = self.agent_menu.as_deref_mut() else {
            return;
        };
        self.overlay = menu.position(&self.agents, position);
    }

    fn selected_primary(&self) -> Option<&str> {
        let menu = self.current_agent_menu()?;
        let [id, ..] = menu.selected.as_ref()?;
        (!menu.invalid
            && self
                .agents
                .iter()
                .filter(|row| row.id.eq_ignore_ascii_case(id))
                .count()
                == 1)
            .then_some(id)
    }

    pub(in crate::tui) fn new_chat_agent(&self) -> Option<&str> {
        let menu = self.agent_menu.as_ref()?;
        if !menu.painted || !menu.new_chat_visible {
            return None;
        }
        self.selected_primary()
    }

    pub(super) fn accept_agent(&mut self) -> Vec<Effect> {
        let Some(id) = self.selected_primary().map(str::to_owned) else {
            return vec![];
        };
        self.close_overlay();
        self.switch_agent(&id)
    }
}
