//! A proposed action and a paid review are distinct, one-use decisions.
//! Native state owns the call, permitted target and exact result. The
//! WebView receives a description but cannot change the call or its output.

use super::*;
use opencode_tui::runtime::aside::lookup::Proposal;

#[derive(Serialize)]
pub(super) struct LookupInfo {
    choices: Vec<&'static str>,
    sources: Vec<String>,
}

impl From<&Exploration> for LookupInfo {
    fn from(active: &Exploration) -> Self {
        Self {
            choices: active.choices().to_vec(),
            sources: active.evidence().map(str::to_owned).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum LookupReply {
    Answer {
        answer: String,
    },
    Lookup {
        approval_id: Uuid,
        description: String,
    },
}

pub(super) enum Dispatch {
    Answer(PrivateText),
    Lookup(Box<LookupReview>),
}

pub(super) struct Proposed {
    pub review: Box<Review>,
    pub plan: Box<LookupReview>,
    pub approval_id: Uuid,
}

pub(super) async fn prepare_plan(
    owner: Arc<Owner>,
    runner: Arc<AgentRunner>,
    proposal: Proposal,
) -> Check<Box<LookupReview>> {
    tokio::task::spawn_blocking(move || {
        let runtime = owner.runtime.upgrade().ok_or(STALE)?;
        let row = runtime
            .repository
            .get_session(owner.session)
            .map_err(|_| STALE)?
            .ok_or(STALE)?;
        if !owner.target.matches(&row) {
            return Err(STALE);
        }
        let id = owner.target.chat.agent.as_str();
        runtime
            .review_side_lookup(&runner, &row, (id != "build").then_some(id), proposal)
            .map(Box::new)
    })
    .await
    .map_err(|_| STALE)?
}

impl Stamp {
    fn added_only(&self, before: &Self, quote: &str) -> bool {
        self.directory == before.directory
            && before.directory.is_current()
            && self.rates == before.rates
            && self.route == before.route
            && self.auth == before.auth
            && self.rules == before.rules
            && self.revision == before.revision
            && self.horizon == before.horizon
            && self.excerpts == before.excerpts
            && self.exchanges == before.exchanges
            && self.body.strip_prefix(before.body.as_str()) == Some(quote)
    }
}

impl AppRuntime {
    async fn lookup_step(
        &self,
        owner: &Arc<Owner>,
        proposed: Box<Proposed>,
    ) -> Check<(Preview, Box<Review>, Arc<Owner>)> {
        let review = proposed.review;
        let (before, _, _) = self
            .inspect_aside(owner, &review.question, Some(&review.stamp))
            .await?;
        if before != review.stamp || !review.stamp.directory.is_current() {
            return Err(STALE);
        }
        let mut question = (*review.question).clone();
        let active = question.exploration.take().ok_or(STALE)?;
        let _work = self.activity.independent();
        let evidence = Box::pin(proposed.plan.execute()).await?;
        let next = active.with_result(evidence)?;
        question.exploration = Some(next);
        let question = Arc::new(question);
        let (stamp, _, runner) = self.inspect_aside(owner, &question, Some(&before)).await?;
        let quote = question
            .exploration
            .as_ref()
            .and_then(|active| active.evidence().last())
            .ok_or(STALE)?;
        if !stamp.added_only(&before, quote) {
            return Err(STALE);
        }
        // Even the prior paid review's valid nonce cannot approve this
        // different message. Keep the request ID only for cancellation.
        let fresh = Arc::new(Owner {
            nonce: Uuid::new_v4(),
            ..(**owner).clone()
        });
        let preview = Self::preview(&fresh, &runner, &stamp, &question);
        Ok((preview, Box::new(Review { question, stamp }), fresh))
    }

    pub(crate) async fn approve_aside_lookup(
        &self,
        request_id: Uuid,
        approval_id: Uuid,
    ) -> Result<Preview, String> {
        let (cancel, stopped) = oneshot::channel();
        let (owner, proposed) = {
            let mut state = self.inner.lock().await;
            let slot = state.aside.as_mut().ok_or(STALE)?;
            if slot.owner.request != request_id
                || !matches!(&slot.phase, Phase::Proposed(data) if data.approval_id == approval_id)
            {
                return Err(STALE.into());
            }
            let Phase::Proposed(proposed) =
                std::mem::replace(&mut slot.phase, Phase::Sending(cancel))
            else {
                return Err(STALE.into());
            };
            (slot.owner.clone(), proposed)
        };
        let checked = tokio::select! {
            biased;
            _ = stopped => Err(CANCELLED),
            result = Box::pin(self.lookup_step(&owner, proposed)) => result,
        };
        let mut state = self.inner.lock().await;
        if !state
            .aside
            .as_ref()
            .is_some_and(|slot| Arc::ptr_eq(&slot.owner, &owner))
        {
            return Err(CANCELLED.into());
        }
        let live = self.check_aside(&state, &owner).map(|_| ());
        let mut slot = state.aside.take().ok_or(CANCELLED)?;
        live?;
        let (preview, review, next) = checked?;
        slot.owner = next;
        slot.phase = Phase::Reviewed(review);
        state.aside = Some(slot);
        Ok(preview)
    }
}
