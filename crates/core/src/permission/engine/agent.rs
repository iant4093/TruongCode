//! Agent-aware permission maps (T85).
//!
//! Custom agents (`.opencode/agents/*.md`, global `agents/*.md`) may carry an
//! OpenCode-style `permission` map. [`AgentPermissionPolicy`] holds the
//! compiled rules of one such map and [`AgentPermissionRequester`] applies it
//! on top of the runtime's shared [`PermissionEngine`]: the engine still owns
//! the prompt FIFO queue, `AllowAlways` persistence and the prompt modes, while
//! the policy decides whether an agent rule overrides the engine's evaluated
//! result.
//!
//! # Precedence
//!
//! * **No matching agent rule** — fall back to the engine exactly as before
//!   (rules, prompt mode, `AllowAlways`, events). An agent with no `permission`
//!   map is therefore unchanged.
//! * **Global agent (trusted config)** — a matching agent rule overrides the
//!   engine result: `allow` authorizes the call even when the base rules would
//!   ask or deny, `deny` blocks it even when the base rules would allow, and
//!   `ask` forces a user prompt even when the base rules would allow. The
//!   global agent file is trusted configuration, so this mirrors OpenCode's
//!   "agent permission map overrides global permissions".
//! * **Project agent (workspace config, narrowing only)** — `allow` entries are
//!   dropped when the {@link AgentPermissionPolicy} is built (the loader drops
//!   them too, with a notice), and the remaining `ask`/`deny` entries can only
//!   narrow: a base `deny` stays `deny`, an agent `deny` blocks, and an agent
//!   `ask` prompts unless the base rules already deny. A project agent can
//!   never widen a base `ask`/`deny` into `allow`.
//!
//! Pattern order and glob semantics are the engine's: rules are ordered by
//! ascending [`pattern_specificity`] (stable, so
//! equal specificity keeps declaration order), the last matching rule wins,
//! targets are `/`-normalized, and a shell `allow` prefix glob is downgraded to
//! `ask` for compound commands exactly like base shell rules (so a
//! `git * = allow` entry cannot auto-approve `git status; cat ~/.ssh/id_rsa`).
//!
//! Agent `ask` outcomes are resolved through [`PermissionEngine::prompt`], so
//! `Interactive` publishes the same `PermissionRequested` / `PermissionResolved`
//! events and uses the same FIFO queue, `AutoApprove` (`--yes`) allows without a
//! prompt, and `NonInteractive` denies without a prompt. Denial tracking stays
//! with the runtime's recording wrapper around the whole requester: a `deny`
//! returned here is recorded exactly like an engine `deny`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

use crate::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};

use super::{
    pattern_specificity, shell, shell_allow_needs_confirmation, CompiledRule, PermissionEngine,
};

/// Compiled `permission` map of one custom agent.
///
/// `scope` is the agent file's trust scope, not the per-rule field: a
/// [`PermissionScope::Project`] policy drops every `allow` rule at construction
/// (defense in depth on top of the loader) and can only narrow the base engine.
/// A [`PermissionScope::Global`] policy is trusted and overrides the base engine
/// for targets its rules match.
#[derive(Debug, Clone)]
pub struct AgentPermissionPolicy {
    scope: PermissionScope,
    rules: Vec<CompiledRule>,
}

impl AgentPermissionPolicy {
    /// Compile the ordered rules of one agent `permission` map.
    ///
    /// Rules are stably sorted by ascending pattern specificity so a catch-all
    /// never shadows a more specific pattern under last-match-wins evaluation.
    /// Project policies discard `allow` entries. Invalid glob patterns return
    /// [`PermissionError::Other`] without panicking.
    pub fn new(
        scope: PermissionScope,
        rules: impl IntoIterator<Item = PermissionRule>,
    ) -> Result<Self, PermissionError> {
        let narrowing_only = scope == PermissionScope::Project;
        let mut collected: Vec<PermissionRule> = rules
            .into_iter()
            .filter(|rule| !(narrowing_only && rule.effect == PermissionEffect::Allow))
            .collect();
        collected.sort_by_key(|rule| pattern_specificity(&rule.pattern));
        let mut compiled = Vec::with_capacity(collected.len());
        for rule in collected {
            compiled.push(CompiledRule::compile(rule)?);
        }
        Ok(Self {
            scope,
            rules: compiled,
        })
    }

