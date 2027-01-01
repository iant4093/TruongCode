//! Inbound app data is a short-lived proposal. Only the trusted main
//! window can inspect and approve it. The iframe can replace context,
//! but cannot change what an existing review ticket authorizes.
use super::super::{AgentMode, DisplayedPrompt, EffortTarget};
use super::{requests, AppRuntime, Inner, McpAppLink, Owner, EXPIRED};
use crate::attachments::AttachmentInput;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

const FAILED: &str = "Could not send this app message. Check the chat and try again.";
type Reply = (Result<(), String>, Option<(u16, i32)>);

#[derive(Serialize)]
pub(crate) struct Notice {
    message: Option<Uuid>,
    context: Option<Uuid>,
    closed: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Decision {
    Decline,
    Send,
    Attach,
}

#[derive(Clone, Serialize)]
pub(crate) struct Details {
    id: Uuid,
    view_id: Uuid,
    session_id: Uuid,
    server: String,
    tool: String,
    text: String,
    images: Vec<AttachmentInput>,
    model: String,
    agent: String,
    mode: AgentMode,
    context: bool,
}

struct Offer {
    seq: u16,
    details: Details,
    inspected: bool,
    submitting: bool,
}

#[derive(Default)]
struct Inbox {
    sequence: u16,
    closed: bool,
    delivering: bool,
    message: Option<Offer>,
    context: Option<Offer>,
}

impl Inbox {
    fn find(&mut self, id: Uuid) -> Option<&mut Offer> {
        if self.closed || self.delivering {
            return None;
        }
        [&mut self.message, &mut self.context]
            .into_iter()
            .filter_map(Option::as_mut)
            .find(|item| item.details.id == id && !item.submitting)
    }

    fn notice(&self) -> Notice {
        Notice {
            message: self.message.as_ref().map(|o| o.details.id),
            context: self.context.as_ref().map(|o| o.details.id),
            closed: self.closed,
        }
    }

    fn close(&mut self) {
        self.closed = true;
        self.message = None;
        self.context = None;
    }
}

pub(crate) struct Review {
    app: Weak<AppRuntime>,
    owner: Weak<Owner>,
    link: McpAppLink,
    notices: tauri::ipc::Channel<Notice>,
    inbox: Mutex<Inbox>,
}

pub(crate) struct Permit {
    review: Arc<Review>,
    id: Uuid,
    context_id: Option<Uuid>,
    route: (EffortTarget, AgentMode),
}

impl Permit {
    pub(in crate::app) fn route(&self) -> (EffortTarget, AgentMode) {
        self.route.clone()
    }

    pub(in crate::app) fn commit(
        &self,
        app: &AppRuntime,
        state: &Inner,
        session: Uuid,
    ) -> Result<(), String> {
        if self.review.link.session_id != session || !self.review.matches(app, state) {
            return Err(EXPIRED.into());
        }
        let mut inbox = self.review.inbox.lock().map_err(|_| EXPIRED)?;
        if self.context_id.is_some_and(|id| {
            inbox.context.as_ref().is_none_or(|o| {
                o.details.id != id
                    || !o.inspected
                    || !o.details.matches(&self.route.0, self.route.1)
            })
        }) {
            return Err(EXPIRED.into());
        }
        if inbox.closed
            || inbox.delivering
            || !inbox
                .message
                .as_ref()
                .is_some_and(|o| o.submitting && o.details.id == self.id && o.inspected)
        {
            return Err(EXPIRED.into());
        }
        inbox.delivering = true;
        inbox.close();
        let _ = self.review.notify(&mut inbox);
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    method: String,
    params: serde_json::Value,
}

fn parse(packet: &str) -> Option<requests::Proposal> {
    if packet.len() > 2 * 1024 * 1024 {
        return None;
    }
    let packet: Packet = serde_json::from_str(packet).ok()?;
    requests::parse(&packet.method, &packet.params)
}

impl Review {
    pub(super) fn new(
        app: &AppRuntime,
        owner: &Arc<Owner>,
        link: McpAppLink,
        notices: tauri::ipc::Channel<Notice>,
    ) -> Arc<Self> {
        Arc::new(Self {
            app: app.handle.clone(),
            owner: Arc::downgrade(owner),
            link,
            notices,
            inbox: Mutex::default(),
        })
    }

