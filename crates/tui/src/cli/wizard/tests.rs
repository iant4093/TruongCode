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