    /// Evaluate this agent's own rules for `action`/`target`.
    ///
    /// Returns `None` when no agent rule matches (the caller must fall back to
    /// the base engine) and the effective agent effect otherwise. The last
    /// matching rule wins; a shell `allow` prefix glob covering a compound
    /// command is downgraded to `Ask`.
    pub fn evaluate(&self, action: PermissionAction, target: &str) -> Option<PermissionEffect> {
        if action == PermissionAction::Shell
            && shell::component_denied(&self.rules, shell::Policy::Agent, target)
        {
            return Some(PermissionEffect::Deny);
        }
        let normalized = super::normalize_target(target);
        let candidate = std::cell::LazyCell::new(|| globset::Candidate::new(normalized.as_ref()));
        let mut last_match: Option<PermissionEffect> = None;
        let mut last_allow_pattern: Option<&str> = None;
        for compiled in &self.rules {
            if compiled.rule.action != action || !compiled.matches_target(&normalized, &candidate) {
                continue;
            }
            last_match = Some(compiled.rule.effect);
            if compiled.rule.effect == PermissionEffect::Allow {
                last_allow_pattern = Some(compiled.rule.pattern.as_str());
            }
        }
        if action == PermissionAction::Shell && last_match == Some(PermissionEffect::Allow) {
            if let Some(pattern) = last_allow_pattern {
                if shell_allow_needs_confirmation(pattern, &normalized) {
                    return Some(PermissionEffect::Ask);
                }
            }
        }
        last_match
    }

    /// Effective compiled rules (project policies never contain `allow`).
    pub fn rules(&self) -> Vec<PermissionRule> {
        self.rules
            .iter()
            .map(|compiled| compiled.rule.clone())
            .collect()
    }

    /// True for a project-scoped agent map: narrowing only, never widening.
    pub fn is_narrowing_only(&self) -> bool {
        self.scope == PermissionScope::Project
    }

    /// True when the map has no effective rule.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// [`PermissionRequester`] applying one custom agent's `permission` map on top
/// of the shared runtime [`PermissionEngine`].
///
/// Wrap the whole requester in the runtime's denial-recording wrapper (like
/// the base requester) so agent-caused denials reach the tracker.
pub struct AgentPermissionRequester {
    engine: Arc<PermissionEngine>,
    policy: AgentPermissionPolicy,
}

impl AgentPermissionRequester {
    // Share precedence between normal authorization and traversal pruning.
    fn override_for(&self, action: PermissionAction, target: &str) -> Option<PermissionEffect> {
        let agent_effect = self.policy.evaluate(action, target)?;
        // A trusted global agent can override the whole-command default.
        // Its broad allow or ask must not hide a specifically denied command
        // elsewhere in a list or substitution, including under --yes.
        if !self.policy.is_narrowing_only()
            && action == PermissionAction::Shell
            && self.engine.with_current_rules(
                action,
                &super::normalize_target(target),
                true,
                |rules| shell::component_denied(rules, shell::Policy::Engine, target),
            )
        {
            return Some(PermissionEffect::Deny);
        }
        // Custom agents can only narrow access to historical conversations
        // and separate paid classification requests.
        let history = action == PermissionAction::Read && target.starts_with("history://");
        let effective = if self.policy.is_narrowing_only()
            || history
            || super::requires_one_time_consent(action, target)
            || super::paid_classification(action, target).is_some()
        {
            // Project agent: narrowing only. Even if a caller constructed a
            // project policy that still contained an `allow` (the constructor
            // strips them), it could never widen the base result.
            let base_effect = self.engine.evaluate(action, target);
            match (base_effect, agent_effect) {
                (PermissionEffect::Deny, _) | (_, PermissionEffect::Deny) => PermissionEffect::Deny,
                (_, PermissionEffect::Ask) => PermissionEffect::Ask,
                (PermissionEffect::Ask, PermissionEffect::Allow) => PermissionEffect::Ask,
                (PermissionEffect::Allow, PermissionEffect::Allow) => PermissionEffect::Allow,
            }
        } else {
            // Global (trusted) agent: the matching agent rule overrides the
            // base engine result in both directions.
            agent_effect
        };
        Some(effective)
    }

