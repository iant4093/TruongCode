use super::*;
use crossterm::event::KeyEventKind;

fn root() -> Command {
    let mut root = Cli::command();
    root.build();
    root
}

fn words(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

fn key(wizard: &mut Wizard<'_>, code: KeyCode) -> Step {
    wizard.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

fn type_text(wizard: &mut Wizard<'_>, text: &str) {
    for ch in text.chars() {
        assert!(matches!(key(wizard, KeyCode::Char(ch)), Step::Stay));
    }
}

fn confirm(wizard: &mut Wizard<'_>) -> Cli {
    key(wizard, KeyCode::F(10));
    assert!(wizard.approved.is_some(), "{:?}", wizard.error);
    assert!(
        matches!(key(wizard, KeyCode::Char('y')), Step::Stay),
        "no execution before the first draw"
    );
    let screen = screen::paint(wizard, 110, 30);
    assert!(screen.contains("Y Run"), "{screen}");
    assert!(matches!(key(wizard, KeyCode::Char('y')), Step::Execute));
    *wizard.approved.take().unwrap()
}

#[test]
fn all_visible_cli_paths_have_a_wizard_and_build_without_required_values() {
    fn walk(node: &Command, count: &mut usize) {
        let fields = form::load(node, &[]).unwrap();
        for field in fields {
            assert!(!field.arg.is_hide_set());
            assert!(!matches!(
                field.label.as_str(),
                "--wizard" | "--help" | "--completions" | "--version"
            ));
            assert!(
                field.values.is_empty(),
                "{} {}",
                node.get_name(),
                field.label
            );
        }
        *count += 1;
        for child in children(node) {
            walk(child, count);
        }
    }
    let mut count = 0;
    walk(&root(), &mut count);
    assert!(count >= 54, "{count} command paths");
}

#[test]
fn wizard_is_a_global_action_but_never_consumes_child_command_data() {
    for parts in [
        &["tc", "--wizard", "session", "delete"],
        &["tc", "session", "--wizard", "delete"],
        &["tc", "session", "delete", "--wizard"],
    ] {
        let mut args = words(parts);
        assert!(requested(&mut args).unwrap());
        assert_eq!(args, words(&["tc", "session", "delete"]));
    }
    let mut args = words(&[
        "tc", "mcp", "add", "demo", "--", "bin", "--wizard", "--help",
    ]);
    let before = args.clone();
    assert!(!requested(&mut args).unwrap());
    assert_eq!(args, before);
    let mut args = words(&["tc", "--wizard", "run", "--help"]);
    assert!(!requested(&mut args).unwrap());
    assert_eq!(args, words(&["tc", "run", "--help"]));
    for words_to_parse in [
        &["tc", "--wizard", "help", "run"][..],
        &["tc", "session", "--wizard", "help", "delete"],
        &["tc", "--wizard", "--completions=sh"],
    ] {
        assert!(!requested(&mut words(words_to_parse)).unwrap());
    }
    for prompt in [
        &["tc", "run", "help", "--wizard"][..],
        &["tc", "--wizard", "run", "--", "--help"],
    ] {
        assert!(requested(&mut words(prompt)).unwrap());
    }
    assert!(requested(&mut words(&["tc", "--wizard", "--wizard"])).is_err());
}

#[test]
fn settings_roundtrip_as_exact_cli_values_with_no_secret_or_shell_interpolation() {
    let root = root();
    let cases: &[&[&str]] = &[
        &[
            "run",
            "-m",
            "vendor/model#high",
            "--mode",
            "plan",
            "-f",
            "one file",
            "--file=two",
            "--format",
            "json",
            "--",
            "hello",
            "--auto",
            "$dollar;echo untouched",
        ],
        &["run", "-w", "--auto", "--", "--wizard"],
        &["run", "--worktree=clean", "--", "x"],
        &["auth", "export", "--all", "-o", "file name"],
        &[
            "login",
            "openai",
            "--answer",
            "action=create",
            "--answer",
            "profile=never-show-label",
        ],
        &["login", "openai", "--profile", "never-show-label"],
        &["auth", "login", "openai", "--profile", "never-show-nested"],
        &["auth", "login", "openai", "--method", "profile"],
        &[
            "auth",
            "login",
            "openai",
            "--answer",
            "api_key=never-show-unknown",
        ],
        &["auth", "logout", "openai", "personal"],
        &["auth", "logout", "openai", "--profile", "personal"],
        &["session", "list", "--json", "--search", "foo bar"],
        &[
            "session",
            "new",
            "--title",
            "future task",
            "--mode",
            "plan",
            "--json",
        ],
        &[
            "session",
            "create",
            "--model",
            "provider/name#high",
            "--agent",
            "editor",
        ],
        &[
            "session",
            "lineage",
            "74ae90a8-87d1-46f5-802d-7cd193206c00",
            "--json",
        ],
        &["models", "--provider", "openai", "--ids"],
        &[
            "mcp",
            "add",
            "test",
            "--global",
            "--env",
            "PRIVATE=never-show-env",
            "--",
            "/bin/my tool",
            "--wizard",
            "--flag",
            "never-show-command",
        ],
        &[
            "mcp",
            "add",
            "test",
            "--global",
            "--url",
            "https://localhost/never-show-url",
            "--header",
            "Authorization=never-show-header",
        ],
        &["--color", "--auto", "--prompt", "two\nlines"],
        &["mini", "--no-color"],
    ];
    for case in cases {
        let args = words(case);
        let mut wizard = Wizard::new(&root, &args).unwrap();
        let before = screen::paint(&mut wizard, 96, 25);
        assert!(!before.contains("never-show"));
        wizard.review();
        assert!(
            wizard.approved.is_some(),
            "route {} {:?}",
            wizard.name(),
            wizard.error
        );
        let review = screen::paint(&mut wizard, 96, 25);
        assert!(!review.contains("never-show"));
        let cli =
            Cli::try_parse_from(std::iter::once(OsString::from(BIN_NAME)).chain(args)).unwrap();
        assert_eq!(*wizard.approved.unwrap(), cli);
    }
}

#[test]
fn build_a_prompt_with_unicode_paste_optional_flags_and_opaque_hyphens() {
    let root = root();
    let mut wizard = Wizard::new(&root, &[]).unwrap();
    type_text(&mut wizard, "run");
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(wizard.name(), "opencode-rs run");
    key(&mut wizard, KeyCode::F(10));
    assert!(wizard.approved.is_none());
    assert!(wizard.error.as_deref().unwrap().contains("missing"));
    key(&mut wizard, KeyCode::Enter);
    wizard.handle(Event::Paste("--yes 翻訳\r\nnext".into()));
    key(&mut wizard, KeyCode::Home);
    for _ in 0..6 {
        key(&mut wizard, KeyCode::Right);
    }
    key(&mut wizard, KeyCode::Delete);
    key(&mut wizard, KeyCode::Char('日'));
    key(&mut wizard, KeyCode::Enter);
    let cli = confirm(&mut wizard);
    let Some(super::super::Command::Run(args)) = cli.command else {
        panic!("expected run")
    };
    assert!(!args.yes && !cli.auto);
    assert_eq!(args.prompt, ["--yes 日訳\nnext"]);
}

#[test]
fn typed_choices_repeated_flags_validation_and_edit_cancellation_use_real_parser() {
    let root = root();
    let mut wizard = Wizard::new(
        &root,
        &words(&["run", "--session", "bad-sensitive-id", "-c", "prompt"]),
    )
    .unwrap();
    wizard.review();
    assert!(wizard.approved.is_none());
    assert!(!wizard.error.as_ref().unwrap().contains("bad-sensitive-id"));
    let select = |wizard: &mut Wizard<'_>, label: &str| {
        wizard.selected = wizard
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .position(|field| field.label == label)
            .unwrap();
    };
    select(&mut wizard, "--session");
    key(&mut wizard, KeyCode::Delete);
    select(&mut wizard, "--mode");
    key(&mut wizard, KeyCode::Enter);
    key(&mut wizard, KeyCode::Down);
    key(&mut wizard, KeyCode::Down);
    key(&mut wizard, KeyCode::Enter);
    select(&mut wizard, "--file");
    for value in ["first.txt", "second.txt"] {
        key(&mut wizard, KeyCode::Char('+'));
        type_text(&mut wizard, value);
        key(&mut wizard, KeyCode::Enter);
    }
    key(&mut wizard, KeyCode::Left);
    key(&mut wizard, KeyCode::Enter);
    type_text(&mut wizard, ".not-saved");
    key(&mut wizard, KeyCode::Esc);
    let cli = confirm(&mut wizard);
    let Some(super::super::Command::Run(args)) = cli.command else {
        panic!("expected run")
    };
    assert!(args.continue_session && args.session.is_none());
    assert_eq!(args.mode, Some(super::super::CliMode::Plan));
    assert_eq!(
        args.files,
        ["first.txt", "second.txt"].map(std::path::PathBuf::from)
    );
}

#[test]
fn paste_cannot_confirm_a_command_or_smuggle_a_control_into_an_argument() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["run"])).unwrap();
    key(&mut wizard, KeyCode::Enter);
    wizard.handle(Event::Paste("a\x1b[31mb".into()));
    assert!(wizard.error.is_some());
    assert!(wizard.editor.as_ref().unwrap().value.is_empty());
    wizard.handle(Event::Paste("x".repeat(900)));
    key(&mut wizard, KeyCode::Enter);
    wizard.review();
    let screen = screen::paint(&mut wizard, 45, 13);
    assert!(screen.contains("PgDn"));
    assert!(matches!(key(&mut wizard, KeyCode::Char('y')), Step::Stay));
    key(&mut wizard, KeyCode::End);
    screen::paint(&mut wizard, 45, 13);
    assert!(matches!(
        wizard.handle(Event::Paste("y".into())),
        Step::Stay
    ));
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(matches!(wizard.handle(Event::Key(repeat)), Step::Stay));
    screen::paint(&mut wizard, 38, 9);
    assert!(matches!(key(&mut wizard, KeyCode::Char('y')), Step::Stay));
    screen::paint(&mut wizard, 45, 13);
    assert!(matches!(key(&mut wizard, KeyCode::Char('n')), Step::Cancel));
}

