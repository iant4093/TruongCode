//! The public listing has no provider credentials, prompt or user URL.
//! One visible selection permits one append and never switches a chat.
use super::super::{Background, Host, Uuid};
use crate::gateway_models::{Request, Review};
use crate::tui::models::gateway::{Menu, Page};
use opencode_integrations::config::{load_config, selectable_model_routes, AuthRevision};

const STALE: &str = "Model settings changed. Reload and try again.";
const PRIVATE: &str = "This list contains private data. No model was added.";

pub(in crate::tui::app) struct Reply {
    pub(in crate::tui::app) id: Uuid,
    pub(in crate::tui::app) listing: Result<Review, &'static str>,
}

impl Host {
    fn gateway_binding(
        &self,
        provider: &str,
    ) -> Result<(bool, [Option<AuthRevision>; 2]), &'static str> {
        let loaded = &self.runtime.loaded;
        if !self.model_owner(self.session_id)
            || !load_config(&loaded.paths).is_ok_and(|c| c == loaded.config)
        {
            return Err(STALE);
        }
        let spec = loaded.catalog.provider(provider).ok_or(STALE)?;
        let auth = loaded.auth_store();
        let connected = auth.has_api_key(spec).map_err(|_| STALE)?;
        let file = auth.load().map_err(|_| STALE)?;
        let revision = |name: &str| {
            file.providers
                .get(name)
                .filter(|_| loaded.catalog.provider(name).is_some_and(|s| !s.env_only))
                .map(|row| row.revision())
        };
        Ok((
            connected,
            [revision(provider), revision(&self.runtime.model.provider)],
        ))
    }

    fn gateway_current(&self, menu: &Menu) -> bool {
        menu.current(&self.state)
            && self
                .gateway_binding(menu.provider.provider())
                .is_ok_and(|(connected, profiles)| {
                    menu.connected == connected && menu.profiles == profiles
                })
    }

    fn gateway_safe(&self, review: &Review) -> bool {
        let mut names = String::new();
        for row in review.models() {
            names.push_str(row.local_id());
            names.push('\n');
            names.push_str(&row.model().id);
            names.push('\n');
        }
        names.is_empty() || self.runtime.can_forward_verbatim(&names)
    }

    pub(in crate::tui::app) fn handle_gateway<F>(
        &mut self,
        ticket: Uuid,
        fetch: impl FnOnce(Request) -> F,
    ) where
        F: std::future::Future<Output = Result<Review, &'static str>> + Send + 'static,
    {
        let Some(menu) = self.state.model_menu.gateway.as_deref() else {
            return;
        };
        if menu.ticket != Some(ticket) || !matches!(menu.page, Page::Providers | Page::Confirm) {
            return;
        }
        let result = if !menu.current(&self.state) {
            Err(STALE)
        } else if menu.page == Page::Providers {
            self.start_gateway_listing(ticket, menu.provider.provider(), fetch)
        } else {
            self.install_gateway_model()
        };
        if let Err(error) = result {
            if let Some(menu) = &mut self.state.model_menu.gateway {
                menu.clear(Some(error));
            }
        }
        self.state.model_menu.interrupt_effort();
    }

    fn start_gateway_listing<F>(
        &mut self,
        id: Uuid,
        provider: &'static str,
        fetch: impl FnOnce(Request) -> F,
    ) -> Result<(), &'static str>
    where
        F: std::future::Future<Output = Result<Review, &'static str>> + Send + 'static,
    {
        let loaded = &self.runtime.loaded;
        let request = Request::capture(&loaded.paths, &loaded.catalog, provider)?;
        let (connected, profiles) = self.gateway_binding(provider)?;
        let menu = self.state.model_menu.gateway.as_mut().ok_or(STALE)?;
        menu.page = Page::Fetching;
        menu.profiles = profiles;
        menu.connected = connected;
        menu.notice = None;
        let tx = self.bg_tx.clone();
        let future = fetch(request);
        let job = tokio::spawn(async move {
            let listing = future.await;
            let _ = tx.send(Background::GatewayModels(Box::new(Reply { id, listing })));
        });
        menu.pending = Some(job.abort_handle());
        Ok(())
    }

    pub(in crate::tui::app) fn finish_gateway(&mut self, reply: Reply) {
        let Some(menu) = self.state.model_menu.gateway.as_deref() else {
            return;
        };
        if menu.ticket != Some(reply.id) || menu.page != Page::Fetching {
            return;
        }
        let ready = reply.listing.and_then(|review| {
            let loaded = &self.runtime.loaded;
            if menu.provider.provider() != review.provider()
                || !self.gateway_current(menu)
                || !review.current(&loaded.paths, &loaded.catalog)
            {
                return Err(STALE);
            }
            if !self.gateway_safe(&review) {
                return Err(PRIVATE);
            }
            Ok(review)
        });
        self.state.model_menu.interrupt_effort();
        if let Some(menu) = self.state.model_menu.gateway.as_mut() {
            menu.pending = None;
            menu.ticket = None;
            match ready {
                Ok(review) => {
                    menu.review = Some(review);
                    menu.page = Page::Models;
                    menu.filter();
                }
                Err(error) => menu.clear(Some(error)),
            }
        }
    }

    fn install_gateway_model(&mut self) -> Result<(), &'static str> {
        let menu = self.state.model_menu.gateway.as_deref().ok_or(STALE)?;
        if !menu.connected || !self.gateway_current(menu) {
            return Err(STALE);
        }
        let provider = menu.provider.provider();
        let remote = menu.result(menu.index).ok_or(STALE)?.model().id.clone();
        let review = menu.review.as_ref().ok_or(STALE)?;
        let loaded = &self.runtime.loaded;
        if !review.current(&loaded.paths, &loaded.catalog) || review.provider() != provider {
            return Err(STALE);
        }
        if !self.gateway_safe(review) {
            return Err(PRIVATE);
        }

        let menu = self.state.model_menu.gateway.as_mut().ok_or(STALE)?;
        menu.ticket = None;
        let installed = menu.review.take().ok_or(STALE)?.install(&remote)?;
        let id = installed.id().to_owned();
        let catalog = installed.catalog();
        let latest = crate::runtime::offline_catalog(&self.runtime.loaded.paths);
        // The current runner, accounts, and active model remain in place.
        // Only the selectable catalog and its cost lookup are refreshed.
        if latest.as_ref() != Some(catalog)
            || !self
                .state
                .model_menu
                .gateway
                .as_ref()
                .is_some_and(|menu| self.gateway_current(menu))
            || !self
                .runtime
                .can_forward_verbatim(&format!("{id}\n{remote}"))
            || !installed.current()
        {
            installed.rollback()?;
            return Err(STALE);
        }
        let choices = selectable_model_routes(catalog)
            .map(|route| route.model.clone())
            .collect::<Vec<_>>();
        if !choices.iter().any(|m| m.id == id && m.provider == provider) {
            installed.rollback()?;
            return Err(STALE);
        }
        self.runtime.loaded.catalog = catalog.clone();
        self.state.usage.catalog(catalog);
        self.state.catalog_models = choices;
        self.state.model_menu.reset_query();
        self.state.model_menu.invalidate();
        self.state
            .restore_model_focus(Some((provider.to_owned(), id)), None);
        self.state.model_menu.revealing = true;
        self.state.model_menu.notice = Some("Added. Enter to switch, Esc to keep your model.");
        Ok(())
    }
}