    pub(crate) fn revoke(&self) {
        if let Ok(mut inbox) = self.inbox.lock() {
            if !inbox.closed {
                inbox.close();
                let _ = self.notify(&mut inbox);
            }
        }
    }

    pub(crate) fn delivering(&self) -> bool {
        self.inbox.lock().is_ok_and(|i| i.delivering)
    }

    fn notify(&self, inbox: &mut Inbox) -> bool {
        if self.notices.send(inbox.notice()).is_err() {
            inbox.close();
            return false;
        }
        true
    }

    fn matches(&self, app: &AppRuntime, state: &Inner) -> bool {
        !state.transitioning
            && !state.display_switching
            && !state.busy
            && state.mcp_preview.as_ref().is_some_and(|lease| {
                lease.owns(state)
                    && lease.owner.current(app)
                    && self.owner.ptr_eq(&Arc::downgrade(&lease.owner))
            })
    }

    async fn authorized(&self) -> Option<Arc<AppRuntime>> {
        let app = self.app.upgrade()?;
        let owner = self.owner.upgrade()?;
        if !owner.current(&app)
            || !owner
                .links()
                .await
                .is_some_and(|links| links.contains(&self.link))
        {
            self.revoke();
            return None;
        }
        Some(app)
    }

    fn target(&self, app: &AppRuntime, state: &Inner) -> Option<(EffortTarget, AgentMode)> {
        if !self.matches(app, state) {
            return None;
        }
        let runtime = state.runtime.as_ref()?;
        let id = runtime.exact_primary_model(&state.agent)?.id.clone();
        let target = EffortTarget::current(state, runtime, id);
        target
            .owns_paired_prompt(state.mode, state, runtime)
            .then_some((target, state.mode))
    }

    pub(crate) fn begin(&self, seq: u16) -> bool {
        let Ok(mut inbox) = self.inbox.lock() else {
            return false;
        };
        if inbox.closed || seq > 192 || seq != inbox.sequence + 1 {
            return false;
        }
        inbox.sequence = seq;
        true
    }

    pub(crate) async fn receive(&self, seq: u16, packet: String) -> i32 {
        let Ok(Some(proposal)) = tokio::task::spawn_blocking(move || parse(&packet)).await else {
            return -32602;
        };
        let Some(app) = self.authorized().await else {
            return -32000;
        };
        let state = app.inner.lock().await;
        let Some((target, mode)) = self.target(&app, &state) else {
            return -32000;
        };
        let Ok(mut inbox) = self.inbox.lock() else {
            return -32000;
        };
        if inbox.closed || inbox.sequence != seq {
            return -32000;
        }
        let make = |context, text, images| Offer {
            seq,
            inspected: false,
            submitting: false,
            details: Details {
                id: Uuid::new_v4(),
                view_id: self.link.id,
                session_id: self.link.session_id,
                server: self.link.server.clone(),
                tool: self.link.tool.clone(),
                text,
                images,
                context,
                model: target.model,
                agent: target.agent,
                mode,
            },
        };
        let code = match proposal {
            requests::Proposal::Message { text, images } => {
                if inbox.message.is_some() {
                    return -32000;
                }
                inbox.message = Some(make(false, text, images));
                1
            }
            requests::Proposal::Context(text) => {
                inbox.context = text.map(|value| make(true, value, vec![]));
                0
            }
        };
        if self.notify(&mut inbox) {
            code
        } else {
            -32000
        }
    }