#[test]
fn nested_delete_needs_the_real_required_flag_and_the_final_confirmation() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["session"])).unwrap();
    type_text(&mut wizard, "delete");
    key(&mut wizard, KeyCode::Enter);
    key(&mut wizard, KeyCode::Enter);
    type_text(&mut wizard, "74ae90a8-87d1-46f5-802d-7cd193206c00");
    key(&mut wizard, KeyCode::Enter);
    wizard.review();
    assert!(wizard.approved.is_none());
    assert!(wizard.error.as_ref().unwrap().contains("--yes"));
    let index = wizard
        .fields
        .as_ref()
        .unwrap()
        .iter()
        .position(|field| field.label == "--yes")
        .unwrap();
    wizard.selected = index;
    key(&mut wizard, KeyCode::Enter);
    wizard.review();
    assert!(wizard.approved.is_some());
    key(&mut wizard, KeyCode::Esc);
    assert!(wizard.approved.is_none());
}

#[test]
fn wizard_retains_an_explicit_level_for_the_reviewed_leaf() {
    let root = root();
    let mut args = words(&[
        "tc",
        "--log-level",
        "debug",
        "--wizard",
        "session",
        "list",
        "--json",
    ]);
    assert!(requested(&mut args).unwrap());
    crate::cli::logging::position_level(&mut args);
    let mut wizard = Wizard::new(&root, &args[1..]).unwrap();
    let parsed = confirm(&mut wizard);
    assert_eq!(parsed.log_level, Some(crate::cli::LogLevel::Debug));
    assert!(matches!(
        parsed.command,
        Some(crate::cli::Command::Session(_))
    ));
}

#[test]
fn wizard_wraps_only_selectable_lists_and_scrolls_by_the_visible_page_size() {
    let root = root();
    let mut wizard = Wizard::new(&root, &[]).unwrap();
    let commands = wizard.choices();
    let last = commands.len() - 1;
    assert!(last > 10);
    assert!(screen::paint(&mut wizard, 116, 36).contains("› Interactive terminal"));
    assert_eq!(wizard.page_size, 10);
    key(&mut wizard, KeyCode::PageDown);
    assert_eq!(wizard.selected, 10);
    assert!(
        screen::paint(&mut wizard, 116, 36).contains(&format!("› {} ", commands[10].get_name()))
    );
    key(&mut wizard, KeyCode::Home);
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.selected, last);
    assert!(
        screen::paint(&mut wizard, 42, 12).contains(&format!("› {} ", commands[last].get_name()))
    );
    assert_eq!(wizard.page_size, 3);
    key(&mut wizard, KeyCode::Down);
    assert_eq!(wizard.selected, 0);
    key(&mut wizard, KeyCode::PageDown);
    assert_eq!(wizard.selected, 3);
    key(&mut wizard, KeyCode::End);
    key(&mut wizard, KeyCode::Down);
    assert_eq!(wizard.selected, 0);

    type_text(&mut wizard, "session");
    let matches = wizard.choices();
    assert_eq!(matches.len(), 2);
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.selected, 1);
    key(&mut wizard, KeyCode::Down);
    assert_eq!(wizard.selected, 0);
    type_text(&mut wizard, "zzz");
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Enter] {
        assert!(matches!(key(&mut wizard, code), Step::Stay));
        assert_eq!(wizard.selected, 0);
        assert!(wizard.fields.is_none());
    }
    let empty = screen::paint(&mut wizard, 72, 14);
    assert!(empty.contains("No matches") && !empty.contains("› No matches"));
    key(&mut wizard, KeyCode::Esc);
    assert!(wizard.query.is_empty());

    let mut wizard = Wizard::new(&root, &words(&["run", &"a".repeat(1100)])).unwrap();
    let count = wizard.fields.as_ref().unwrap().len();
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.selected, count);
    assert!(screen::paint(&mut wizard, 42, 12).contains("› Review command"));
    key(&mut wizard, KeyCode::Down);
    assert_eq!(wizard.selected, 0);
    key(&mut wizard, KeyCode::F(10));
    assert!(screen::paint(&mut wizard, 42, 12).contains("PgDn"));
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.scroll, 0);
    assert!(matches!(key(&mut wizard, KeyCode::Char('y')), Step::Stay));
    assert!(wizard.error.as_ref().unwrap().contains("remaining lines"));
}

