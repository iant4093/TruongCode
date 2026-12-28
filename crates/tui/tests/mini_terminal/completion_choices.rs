//! Exercise picker boundaries through real keystrokes, persistence and a
//! single loopback answer. Everything remains inside the temporary project.
use super::*;

pub(super) struct Workbench {
    template: Command,
    pub(super) session: uuid::Uuid,
    pub(super) db: SqliteRepository,
    server: MockCassetteServer,
    completed: &'static str,
}

impl Workbench {
    pub(super) async fn new(root: &Path, mode: &str) -> Self {
        let cassette = root.join("one-turn.jsonl");
        let reply = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap();
        fs::write(&cassette, format!("{reply}\n")).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let (mut template, session) =
            Pty::session_fixture(root, server.base_url(), &[mode], None, None, None, None);
        template.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        Self {
            db: SqliteRepository::open(database_path(&paths)).unwrap(),
            completed: if mode == "mini" {
                "Done ·"
            } else {
                "Turn complete"
            },
            template,
            session,
            server,
        }
    }

    pub(super) fn write(&self, name: &str, text: &str) {
        let path = self.template.get_current_dir().unwrap().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub(super) fn launch(&self) -> (Pty, WorkbenchScreen) {
        let mut command = Command::new(self.template.get_program());
        command
            .current_dir(self.template.get_current_dir().unwrap())
            .env_clear()
            .envs(
                self.template
                    .get_envs()
                    .filter_map(|(k, v)| v.map(|v| (k, v))),
            )
            .args(self.template.get_args());
        let mut term = Pty::attach_at_width(command, false, 80);
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 80.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(&mut term, &["RECENT_REPLY"]);
        (term, screen)
    }

    pub(super) fn idle(&self) {
        assert_eq!(self.server.request_count(), 0);
        assert_eq!(self.db.list_sessions().unwrap().len(), 1);
        assert_eq!(self.db.load_messages(self.session).unwrap().len(), 4);
    }

    pub(super) async fn send(
        self,
        mut term: Pty,
        mut screen: WorkbenchScreen,
        prompt: &str,
        private: &[&str],
    ) -> serde_json::Value {
        self.idle();
        term.send(b"\r");
        // The response text streams before the turn ends. An interrupt
        // while it is still running would cancel a valid response.
        screen.wait(&mut term, &["All done", "● ready", self.completed]);
        finish(term, private);
        assert_eq!(self.db.list_sessions().unwrap().len(), 1);
        assert_eq!(self.db.load_messages(self.session).unwrap().len(), 6);
        let requests = self.server.recorded_requests();
        assert_eq!(requests.len(), 1);
        let json = requests[0].json();
        let message = json["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(message["role"], "user");
        assert_eq!(message["content"][0]["text"], prompt);
        self.server.shutdown().await;
        json
    }
}

fn finish(mut term: Pty, private: &[&str]) {
    term.shutdown();
    let primary = Pty::primary(&term.bytes);
    for name in private {
        assert!(!primary.contains(name), "published {name}");
    }
    assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_BODY_"));
}

fn palette(term: &mut Pty, screen: &mut WorkbenchScreen, search: &str, title: &str) {
    term.send(b"\x10");
    screen.wait(term, &["Commands ·"]);
    term.send(search.as_bytes());
    screen.wait(term, &[&format!("{search}▌"), title]);
    term.send(b"\r");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn builtin_help_shortcut_slash_popup_shows_a_whole_prompt_binding_or_the_command() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let bench = Workbench::new(dir, mode).await;
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"leader":"f11","prompt.skills":"<leader>z"}"#;
        fs::write(&keys, profile).unwrap();
        let (mut term, mut screen) = bench.launch();
        term.send(b"/ski");
        screen.check(
            &mut term,
            &[
                "▸ /skills",
                "Insert a skill mention · F11 Z or /skills filter",
            ],
            &["F5 or /skills"],
        );
        term.resize(30, 47);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 47.try_into().unwrap());
        screen.check(
            &mut term,
            &["▸ /skills", "Insert a skill mention · /"],
            &["mention · F"],
        );
        term.resize(30, 80);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 80.try_into().unwrap());
        screen.wait(
            &mut term,
            &["Insert a skill mention · F11 Z or /skills filter"],
        );
        term.send(b"\x7f\x7f\x7ff5");
        screen.check(&mut term, &["/f5", "No matching commands"], &["▸ /skills"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["/f5"], &["No matching commands"]);
        finish(term, &["/ski", "/f5", "Insert a skill mention"]);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        bench.idle();
        bench.server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeline_restore_is_an_explicit_review_and_remains_an_unsent_private_draft() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        let before = bench.db.load_messages(bench.session).unwrap();
        let (mut term, mut screen) = bench.launch();
        term.send(b"/timeline followup\r");
        screen.wait(&mut term, &["Timeline", "Tab Preview"]);
        term.send(b"\t");
        screen.wait(
            &mut term,
            &[
                "Timeline · Prompt",
                "private_followup",
                "/ Actions",
                "Ctrl+Y Copy",
            ],
        );
        term.send(b"/");
        screen.check(
            &mut term,
            &["Message actions", "Restore as draft"],
            &["private_followup"],
        );
        term.send(b"draft");
        screen.wait(&mut term, &["Search actions · draft", "› Restore as draft"]);
        term.send(b"\r\r");
        screen.check(
            &mut term,
            &["Restored prompt", "private_followup"],
            &["Search actions", "Timeline · Prompt"],
        );
        bench.idle();
        term.send(b" edited");
        screen.wait(&mut term, &["private_followup edited"]);
        bench.idle();
        finish(term, &["private_followup", "edited", "Restore as draft"]);
        assert_eq!(bench.db.load_messages(bench.session).unwrap(), before);
        assert_eq!(bench.server.request_count(), 0);
        bench.server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_arrows_reach_draft_edges_without_turning_replayed_prompts_into_edits() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        let (mut term, mut screen) = bench.launch();
        term.send("draft界".as_bytes());
        screen.wait(&mut term, &["draft界"]);
        term.send(b"\x1b[AX");
        screen.wait(&mut term, &["Xdraft界"]);
        term.send(b"\x1b[BY");
        screen.wait(&mut term, &["Xdraft界Y"]);
        bench
            .send(term, screen, "Xdraft界Y", &["draft界", "Xdraft"])
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn painted_agent_switch_survives_escape_and_resume_then_owns_the_next_real_turn() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        bench.write(".opencode/agents/guide.md",
            "---\ndescription: Release guide\nmode: primary\ntools: read, glob\n---\nPRIVATE_BODY_GUIDE");
        let (mut term, mut screen) = bench.launch();
        term.send(b"UNSENT_SWITCH");
        screen.wait(&mut term, &["UNSENT_SWITCH"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·"]);
        term.send(b"switch");
        screen.wait(
            &mut term,
            &[
                "switch▌",
                "Switch session",
                "Choose a model",
                "Choose an agent",
            ],
        );
        term.send(b"  agent");
        screen.wait(&mut term, &["switch  agent▌", "Choose an agent"]);
        term.send(b"\r");
        screen.wait(&mut term, &["agent · current build", "Release guide"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["UNSENT_SWITCH"], &["Release guide"]);
        assert!(bench.db.get_session_agent(bench.session).unwrap().is_none());
        palette(&mut term, &mut screen, "switch agent", "Choose an agent");
        screen.wait(&mut term, &["agent · current build", "Release guide"]);
        term.send(b"guide");
        screen.wait(&mut term, &["guide▌", "Release guide"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Agent switched to", "guide", "UNSENT_SWITCH"]);
        palette(&mut term, &mut screen, "status", "Show usage and status");
        screen.wait(&mut term, &["build · guide", "UNSENT_SWITCH"]);
        bench.idle();
        let private = ["Release guide", "guide", "UNSENT_SWITCH", "CHECK_GUIDE"];
        finish(term, &private);
        assert_eq!(
            bench
                .db
                .get_session_agent(bench.session)
                .unwrap()
                .as_deref(),
            Some("guide")
        );

        let (mut term, mut screen) = bench.launch();
        palette(&mut term, &mut screen, "switch agent", "Choose an agent");
        screen.wait(&mut term, &["agent · current guide", "Release guide"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["RECENT_REPLY"], &["Release guide"]);
        bench.idle();
        term.send(b"CHECK_GUIDE");
        screen.wait(&mut term, &["CHECK_GUIDE"]);
        let request = bench.send(term, screen, "CHECK_GUIDE", &private).await;
        assert!(request["system"].to_string().contains("PRIVATE_BODY_GUIDE"));
        let mut tools: Vec<_> = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        tools.sort_unstable();
        assert_eq!(tools, ["glob", "read"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_and_worker_sharing_a_prefix_stay_separate_until_one_ordinary_prompt() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        bench.write("src/general.ts", "PRIVATE_BODY_FILE");
        let (mut term, mut screen) = bench.launch();
        term.send(b"ask @gener");
        let rows = ["▸ file    src/general.ts", "worker  @general"];
        screen.check(&mut term, &rows, &["Searching workspace"]);
        term.send(b"\t");
        screen.check(&mut term, &["ask src/general.ts"], &["worker  @general"]);
        bench.idle();
        term.send(b"and @gener");
        screen.check(&mut term, &rows, &["Searching workspace"]);
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["▸ worker  @general", "insert worker name"]);
        term.send(b"\r");
        let prompt = "ask src/general.ts and @general";
        screen.check(&mut term, &[prompt], &["insert worker name"]);
        let request = bench
            .send(term, screen, prompt, &["src/general.ts", "@general"])
            .await;
        assert!(!request.to_string().contains("PRIVATE_BODY_FILE"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn right_opens_a_project_invocation_for_arguments_without_losing_overrides() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        let models = root.path().join("models.toml");
        let mut catalog = fs::read_to_string(&models).unwrap();
        catalog.push_str("\n[[models]]\nid=\"cheap\"\nprovider=\"anthropic\"\ncontext_window=180000\nmax_output=16384\n");
        fs::write(&models, catalog).unwrap();
        bench.write(
            ".opencode/agents/guide.md",
            "---\ndescription: Guide\nmode: primary\ntools: read\n---\nPRIVATE_BODY_GUIDE",
        );
        bench.write(
            ".opencode/commands/review.md",
            "---\ndescription: Inspect\nagent: guide\nmodel: cheap\n---\nCheck $ARGUMENTS",
        );
        let (mut term, mut screen) = bench.launch();
        term.send(b"/rev");
        screen.check(
            &mut term,
            &["/review", "agent: guide", "model: cheap", "→ args"],
            &["Draft a Git review", "$ARGUMENTS"],
        );
        term.send(b"\x1b[C\r");
        screen.check(
            &mut term,
            &["/review"],
            &["→ args", "Inspect", "$ARGUMENTS"],
        );
        bench.idle();
        term.send(b"parser");
        screen.wait(&mut term, &["/review parser"]);
        let request = bench
            .send(
                term,
                screen,
                "Check parser",
                &["/review", "guide", "Check parser", "Inspect", "$ARGUMENTS"],
            )
            .await;
        assert_eq!(request["model"], "cheap");
        assert!(request["system"].to_string().contains("PRIVATE_BODY_GUIDE"));
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        assert_eq!(request["tools"][0]["name"], "read");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_slash_choice_only_prepares_the_template_and_exact_typed_arguments_send_once() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let bench = Workbench::new(root.path(), mode).await;
        bench.write(
            ".opencode/commands/review.md",
            "---\ndescription: Project review command\n---\nProject review for $ARGUMENTS",
        );
        let (mut term, mut screen) = bench.launch();
        term.send(b"/rev");
        screen.check(
            &mut term,
            &["/review", "Project review command"],
            &["Draft a Git review"],
        );
        term.send(b"\r");
        let template = "Project review for $ARGUMENTS";
        screen.check(&mut term, &[template], &["Project review command"]);
        bench.idle();
        term.send(&vec![0x7f; template.len()]);
        screen.check(&mut term, &["RECENT_REPLY"], &["Project review for"]);
        term.send(b"/review parser");
        screen.check(&mut term, &["/review parser"], &["Project review command"]);
        bench
            .send(
                term,
                screen,
                "Project review for parser",
                &["/review", "Project review", "$ARGUMENTS"],
            )
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_cannot_replace_or_join_a_live_queue_after_dismissing_the_command_list() {
    for mini in [true, false] {
        let (_root, server, mut term, release) =
            held_queue_turn(mini, "no-queued-command.jsonl").await;
        let mut screen = WorkbenchScreen::new();
        // Mini returns to scrollback on an empty composer. A fresh typed
        // prefix brings the private queue preview back into view.
        term.send(b"ONLY_PENDING_ITEM\x18\r/comp");
        screen.wait(&mut term, &["/compact", "1 queued", "ONLY_PENDING_ITEM"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["/comp", "1 queued"], &["/compact"]);
        term.send(b"act \x18\r");
        screen.check(
            &mut term,
            &[
                "Commands and completions cannot be queued",
                "/compact",
                "1 queued",
                "ONLY_PENDING_ITEM",
            ],
            &["2 queued"],
        );
        term.send(b"\x18q");
        screen.wait(
            &mut term,
            &["Queued prompts", "ONLY_PENDING_ITEM", "Ctrl+S Review steer"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["1 paused", "/compact", "ONLY_PENDING_ITEM"],
            &["Queued prompts", "2 paused"],
        );
        assert_eq!(server.request_count(), 1);
        release.send(()).unwrap();
        screen.wait(
            &mut term,
            &[
                "1 paused",
                "/compact",
                if mini { "1 step" } else { "Turn complete" },
            ],
        );
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 1);
        let public = Pty::primary(&term.bytes);
        for hidden in [
            "ONLY_PENDING_ITEM",
            "/compact",
            "Commands and completions cannot be queued",
            "Queued prompts",
        ] {
            assert!(!requests[0].body.contains(hidden));
            assert!(!public.contains(hidden), "{hidden}");
        }
        server.shutdown().await;
    }
}