    pub(crate) async fn inspect(&self, id: Uuid) -> Result<Details, String> {
        let app = self.authorized().await.ok_or(EXPIRED)?;
        let state = app.inner.lock().await;
        let (target, mode) = self.target(&app, &state).ok_or(EXPIRED)?;
        let mut inbox = self.inbox.lock().map_err(|_| EXPIRED)?;
        let offer = inbox.find(id).ok_or(EXPIRED)?;
        if !offer.details.matches(&target, mode) {
            return Err(EXPIRED.into());
        }
        offer.inspected = true;
        Ok(offer.details.clone())
    }

    fn decline(&self, id: Uuid) -> Reply {
        let Ok(mut inbox) = self.inbox.lock() else {
            return (Err(EXPIRED.into()), None);
        };
        let Some(offer) = inbox.find(id) else {
            return (Err(EXPIRED.into()), None);
        };
        let reply = if offer.details.context {
            inbox.context = None;
            None
        } else {
            let seq = offer.seq;
            inbox.message = None;
            Some((seq, 2))
        };
        self.notify(&mut inbox);
        (Ok(()), reply)
    }

    pub(crate) async fn resolve(
        self: &Arc<Self>,
        id: Uuid,
        action: Decision,
        context_id: Option<Uuid>,
    ) -> Reply {
        let stale = || (Err(EXPIRED.to_owned()), None);
        if context_id.is_some() && action != Decision::Send {
            return stale();
        }
        if action == Decision::Decline {
            return self.decline(id);
        }
        let Some(app) = self.authorized().await else {
            return stale();
        };
        let (seq, details, permit) = {
            let state = app.inner.lock().await;
            let Some(route) = self.target(&app, &state) else {
                return stale();
            };
            let Ok(mut inbox) = self.inbox.lock() else {
                return stale();
            };
            // Both receipts must still belong to the same displayed run.
            // A newer selection can never silently replace reviewed context.
            let extra = if let Some(ticket) = context_id {
                let Some(context) = inbox.context.as_ref().filter(|o| {
                    o.inspected && o.details.id == ticket && o.details.matches(&route.0, route.1)
                }) else {
                    return stale();
                };
                let server: String = context
                    .details
                    .server
                    .chars()
                    .take(72)
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                Some(AttachmentInput {
                    media_type: "text/plain".into(),
                    name: Some(format!("MCP-{server}-context.txt")),
                    data: context.details.text.clone(),
                })
            } else {
                None
            };
            let Some(offer) = inbox.find(id) else {
                return stale();
            };
            if !offer.inspected
                || !offer.details.matches(&route.0, route.1)
                || offer.details.context != (action == Decision::Attach)
            {
                return stale();
            }
            if action == Decision::Attach {
                inbox.context = None;
                self.notify(&mut inbox);
                return (Ok(()), None);
            }
            offer.submitting = true;
            let mut content = offer.details.images.clone();
            content.extend(extra);
            (
                offer.seq,
                (offer.details.text.clone(), content),
                Permit {
                    review: self.clone(),
                    id,
                    context_id,
                    route,
                },
            )
        };
        let (text, content) = details;
        let result = app
            .start_guarded_turn(
                None,
                Some(&text),
                content,
                None,
                Some(DisplayedPrompt::AppMessage(Box::new(permit))),
                None,
            )
            .await;
        if let Ok(mut inbox) = self.inbox.lock() {
            if !inbox.closed {
                inbox.message = None;
                self.notify(&mut inbox);
            }
        }
        match result {
            Ok(_) => (Ok(()), Some((seq, 0))),
            Err(_) => (Err(FAILED.to_owned()), Some((seq, 2))),
        }
    }
}

impl Details {
    fn matches(&self, target: &EffortTarget, mode: AgentMode) -> bool {
        target.session_id == Some(self.session_id)
            && self.model == target.model
            && self.agent == target.agent
            && self.mode == mode
    }
}