#[test]
fn wizard_preflight_points_to_incompatible_launch_and_listing_options_before_confirmation() {
    let root = root();
    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["session", "list", "--project", "all"],
            "project",
            "requires --format",
        ),
        (
            &[
                "session",
                "list",
                "--format",
                "opencode",
                "--project",
                "private-value",
            ],
            "project",
            "full projectId",
        ),
        (
            &[
                "session",
                "list",
                "--format",
                "opencode",
                "--search",
                "private-value",
            ],
            "search",
            "cannot be used with --search",
        ),
        (&["--agent", "plan", "--mode", "build"], "mode", "read-only"),
        (
            &["tui", "--mode", "build", "--agent", "plan"],
            "mode",
            "read-only",
        ),
        (
            &["mini", "--mode", "build", "--agent", "plan"],
            "mode",
            "read-only",
        ),
        (
            &["session", "new", "--agent", "plan", "--mode", "build"],
            "mode",
            "read-only",
        ),
        (
            &["run", "--agent", "plan", "--mode", "build", "test"],
            "mode",
            "read-only",
        ),
        (
            &["run", "--worktree", "--agent", "plan", "test"],
            "worktree",
            "new Build",
        ),
        (
            &["run", "--worktree=name", "--mode", "plan", "test"],
            "worktree",
            "new Build",
        ),
        (
            &[
                "run",
                "--on-denial",
                "continue",
                "--output-last-message",
                "private-value",
                "test",
            ],
            "on_denial",
            "cannot be used",
        ),
        (
            &[
                "run",
                "--on-denial",
                "continue",
                "--output-schema",
                "private-value",
                "test",
            ],
            "on_denial",
            "cannot be used",
        ),
        (
            &[
                "run",
                "--format",
                "transcript",
                "--output-schema",
                "private-value",
                "test",
            ],
            "format",
            "structured answers",
        ),
        (
            &["run", "--continue", "--title", "private-value", "test"],
            "title",
            "only applies",
        ),
        (
            &[
                "run",
                "--session",
                "00000000-0000-0000-0000-000000000001",
                "--archived",
                "test",
            ],
            "archived",
            "only applies",
        ),
        (&["run", "--stdin"], "stdin", "requires a pipe"),
        (
            &["run", "--stdin", "existing prompt"],
            "stdin",
            "requires a pipe",
        ),
        (&["run", "  "], "prompt", "prompt or attachment"),
        (
            &["run", "--ephemeral", "   "],
            "prompt",
            "prompt or attachment",
        ),
    ];
    for &(args, field, hint) in cases {
        let mut wizard = Wizard::new(&root, &words(args)).unwrap();
        let original = wizard
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .map(|f| f.values.clone())
            .collect::<Vec<_>>();
        key(&mut wizard, KeyCode::End);
        assert!(matches!(key(&mut wizard, KeyCode::F(10)), Step::Stay));
        assert!(
            wizard.approved.is_none() && wizard.answer.is_none(),
            "{args:?}"
        );
        let error = wizard.error.as_deref().unwrap();
        assert!(
            error.contains(hint) && !error.contains("private-value"),
            "{args:?} {error}"
        );
        let fields = wizard.fields.as_ref().unwrap();
        assert_eq!(
            fields[wizard.selected].arg.get_id().as_str(),
            field,
            "{args:?}"
        );
        assert_eq!(
            fields.iter().map(|f| f.values.clone()).collect::<Vec<_>>(),
            original
        );
        let screen = screen::paint(&mut wizard, 42, 12);
        assert!(
            screen.contains("F10 Review") && !screen.contains("Y Run"),
            "{args:?} {screen}"
        );
    }
}

#[test]
fn wizard_preflight_preserves_valid_overrides_compatibility_and_attachment_only_runs() {
    let root = root();
    let cases: &[&[&str]] = &[
        &[
            "session",
            "list",
            "--format",
            "opencode",
            "--project",
            "current",
        ],
        &["session", "list", "--format", "json", "--search", "query"],
        &["session", "new", "--agent", "build", "--mode", "plan"],
        &["--agent", "plan"],
        &["mini", "--agent", "plan", "--mode", "plan"],
        &["tui", "--mode", "build", "--agent", "custom"],
        &["run", "--archived", "--title", "new", "hello"],
        &[
            "run",
            "--format",
            "opencode",
            "--continue",
            "--title",
            "ignored",
            "--archived",
            "hello",
        ],
        &[
            "run",
            "--continue",
            "--fork",
            "--title",
            "copy",
            "--archived",
            "hello",
        ],
        &["run", "--worktree", "--agent", "custom", "hello"],
        &["run", "--agent", "plan", "--mode", "plan", "hello"],
        &[
            "run",
            "--format",
            "transcript",
            "--on-denial",
            "continue",
            "hello",
        ],
        &[
            "run",
            "--output-schema",
            "absent.schema",
            "--file",
            "absent.txt",
        ],
        &["run", "--file", "absent.png"],
        &["run", "--context-file", "absent-context.txt"],
        &["run", "--reference", "unloaded"],
    ];
    for args in cases {
        let mut wizard = Wizard::new(&root, &words(args)).unwrap();
        let expected =
            Cli::try_parse_from(std::iter::once("tc").chain(args.iter().copied())).unwrap();
        assert_eq!(confirm(&mut wizard), expected, "{args:?}");
    }
}

#[test]
fn wizard_rejects_mixed_stats_ranges_and_global_session_lookups_before_review() {
    let root = root();
    for (args, reason) in [
        (
            &["stats", "--days", "3", "--all"][..],
            "--days, --year, and --all",
        ),
        (
            &[
                "stats",
                "--project=",
                "--session",
                "00000000-0000-0000-0000-000000000001",
            ],
            "--session requires a single project",
        ),
    ] {
        let mut wizard = Wizard::new(&root, &words(args)).unwrap();
        key(&mut wizard, KeyCode::F(10));
        assert!(wizard.approved.is_none());
        assert!(
            wizard
                .error
                .as_deref()
                .is_some_and(|error| error.contains(reason)),
            "{:?}",
            wizard.error
        );
    }
    let mut wizard = Wizard::new(&root, &words(&["stats", "--year", "2000"])).unwrap();
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(["tc", "stats", "--year", "2000"]).unwrap()
    );
}

#[test]
fn wizard_checks_max_count_in_the_editor_and_keeps_real_flag_conflicts_at_review() {
    let root = root();
    for value in ["0", "4294967296", "not-a-number"] {
        let mut wizard = Wizard::new(&root, &words(&["session", "list", "-n", value])).unwrap();
        key(&mut wizard, KeyCode::F(10));
        assert!(wizard.approved.is_none());
        assert_eq!(wizard.error.as_deref(), Some(form::COUNT_ERROR));
        key(&mut wizard, KeyCode::Enter);
        let edit = wizard.editor.as_ref().unwrap();
        assert!(edit.max_count);
        assert_eq!(edit.value, value);
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.editor.is_some());
        assert_eq!(wizard.error.as_deref(), Some(form::COUNT_ERROR));
        wizard.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
        )));
        wizard.handle(Event::Paste("2x4".into()));
        assert!(wizard.editor.as_ref().unwrap().value.is_empty());
        assert_eq!(wizard.error.as_deref(), Some(form::COUNT_ERROR));
        type_text(&mut wizard, "x4294967295");
        assert_eq!(wizard.editor.as_ref().unwrap().value, "4294967295");
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.editor.is_none());
        assert_eq!(
            confirm(&mut wizard),
            Cli::try_parse_from(["tc", "session", "list", "-n", "4294967295"]).unwrap()
        );
    }
    let mut wizard = Wizard::new(
        &root,
        &words(&["session", "list", "-n", "1", "--limit", "2"]),
    )
    .unwrap();
    key(&mut wizard, KeyCode::F(10));
    assert!(wizard.approved.is_none());
    assert!(wizard
        .error
        .as_ref()
        .unwrap()
        .contains("cannot be used together"));
}

