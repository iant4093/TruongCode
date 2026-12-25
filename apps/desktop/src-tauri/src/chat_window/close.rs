//! Confirm a user close inside the exact subscribed child. No dirty bit is
//! cached in the host: a late keystroke must not race a previously clean report.
use std::time::{Duration, Instant};

use serde::Deserialize;
use tauri::{ipc::Channel, Manager, Runtime, WebviewWindow};
use tauri_plugin_dialog::{Dialog, MessageDialogButtons, MessageDialogResult};
use uuid::Uuid;

use super::{Bridge, UNAVAILABLE};

#[derive(Deserialize)]
#[serde(try_from = "serde_json::Map<String, serde_json::Value>")]
pub(crate) struct Reply {
    request: Uuid,
    choice: Choice,
}

impl TryFrom<serde_json::Map<String, serde_json::Value>> for Reply {
    type Error = &'static str;

    fn try_from(value: serde_json::Map<String, serde_json::Value>) -> Result<Self, Self::Error> {
        let field = |key: &str| {
            value
                .get(key)
                .and_then(|part| part.as_str())
                .ok_or(UNAVAILABLE)
        };
        let ticket = field("request")?;
        let request = Uuid::parse_str(ticket).map_err(|_| UNAVAILABLE)?;
        if value.len() != 2 || request.to_string() != ticket {
            return Err(UNAVAILABLE);
        }
        let choice = match field("choice")? {
            "review" => Choice::Review,
            "keep" => Choice::Keep,
            "discard" => Choice::Discard,
            _ => return Err(UNAVAILABLE),
        };
        Ok(Self { request, choice })
    }
}

pub(super) enum Choice {
    Review,
    Keep,
    Discard,
}

pub(super) enum Request {
    Allow,
    Wait,
    Ask(Channel<Option<Uuid>>, Uuid),
    Fallback(Uuid),
}

enum Stage {
    Awaiting,
    Reviewing,
    Native,
}

pub(super) struct Pending {
    id: Uuid,
    sent: Instant,
    stage: Stage,
}

impl Pending {
    pub(super) fn request(
        current: &mut Option<Self>,
        updates: &Channel<Option<Uuid>>,
        now: Instant,
    ) -> Request {
        let id = if let Some(previous) = current {
            // No timer can close a window or create a dialog. Only another
            // deliberate close after silence can invoke the native fallback.
            if now.saturating_duration_since(previous.sent) < Duration::from_secs(4) {
                return Request::Wait;
            }
            match previous.stage {
                Stage::Native => return Request::Wait,
                Stage::Awaiting => return Request::Fallback(previous.id),
                Stage::Reviewing => previous.id,
            }
        } else {
            Uuid::new_v4()
        };
        *current = Some(Self {
            id,
            sent: now,
            stage: Stage::Awaiting,
        });
        Request::Ask(updates.clone(), id)
    }

    pub(super) fn review(&mut self) {
        self.stage = Stage::Reviewing;
    }

    pub(super) fn accepts(&self, id: Uuid, native: bool) -> bool {
        self.id == id && matches!(self.stage, Stage::Native) == native
    }

    pub(super) fn fallback(&mut self, id: Uuid) -> bool {
        if self.id != id || !matches!(self.stage, Stage::Awaiting) {
            return false;
        }
        self.stage = Stage::Native;
        true
    }
}

pub(super) fn request<R: Runtime>(window: &WebviewWindow<R>, prevent: impl FnOnce()) {
    let bridge = window.state::<Bridge>();
    let action = bridge.request_close(window.label(), Instant::now());
    if matches!(action, Request::Allow) {
        return;
    }
    prevent();
    let ticket = match action {
        Request::Ask(channel, id) if channel.send(Some(id)).is_err() => id,
        Request::Fallback(id) => id,
        _ => return,
    };
    if !bridge.fallback(window.label(), ticket) {
        return;
    }
    let Some(dialog) = window.try_state::<Dialog<R>>() else {
        let _ = bridge.answer_close(window.label(), ticket, Choice::Keep, true);
        return;
    };
    let child = window.clone();
    dialog
        .message("This window did not respond. Closing will discard any unsent draft.")
        .title("Close chat window?")
        .parent(window)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Keep open".into(),
            DISCARD.into(),
            "Cancel".into(),
        ))
        .show_with_result(move |result| {
            let _ = resolve(&child, ticket, native_choice(result), true);
        });
}

const DISCARD: &str = "Discard draft and close";

fn native_choice(result: MessageDialogResult) -> Choice {
    if result == MessageDialogResult::Custom(DISCARD.into()) {
        Choice::Discard
    } else {
        Choice::Keep
    }
}

pub(super) fn answer<R: Runtime>(window: &WebviewWindow<R>, reply: Reply) -> Result<bool, String> {
    resolve(window, reply.request, reply.choice, false)
}

