use super::*;
use crate::runtime::{ConfigPaths, PermissionMode, RuntimeOptions};
use opencode_core::{
    CompletionRequest, Provider, ProviderError, ProviderStream, Role, StreamChunk,
};
use opencode_integrations::env_secrets::EnvSecretScope;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

const OBJECTIVE: &str = "Check this build 🧰\nVerify the result.";
const SECRET: &str = "goal-protected-credential";

type ReviewHook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Script(AtomicUsize, Mutex<Option<(usize, ReviewHook)>>);

#[async_trait::async_trait]
impl Provider for Script {
    fn name(&self) -> &str {
        "offline"
    }
    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<ProviderStream, ProviderError> {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let text = match n {
            0 => "One more step is needed.",
            1 => r#"{"verdict":"continue","reason":"Tests pending"}"#,
            2 => "The test suite passed.",
            3 => r#"{"verdict":"done","reason":"The tests passed"}"#,
            _ => panic!("unapproved request"),
        };
        if n == 1 || n == 3 {
            assert!(request.tools.is_empty());
            assert_eq!(request.messages.len(), 1);
            let mut hook = self.1.lock().unwrap();
            if hook.as_ref().is_some_and(|(at, _)| *at == n) {
                let (_, run) = hook.take().unwrap();
                drop(hook);
                run();
            }
        }
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta(text.into())),
            Ok(StreamChunk::Done {
                stop_reason: "stop".into(),
            }),
        ])))
    }
}

struct Session {
    runtime: Runtime,
    owner: SessionRecord,
    runner: AgentRunner,
    secrets: EnvSecretStore,
    script: Arc<Script>,
    _home: TempDir,
}

impl Session {
    async fn new(mode: PermissionMode) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &workspace)
            .with_model_catalog(root.join("catalog.toml"));
        std::fs::write(
            root.join("catalog.toml"),
            r#"
[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:1"
api_key_env = "TRUONGCODE_GOAL_OFFLINE_TEST"
[[models]]
id = "goal-test"
provider = "anthropic"
context_window = 200000
max_output = 16384
input_cost_per_mtok = 1.0
output_cost_per_mtok = 2.0
"#,
        )
        .unwrap();
        std::fs::write(
            workspace.join("opencode.toml"),
            r#"
default_model = "goal-test"
[agents.build]
model = "goal-test"
[agents.explore]
model = "goal-test"
[agents.plan]
model = "goal-test"
"#,
        )
        .unwrap();
        let agents = workspace.join(".opencode").join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        for (name, settings) in [
            ("limited", "tools: read"),
            (
                "denied",
                "tools: read, subagent\npermission:\n  subagent: deny",
            ),
            ("allowed", "tools: read, subagent"),
        ] {
            std::fs::write(
                agents.join(format!("{name}.md")),
                format!("---\nmode: primary\n{settings}\n---\nReview files."),
            )
            .unwrap();
        }
        paths
            .auth_store()
            .save_api_key("anthropic", SECRET)
            .unwrap();
        let secrets = EnvSecretStore::from_paths(&paths);
        let runtime = Runtime::build(
            RuntimeOptions::new(&workspace)
                .with_paths(paths)
                .with_state_root(root.join("state"))
                .with_permission_mode(mode),
        )
        .await
        .unwrap();
        let owner = runtime.create_session_with_title("Verification").unwrap();
        let mut config = runtime.runner_for(&owner).config().clone();
        let script = Arc::new(Script::default());
        config.provider = script.clone();
        config.title_model = None;
        let runner = AgentRunner::new(config);
        Self {
            runtime,
            owner,
            runner,
            secrets,
            script,
            _home: home,
        }
    }

    fn review(&self) -> GoalReview {
        GoalReview::prepare(
            &self.runtime,
            &self.secrets,
            &self.owner,
            &self.runner,
            Some(OBJECTIVE),
        )
        .unwrap()
    }

    fn approve(&self) -> ApprovedGoal {
        self.review()
            .approve(&self.runtime, &self.secrets, &self.owner, &self.runner)
            .unwrap()
    }

    fn latest(&self) -> SessionRecord {
        self.runtime
            .repository
            .get_session(self.owner.id)
            .unwrap()
            .unwrap()
    }

    fn status(&self) -> Option<GoalStatus> {
        GoalStatus::read(&self.runtime, &self.secrets, &self.latest()).unwrap()
    }

    fn prompt(&self) -> Message {
        Message::text(
            self.owner.id,
            Role::User,
            OBJECTIVE,
            opencode_core::now_millis(),
        )
    }

    fn messages(&self) -> Vec<Message> {
        self.runtime
            .repository
            .load_messages(self.owner.id)
            .unwrap()
    }
}

