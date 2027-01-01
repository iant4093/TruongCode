//! Show which file types the configured language services cover, without
//! probing binaries, reading documents or starting a language server.

use super::ConfigPaths;
use crate::{cli::launch_label, runtime::reference_text_check};
use opencode_integrations::lsp::{LanguageServerRoute, LspConfig};
use serde::Serialize;

/// Static routes after applying workspace restrictions. No process state,
/// commands, arguments, environment or initialization values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorLanguages {
    /// Trusted preference before applying workspace restrictions.
    pub navigation_requested: bool,
    /// Navigation has a usable route and is permitted by configuration.
    pub navigation_enabled: bool,
    /// A workspace restriction overrides the global preference.
    pub project_veto: bool,
    /// Each configured server slot, including disabled file types.
    pub routes: Vec<LanguageServerRoute>,
}

impl DoctorLanguages {
    pub(super) fn read(config: &LspConfig, paths: &ConfigPaths) -> Self {
        let mut routes = config.server_routes();
        let allowed = reference_text_check(paths);
        for route in &mut routes {
            for value in std::iter::once(&mut route.id).chain(&mut route.extensions) {
                *value = launch_label(value, allowed.as_ref()).into_owned();
            }
        }
        Self {
            navigation_requested: config.navigation_requested(),
            navigation_enabled: config.navigation_enabled
                && routes.iter().any(|route| !route.disabled),
            project_veto: config.navigation_vetoed(),
            routes,
        }
    }

    pub(super) fn write(&self, output: &mut String) {
        let status = if self.project_veto {
            "blocked by project settings"
        } else if !self.navigation_requested {
            "off"
        } else if self.navigation_enabled {
            "on"
        } else {
            "unavailable because no routes are enabled"
        };
        output.push_str(&format!(
            "\nLanguage navigation is {status}. Server availability was not tested.\n"
        ));
        for route in &self.routes {
            let state = if route.disabled {
                "disabled"
            } else {
                "configured"
            };
            let mut extensions = String::new();
            for value in &route.extensions {
                extensions.push_str(" .");
                extensions.push_str(value);
            }
            output.push_str(&format!("  {} ({state}){extensions}\n", route.id));
        }
    }
}