#[test]
fn wizard_cancel_feedback_respects_committed_machine_and_quiet_choices() {
    let root = root();
    for args in [
        &["session", "list", "--json"][..],
        &["session", "list", "--format", "json"],
        &["run", "--format", "opencode", "sample"],
        &["mini", "--quiet"],
    ] {
        let wizard = Wizard::new(&root, &words(args)).unwrap();
        assert!(wizard.quiet_output());
    }
    let mut wizard = Wizard::new(&root, &words(&["session", "list"])).unwrap();
    assert!(!wizard.quiet_output());
    wizard.selected = wizard
        .fields
        .as_ref()
        .unwrap()
        .iter()
        .position(|field| field.label == "--json")
        .unwrap();
    key(&mut wizard, KeyCode::Enter);
    assert!(wizard.quiet_output());
    key(&mut wizard, KeyCode::Enter);
    assert!(!wizard.quiet_output());
}

fn ctrl(wizard: &mut Wizard<'_>, ch: char) -> Step {
    wizard.handle(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
    )))
}

#[test]
fn wizard_line_edits_keep_utf8_boundaries_and_delete_only_before_the_cursor() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["run"])).unwrap();
    key(&mut wizard, KeyCode::Enter);
    type_text(&mut wizard, "fix_2::東京  🦀");
    for (ch, prefix, suffix) in [
        ('b', "fix_2::東京  ", "🦀"),
        ('w', "fix_2", "🦀"),
        ('W', "", "🦀"),
        ('w', "", "🦀"),
        ('f', "🦀", ""),
        ('f', "🦀", ""),
        ('a', "", "🦀"),
        ('b', "", "🦀"),
        ('e', "🦀", ""),
    ] {
        assert!(matches!(ctrl(&mut wizard, ch), Step::Stay));
        let editor = wizard.editor.as_ref().unwrap();
        assert_eq!(editor.value.split_at(editor.cursor), (prefix, suffix));
    }
    type_text(&mut wizard, " ab_cd  !?  ");
    for expected in ["🦀 ab_cd  ", "🦀 "] {
        ctrl(&mut wizard, 'w');
        assert_eq!(wizard.editor.as_ref().unwrap().value, expected);
    }
    type_text(&mut wizard, "test");
    ctrl(&mut wizard, 'b');
    ctrl(&mut wizard, 'k');
    assert_eq!(wizard.editor.as_ref().unwrap().value, "🦀 tes");
    ctrl(&mut wizard, 'a');
    ctrl(&mut wizard, 'u');
    assert!(wizard.editor.as_ref().unwrap().value.is_empty());
    type_text(&mut wizard, "final 🦀");
    key(&mut wizard, KeyCode::Enter);
    let cli = confirm(&mut wizard);
    assert_eq!(cli, Cli::try_parse_from(["tc", "run", "final 🦀"]).unwrap());
}

#[test]
fn wizard_control_edits_never_submit_or_skip_count_validation_or_reveal_masked_values() {
    let root = root();
    let mut count = Wizard::new(&root, &words(&["session", "list", "-n", "4294967296"])).unwrap();
    key(&mut count, KeyCode::F(10));
    key(&mut count, KeyCode::Enter);
    ctrl(&mut count, 'a');
    ctrl(&mut count, 'k');
    type_text(&mut count, "0");
    key(&mut count, KeyCode::Enter);
    assert_eq!(count.error.as_deref(), Some(form::COUNT_ERROR));
    ctrl(&mut count, 'w');
    type_text(&mut count, "2");
    count.handle(Event::Paste("\x01\x0b99".into()));
    assert_eq!(count.editor.as_ref().unwrap().value, "2");
    assert!(count.approved.is_none());
    key(&mut count, KeyCode::Enter);
    assert_eq!(
        confirm(&mut count),
        Cli::try_parse_from(["tc", "session", "list", "-n", "2"]).unwrap()
    );

    let mut masked = Wizard::new(
        &root,
        &words(&[
            "mcp",
            "add",
            "docs",
            "--global",
            "--env",
            "A=private-initial",
            "--",
            "example",
        ]),
    )
    .unwrap();
    masked.selected = masked
        .fields
        .as_ref()
        .unwrap()
        .iter()
        .position(|field| field.label == "--env")
        .unwrap();
    key(&mut masked, KeyCode::Enter);
    for ch in ['b', 'f', 'e', 'w', 'a', 'k'] {
        ctrl(&mut masked, ch);
        assert!(!screen::paint(&mut masked, 100, 21).contains("private"));
    }
    type_text(&mut masked, "B=private-replacement");
    let shown = screen::paint(&mut masked, 100, 21);
    assert!(shown.contains("••••") && !shown.contains("private"));
    key(&mut masked, KeyCode::Enter);
    key(&mut masked, KeyCode::F(10));
    let review = screen::paint(&mut masked, 100, 21);
    assert!(review.contains("Y Run") && !review.contains("private"));
    assert!(matches!(key(&mut masked, KeyCode::Char('n')), Step::Cancel));
}

#[test]
fn wizard_line_shortcuts_are_local_to_the_editor_and_escape_discards_edits() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["run", "old"])).unwrap();
    for ch in ['a', 'k', 'b', 'f', 'w', 'e'] {
        assert!(matches!(ctrl(&mut wizard, ch), Step::Stay));
    }
    key(&mut wizard, KeyCode::Enter);
    ctrl(&mut wizard, 'a');
    ctrl(&mut wizard, 'k');
    type_text(&mut wizard, "new");
    key(&mut wizard, KeyCode::Esc);
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(["tc", "run", "old"]).unwrap()
    );

    for ch in ['c', 'd'] {
        let mut editor = Wizard::new(&root, &words(&["run"])).unwrap();
        key(&mut editor, KeyCode::Enter);
        type_text(&mut editor, "pending");
        assert!(matches!(ctrl(&mut editor, ch), Step::Cancel));
        assert!(editor.approved.is_none());
    }
}

