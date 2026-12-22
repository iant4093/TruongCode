//! Resolve reference metadata only on direct user input. Permission,
//! preview and insertion each check ownership separately. The picker
//! shows the alias and its scope, keeping source directories private.
use super::{
    reference_protection, Action, Active, Background, Host, Overlay, Phase, Ticket, Update, STALE,
};
use crate::reference::{Permit, ReferenceRequest};
use crate::tui::excerpt::{scope_label, Chooser, ReferencePreview, DRAFT_LIMIT};
use opencode_integrations::config::{load_references, ConfigPaths, LocalReference};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;
use zeroize::Zeroizing;

const UNAVAILABLE: &str = "Local references are unavailable. Check your configuration.";
const LARGE: &str = "Choose up to 64 KiB and 1,000 lines of formatted text.";

pub(in crate::tui::app) enum Ready {
    Catalog(Vec<LocalReference>),
    Target(Box<ReferenceRequest>),
    Browse(ReferencePreview),
    Child(Box<ReferenceRequest>),
    Allowed(Box<Permit>),
    Preview(ReferencePreview),
    Insert(ReferencePreview),
}

fn resolve(
    paths: &ConfigPaths,
    spec: &str,
    alias: Option<&LocalReference>,
) -> Result<Ready, &'static str> {
    let catalog = load_references(paths).map_err(|_| UNAVAILABLE)?;
    let safe = crate::runtime::reference_text_check(paths).ok_or(UNAVAILABLE)?;
    if spec.is_empty() {
        let names = catalog
            .visible()
            .filter(|item| safe(&item.name))
            .cloned()
            .collect();
        return Ok(Ready::Catalog(names));
    }
    if !safe(spec) {
        return Err(UNAVAILABLE);
    }
    let selected = ReferenceRequest::from_catalog(&catalog, spec)?;
    if alias.is_some_and(|row| catalog.get(selected.name()) != Some(row)) {
        return Err(STALE);
    }
    Ok(Ready::Target(Box::new(selected)))
}

fn send(sender: &UnboundedSender<Background>, id: Uuid, result: Result<Ready, &'static str>) {
    let _ = sender.send(Background::Excerpt {
        id,
        update: result.map(|stage| Update::Reference(Box::new(stage))),
    });
}

impl Host {
    pub(super) fn reference_action(&mut self, ticket: Ticket, action: Action) {
        let id = ticket.id;
        if action == Action::Resolve && self.active_job.is_none() && self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        let ctx = match self.excerpt_context(&ticket) {
            Ok(ctx) => ctx,
            Err(error) => return self.fail_excerpt(id, error),
        };
        if !ticket.path.is_empty() {
            if let Err(error) = self.validate_context_text(&[&ticket.path]) {
                return self.fail_excerpt(id, error);
            }
        }
        let Overlay::Excerpt(review) = &mut self.state.overlay else {
            return;
        };
        let sender = self.bg_tx.clone();
        let worker = ctx.clone();
        let paths = self.runtime.loaded.paths.clone();
        let task = match (action, &review.phase, ticket.reference) {
            (Action::Resolve, Phase::Reading, None) => tokio::task::spawn_blocking(move || {
                send(
                    &sender,
                    id,
                    resolve(&paths, &ticket.path, ticket.alias.as_deref()),
                );
            }),
            (Action::Read, Phase::Confirm, Some(request)) => tokio::spawn(async move {
                let result = request
                    .authorize(&worker, &paths)
                    .await
                    .map(|permit| Ready::Allowed(Box::new(permit)));
                send(&sender, id, result);
            }),
            (Action::Descend(index), Phase::Choosing(menu), Some(parent)) if parent.directory() => {
                let Some(listing) = menu.selected_listing(index) else {
                    return self.fail_excerpt(id, STALE);
                };
                let listing = listing.clone();
                tokio::task::spawn_blocking(move || {
                    let next = listing
                        .value
                        .child(index, &worker, &paths)
                        .map(|target| Ready::Child(Box::new(target)));
                    send(&sender, id, next);
                })
            }
            (Action::Insert | Action::Browse, Phase::Reference(preview), Some(_)) => {
                let preview = preview.clone();
                tokio::task::spawn_blocking(move || {
                    let result = if preview.value.unchanged(&worker, &paths) {
                        if action == Action::Browse {
                            Ok(Ready::Browse(preview))
                        } else {
                            Ok(Ready::Insert(preview))
                        }
                    } else {
                        Err(STALE)
                    };
                    send(&sender, id, result);
                })
            }
            _ => return self.fail_excerpt(id, STALE),
        };
        review.phase = Phase::Reading;
        review.visible = false;
        review.grant_visible = None;
        self.active_excerpt = Some(Active {
            id,
            ctx,
            task: task.abort_handle(),
        });
    }

