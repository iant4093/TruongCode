//! Directory rows are a private part of the approved snapshot. Only a
//! position in that exact listing can produce a child request. Rendered
//! labels, folder placeholders and user filters never become paths.
use super::*;

#[derive(PartialEq, Eq)]
pub(crate) struct Child {
    pub(super) name: String,
    pub(super) stamp: Stamp,
}

impl Child {
    pub(crate) fn label(&self) -> String {
        let mut label = self.name.clone();
        if self.stamp.directory {
            label.push('/')
        }
        label
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Chosen {
    pub(super) root: Stamp,
    pub(super) parent: Stamp,
    pub(super) child: Stamp,
}

impl Reviewed {
    pub(crate) fn children(&self) -> &[Child] {
        &self.snapshot.entries
    }

    /// Blocking metadata check. A successful result still requires its
    /// own user confirmation, policy authorization and verified read.
    pub(crate) fn child(
        &self,
        index: usize,
        ctx: &ToolContext,
        paths: &ConfigPaths,
    ) -> Result<ReferenceRequest, &'static str> {
        let item = self.children().get(index).ok_or(STALE)?;
        let parent = &self.permit.request;
        if !parent.directory || !self.unchanged(ctx, paths) {
            return Err(STALE);
        }
        let mut spec = parent.spec().trim_end_matches('/').to_owned();
        spec.push('/');
        spec.push_str(&item.name);
        if item.stamp.directory {
            spec.push('/')
        }
        let mut request = ReferenceRequest::parse(paths, &spec)?;
        if request.entry != parent.entry
            || request.ranged()
            || request.directory != item.stamp.directory
        {
            return Err(STALE);
        }
        request.chosen = Some(Box::new(Chosen {
            root: self.permit.selection.root,
            parent: self.permit.selection.target,
            child: item.stamp,
        }));
        request.inspect(paths, &Policy::interactive(ctx, paths)?)?;
        Ok(request)
    }
}
