//! The host may point its native picker at a validated directory. Only a
//! native selection returned to the same owner is eligible to be read.
use super::*;
use std::path::Component;

/// A validated native picker mode. A suffix can only select a span of
/// text. It can never supply the name of a file or change the chosen path.
#[derive(Clone, Copy)]
pub struct ReferenceSelection {
    directory: bool,
    range: Option<lines::Lines>,
}

impl From<bool> for ReferenceSelection {
    fn from(directory: bool) -> Self {
        Self {
            directory,
            range: None,
        }
    }
}

impl ReferenceSelection {
    /// Validate the optional canonical line label before opening the picker.
    pub fn new(directory: bool, suffix: Option<&str>) -> Result<Self, &'static str> {
        let Some(label) = suffix else {
            return Ok(directory.into());
        };
        if directory {
            return Err("Choose a text file for a line selection.");
        }
        if label.len() > 16 {
            return Err(lines::RANGE);
        }
        let range = lines::closed(label.strip_prefix('#').ok_or(lines::RANGE)?)?;
        if range.label() != label {
            return Err(lines::RANGE);
        }
        Ok(Self {
            directory,
            range: Some(range),
        })
    }

    /// Limit native error details to fixed, actionable selection bounds.
    pub fn line_error(self, error: &str) -> Option<&'static str> {
        self.range?;
        [lines::LARGE, lines::OUTSIDE]
            .into_iter()
            .find(|&message| error == message)
    }
}

/// Host-only state. Never send this directory or its identity to a WebView.
pub struct ReferenceRoot {
    request: ReferenceRequest,
    paths: ConfigPaths,
    live: Arc<dyn PermissionRequester>,
    selected: Selection,
}

impl ReferenceRoot {
    /// Resolve a bare name, not a path. A visible choice must match its
    /// displayed scope. A hidden name is entered explicitly without a scope.
    pub fn prepare(
        paths: ConfigPaths,
        live: Arc<dyn PermissionRequester>,
        name: &str,
        expected_scope: Option<ConfigScope>,
    ) -> Result<Self, &'static str> {
        let catalog = load_references(&paths).map_err(|_| CONFIG)?;
        let alias = catalog.get(name).ok_or(INVALID)?;
        if !crate::runtime::reference_text_check(&paths).ok_or(CONFIG)?(name) {
            return Err(INVALID);
        }
        if expected_scope != (!alias.hidden).then_some(alias.scope) {
            return Err(STALE);
        }
        let request = ReferenceRequest::from_catalog(&catalog, name)?;
        let policy = Policy::new(&paths, Some(live.clone()))?;
        let selected = request.inspect(&paths, &policy)?;
        Ok(Self {
            request,
            paths,
            live,
            selected,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.selected.path
    }

    /// Accept just one native picker result. Restrict it to the directory
    /// shown when the picker opened, including when the user navigates up.
    pub fn read_chosen(
        self,
        chosen: &Path,
        mode: impl Into<ReferenceSelection>,
    ) -> Result<LocalContext, &'static str> {
        let ReferenceSelection { directory, range } = mode.into();
        if !chosen.is_absolute()
            || chosen
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(INVALID);
        }
        validate_user_path(chosen).map_err(|_| UNSUPPORTED)?;
        let path = physical_spelling(chosen);
        // The picker may preserve the configured Windows profile spelling
        // or return the expanded parent. Accept only the two pinned roots.
        let configured = physical_spelling(self.request.entry.directory());
        let relative = path
            .strip_prefix(self.directory())
            .or_else(|_| path.strip_prefix(&configured))
            .map_err(|_| DENIED)?;
        let expected = self.directory().join(relative);
        let mut spec = self.request.name().to_owned();
        for part in relative.components() {
            let Component::Normal(value) = part else {
                return Err(INVALID);
            };
            let value = value
                .to_str()
                .filter(|value| valid_component(value))
                .ok_or(INVALID)?;
            spec.push('/');
            spec.push_str(value);
        }
        if directory {
            spec.push('/');
        } else if relative.as_os_str().is_empty() {
            return Err(INVALID);
        }
        // Parse the line label only after validating every native component.
        // A literal filename ending in "#2" must never select a sibling.
        if let Some(lines) = range {
            spec.push_str(&lines.label());
        }
        let policy = Policy::new(&self.paths, Some(self.live))?;
        if self.request.inspect(&self.paths, &policy)? != self.selected {
            return Err(STALE);
        }
        let request = ReferenceRequest::parse(&self.paths, &spec)?;
        if request.entry != self.request.entry || request.directory() != directory {
            return Err(STALE);
        }
        let selected = request.inspect(&self.paths, &policy)?;
        if selected.path != expected || selected.root != self.selected.root {
            return Err(STALE);
        }
        request.read(&self.paths, &policy, &selected, MAX_CONTEXT_BYTES)
    }
}