#[test]
fn wizard_short_lists_wrap_plain_jk_only_in_options_and_keep_the_focus_visible() {
    let root = root();
    let mut menu = Wizard::new(&root, &[]).unwrap();
    let top = screen::paint(&mut menu, 40, 9);
    assert_eq!(menu.page_size, 5);
    assert!(
        top.contains("› Interactive terminal") && top.contains("Ctrl+C Cancel"),
        "{top}"
    );
    type_text(&mut menu, "jk");
    assert_eq!(menu.query, "jk");
    assert!(menu.fields.is_none());
    type_text(&mut menu, &"j".repeat(80));
    let empty = screen::paint(&mut menu, 40, 9);
    assert!(
        empty.contains("Filter · …") && empty.contains("Backspace edits"),
        "{empty}"
    );

    let mut wizard = Wizard::new(&root, &words(&["run", "draft"])).unwrap();
    let last = wizard.fields.as_ref().unwrap().len();
    assert!(last > 10);
    let top = screen::paint(&mut wizard, 40, 9);
    assert_eq!(wizard.page_size, 5);
    for item in [
        "› <PROMPT>",
        "\"draft\"",
        "j/k Move",
        "F10 Review",
        "Ctrl+C Cancel",
    ] {
        assert!(top.contains(item), "missing {item} in {top}");
    }
    for modifier in [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SHIFT,
    ] {
        for ch in ['j', 'k'] {
            let key = KeyEvent::new(KeyCode::Char(ch), modifier);
            assert!(matches!(wizard.handle(Event::Key(key)), Step::Stay));
        }
    }
    wizard.handle(Event::Paste("jk".into()));
    type_text(&mut wizard, "JK");
    assert_eq!(wizard.selected, 0);
    type_text(&mut wizard, "jjjjjj");
    let middle = screen::paint(&mut wizard, 40, 9);
    assert_eq!(wizard.selected, 6);
    let focused = &wizard.fields.as_ref().unwrap()[6].label;
    assert!(middle.contains(&format!("› {focused}")), "{middle}");
    assert!(
        middle.contains("Options · 7 of") && middle.contains("\n↑ ") && middle.contains("\n↓ "),
        "{middle}"
    );
    for _ in 0..8 {
        key(&mut wizard, KeyCode::Up);
    }
    assert_eq!(wizard.selected, last - 1);
    type_text(&mut wizard, "j");
    assert!(screen::paint(&mut wizard, 40, 9).contains("› Review command"));
    type_text(&mut wizard, "jkkjj");
    assert_eq!(wizard.selected, 0);
    assert!(wizard.approved.is_none() && wizard.editor.is_none());
    assert_eq!(wizard.fields.as_ref().unwrap()[0].values, ["draft"]);
    assert!(wizard.fields.as_ref().unwrap()[1..]
        .iter()
        .all(|f| f.values.is_empty()));
}

#[test]
fn wizard_short_frame_blocks_clipped_actions_and_preserves_invalid_count_feedback() {
    let root = root();
    let invalid = "9".repeat(65);
    let mut wizard = Wizard::new(&root, &words(&["session", "list", "-n", &invalid])).unwrap();
    key(&mut wizard, KeyCode::F(10));
    wizard.handle(Event::Resize(40, 9));
    let warning = screen::paint(&mut wizard, 40, 9);
    let visible = warning.split_whitespace().collect::<Vec<_>>().join(" ");
    for text in [
        "› --max-count …",
        form::COUNT_ERROR,
        "Esc Back",
        "Ctrl+C Cancel",
    ] {
        assert!(visible.contains(text), "missing {text} in {warning}");
    }
    assert!(wizard.approved.is_none());
    for code in [
        KeyCode::Enter,
        KeyCode::Delete,
        KeyCode::Backspace,
        KeyCode::Char(' '),
        KeyCode::Char('+'),
    ] {
        assert!(matches!(key(&mut wizard, code), Step::Stay));
        assert!(wizard.editor.is_none());
        assert_eq!(
            wizard.fields.as_ref().unwrap()[wizard.selected].values,
            [invalid.as_str()]
        );
    }
    let long = screen::paint(&mut wizard, 40, 9);
    assert!(
        long.contains("Value too long") && !long.contains("9999") && !long.contains("Del Clear"),
        "{long}"
    );
    assert!(screen::paint(&mut wizard, 90, 18).contains("Enter Edit"));
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(wizard.editor.as_ref().unwrap().value, invalid);
    ctrl(&mut wizard, 'u');
    type_text(&mut wizard, "1");
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(["tc", "session", "list", "-n", "1"]).unwrap()
    );
}

#[test]
fn wizard_short_screen_never_edits_or_confirms_while_the_corresponding_view_is_hidden() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["run", "typed"])).unwrap();
    for (width, height) in [(39, 9), (40, 8)] {
        assert!(screen::paint(&mut wizard, width, height).contains("40 × 9"));
        type_text(&mut wizard, "j");
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.editor.is_none() && wizard.selected == 0);
    }
    screen::paint(&mut wizard, 42, 12);
    key(&mut wizard, KeyCode::Enter);
    type_text(&mut wizard, "jk");
    assert!(screen::paint(&mut wizard, 40, 9).contains("42 × 12"));
    wizard.handle(Event::Paste("invisible".into()));
    type_text(&mut wizard, "more");
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(wizard.editor.as_ref().unwrap().value, "typedjk");
    key(&mut wizard, KeyCode::Esc);
    screen::paint(&mut wizard, 40, 9);
    key(&mut wizard, KeyCode::F(10));
    assert!(screen::paint(&mut wizard, 40, 9).contains("42 × 12"));
    type_text(&mut wizard, "y");
    assert!(screen::paint(&mut wizard, 42, 12).contains("Y Run"));
    assert!(screen::paint(&mut wizard, 40, 9).contains("42 × 12"));
    type_text(&mut wizard, "y");

    let wide = "界".repeat(300);
    let mut long = Wizard::new(&root, &words(&["run", &wide])).unwrap();
    assert!(screen::paint(&mut long, 40, 9).contains("Value too long"));
    key(&mut long, KeyCode::F(10));
    let review = screen::paint(&mut long, 42, 12);
    assert!(review.contains("PgDn") && !review.contains("Value too long"));
    type_text(&mut long, "jjjjkky");
    assert_eq!(long.scroll, 0);
    assert!(long.error.as_deref().unwrap().contains("remaining lines"));
    key(&mut long, KeyCode::Down);
    type_text(&mut long, "k");
    assert_eq!(long.scroll, 1);
}

#[test]
fn wizard_compact_repeat_navigation_preserves_masking_and_item_number() {
    let root = root();
    let args = words(&[
        "mcp",
        "add",
        "safe",
        "--global",
        "--env",
        "A=private-one",
        "--env",
        "B=private-two",
        "--",
        "private-command",
    ]);
    let mut wizard = Wizard::new(&root, &args).unwrap();
    wizard.selected = wizard
        .fields
        .as_ref()
        .unwrap()
        .iter()
        .position(|f| f.label == "--env")
        .unwrap();
    for (key_code, counter) in [(KeyCode::Right, "2/2"), (KeyCode::Left, "1/2")] {
        key(&mut wizard, key_code);
        let view = screen::paint(&mut wizard, 40, 9);
        assert!(
            view.contains(&format!("› --env •••••• {counter}")),
            "{view}"
        );
        assert!(!view.contains("private"));
        assert!(
            view.contains("←→ Item") && view.contains("Ctrl+C Cancel"),
            "{view}"
        );
    }
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(std::iter::once(OsString::from(BIN_NAME)).chain(args)).unwrap()
    );
}

fn focus_option(wizard: &mut Wizard<'_>, label: &str) {
    wizard.selected = wizard
        .fields
        .as_ref()
        .unwrap()
        .iter()
        .position(|f| f.label == label)
        .unwrap();
}

