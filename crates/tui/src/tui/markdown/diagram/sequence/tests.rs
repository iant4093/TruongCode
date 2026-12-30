use super::super::{parse, Diagram, Theme};
use crate::tui::markdown::{render_projection, search_projection, search_text, DiffWrap};

const REQUEST: &str = "sequenceDiagram
    autonumber 10 5
    box Clients
        actor secretUser as Visitor
        participant secretUI as Portal
    end
    participant secretStore as Cache
    Note over secretUser, secretUI: Start here
    secretUser->>+secretUI: Open
    alt Found
        secretUI-->>secretUser: Ready
    else Missing
        loop Retries
            secretUI->>+secretStore: Fetch
            Note right of secretStore: Index check
            secretStore-->>-secretUI: Result
        end
        opt Refresh
            secretUI->>secretUI: Reload
        end
    end
    secretUI-->>-secretUser: Done
    Note left of secretUser: Finished";

const SHOWN: &str = "Visitor
Portal
Cache
box Clients: Visitor, Portal
Note over Visitor, Portal: Start here
10. Open
activate Portal
alt Found
15. Ready
else Missing
loop Retries
20. Fetch
activate Cache
Note right of Cache: Index check
25. Result
deactivate Cache
end loop
opt Refresh
30. Reload
end opt
end alt
35. Done
deactivate Portal
Note left of Visitor: Finished";