#[tokio::test]
async fn approved_goal_persists_one_user_message_with_receipt_and_only_completes_after_review() {
    let h = Session::new(PermissionMode::Interactive).await;
    let review = h.review();
    assert!(!review.replaces());
    assert_eq!(review.objective(), OBJECTIVE);
    assert_eq!(review.model_id(), "goal-test");
    assert!((1..=50).contains(&review.max_checks()));
    assert!(h.status().is_none());
    let receipt = Arc::new(Mutex::new(Vec::new()));
    let copy = receipt.clone();
    let approved = review
        .approve(&h.runtime, &h.secrets, &h.owner, &h.runner)
        .unwrap()
        .on_commit(move |m| {
            copy.lock().unwrap().push(m.id);
        });
    assert!(h.messages().is_empty());
    assert!(!format!("{approved:?}").contains("Check this build"));
    let turn = h.runner.run_goal_turn(&approved).await.unwrap();
    assert_eq!(turn.steps, 2);
    assert_eq!(h.script.0.load(Ordering::SeqCst), 4);
    let rows = h.messages();
    assert_eq!(rows.len(), 3);
    assert_eq!(receipt.lock().unwrap().as_slice(), &[rows[0].id]);
    let status = h.status().unwrap();
    assert!(status.complete);
    assert_eq!(status.rounds, 2);
    assert_eq!(status.objective, OBJECTIVE);
    assert!(!format!("{status:?}").contains("Check this build"));
    let owner = h.latest();
    assert!(GoalReview::prepare(&h.runtime, &h.secrets, &owner, &h.runner, None).is_err());
    let replace = GoalReview::prepare(
        &h.runtime,
        &h.secrets,
        &owner,
        &h.runner,
        Some("New objective"),
    )
    .unwrap();
    assert!(replace.replaces());
    status.clear(&h.runtime, &h.secrets, &owner).unwrap();
    assert!(h.status().is_none());
    assert!(replace
        .approve(&h.runtime, &h.secrets, &owner, &h.runner)
        .is_err());
    assert_eq!(h.messages(), rows);
}

#[tokio::test]
async fn approving_a_goal_does_not_authorize_another_store_for_the_same_chat() {
    let h = Session::new(PermissionMode::Interactive).await;
    let approved = h.approve();
    let mut config = h.runner.config().clone();
    config.store = Arc::clone(&h.runtime.runner_for(&h.owner).config().store);
    let other = AgentRunner::new(config);
    assert!(!approved.current(&other));
    assert!(other.run_goal_turn(&approved).await.is_err());
    assert_eq!(h.script.0.load(Ordering::SeqCst), 0);
    assert!(h.messages().is_empty() && h.status().is_none());
    assert!(approved.current(&h.runner));
}

#[tokio::test]
async fn rewinding_a_submitted_goal_during_review_revokes_the_verdict_even_after_restore() {
    for at in [1, 3] {
        let h = Session::new(PermissionMode::Interactive).await;
        let approved = h.approve();
        let peer = SqliteRepository::open(&h.runtime.db_path).unwrap();
        let id = h.owner.id;
        let withdraw = move || {
            let messages = peer.load_messages(id).unwrap();
            let plan = peer.plan_rewind_to_message(id, messages[0].id).unwrap();
            peer.apply_rewind(&plan).unwrap();
            assert!(peer.load_messages(id).unwrap().is_empty());
            for message in &messages {
                peer.append_message(message).unwrap();
            }
            assert_eq!(peer.load_messages(id).unwrap(), messages);
        };
        *h.script.1.lock().unwrap() = Some((at, Box::new(withdraw)));
        let result = h.runner.run_goal_turn(&approved).await.unwrap();
        assert_eq!(result.reason, opencode_core::TurnStopReason::Cancelled);
        assert_eq!(h.script.0.load(Ordering::SeqCst), at + 1);
        assert!(h.script.1.lock().unwrap().is_none());
        let status = h.status().unwrap();
        assert_eq!(status.rounds as usize, at / 2);
        assert!(!status.complete);
    }
}

