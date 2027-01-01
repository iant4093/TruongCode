//! The ordinary question on a paired page is scoped to a displayed chat
//! and turn. A missing target never defaults to the user's latest session.

use super::{
    displayed_action, invalid_body, parse_json, require_csrf, ApiError, ApiResult, HeaderMap, Json,
    JsonRejection, PairedAction, PairedQuestion, QuestionAnswerInput, RemoteContext, State,
    StatusCode,
};
use crate::questions::{MAX_OPTIONS, MAX_QUESTIONS};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn visible(ctx: &RemoteContext, snapshot: &Value) -> Option<PairedQuestion> {
    if snapshot["busy"] != true {
        return None;
    }
    let target = displayed_action(snapshot).ok()?;
    let session = target.chat.session_id?;
    target.turn?;
    let question = ctx.backend.pending_question(target).await.ok()??;
    (question.session_id == session).then_some(question)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    selected: Vec<usize>,
    custom: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Reply {
    #[serde(rename_all = "camelCase")]
    Answer {
        target: PairedAction,
        question_id: Uuid,
        created_at: i64,
        answers: Vec<Answer>,
    },
    #[serde(rename_all = "camelCase")]
    Skip {
        target: PairedAction,
        question_id: Uuid,
        created_at: i64,
    },
}

pub(super) async fn respond(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<Reply>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let (target, id, created_at, answers, status) = match parse_json(body)? {
        Reply::Answer {
            target,
            question_id,
            created_at,
            answers,
        } => {
            if answers.is_empty()
                || answers.len() > MAX_QUESTIONS
                || answers.iter().any(|a| a.selected.len() > MAX_OPTIONS)
            {
                return Err(invalid_body());
            }
            let inputs = answers
                .into_iter()
                .map(|answer| QuestionAnswerInput {
                    selected: answer.selected,
                    custom: answer.custom,
                })
                .collect();
            (target, question_id, created_at, Some(inputs), "answered")
        }
        Reply::Skip {
            target,
            question_id,
            created_at,
        } => (target, question_id, created_at, None, "skipped"),
    };
    if target.turn.is_none() || target.chat.session_id.is_none() {
        return Err(invalid_body());
    }
    match ctx
        .backend
        .reply_question(target, id, created_at, answers)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "That question is no longer available in this chat.",
            ))
        }
        // The answers are private. Never echo validation or tool details.
        Err(_) => return Err(ApiError::bad("Review the answers and try again.")),
    }
    let mut state = ctx.state_response().await?;
    state.0["questionResult"] = json!({"id":id,"status":status});
    Ok(state)
}