fn drawing(graph: &Diagram, width: usize) -> String {
    graph
        .render(width, &Theme::default())
        .into_iter()
        .map(|row| {
            assert!(row.width() <= width.min(240), "too wide at {width}: {row}");
            row.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn lifelines_compact_and_find_preserve_every_step_in_source_order() {
    let graph = parse(REQUEST).unwrap();
    let md = format!("~~~mermaid\n{REQUEST}\n~~~");
    assert_eq!(graph.text(), SHOWN);
    assert_eq!(search_text(&md, false), SHOWN);
    assert_eq!(search_text(&md, true), md);
    assert!(drawing(&graph, 0).is_empty());
    for width in (1..=100).chain([usize::MAX]) {
        assert_eq!(search_projection(&md, false, false, width), SHOWN);
        let drawn = drawing(&graph, width);
        assert!(!drawn.contains("secret") && !drawn.contains('…'));
        let flat = drawn.replace(['\n', ' ', '│', '┃'], "");
        let mut tail = flat.as_str();
        for label in SHOWN.lines() {
            let needle = label.replace(' ', "");
            tail = tail
                .split_once(&needle)
                .unwrap_or_else(|| panic!("absent or out of order at {width}: {label}\n{drawn}"))
                .1;
        }
    }
    let wide = drawing(&graph, 100);
    for glyph in ["┃", "─▶", "◀┄", "╭ alt", "├ else", "╰ end alt"] {
        assert!(wide.contains(glyph), "{glyph} absent from {wide}");
    }
    let compact = drawing(&graph, 18);
    assert!(compact.contains("#1 ─▶ #2 10. Open"));
    assert!(compact.contains("#2 ┄▶ #1 35. Done"));
}

#[test]
fn activations_balance_per_branch_and_aliases_resolve_for_earlier_notes() {
    let graph = parse(
        "sequenceDiagram
        Note over hidden: Read
        participant hidden as Server
        activate hidden
        activate hidden
        alt Success
            hidden-->>-Client: Reply
        else
            hidden-->>-Client: Retry
        end
        deactivate hidden",
    )
    .unwrap();
    let text = graph.text();
    assert!(text.contains("Note over Server: Read") && !text.contains("hidden"));
    assert_eq!(text.lines().filter(|&s| s == "activate Server").count(), 2);
    assert_eq!(
        text.lines().filter(|&s| s == "deactivate Server").count(),
        3
    );
    let drawn = drawing(&graph, 55);
    for word in ["Reply", "Retry"] {
        assert!(
            drawn.lines().any(|s| s.contains(word) && s.contains('┃')),
            "{drawn}"
        );
    }
}

#[test]
fn unicode_aliases_and_notes_survive_wrapping_and_single_cell_escape() {
    let graph = parse(
        "sequenceDiagram
        actor Caller as 消息
        participant Reader as 👩‍💻
        Note Over Caller,Reader: e\u{301} ☕
        Caller->>Reader: 確認",
    )
    .unwrap();
    let one = drawing(&graph, 1).replace('\n', "");
    assert!(one.contains(r"\u{6d88}") && one.contains(r"\u{2615}"));
    for width in 2..=60 {
        let drawn = drawing(&graph, width);
        for glyph in ["消", "息", "👩‍💻", "e\u{301}", "☕", "確", "認"] {
            assert!(drawn.contains(glyph), "{glyph} absent at {width}: {drawn}");
        }
    }
}

#[test]
fn bad_blocks_notes_numbers_and_unbalanced_activity_reject_the_whole_sequence() {
    for bad in [
        "alt Hits",
        "else No",
        "end",
        "alt Hits\nend",
        "opt Only\nA->>B: x\nelse\nend",
        "loop More\nA->>B: x\nelse Other\nA->>B: y\nend",
        "alt Test\nA->>B: ok\nelse\nend",
        "alt Test\nA->>B: ok\nelse\nA->>B: y\nelse z\nA->>B: z\nend",
        "alt Test\nactivate B\nelse\nA->>B: empty\nend\ndeactivate B",
        "loop Over\nactivate B\nend\ndeactivate B",
        "activate B",
        "deactivate B",
        "activate A\ndeactivate B",
        "A->>+B: unfinished",
        "A->>-B: missing",
        "A->>+B: unfinished\nA-->>-B: wrong",
        "Note over A:",
        "Note over A,: blank",
        "Note over A,B,C: three",
        "Note left A: missing",
        "Note right of A,B: two",
        "Note over A: <img>",
        "Note over A: https://test.invalid",
        "Note over A: \u{202e}hidden",
        "alt <script>\nA->>B: x\nend",
        "box Group\nactor A",
        "box Empty\nend",
        "box Group\nA->>B: request\nend",
        "box First\nactor A\nend\nbox Second\nactor A\nend",
        "autonumber -2",
        "autonumber 1 0",
        "autonumber 1 2 3",
        "autonumber\nautonumber",
        "autonumber 18446744073709551615\nA->>B: x\nB->>A: y",
    ] {
        assert!(
            parse(&format!("sequenceDiagram\nparticipant A\n{bad}")).is_none(),
            "accepted {bad:?}"
        );
    }
}

#[test]
fn expanded_aliases_nesting_and_message_counts_have_finite_limits() {
    let levels = |n| {
        format!(
            "sequenceDiagram\n{}A->>B: inside{}",
            "opt Nested\n".repeat(n),
            "\nend".repeat(n)
        )
    };
    assert!(parse(&levels(12)).is_some());
    assert!(parse(&levels(13)).is_none());
    let notes = |n| {
        format!(
            "sequenceDiagram\nparticipant A as {}{}",
            "a".repeat(180),
            "\nNote over A: ok".repeat(n)
        )
    };
    assert!(parse(&notes(20)).is_some());
    assert!(parse(&notes(55)).is_none());
    let messages = |n| format!("sequenceDiagram\nautonumber 0{}", "\nA->>B: ok".repeat(n));
    let many = parse(&messages(64)).unwrap().text();
    assert!(many.contains("0. ok") && many.ends_with("63. ok"));
    assert!(parse(&messages(65)).is_none());
}

#[test]
fn incomplete_branches_and_open_fences_keep_source_and_following_prose() {
    let partial = "~~~mermaid\nsequenceDiagram\nA->>B: hello\nalt Done\nNote over B: ready";
    for tail in ["", "\nen", "\nend", "\nend\n~~", "\n~~~"] {
        let md = format!("{partial}{tail}");
        let visible = search_projection(&md, false, true, 60);
        assert!(
            visible.contains("A->>B: hello") && visible.contains("alt Done"),
            "{visible}"
        );
        let rows = render_projection(&md, 60, &Theme::default(), DiffWrap::Column, true);
        assert!(rows
            .iter()
            .any(|r| r.to_string().contains("sequenceDiagram")));
    }
    let valid = format!("{partial}\nend\n~~~\n# Next");
    let broken = format!("{partial}\n~~~\n# Next");
    for width in [1, 12, 50] {
        assert_eq!(
            search_projection(&valid, false, true, width),
            "A\nB\nhello\nalt Done\nNote over B: ready\nend alt\nNext"
        );
        let text = search_projection(&broken, false, true, width);
        assert!(text.contains("A->>B: hello") && text.ends_with("Next"));
        assert_eq!(search_text(&valid, true), valid);
    }
}

#[test]
fn directive_names_can_route_messages_but_controls_never_join_commands() {
    let graph = parse("SequenceDiagram\nNote ->> Loop: arrive\nLoop -->> Box: depart").unwrap();
    assert_eq!(graph.text(), "Note\nLoop\nBox\narrive\ndepart");
    let interrupted = "~~~mermaid\nsequenceDiagram\nA->>B: send\nNo\u{1b}te over B: blocked\n~~~";
    let text = search_projection(interrupted, false, true, 80);
    assert!(text.contains("sequenceDiagram") && text.contains("A->>B: send"));
    assert!(!text.contains('\u{1b}'));
}
