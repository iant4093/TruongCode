use super::*;
use crossterm::event::KeyEvent;
use ratatui::{backend::TestBackend, Terminal};

fn paint(menu: &mut Menu<'_>, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|frame| draw(frame, menu, true)).unwrap();
    let mut screen = String::new();
    for row in term.backend().buffer().content().chunks(usize::from(width)) {
        for cell in row {
            screen.push_str(cell.symbol());
        }
        screen.push('\n');
    }
    screen
}

fn labels() -> Labels {
    Labels {
        title: "Pick",
        prompt: "Choose a number",
        empty: "No profiles found",
        invalid_number: "No profile selected.",
    }
}

fn choice(name: &str) -> Choice<'_> {
    Choice {
        name,
        hint: "",
        private: false,
    }
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn input(menu: &mut Menu<'_>, query: &str) {
    for c in query.chars() {
        assert!(menu.handle(key(KeyCode::Char(c))).is_continue());
    }
}

#[test]
fn exact_spelling_beats_unique_fallback_but_collisions_are_never_guessed() {
    assert_eq!(unique(["openai"], "OpenAI").unwrap(), Some("openai"));
    let names = ["OpenAI", "openai"];
    assert_eq!(unique(names, "OpenAI").unwrap(), Some("OpenAI"));
    assert!(unique(names, "OPENAI").is_err());
    assert!(unique(["openai", " openai "], "openai").is_err());
    assert!(unique(["work", "work"], "work").is_err());

    let rows = [choice("2"), choice("work"), choice("Work")];
    let mut menu = Menu::new(labels(), &rows);
    for name in ["2", "WORK", "wo"] {
        menu.clear();
        input(&mut menu, name);
        assert!(paint(&mut menu, 45, 17).contains("Ambiguous"));
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    }
    menu.clear();
    input(&mut menu, "Work");
    paint(&mut menu, 45, 17);
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(2)))
    ));
}

#[test]
fn unicode_account_matches_preserve_the_exact_identity_and_reject_collisions() {
    let rows = [
        choice("Équipe"),
        choice("ÉQUIPE"),
        choice("équipe Nord"),
        Choice {
            private: true,
            ..choice("équipe")
        },
    ];
    let mut menu = Menu::new(labels(), &rows);
    for query in ["équi", "équipe"] {
        menu.clear();
        input(&mut menu, query);
        assert_eq!(menu.matches, [0, 1, 2]);
        assert!(paint(&mut menu, 45, 17).contains("Ambiguous"));
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    }
    menu.clear();
    input(&mut menu, "Équipe");
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    paint(&mut menu, 45, 17);
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(0)))
    ));
    assert_eq!(unique(["Équipe"], "équipe").unwrap(), None);
}

#[test]
fn unicode_account_filters_expand_lowercase_only_for_search_and_need_a_current_paint() {
    let rows = [choice("MÉDIA: İD"), choice("MÉDIA: Облако")];
    let mut menu = Menu::new(labels(), &rows);
    input(&mut menu, "média:");
    assert_eq!(menu.matches, [0, 1]);
    input(&mut menu, " i\u{307}d");
    assert_eq!(menu.matches, [0]);
    assert!(paint(&mut menu, 45, 17).contains("MÉDIA: İD"));
    assert!(menu.handle(Event::Resize(23, 8)).is_continue());
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 23, 8).contains("Enlarge"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    menu.clear();
    input(&mut menu, "фильтр");
    let empty = paint(&mut menu, 45, 17);
    assert!(empty.contains("No profiles found") && !empty.contains("фильтр"));
    menu.clear();
    input(&mut menu, "ОБЛА");
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 45, 17).contains("MÉDIA: Облако"));
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(1)))
    ));
}

#[test]
fn search_never_echoes_unmatched_input_hidden_names_or_pasted_secrets() {
    let rows = [
        choice("real"),
        Choice {
            private: true,
            ..choice("private-fixture")
        },
        choice("sk-fake"),
        choice("a\u{202e}b"),
        choice("escape\x1b[31m"),
    ];
    let mut menu = Menu::new(labels(), &rows);
    let public = paint(&mut menu, 45, 17);
    assert_eq!(menu.matches, [0]);
    assert!(public.contains("real"));
    for hidden in &rows[1..] {
        assert!(!public.contains(hidden.name));
    }
    input(&mut menu, "synthetic-private");
    let empty = paint(&mut menu, 45, 17);
    assert!(empty.contains("No profiles found") && !empty.contains("synthetic-private"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 45, 17).contains("Try another search"));
    menu.clear();
    input(&mut menu, "real");
    assert!(menu
        .handle(Event::Paste("synthetic-private".into()))
        .is_continue());
    let hidden = paint(&mut menu, 45, 17);
    assert!(hidden.contains("Filter rejected") && !hidden.contains("synthetic-private"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(menu.handle(key(KeyCode::Backspace)).is_continue());
    input(&mut menu, &"x".repeat(LIMIT + 1));
    assert!(menu.invalid);
    assert!(menu
        .handle(Event::Key(KeyEvent::new(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL
        )))
        .is_continue());
    assert!(menu.query.is_empty() && !menu.invalid);
    assert_eq!(menu.matches, [0]);
}

#[test]
fn account_rows_wrap_entire_graphemes_without_changing_the_selected_name() {
    for symbol in [
        "❤\u{fe0f}",
        "1\u{fe0f}\u{20e3}",
        "🇦🇺",
        "👍🏽",
        "e\u{301}",
        "社",
    ] {
        // The marker and name prefix leave a single cell on the first row.
        let name = format!("server-x{symbol}-lab");
        let text = format!(">   1. {name}");
        let lines = split_row(&text, 16);
        assert_eq!(lines.concat(), text);
        assert!(lines.iter().all(|line| Span::raw(*line).width() <= 16));
        assert!(lines.iter().any(|line| line.contains(symbol)), "{lines:?}");

        let rows = [choice(&name)];
        let mut menu = Menu::new(labels(), &rows);
        menu.field = Some(AccountField::McpServer);
        input(&mut menu, "lab");
        let screen = paint(&mut menu, 18, 14);
        assert!(
            screen.contains(symbol) && screen.contains("-lab"),
            "{screen}"
        );
        assert!(matches!(
            menu.handle(key(KeyCode::Enter)),
            ControlFlow::Break(Ok(Some(0)))
        ));
    }
}

#[test]
fn compact_mcp_selection_needs_the_entire_server_and_sign_in_status() {
    // Six rows for the complete name and three for its saved-state hint.
    let long = "a".repeat(76) + "-tail";
    let rows = [Choice {
        hint: " (saved sign-in, needs authentication)",
        ..choice(&long)
    }];
    let mut menu = Menu::new(labels(), &rows);
    menu.field = Some(AccountField::McpServer);
    input(&mut menu, "aa");
    for (width, height) in [(17, 14), (18, 13), (18, 14)] {
        let screen = paint(&mut menu, width, height);
        assert!(screen.contains("Enlarge") && !screen.contains("Enter selects"));
        assert_eq!(menu.painted, None);
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    }
    let screen = paint(&mut menu, 18, 15);
    for text in [
        "MCP server",
        "-tail",
        "(saved sign-in,",
        "tion)",
        "Enter selects",
    ] {
        assert!(screen.contains(text), "{screen}");
    }
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(0)))
    ));
}