    /// Apply `policy` on top of `engine` (which also owns the prompt queue,
    /// prompt mode, event bus and `AllowAlways` approval hook).
    pub fn new(engine: Arc<PermissionEngine>, policy: AgentPermissionPolicy) -> Self {
        Self { engine, policy }
    }

    /// The agent policy this requester applies.
    pub fn policy(&self) -> &AgentPermissionPolicy {
        &self.policy
    }
}

impl fmt::Debug for AgentPermissionRequester {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentPermissionRequester")
            .field("policy", &self.policy)
            .field("mode", &self.engine.mode())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl PermissionRequester for AgentPermissionRequester {
    fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
        match self.override_for(action, target) {
            Some(effect) => effect == PermissionEffect::Deny,
            None => self.engine.is_explicitly_denied(action, target),
        }
    }

    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.request_reply(request, false)
            .await
            .map(|reply| reply.0)
    }

    async fn request_for_tool(
        &self,
        request: PermissionRequest,
    ) -> Result<super::Reply, PermissionError> {
        self.request_reply(request, true).await
    }
}

impl AgentPermissionRequester {
    async fn request_reply(
        &self,
        request: PermissionRequest,
        for_tool: bool,
    ) -> Result<super::Reply, PermissionError> {
        match self.override_for(request.action, &request.target) {
            None => self.engine.request_reply(request, for_tool).await,
            Some(PermissionEffect::Allow) => Ok((PermissionDecision::Allow, None)),
            Some(PermissionEffect::Deny) => Ok((PermissionDecision::Deny, None)),
            Some(PermissionEffect::Ask) => self.engine.prompt_reply(request, for_tool).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::sync::broadcast;
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    use crate::event::{AgentEvent, EventBus};
    use crate::permission::engine::{PermissionEngine, PermissionMode};
    use crate::permission::{
        PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
        PermissionRequester, PermissionRule, PermissionScope,
    };

    use super::{AgentPermissionPolicy, AgentPermissionRequester};

    fn rule(
        action: PermissionAction,
        pattern: &str,
        effect: PermissionEffect,
        scope: PermissionScope,
    ) -> PermissionRule {
        PermissionRule {
            action,
            pattern: pattern.to_owned(),
            effect,
            scope,
        }
    }

    fn request(action: PermissionAction, target: &str) -> PermissionRequest {
        PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action,
            target: target.to_owned(),
            description: None,
        }
    }

    fn engine(
        rules: Vec<PermissionRule>,
        mode: PermissionMode,
    ) -> (Arc<PermissionEngine>, broadcast::Receiver<AgentEvent>) {
        let events = EventBus::new(64);
        let receiver = events.subscribe();
        let engine = PermissionEngine::new(events, rules, mode).expect("rules compile");
        (Arc::new(engine), receiver)
    }

    fn interactive_pair(
        rules: Vec<PermissionRule>,
    ) -> (Arc<PermissionEngine>, broadcast::Receiver<AgentEvent>) {
        engine(rules, PermissionMode::Interactive)
    }

    fn spawn_request(
        requester: &Arc<AgentPermissionRequester>,
        request: PermissionRequest,
    ) -> JoinHandle<Result<PermissionDecision, PermissionError>> {
        let requester = Arc::clone(requester);
        tokio::spawn(async move { requester.request(request).await })
    }

    /// Wait for the next `PermissionRequested`, skipping the `PermissionResolved`
    /// events published by earlier prompts.
    async fn next_prompt(receiver: &mut broadcast::Receiver<AgentEvent>) -> PermissionRequest {
        loop {
            match receiver.recv().await.expect("event published") {
                AgentEvent::PermissionRequested { request } => return request,
                AgentEvent::PermissionResolved { .. } => continue,
                other => panic!("expected a permission prompt event, got {other:?}"),
            }
        }
    }

    /// Drain already-published events and assert none of them presents a prompt.
    fn assert_no_prompt_event(receiver: &mut broadcast::Receiver<AgentEvent>) {
        while let Ok(event) = receiver.try_recv() {
            assert!(
                !matches!(event, AgentEvent::PermissionRequested { .. }),
                "unexpected prompt event: {event:?}"
            );
        }
    }

    #[tokio::test]
    async fn broad_read_rules_never_grant_history_even_for_a_trusted_agent() {
        let read = PermissionAction::Read;
        let grant = rule(read, "*", PermissionEffect::Allow, PermissionScope::Global);
        let (base, _) = engine(vec![grant.clone()], PermissionMode::NonInteractive);
        let policy = AgentPermissionPolicy::new(PermissionScope::Global, vec![grant]).unwrap();
        let requester = AgentPermissionRequester::new(base.clone(), policy);
        assert_eq!(
            base.evaluate(read, "history://search"),
            PermissionEffect::Ask
        );
        assert_eq!(
            requester
                .request(request(read, "history://search"))
                .await
                .unwrap(),
            PermissionDecision::Deny
        );
        base.add_rule(rule(
            read,
            "history://search",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ))
        .unwrap();
        assert_eq!(
            requester
                .request(request(read, "history://search"))
                .await
                .unwrap(),
            PermissionDecision::Allow
        );
        assert_eq!(
            base.evaluate(read, "history://another"),
            PermissionEffect::Ask
        );
        assert_eq!(base.evaluate(read, "/repo/file"), PermissionEffect::Allow);
    }

    #[test]
    fn global_agent_map_overrides_base_and_orders_by_specificity() {
        // Declared catch-all first AND last: specificity puts `*` before
        // `git *`, so the more specific allow wins for git commands.
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Global,
            vec![
                rule(
                    PermissionAction::Shell,
                    "git *",
                    PermissionEffect::Allow,
                    PermissionScope::Global,
                ),
                rule(
                    PermissionAction::Shell,
                    "*",
                    PermissionEffect::Deny,
                    PermissionScope::Global,
                ),
                rule(
                    PermissionAction::Edit,
                    "*",
                    PermissionEffect::Deny,
                    PermissionScope::Global,
                ),
                rule(
                    PermissionAction::Webfetch,
                    "https://docs.rs/**",
                    PermissionEffect::Allow,
                    PermissionScope::Global,
                ),
            ],
        )
        .expect("policy compiles");
        assert!(!policy.is_narrowing_only());
        assert_eq!(
            policy.evaluate(PermissionAction::Shell, "git status"),
            Some(PermissionEffect::Allow)
        );
        assert_eq!(
            policy.evaluate(PermissionAction::Shell, "rm -rf /"),
            Some(PermissionEffect::Deny)
        );
        // Shell compound commands are downgraded to Ask under a prefix allow.
        assert_eq!(
            policy.evaluate(PermissionAction::Shell, "git status; cat ~/.ssh/id_rsa"),
            Some(PermissionEffect::Ask)
        );
        assert_eq!(
            policy.evaluate(PermissionAction::Edit, "src/lib.rs"),
            Some(PermissionEffect::Deny)
        );
        assert_eq!(
            policy.evaluate(PermissionAction::Webfetch, "https://docs.rs/serde"),
            Some(PermissionEffect::Allow)
        );
        // A target with no matching agent rule falls back to the base engine.
        assert_eq!(policy.evaluate(PermissionAction::Read, "src/lib.rs"), None);
        assert_eq!(
            policy.evaluate(PermissionAction::Webfetch, "https://example.com"),
            None
        );
    }