fn resolve<R: Runtime>(
    window: &WebviewWindow<R>,
    request: Uuid,
    choice: Choice,
    native: bool,
) -> Result<bool, String> {
    let bridge = window.state::<Bridge>();
    if bridge.answer_close(window.label(), request, choice, native)? {
        // Destroy bypasses a second CloseRequested. History is recorded
        // only by Destroyed and never after forced parent teardown.
        if window.destroy().is_err() {
            bridge.failed_close(window.label());
            return Err(UNAVAILABLE.into());
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, sync::mpsc};

    use serde_json::json;
    use tauri::{ipc::InvokeResponseBody, test::mock_builder, WebviewWindowBuilder};

    use super::*;
    use crate::tests::{invoke_ipc, mock_context_with_updater_plugin};

    #[test]
    fn close_control_needs_the_exact_live_window_and_unspent_challenge() {
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .unwrap();
        let bridge = app.state::<Bridge>();
        let open = || {
            let label = bridge
                .insert(crate::chat_window::Owner {
                    id: Uuid::new_v4(),
                    created_at: 1,
                    workspace: "/sample".into(),
                })
                .unwrap();
            WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .unwrap()
        };
        let first = open();
        let second = open();
        let (tx, rx) = mpsc::channel();
        let attach = || {
            let tx = tx.clone();
            let push = Channel::new(move |message| {
                let InvokeResponseBody::Json(body) = message else {
                    panic!("expected UUID");
                };
                tx.send(serde_json::from_str::<Uuid>(&body).unwrap())
                    .unwrap();
                Ok(())
            });
            bridge.read(first.label(), Some(push)).unwrap()
        };
        let ask = || {
            let prevented = Cell::new(false);
            request(&first, || prevented.set(true));
            assert!(prevented.get());
            rx.try_recv().unwrap()
        };
        let reply = |window, control| {
            invoke_ipc(window, "chat_window_control", json!({ "control": control }))
        };
        let shown = attach();
        let token = ask();
        let discard = json!({"request":token,"choice":"discard"});
        assert!(reply(&second, discard.clone()).is_err());
        for invalid in [
            json!([token, "discard"]),
            json!({"request":token,"choice":"approve"}),
            json!({"request":token.simple().to_string(),"choice":"discard"}),
            json!({"request":token,"choice":"discard","marker":"invalid"}),
            json!({"request":token,"choice":{"discard":null}}),
        ] {
            assert!(reply(&first, invalid).is_err());
        }
        assert_eq!(
            reply(&first, json!({"request":token,"choice":"review"})),
            Ok(json!(true))
        );
        request(&first, || {});
        assert!(rx.try_recv().is_err());
        assert_eq!(
            reply(&first, json!({"request":token,"choice":"keep"})),
            Ok(json!(true))
        );
        assert!(reply(&first, discard).is_err());
        assert!(shown.lifetime.upgrade().is_some());
        let stale = ask();
        let fresh = attach();
        assert!(shown.lifetime.upgrade().is_none());
        assert!(reply(&first, json!({"request":stale,"choice":"discard"})).is_err());
        let live = ask();
        let control = json!({"request":live,"choice":"discard"});
        assert_eq!(reply(&first, control.clone()), Ok(json!(true)));
        assert!(fresh.lifetime.upgrade().is_none());
        assert!(bridge
            .answer_close(first.label(), live, Choice::Discard, false)
            .is_err());
        assert!(bridge.dismissed(first.label()).is_some());
        assert!(bridge.dismissed(first.label()).is_none());
        assert!(bridge.contains(second.label()));
    }

    #[test]
    fn unanswered_close_requires_another_gesture_and_only_an_explicit_native_discard() {
        let channel = Channel::new(|_| Ok(()));
        let now = Instant::now();
        let mut saved = None;
        let Request::Ask(_, token) = Pending::request(&mut saved, &channel, now) else {
            panic!()
        };
        let after = |seconds| now + Duration::from_secs(seconds);
        assert!(matches!(
            Pending::request(&mut saved, &channel, after(2)),
            Request::Wait
        ));
        saved.as_mut().unwrap().review();
        assert!(
            matches!(Pending::request(&mut saved, &channel, after(6)), Request::Ask(_, id) if id == token)
        );
        assert!(
            matches!(Pending::request(&mut saved, &channel, after(12)), Request::Fallback(id) if id == token)
        );
        let pending = saved.as_mut().unwrap();
        assert!(!pending.fallback(Uuid::new_v4()));
        assert!(pending.fallback(token));
        assert!(!pending.fallback(token));
        assert!(pending.accepts(token, true));
        assert!(!pending.accepts(token, false));
        assert!(matches!(
            Pending::request(&mut saved, &channel, after(90)),
            Request::Wait
        ));
        for result in [
            MessageDialogResult::Ok,
            MessageDialogResult::No,
            MessageDialogResult::Yes,
            MessageDialogResult::Cancel,
            MessageDialogResult::Custom("Keep open".into()),
        ] {
            assert!(matches!(native_choice(result), Choice::Keep));
        }
        assert!(matches!(
            native_choice(MessageDialogResult::Custom(DISCARD.into())),
            Choice::Discard
        ));
    }
}