#[test]
fn profile_captions_never_clip_into_a_different_provider_or_displace_a_row() {
    let rows = [choice("Home"), choice("Work")];
    for width in [18, 19, 33, 34, 35, 104] {
        for extra in [0, 1] {
            let caption = format!("Provider {}", "x".repeat(usize::from(width) - 11 + extra));
            let mut menu = Menu::new(
                Labels {
                    title: "Switch Profile",
                    ..labels()
                },
                &rows,
            );
            menu.field = Some(AccountField::Profile {
                caption: Some(&caption),
                overridden: false,
            });
            input(&mut menu, "Work");
            let height = if width < 34 { 14 } else { 8 };
            let screen = paint(&mut menu, width, height);
            assert!(
                screen.contains("Switch Profile") && screen.contains("2. Work"),
                "{screen}"
            );
            assert_eq!(screen.contains("Provider"), extra == 0, "{screen}");
            assert_eq!(screen.contains(&caption), extra == 0, "{screen}");
            assert!(matches!(
                menu.handle(key(KeyCode::Enter)),
                ControlFlow::Break(Ok(Some(1)))
            ));
        }
    }
    let mut menu = Menu::new(
        Labels {
            title: "Switch Profile",
            ..labels()
        },
        &rows,
    );
    menu.field = Some(AccountField::Profile {
        caption: None,
        overridden: false,
    });
    input(&mut menu, "Work");
    let screen = paint(&mut menu, 18, 14);
    assert!(screen.contains("Switch Profile") && !screen.contains("Provider"));
    assert!(menu.handle(Event::Resize(17, 14)).is_continue());
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 17, 14).contains("Enlarge"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
}

#[test]
fn overridden_profiles_keep_the_effective_source_visible_while_filtering_and_resizing() {
    let name = "x".repeat(64);
    let rows = [Choice {
        name: &name,
        hint: " (selected)",
        private: false,
    }];
    for (width, height) in [(18, 14), (33, 14), (34, 8), (80, 19)] {
        let mut menu = Menu::new(
            Labels {
                title: "Switch Profile",
                ..labels()
            },
            &rows,
        );
        menu.field = Some(AccountField::Profile {
            caption: Some("Provider meta"),
            overridden: true,
        });
        for query in ["", "missing", "xxx"] {
            menu.clear();
            input(&mut menu, query);
            let screen = paint(&mut menu, width, height);
            for cue in ["Switch Profile", "Env key in use", "Provider meta"] {
                assert!(screen.contains(cue), "{screen}");
            }
            assert_eq!(menu.painted.is_some(), query != "missing", "{screen}");
        }
        assert!(menu.handle(Event::Resize(17, 8)).is_continue());
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    }
}

#[test]
fn selection_requires_a_complete_current_frame_and_deliberate_keypress() {
    let names = (0..55).map(|n| format!("provider-{n}")).collect::<Vec<_>>();
    let rows = names.iter().map(|s| choice(s)).collect::<Vec<_>>();
    let mut menu = Menu::new(labels(), &rows);
    paint(&mut menu, 45, 17);
    assert!(menu.handle(key(KeyCode::PageDown)).is_continue());
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 45, 17).contains("provider-12"));
    assert_eq!(menu.painted, Some(12));
    assert!(menu.handle(key(KeyCode::End)).is_continue());
    assert!(paint(&mut menu, 25, 8).contains("Enlarge"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    assert!(paint(&mut menu, 45, 17).contains("55. provider-54"));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            kind,
        ));
        assert!(menu.handle(event).is_continue());
        paint(&mut menu, 45, 17);
    }
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(54)))
    ));
    let long = "社".repeat(24) + &"A".repeat(54);
    let rows = [choice(&long)];
    let mut menu = Menu::new(labels(), &rows);
    input(&mut menu, "社");
    assert!(paint(&mut menu, 34, 8).contains("Enlarge"));
    assert!(menu.handle(key(KeyCode::Enter)).is_continue());
    paint(&mut menu, 45, 17);
    assert!(matches!(
        menu.handle(key(KeyCode::Enter)),
        ControlFlow::Break(Ok(Some(0)))
    ));
}