#[tokio::test]
async fn interrupted_goals_reopen_paused_and_only_a_fresh_owner_can_resume_or_clear() {
    let h = Session::new(PermissionMode::Interactive).await;
    let approved = h.approve();
    let other = h.approve();
    approved.append_prompt(&h.prompt()).unwrap();
    assert!(other.append_prompt(&h.prompt()).is_err());
    assert!(approved.append_prompt(&h.prompt()).is_err());
    let first = h.status().unwrap();
    assert!(!first.complete);
    let db = SqliteRepository::open(&h.runtime.db_path).unwrap();
    assert_eq!(
        db.session_goal(&h.latest()).unwrap().unwrap().revision,
        first.revision
    );
    let owner = h.latest();
    let review = GoalReview::prepare(&h.runtime, &h.secrets, &owner, &h.runner, None).unwrap();
    assert_eq!(review.objective(), OBJECTIVE);
    assert!(!review.replaces());
    let resume = review
        .approve(&h.runtime, &h.secrets, &owner, &h.runner)
        .unwrap();
    resume.append_prompt(&h.prompt()).unwrap();
    let current = h.status().unwrap();
    assert_ne!(current.revision, first.revision);
    assert!(first.clear(&h.runtime, &h.secrets, &h.latest()).is_err());
    assert!(!approved.current(&h.runner));
    assert!(!approved.save(GoalProgress {
        rounds: 1,
        stalls: 0,
        complete: true,
        reason: "Old."
    }));
    assert_eq!(h.status(), Some(current.clone()));
    current.clear(&h.runtime, &h.secrets, &h.latest()).unwrap();
    assert!(h.status().is_none());
    assert!(!resume.current(&h.runner));
    assert_eq!(h.script.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn changed_transcript_or_working_directory_invalidates_the_receipt_before_first_send() {
    for directory in [false, true] {
        let h = Session::new(PermissionMode::Interactive).await;
        let review = h.review();
        let approved = h.approve().on_commit(|_| panic!("stale receipt"));
        if directory {
            std::fs::create_dir(h.runtime.workspace_root.join("other")).unwrap();
            assert!(h
                .runtime
                .repository
                .set_manual_directory(h.owner.id, &h.owner.workspace_path, "other")
                .unwrap());
        } else {
            let message = Message::text(
                h.owner.id,
                Role::System,
                "Private context",
                h.owner.updated_at,
            );
            h.runtime.repository.append_message(&message).unwrap();
        }
        assert!(review
            .approve(&h.runtime, &h.secrets, &h.latest(), &h.runner)
            .is_err());
        assert!(h.runner.run_goal_turn(&approved).await.is_err());
        assert!(h.status().is_none());
        assert_eq!(h.script.0.load(Ordering::SeqCst), 0);
        assert!(h.messages().iter().all(|m| m.role != Role::User));
    }
}

#[tokio::test]
async fn approval_fails_closed_on_protected_values_key_rotation_and_settings_changes() {
    let h = Session::new(PermissionMode::Interactive).await;
    for unsafe_text in [SECRET, "bad\u{202e}text", "x\0", " ", &"a".repeat(4001)] {
        let error = GoalReview::prepare(
            &h.runtime,
            &h.secrets,
            &h.owner,
            &h.runner,
            Some(unsafe_text),
        )
        .unwrap_err();
        assert!(!error.contains(SECRET));
    }
    let review = h.review();
    let approved = h.approve();
    let mut config = h.runner.config().clone();
    config.max_steps_per_turn += 50;
    assert!(!approved.current(&AgentRunner::new(config)));
    assert!(!approved.shareable(&format!("prefix {SECRET}")));
    h.runtime
        .loaded
        .paths
        .auth_store()
        .save_api_key("anthropic", "replacement-key")
        .unwrap();
    assert!(!approved.current(&h.runner));
    assert!(review
        .approve(&h.runtime, &h.secrets, &h.owner, &h.runner)
        .is_err());
    h.runtime
        .loaded
        .paths
        .auth_store()
        .save_api_key("anthropic", SECRET)
        .unwrap();
    let active = h.approve();
    active.append_prompt(&h.prompt()).unwrap();
    h.secrets
        .set(
            &h.runtime.workspace_root,
            "TEST_LOCAL_VALUE",
            "Check this build",
            EnvSecretScope::Global,
        )
        .unwrap();
    assert!(!active.current(&h.runner));
    let masked = h.status().unwrap();
    assert_eq!(masked.objective, HIDDEN);
    assert!(GoalReview::prepare(&h.runtime, &h.secrets, &h.latest(), &h.runner, None).is_err());
    masked.clear(&h.runtime, &h.secrets, &h.latest()).unwrap();
}

#[tokio::test]
async fn paid_checks_honor_custom_primary_limits_and_recheck_definitions() {
    use opencode_core::agent::AuxiliaryKind;
    let h = Session::new(PermissionMode::Interactive).await;
    for kind in [AuxiliaryKind::Aside, AuxiliaryKind::Goal] {
        for name in ["limited", "denied", "missing"] {
            assert!(!h
                .runtime
                .allows_interactive_auxiliary(name, &h.runtime.model, kind));
        }
        assert!(h
            .runtime
            .allows_interactive_auxiliary("allowed", &h.runtime.model, kind));
    }
    let repo = &h.runtime.repository;
    let set = |name| repo.set_session_agent(h.owner.id, Some(name)).unwrap();
    for name in ["limited", "denied"] {
        set(name);
        let runner = h.runtime.runner_for_agent(&h.owner, Some(name));
        assert_eq!(
            GoalReview::prepare(&h.runtime, &h.secrets, &h.owner, &runner, Some(OBJECTIVE))
                .unwrap_err(),
            DENIED
        );
    }
    set("allowed");
    let runner = h.runtime.runner_for_agent(&h.owner, Some("allowed"));
    let prepare =
        || GoalReview::prepare(&h.runtime, &h.secrets, &h.owner, &runner, Some(OBJECTIVE));
    let approved = prepare()
        .unwrap()
        .approve(&h.runtime, &h.secrets, &h.owner, &runner)
        .unwrap();
    assert!(approved.current(&runner));
    std::fs::write(
        h.runtime.workspace_root.join(".opencode/agents/allowed.md"),
        "---\nmode: primary\ntools: read\n---\nNow restricted.",
    )
    .unwrap();
    assert!(!approved.current(&runner));
    assert!(prepare().is_err());
    assert!(h.status().is_none());
}

#[tokio::test]
async fn goal_review_requires_interactive_approval_and_respects_local_policy() {
    for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
        let h = Session::new(mode).await;
        assert_eq!(
            GoalReview::prepare(&h.runtime, &h.secrets, &h.owner, &h.runner, Some(OBJECTIVE))
                .unwrap_err(),
            DENIED
        );
        assert!(h.messages().is_empty());
    }
    let h = Session::new(PermissionMode::Interactive).await;
    let approved = h.approve();
    std::fs::write(
        h.runtime.workspace_root.join("opencode.toml"),
        "default_model = 'different'",
    )
    .unwrap();
    assert!(!approved.current(&h.runner));
    assert!(h.status().is_none());
}

#[tokio::test]
async fn progress_survives_late_titles_but_reviews_and_structural_changes_stay_guarded() {
    let h = Session::new(PermissionMode::Interactive).await;
    h.approve().append_prompt(&h.prompt()).unwrap();
    let display = h.latest();
    let status = h.status().unwrap();
    let row = h
        .runtime
        .repository
        .update_session_title(display.id, "Late title")
        .unwrap();
    assert_ne!(display, row);
    let progress = |row: &SessionRecord| GoalStatus::for_display(&h.runtime, &h.secrets, row);
    assert_eq!(progress(&display).unwrap(), Some(status.clone()));
    assert!(GoalStatus::read(&h.runtime, &h.secrets, &display).is_err());
    assert!(status.clear(&h.runtime, &h.secrets, &display).is_err());
    assert_eq!(h.status(), Some(status));
    let mut stale = row.clone();
    stale.created_at += 1;
    assert!(progress(&stale).is_err());
    stale = row.clone();
    stale.workspace_path.push('/');
    assert!(progress(&stale).is_err());
    stale = row.clone();
    stale.parent_id = Some(Uuid::new_v4());
    assert!(progress(&stale).is_err());
    stale = row.clone();
    stale.model_id.push_str("-other");
    assert!(progress(&stale).is_err());
    stale = row;
    stale.mode = if stale.mode == opencode_core::AgentMode::Plan {
        opencode_core::AgentMode::Build
    } else {
        opencode_core::AgentMode::Plan
    };
    assert!(progress(&stale).is_err());
}