#[test]
fn wizard_masks_pending_mcp_labels_without_changing_the_target_or_payload() {
    let root = root();
    let command = |value: &str| words(&["mcp", "label", "project_docs", "--set", value]);
    let mut wizard = Wizard::new(&root, &command("NorthField")).unwrap();
    focus_option(&mut wizard, "--set");
    let form = screen::paint(&mut wizard, 96, 20);
    assert!(form.contains("project_docs") && form.contains("••••••"));
    assert!(!form.contains("NorthField"));
    key(&mut wizard, KeyCode::Enter);
    let editor = screen::paint(&mut wizard, 96, 20);
    assert!(editor.contains("Masked value") && !editor.contains("NorthField"));
    wizard.handle(Event::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )));
    type_text(&mut wizard, "South Ridge");
    assert!(!screen::paint(&mut wizard, 96, 20).contains("South Ridge"));
    key(&mut wizard, KeyCode::Enter);
    key(&mut wizard, KeyCode::F(10));
    let review = screen::paint(&mut wizard, 96, 20);
    assert!(
        review.contains("project_docs") && review.contains("--set") && review.contains("••••••")
    );
    assert!(!review.contains("NorthField") && !review.contains("South Ridge"));
    let expected = Cli::try_parse_from(
        std::iter::once(OsString::from(BIN_NAME)).chain(command("South Ridge")),
    )
    .unwrap();
    assert_eq!(wizard.approved.as_deref(), Some(&expected));
    assert!(matches!(key(&mut wizard, KeyCode::Char('n')), Step::Cancel));
}

#[test]
fn wizard_login_alias_picker_highlights_key_and_preserves_the_reviewed_spelling() {
    let root = root();
    for prefix in [&["login"][..], &["auth", "login"]] {
        for alias in ["key", "KeY", "API key", "aPi KeY"] {
            let args = words(&[prefix, &["openai", "--method", alias]].concat());
            let mut wizard = Wizard::new(&root, &args).unwrap();
            focus_option(&mut wizard, "--method");
            let selected = wizard.selected;
            screen::paint(&mut wizard, 96, 20);
            key(&mut wizard, KeyCode::Char(' '));
            assert!(screen::paint(&mut wizard, 96, 20).contains("› key"));
            key(&mut wizard, KeyCode::Enter);
            assert_eq!(wizard.fields.as_ref().unwrap()[selected].values, [alias]);
            key(&mut wizard, KeyCode::Enter);
            key(&mut wizard, KeyCode::Enter);
            assert!(wizard.editor.is_none() && wizard.error.is_none());
            assert_eq!(wizard.fields.as_ref().unwrap()[selected].values, [alias]);
            wizard.review();
            let expected =
                Cli::try_parse_from(std::iter::once(OsString::from(BIN_NAME)).chain(args)).unwrap();
            assert_eq!(wizard.approved.as_deref(), Some(&expected));
        }
    }
}

#[test]
fn wizard_login_alias_typed_values_and_arrows_use_the_same_method_as_clap() {
    let root = root();
    let args = words(&["login", "openai", "--method", "api-key"]);
    let mut wizard = Wizard::new(&root, &args).unwrap();
    focus_option(&mut wizard, "--method");
    let selected = wizard.selected;
    screen::paint(&mut wizard, 96, 20);
    key(&mut wizard, KeyCode::Enter);
    let clear = |w: &mut Wizard<'_>| {
        w.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
        )))
    };
    for method in ["EnV", "MCP", "API  key", "KEY "] {
        clear(&mut wizard);
        type_text(&mut wizard, method);
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.error.is_some() && wizard.editor.is_some());
        assert_eq!(
            wizard.fields.as_ref().unwrap()[selected].values,
            ["api-key"]
        );
    }
    clear(&mut wizard);
    type_text(&mut wizard, "API Key");
    key(&mut wizard, KeyCode::Enter);
    assert!(wizard.editor.is_none() && wizard.error.is_none());
    assert_eq!(
        wizard.fields.as_ref().unwrap()[selected].values,
        ["API Key"]
    );
    key(&mut wizard, KeyCode::Enter);
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.editor.as_ref().unwrap().value, "mcp");
    key(&mut wizard, KeyCode::Esc);
    assert_eq!(
        wizard.fields.as_ref().unwrap()[selected].values,
        ["API Key"]
    );
}

#[test]
fn wizard_space_browses_choice_hints_without_reinterpreting_json_or_changing_an_alias() {
    let root = root();
    let args = words(&["run", "--format", "opencode-json", "review"]);
    let mut wizard = Wizard::new(&root, &args).unwrap();
    focus_option(&mut wizard, "--format");
    assert!(screen::paint(&mut wizard, 60, 14).contains("Space Choose"));
    key(&mut wizard, KeyCode::Char(' '));
    // No save on an event received before the choice has been drawn.
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(wizard.browsing, Some(2));
    let labels = screen::paint(&mut wizard, 60, 14);
    assert!(
        labels.contains("› opencode ") && labels.contains("OpenCode-compatible"),
        "{labels}"
    );
    type_text(&mut wizard, "k");
    let json = screen::paint(&mut wizard, 60, 14);
    assert!(
        json.contains("› json ") && json.contains("one native AgentEvent"),
        "{json}"
    );
    type_text(&mut wizard, "j");
    screen::paint(&mut wizard, 60, 14);
    key(&mut wizard, KeyCode::Enter);
    let selected = wizard.selected;
    assert_eq!(
        wizard.fields.as_ref().unwrap()[selected].values,
        ["opencode-json"]
    );
    key(&mut wizard, KeyCode::Char(' '));
    key(&mut wizard, KeyCode::End);
    key(&mut wizard, KeyCode::Down);
    let default = screen::paint(&mut wizard, 60, 14);
    assert!(
        default.contains("› default ") && default.contains("final summary"),
        "{default}"
    );
    key(&mut wizard, KeyCode::Esc);
    assert!(wizard.browsing.is_none() && wizard.approved.is_none());
    assert_eq!(
        wizard.fields.as_ref().unwrap()[selected].values,
        ["opencode-json"]
    );
    screen::paint(&mut wizard, 60, 14);
    key(&mut wizard, KeyCode::Delete);
    key(&mut wizard, KeyCode::Enter);
    type_text(&mut wizard, "json");
    key(&mut wizard, KeyCode::Enter);
    assert_eq!(wizard.fields.as_ref().unwrap()[selected].values, ["json"]);
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(["tc", "run", "--format=json", "review"]).unwrap()
    );
}