    pub(super) fn reference_update(
        &mut self,
        ticket: &Ticket,
        ready: Ready,
    ) -> Result<(), &'static str> {
        let id = ticket.id;
        if let Ready::Allowed(permit) = ready {
            let active = self.active_excerpt.as_mut().ok_or(STALE)?;
            let worker = active.ctx.clone();
            let sender = self.bg_tx.clone();
            let paths = self.runtime.loaded.paths.clone();
            active.task = tokio::task::spawn_blocking(move || {
                let result = permit.read(&worker, &paths).and_then(|value| {
                    if value.context().text().len() > DRAFT_LIMIT {
                        return Err(LARGE);
                    }
                    let content = Zeroizing::new(value.context().formatted());
                    if content.len() + 2 > DRAFT_LIMIT || content.lines().count() + 1 > 1000 {
                        return Err(LARGE);
                    }
                    if !value.unchanged(&worker, &paths) {
                        return Err(STALE);
                    }
                    Ok(Ready::Preview(ReferencePreview {
                        value: Arc::new(value),
                        content: Arc::new(content),
                    }))
                });
                send(&sender, id, result);
            })
            .abort_handle();
            return Ok(());
        }
        self.active_excerpt = None;
        let mut request = None;
        let phase = match ready {
            Ready::Catalog(names) if ticket.path.is_empty() => {
                let secrets = reference_protection(&self.runtime, &self.secret_store)?;
                let mut text = String::new();
                let rows = names
                    .into_iter()
                    .filter(|row| {
                        !secrets.contains_diff_value(&row.name)
                            && crate::tui::editor::validate(&row.name, &secrets).is_ok()
                    })
                    .collect::<Vec<_>>();
                for row in &rows {
                    text.push_str(&format!("{} · {}\n", scope_label(row.scope), row.name));
                }
                if text.is_empty() {
                    text.push_str("No visible references configured.");
                }
                self.validate_context_text(&[&text])?;
                if ticket.source.inline() {
                    let Overlay::Excerpt(review) = &mut self.state.overlay else {
                        return Err(STALE);
                    };
                    Phase::Choosing(Box::new(Chooser::new(
                        rows,
                        std::mem::take(&mut review.buffered),
                    )))
                } else {
                    Phase::Catalog(Arc::from(text))
                }
            }
            Ready::Target(target)
                if target.spec() == ticket.path
                    && target.directory() == ticket.source.directory() =>
            {
                self.validate_context_text(&[target.spec()])?;
                request = Some(*target);
                Phase::Confirm
            }
            Ready::Browse(preview)
                if ticket.source.directory() && !preview.value.children().is_empty() =>
            {
                self.validate_reference(ticket, &preview)?;
                let Overlay::Excerpt(review) = &mut self.state.overlay else {
                    return Err(STALE);
                };
                Phase::Choosing(Box::new(Chooser::folder(
                    ticket.label(),
                    preview,
                    std::mem::take(&mut review.buffered),
                )))
            }
            Ready::Child(target)
                if ticket.reference.as_ref().is_some_and(|parent| {
                    parent.directory()
                        && parent.name() == target.name()
                        && parent.scope() == target.scope()
                }) =>
            {
                self.validate_context_text(&[target.spec()])?;
                let Overlay::Excerpt(review) = &mut self.state.overlay else {
                    return Err(STALE);
                };
                let crate::tui::excerpt::Source::Context { intent, .. } = ticket.source else {
                    return Err(STALE);
                };
                review.ticket.path = target.spec().into();
                review.ticket.source = crate::tui::excerpt::Source::Context {
                    intent,
                    directory: target.directory(),
                };
                request = Some(*target);
                Phase::Confirm
            }
            Ready::Preview(preview) => {
                self.validate_reference(ticket, &preview)?;
                Phase::Reference(preview)
            }
            Ready::Insert(preview) => {
                self.validate_reference(ticket, &preview)?;
                return self.state.insert_excerpt(&preview.content);
            }
            _ => return Err(STALE),
        };
        let Overlay::Excerpt(review) = &mut self.state.overlay else {
            return Err(STALE);
        };
        if request.is_some() {
            review.ticket.reference = request;
        }
        review.phase = phase;
        review.visible = false;
        review.grant_visible = None;
        review.offset = 0;
        review.armed = None;
        Ok(())
    }

    fn validate_reference(
        &self,
        ticket: &Ticket,
        preview: &ReferencePreview,
    ) -> Result<(), &'static str> {
        let request = ticket.reference.as_ref().ok_or(STALE)?;
        let context = preview.value.context();
        if let Some(plain) = preview.value.unnumbered() {
            self.validate_context_text(&[plain])?;
        }
        self.validate_context_text(&[
            request.spec(),
            context.name(),
            context.text(),
            &preview.content,
        ])
    }
}
