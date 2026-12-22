//! The host may point its native picker at a validated directory. Only a
//! native selection returned to the same owner is eligible to be read.
use super::*;
use std::path::Component;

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
    pub fn read_chosen(self, chosen: &Path, directory: bool) -> Result<LocalContext, &'static str> {
        if !chosen.is_absolute()
            || chosen
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(INVALID);
        }
        validate_user_path(chosen).map_err(|_| UNSUPPORTED)?;
        let path = physical_spelling(chosen);
        let relative = path.strip_prefix(self.directory()).map_err(|_| DENIED)?;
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
        let policy = Policy::new(&self.paths, Some(self.live))?;
        if self.request.inspect(&self.paths, &policy)? != self.selected {
            return Err(STALE);
        }
        let request = ReferenceRequest::parse(&self.paths, &spec)?;
        if request.entry != self.request.entry || request.directory() != directory {
            return Err(STALE);
        }
        let selected = request.inspect(&self.paths, &policy)?;
        if selected.path != path || selected.root != self.selected.root {
            return Err(STALE);
        }
        request.read(&self.paths, &policy, &selected, MAX_CONTEXT_BYTES)
    }
}