#[test]
fn wizard_choice_window_tracks_both_edges_and_never_saves_hidden_or_unpainted_rows() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["debug", "paths", "config"])).unwrap();
    for (w, h) in [(60, 14), (40, 9)] {
        let view = screen::paint(&mut wizard, w, h);
        assert!(view.contains("Space Choose"), "{view}");
        key(&mut wizard, KeyCode::Char(' '));
        let top = screen::paint(&mut wizard, w, h);
        assert!(
            top.contains("Choose <NAME> · 3 of 10")
                && top.contains("› config")
                && top.contains("↓ "),
            "{top}"
        );
        type_text(&mut wizard, "jjj");
        let middle = screen::paint(&mut wizard, w, h);
        assert!(
            middle.contains("› tmp") && middle.contains("↑ ") && middle.contains("↓ "),
            "{middle}"
        );
        wizard.handle(Event::Paste("jjj\r".into()));
        key(&mut wizard, KeyCode::F(10));
        ctrl(&mut wizard, 'r');
        assert_eq!(wizard.browsing, Some(5));
        assert!(wizard.approved.is_none() && wizard.editor.is_none());
        type_text(&mut wizard, "jjjj");
        key(&mut wizard, KeyCode::Enter);
        assert_eq!(wizard.browsing, Some(9));
        let bottom = screen::paint(&mut wizard, w, h);
        assert!(
            bottom.contains("› db") && bottom.contains("↑ ") && !bottom.contains("↓ home"),
            "{bottom}"
        );
        key(&mut wizard, KeyCode::Down);
        assert_eq!(wizard.browsing, Some(0));
        key(&mut wizard, KeyCode::Up);
        assert_eq!(wizard.browsing, Some(9));
        type_text(&mut wizard, "j");
        assert_eq!(wizard.browsing, Some(0));
        screen::paint(&mut wizard, 39, 8);
        key(&mut wizard, KeyCode::Enter);
        assert_eq!(wizard.browsing, Some(0));
        screen::paint(&mut wizard, w, h);
        key(&mut wizard, KeyCode::Esc);
        assert_eq!(wizard.fields.as_ref().unwrap()[0].values, ["config"]);
    }
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from(["tc", "debug", "paths", "config"]).unwrap()
    );
}

#[test]
fn wizard_validates_prefilled_numbers_and_restores_only_public_fixed_defaults() {
    let root = root();
    for (command, label, initial, default, invalid) in [
        (&["stats"][..], "--limit", "42", "10", "65536"),
        (
            &["mcp", "auth", "example"][..],
            "--timeout",
            "120",
            "300",
            "0",
        ),
    ] {
        let start = [command, &[label, initial]].concat();
        let mut wizard = Wizard::new(&root, &words(&start)).unwrap();
        let select = |w: &mut Wizard<'_>| {
            w.selected = w
                .fields
                .as_ref()
                .unwrap()
                .iter()
                .position(|f| f.label == label)
                .unwrap();
            key(w, KeyCode::Enter);
        };
        select(&mut wizard);
        assert_eq!(wizard.editor.as_ref().unwrap().value, initial);
        type_text(&mut wizard, "x");
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard
            .error
            .as_deref()
            .unwrap()
            .starts_with("Expected a number"));
        assert_eq!(wizard.editor.as_ref().unwrap().value, format!("{initial}x"));
        key(&mut wizard, KeyCode::Backspace);
        assert!(wizard.error.is_none());
        key(&mut wizard, KeyCode::Esc);
        select(&mut wizard);
        assert_eq!(wizard.editor.as_ref().unwrap().value, initial);
        wizard.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
        )));
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.editor.is_none() && wizard.error.is_none());
        assert!(wizard.fields.as_ref().unwrap()[wizard.selected]
            .values
            .is_empty());
        select(&mut wizard);
        assert_eq!(wizard.editor.as_ref().unwrap().value, default);
        key(&mut wizard, KeyCode::Esc);
        let expected =
            Cli::try_parse_from(std::iter::once("tc").chain(command.iter().copied())).unwrap();
        assert_eq!(confirm(&mut wizard), expected);
        let mut wizard =
            Wizard::new(&root, &words(&[command, &[label, invalid]].concat())).unwrap();
        key(&mut wizard, KeyCode::F(10));
        assert!(wizard.approved.is_none());
        assert!(wizard
            .error
            .as_deref()
            .unwrap()
            .starts_with("Expected a number"));
        assert_eq!(
            wizard.fields.as_ref().unwrap()[wizard.selected].label,
            label
        );
        key(&mut wizard, KeyCode::Enter);
        assert_eq!(wizard.editor.as_ref().unwrap().value, invalid);
    }
    for cmd in [&["sessions"][..], &["session", "list"][..]] {
        let wizard = Wizard::new(&root, &words(cmd)).unwrap();
        assert!(wizard
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .all(|f| f.number_default().is_none()));
    }
}

#[test]
fn wizard_batch_count_validates_before_collecting_and_saves_only_complete_appends() {
    let root = root();
    let args = words(&[
        "mcp",
        "add",
        "docs",
        "--global",
        "--env",
        "FIRST=private-zero",
        "--",
        "private-command",
    ]);
    let mut wizard = Wizard::new(&root, &args).unwrap();
    focus_option(&mut wizard, "--global");
    ctrl(&mut wizard, 'n');
    assert!(wizard.batch.is_none());
    focus_option(&mut wizard, "--env");
    let screen = screen::paint(&mut wizard, 40, 9);
    assert!(
        screen.contains("Ctrl+N Batch")
            && screen.contains("←→ Item")
            && screen.contains("Ctrl+C Cancel"),
        "{screen}"
    );
    ctrl(&mut wizard, 'n');
    assert!(screen::paint(&mut wizard, 40, 9).contains("Enlarge"));
    key(&mut wizard, KeyCode::Enter);
    assert!(wizard.editor.is_none());
    let count = screen::paint(&mut wizard, 60, 15);
    assert!(count.contains("Count   1"), "{count}");
    assert!(matches!(key(&mut wizard, KeyCode::Esc), Step::Stay));
    assert!(wizard.batch.is_none() && wizard.editor.is_none());
    ctrl(&mut wizard, 'n');
    key(&mut wizard, KeyCode::End);
    key(&mut wizard, KeyCode::Up);
    assert_eq!(wizard.batch.as_ref().unwrap().count, BATCH_LIMIT);
    key(&mut wizard, KeyCode::Home);
    type_text(&mut wizard, "jj");
    key(&mut wizard, KeyCode::Enter);
    assert!(wizard.editor.is_none());
    assert!(wizard
        .error
        .as_deref()
        .unwrap()
        .contains("greater than or equal to 1"));
    for discard in [true, false] {
        if discard {
            type_text(&mut wizard, "kk");
        } else {
            ctrl(&mut wizard, 'n');
            key(&mut wizard, KeyCode::Up);
        }
        assert!(wizard.error.is_none());
        wizard.handle(Event::Paste("1\r".into()));
        assert_eq!(wizard.batch.as_ref().unwrap().count, 2);
        key(&mut wizard, KeyCode::F(10));
        assert!(wizard.approved.is_none());
        key(&mut wizard, KeyCode::Enter);
        key(&mut wizard, KeyCode::Enter);
        assert!(wizard.error.is_some() && wizard.editor.is_some());
        type_text(&mut wizard, "A=private-one");
        key(&mut wizard, KeyCode::Enter);
        ctrl(&mut wizard, 'r');
        key(&mut wizard, KeyCode::F(10));
        assert!(wizard.approved.is_none());
        let field = &wizard.fields.as_ref().unwrap()[wizard.selected];
        assert_eq!(field.values, ["FIRST=private-zero"]);
        assert_eq!(field.selected, 0);
        wizard.handle(Event::Paste("B=private two".into()));
        let masked = screen::paint(&mut wizard, 60, 15);
        assert!(
            !masked.contains("private") && masked.contains("2 of 2") && masked.contains("••••"),
            "{masked}"
        );
        if discard {
            key(&mut wizard, KeyCode::Esc);
            assert!(wizard.batch.is_none() && wizard.editor.is_none());
            let field = &wizard.fields.as_ref().unwrap()[wizard.selected];
            assert_eq!(field.values, ["FIRST=private-zero"]);
            assert_eq!(field.selected, 0);
        } else {
            key(&mut wizard, KeyCode::Enter);
        }
    }
    let field = &wizard.fields.as_ref().unwrap()[wizard.selected];
    assert_eq!(
        field.values,
        ["FIRST=private-zero", "A=private-one", "B=private two"]
    );
    assert_eq!(field.selected, 2);
    assert!(wizard.batch.is_none() && wizard.editor.is_none());
    assert_eq!(
        confirm(&mut wizard),
        Cli::try_parse_from([
            BIN_NAME,
            "mcp",
            "add",
            "docs",
            "--global",
            "--env",
            "FIRST=private-zero",
            "--env",
            "A=private-one",
            "--env",
            "B=private two",
            "--",
            "private-command"
        ])
        .unwrap()
    );
}