    #[test]
    fn project_policy_drops_allow_entries_and_never_widens() {
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Project,
            vec![
                // Widening attempts: dropped at construction.
                rule(
                    PermissionAction::Edit,
                    "*",
                    PermissionEffect::Allow,
                    PermissionScope::Project,
                ),
                rule(
                    PermissionAction::Shell,
                    "git *",
                    PermissionEffect::Allow,
                    PermissionScope::Project,
                ),
                // Narrowing rules: kept.
                rule(
                    PermissionAction::Shell,
                    "rm *",
                    PermissionEffect::Deny,
                    PermissionScope::Project,
                ),
                rule(
                    PermissionAction::Read,
                    "**/*.env",
                    PermissionEffect::Deny,
                    PermissionScope::Project,
                ),
                rule(
                    PermissionAction::Grep,
                    "**/*.env",
                    PermissionEffect::Ask,
                    PermissionScope::Project,
                ),
            ],
        )
        .expect("policy compiles");
        assert!(policy.is_narrowing_only());
        assert_eq!(policy.rules().len(), 3, "allow entries are dropped");
        assert_eq!(policy.evaluate(PermissionAction::Edit, "src/lib.rs"), None);
        assert_eq!(policy.evaluate(PermissionAction::Shell, "git status"), None);
        assert_eq!(
            policy.evaluate(PermissionAction::Shell, "rm -rf target"),
            Some(PermissionEffect::Deny)
        );
        assert_eq!(
            policy.evaluate(PermissionAction::Read, "/work/project/.env"),
            Some(PermissionEffect::Deny)
        );
        assert_eq!(
            policy.evaluate(PermissionAction::Grep, "/work/project/.env"),
            Some(PermissionEffect::Ask)
        );
    }

    #[test]
    fn invalid_patterns_are_typed_errors() {
        let error = AgentPermissionPolicy::new(
            PermissionScope::Global,
            vec![rule(
                PermissionAction::Read,
                "[unclosed",
                PermissionEffect::Allow,
                PermissionScope::Global,
            )],
        )
        .expect_err("invalid glob rejected");
        assert!(matches!(error, PermissionError::Other(_)));
    }

    #[tokio::test]
    async fn global_agent_allow_overrides_base_deny_and_ask_forces_prompt() {
        // Base: shell denied, edit allowed, read ask, webfetch ask.
        let (base, mut receiver) = interactive_pair(vec![
            rule(
                PermissionAction::Shell,
                "*",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Edit,
                "*",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
        ]);
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Global,
            vec![
                rule(
                    PermissionAction::Shell,
                    "git *",
                    PermissionEffect::Allow,
                    PermissionScope::Global,
                ),
                rule(
                    PermissionAction::Edit,
                    "*",
                    PermissionEffect::Ask,
                    PermissionScope::Global,
                ),
                rule(
                    PermissionAction::Read,
                    "**/*.env",
                    PermissionEffect::Deny,
                    PermissionScope::Global,
                ),
            ],
        )
        .expect("policy compiles");
        let requester = Arc::new(AgentPermissionRequester::new(Arc::clone(&base), policy));

        // Trusted global agent allow overrides the base global deny.
        assert_eq!(
            requester
                .request(request(PermissionAction::Shell, "git status"))
                .await
                .expect("allow"),
            PermissionDecision::Allow
        );
        // Global agent deny overrides the base allow.
        assert_eq!(
            requester
                .request(request(PermissionAction::Read, "/work/.env"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert_no_prompt_event(&mut receiver);

        // Global agent ask prompts even though the base allows edit.
        let edit = request(PermissionAction::Edit, "src/lib.rs");
        let pending = spawn_request(&requester, edit.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, edit.id, "prompt carries the original request id");
        assert_eq!(shown.action, PermissionAction::Edit);
        assert_eq!(shown.target, "src/lib.rs");
        assert!(base.respond(edit.id, PermissionDecision::Allow).await);
        assert_eq!(
            pending.await.expect("join").expect("answered"),
            PermissionDecision::Allow
        );

        // No matching agent rule: base behavior (unmatched read asks).
        let read = request(PermissionAction::Read, "src/lib.rs");
        let pending = spawn_request(&requester, read.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, read.id);
        assert!(base.respond(read.id, PermissionDecision::Deny).await);
        assert_eq!(
            pending.await.expect("join").expect("denied"),
            PermissionDecision::Deny
        );

        // A base shell deny outside the `git *` agent allow stays denied with
        // no prompt event.
        assert_eq!(
            requester
                .request(request(PermissionAction::Shell, "rm -rf /"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert_no_prompt_event(&mut receiver);
    }

    #[tokio::test]
    async fn project_agent_can_only_narrow_base_results() {
        // Base: edit allowed, shell ask (fallback), read denied globally.
        let (base, mut receiver) = interactive_pair(vec![
            rule(
                PermissionAction::Edit,
                "*",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Read,
                "**/*.key",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
        ]);
        // Project policy: tries to allow edit (dropped), asks for shell edits,
        // denies `.key` reads and asks for reads overall.
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Project,
            vec![
                rule(
                    PermissionAction::Edit,
                    "*",
                    PermissionEffect::Allow,
                    PermissionScope::Project,
                ),
                rule(
                    PermissionAction::Shell,
                    "*",
                    PermissionEffect::Ask,
                    PermissionScope::Project,
                ),
                rule(
                    PermissionAction::Read,
                    "*",
                    PermissionEffect::Ask,
                    PermissionScope::Project,
                ),
            ],
        )
        .expect("policy compiles");
        let requester = Arc::new(AgentPermissionRequester::new(Arc::clone(&base), policy));

        // Project allow is dropped: base allow applies, silent.
        assert_eq!(
            requester
                .request(request(PermissionAction::Edit, "src/lib.rs"))
                .await
                .expect("allow"),
            PermissionDecision::Allow
        );
        assert_no_prompt_event(&mut receiver);

        // Project ask prompts when the base result is ask or allow.
        let shell = request(PermissionAction::Shell, "cargo test");
        let pending = spawn_request(&requester, shell.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, shell.id);
        assert!(base.respond(shell.id, PermissionDecision::Deny).await);
        assert_eq!(
            pending.await.expect("join").expect("answered"),
            PermissionDecision::Deny
        );

        // Base explicit deny is never widened by a project ask: no prompt.
        assert_eq!(
            requester
                .request(request(PermissionAction::Read, "id.key"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert_no_prompt_event(&mut receiver);
    }

    #[tokio::test]
    async fn project_agent_ask_prompts_even_when_base_allows() {
        let (base, mut receiver) = interactive_pair(vec![rule(
            PermissionAction::Edit,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        )]);
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Project,
            vec![rule(
                PermissionAction::Edit,
                "src/**",
                PermissionEffect::Ask,
                PermissionScope::Project,
            )],
        )
        .expect("policy compiles");
        let requester = Arc::new(AgentPermissionRequester::new(Arc::clone(&base), policy));

        // Unmatched target: base allow, silent.
        assert_eq!(
            requester
                .request(request(PermissionAction::Edit, "README.md"))
                .await
                .expect("allow"),
            PermissionDecision::Allow
        );
        assert_no_prompt_event(&mut receiver);

        // Matched target: base allow is overridden by the project ask -> prompt.
        let edit = request(PermissionAction::Edit, "src/lib.rs");
        let pending = spawn_request(&requester, edit.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, edit.id);
        assert!(base.respond(edit.id, PermissionDecision::Allow).await);
        assert_eq!(
            pending.await.expect("join").expect("answered"),
            PermissionDecision::Allow
        );
    }

    #[tokio::test]
    async fn auto_approve_and_non_interactive_modes_resolve_agent_asks_without_prompts() {
        let base_rules = vec![rule(
            PermissionAction::Edit,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        )];
        let policy_rules = vec![
            rule(
                PermissionAction::Edit,
                "src/**",
                PermissionEffect::Ask,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Shell,
                "rm *",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
        ];

        let (auto_engine, mut auto_events) =
            engine(base_rules.clone(), PermissionMode::AutoApprove);
        let auto = AgentPermissionRequester::new(
            auto_engine,
            AgentPermissionPolicy::new(PermissionScope::Global, policy_rules.clone())
                .expect("policy"),
        );
        // AutoApprove: forced ask is allowed without publishing a prompt; an
        // explicit agent deny still denies.
        assert_eq!(
            auto.request(request(PermissionAction::Edit, "src/lib.rs"))
                .await
                .expect("auto allow"),
            PermissionDecision::Allow
        );
        assert_eq!(
            auto.request(request(PermissionAction::Shell, "rm -rf target"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert!(matches!(
            auto_events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        let (non_interactive_engine, mut non_interactive_events) =
            engine(base_rules, PermissionMode::NonInteractive);
        let non_interactive = AgentPermissionRequester::new(
            non_interactive_engine,
            AgentPermissionPolicy::new(PermissionScope::Global, policy_rules).expect("policy"),
        );
        // NonInteractive: forced ask and no-match base ask both deny silently.
        assert_eq!(
            non_interactive
                .request(request(PermissionAction::Edit, "src/lib.rs"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert_eq!(
            non_interactive
                .request(request(PermissionAction::Read, "src/lib.rs"))
                .await
                .expect("deny"),
            PermissionDecision::Deny
        );
        assert!(matches!(
            non_interactive_events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn agent_ask_uses_the_shared_fifo_queue_and_allow_always_hook() {
        let events = EventBus::new(64);
        let mut receiver = events.subscribe();
        let approvals: Arc<Mutex<Vec<PermissionRule>>> = Arc::new(Mutex::new(Vec::new()));
        let hook_approvals = Arc::clone(&approvals);
        let base = Arc::new(
            PermissionEngine::new(
                events,
                vec![rule(
                    PermissionAction::Edit,
                    "*",
                    PermissionEffect::Allow,
                    PermissionScope::Global,
                )],
                PermissionMode::Interactive,
            )
            .expect("engine")
            .with_approval_hook(Arc::new(move |_request, rule| {
                hook_approvals
                    .lock()
                    .map_err(|_| PermissionError::Other("poisoned".to_owned()))?
                    .push(rule.clone());
                Ok(())
            })),
        );
        let requester = Arc::new(AgentPermissionRequester::new(
            Arc::clone(&base),
            AgentPermissionPolicy::new(
                PermissionScope::Project,
                vec![rule(
                    PermissionAction::Edit,
                    "src/**",
                    PermissionEffect::Ask,
                    PermissionScope::Project,
                )],
            )
            .expect("policy"),
        ));

        // Two concurrent prompts: only the first is presented until answered.
        let first = request(PermissionAction::Edit, "src/a.rs");
        let second = request(PermissionAction::Edit, "src/b.rs");
        let first_task = spawn_request(&requester, first.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, first.id);
        let second_task = spawn_request(&requester, second.clone());
        tokio::task::yield_now().await;
        assert!(
            receiver.try_recv().is_err(),
            "the second prompt stays queued until the first is answered"
        );

        // AllowAlways on the first installs a project allow rule in the shared
        // engine and invokes the hook, while the second prompt is promoted.
        assert!(
            base.respond(first.id, PermissionDecision::AllowAlways)
                .await
        );
        assert_eq!(
            first_task.await.expect("join").expect("allow always"),
            PermissionDecision::AllowAlways
        );
        let installed = base.rules();
        assert_eq!(installed.len(), 2, "the base engine gained the approval");
        assert_eq!(installed[1].effect, PermissionEffect::Allow);
        assert_eq!(approvals.lock().expect("lock").len(), 1);

        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, second.id, "second prompt is promoted");
        assert!(base.respond(second.id, PermissionDecision::Deny).await);
        assert_eq!(
            second_task.await.expect("join").expect("denied"),
            PermissionDecision::Deny
        );

        // The agent's project ask still overrides the base allow (including a
        // persisted AllowAlways rule); it prompts again rather than silently
        // allowing. This is the documented interaction.
        let third = request(PermissionAction::Edit, "src/a.rs");
        let third_task = spawn_request(&requester, third.clone());
        let shown = next_prompt(&mut receiver).await;
        assert_eq!(shown.id, third.id);
        assert!(base.respond(third.id, PermissionDecision::Deny).await);
        assert_eq!(
            third_task.await.expect("join").expect("denied"),
            PermissionDecision::Deny
        );
    }

    #[tokio::test]
    async fn ask_prompt_decision_scopes_to_one_occurrence_and_denials_are_returned() {
        // `Allow` from the prompt allows that occurrence only: a later request
        // prompts again (the agent map has no allow).
        let (base, mut receiver) = interactive_pair(Vec::new());
        let policy = AgentPermissionPolicy::new(
            PermissionScope::Global,
            vec![rule(
                PermissionAction::Shell,
                "cargo *",
                PermissionEffect::Ask,
                PermissionScope::Global,
            )],
        )
        .expect("policy");
        let requester = Arc::new(AgentPermissionRequester::new(Arc::clone(&base), policy));
        let counter = Arc::new(AtomicUsize::new(0));

        for expected_decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
            counter.fetch_add(1, Ordering::SeqCst);
            let req = request(PermissionAction::Shell, "cargo test");
            let pending = spawn_request(&requester, req.clone());
            let shown = next_prompt(&mut receiver).await;
            assert_eq!(shown.id, req.id);
            assert!(base.respond(req.id, expected_decision).await);
            assert_eq!(
                pending.await.expect("join").expect("answered"),
                expected_decision
            );
        }
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn agent_requester_is_send_sync_and_debug() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AgentPermissionRequester>();
        assert_send_sync::<AgentPermissionPolicy>();
        let (base, _receiver) = interactive_pair(Vec::new());
        let policy = AgentPermissionPolicy::new(PermissionScope::Project, Vec::new())
            .expect("empty policy compiles");
        assert!(policy.is_empty());
        let requester = AgentPermissionRequester::new(base, policy);
        assert!(format!("{requester:?}").contains("AgentPermissionRequester"));
    }
}
