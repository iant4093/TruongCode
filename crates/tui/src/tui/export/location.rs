//! Project writes are an explicit user export, never a prompt or a saved
//! tool grant. The picker has fixed destinations and no directory argument.

use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Location {
    App,
    Temporary(Uuid),
    Project,
}

impl Location {
    pub(in crate::tui) fn next(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::App, false) | (Self::Project, true) => Self::Temporary(Uuid::new_v4()),
            (Self::Temporary(_), false) | (Self::App, true) => Self::Project,
            (Self::Project, false) | (Self::Temporary(_), true) => Self::App,
        }
    }

    pub(in crate::tui) fn label(self) -> &'static str {
        match self {
            Self::App => "TruongCode",
            Self::Temporary(_) => "Temporary",
            Self::Project => "Project",
        }
    }

    pub(in crate::tui) fn folder(self) -> String {
        match self {
            Self::Temporary(id) => format!("truongcode-export-{}", id.simple()),
            Self::Project | Self::App => "exports".to_owned(),
        }
    }
}