#[test]
fn wizard_queued_input_preserves_refusals_but_cannot_arm_or_approve_a_choice() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["debug", "paths", "home"])).unwrap();
    let paint = |wizard: &mut Wizard<'_>| screen::paint(wizard, 50, 14);
    let event = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    key(&mut wizard, KeyCode::F(10));
    for input in [
        event(KeyCode::Char('y')),
        event(KeyCode::Enter),
        event(KeyCode::Right),
        Event::FocusLost,
        Event::Resize(52, 14),
        Event::Paste("y\r".into()),
        Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('Y'),
            KeyModifiers::SHIFT,
            KeyEventKind::Repeat,
        )),
    ] {
        paint(&mut wizard);
        key(&mut wizard, KeyCode::Right);
        assert!(paint(&mut wizard).contains("[No]"));
        key(&mut wizard, KeyCode::Left);
        assert!(matches!(wizard.queued_review_event(input), Step::Stay));
        assert!(paint(&mut wizard).contains("Early input ignored"));
        assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    }
    for decline in [
        event(KeyCode::Char('n')),
        Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
    ] {
        assert!(matches!(wizard.queued_review_event(decline), Step::Cancel));
    }
    assert!(matches!(
        wizard.queued_review_event(event(KeyCode::Esc)),
        Step::Stay
    ));
    assert!(wizard.approved.is_none());
}

#[test]
fn wizard_confirmation_keeps_enter_inert_until_a_fully_displayed_answer_and_disarms_changes() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["debug", "paths", "home"])).unwrap();
    let paint = |wizard: &mut Wizard<'_>| screen::paint(wizard, 50, 14);
    let yes = |wizard: &mut Wizard<'_>| {
        key(wizard, KeyCode::Right);
        assert!(paint(wizard).contains("[No]"));
        key(wizard, KeyCode::Char('l'));
        assert!(paint(wizard).contains("[Yes]"));
    };
    key(&mut wizard, KeyCode::F(10));
    key(&mut wizard, KeyCode::Right);
    assert!(wizard.answer.is_none());
    assert!(paint(&mut wizard).contains("Enter Confirm"));
    assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    key(&mut wizard, KeyCode::Left);
    assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    for event in [
        Event::FocusLost,
        Event::Resize(50, 14),
        Event::Paste("y\r".into()),
        Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )),
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
        Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
    ] {
        yes(&mut wizard);
        assert!(matches!(wizard.handle(event), Step::Stay));
        assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    }
    for (width, height) in [(49, 14), (40, 9)] {
        yes(&mut wizard);
        screen::paint(&mut wizard, width, height);
        let view = paint(&mut wizard);
        assert!(!view.contains("[Yes]"), "{view}");
        assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    }
    yes(&mut wizard);
    key(&mut wizard, KeyCode::Esc);
    assert!(wizard.answer.is_none() && wizard.approved.is_none());
    key(&mut wizard, KeyCode::F(10));
    paint(&mut wizard);
    assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Stay));
    yes(&mut wizard);
    assert!(matches!(key(&mut wizard, KeyCode::Enter), Step::Execute));

    let mut long = Wizard::new(&root, &words(&["run", &"a".repeat(1200)])).unwrap();
    key(&mut long, KeyCode::F(10));
    assert!(paint(&mut long).contains("PgDn"));
    key(&mut long, KeyCode::Right);
    assert!(long.answer.is_none());
    key(&mut long, KeyCode::End);
    paint(&mut long);
    yes(&mut long);
    key(&mut long, KeyCode::Home);
    key(&mut long, KeyCode::End);
    paint(&mut long);
    assert!(matches!(key(&mut long, KeyCode::Enter), Step::Stay));
    key(&mut long, KeyCode::Char('h'));
    assert!(paint(&mut long).contains("[No]"));
    assert!(matches!(key(&mut long, KeyCode::Enter), Step::Cancel));
}

#[test]
fn empty_session_count_supports_direct_digits_and_explicit_edit_without_running() {
    let root = root();
    for prefix in ["", "y"] {
        let mut wizard = Wizard::new(&root, &words(&["session", "list"])).unwrap();
        let row = wizard.selected;
        assert!(wizard.fields.as_ref().unwrap()[row].empty_count());
        type_text(&mut wizard, prefix);
        type_text(&mut wizard, "0");
        key(&mut wizard, KeyCode::Enter);
        assert_eq!(wizard.error.as_deref(), Some(form::COUNT_ERROR));
        assert_eq!(wizard.editor.as_ref().unwrap().value, "0");
        assert!(wizard.fields.as_ref().unwrap()[row].values.is_empty());
        assert!(wizard.approved.is_none());
        ctrl(&mut wizard, 'u');
        type_text(&mut wizard, "23");
        key(&mut wizard, KeyCode::Enter);
        assert_eq!(wizard.fields.as_ref().unwrap()[row].values, ["23"]);
        assert!(wizard.approved.is_none());
        type_text(&mut wizard, "9y");
        assert!(wizard.editor.is_none());
        assert_eq!(wizard.fields.as_ref().unwrap()[row].values, ["23"]);
        assert_eq!(
            confirm(&mut wizard),
            Cli::try_parse_from(["tc", "session", "list", "--max-count", "23"]).unwrap()
        );
    }
}

#[test]
fn count_shortcuts_ignore_hidden_modified_repeated_pasted_and_unrelated_fields() {
    let root = root();
    let mut wizard = Wizard::new(&root, &words(&["session", "list"])).unwrap();
    wizard.choice_clipped = true;
    type_text(&mut wizard, "6y");
    assert!(wizard.editor.is_none());
    wizard.choice_clipped = false;
    wizard.handle(Event::Paste("y0\r".into()));
    for ch in ['y', '8'] {
        ctrl(&mut wizard, ch);
        wizard.handle(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )));
    }
    assert!(wizard.editor.is_none());
    focus_option(&mut wizard, "--json");
    type_text(&mut wizard, "y4");
    assert!(!wizard.quiet_output());
    assert!(wizard.editor.is_none() && wizard.approved.is_none());
    let mut preset = Wizard::new(&root, &words(&["session", "list", "--max-count", "12"])).unwrap();
    focus_option(&mut preset, "--max-count");
    type_text(&mut preset, "y1");
    assert!(preset.editor.is_none());
    assert_eq!(
        preset.fields.as_ref().unwrap()[preset.selected].values,
        ["12"]
    );
}
