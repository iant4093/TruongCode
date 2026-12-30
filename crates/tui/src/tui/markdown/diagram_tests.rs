use super::{diagram, diagram_block, render_markdown, search_text, Theme};

fn drawing(text: &str, width: usize) -> String {
    render_markdown(text, width, &Theme::default())
        .into_iter()
        .map(|row| {
            assert!(row.width() <= width.max(1), "overflow at {width}: {row}");
            row.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn git_graph_only_projects_complete_unambiguous_fences_with_room_for_every_parent() {
    use super::{render_projection, render_with_panel, search_projection, DiffWrap};
    let draft = "~~~mermaid\ngitGraph\n\tcommit id: A\nbranch fix\ncommit id: B\n\
                 switch main\ncommit id: C\nmerge fix id: M\n";
    let text = format!("{draft}~~~");
    let literal = |s: &str| s.replacen("~~~mermaid", "~~~mermaid extra", 1);
    for tail in ["", "~", "~~"] {
        let partial = format!("{draft}{tail}");
        assert_eq!(drawing(&partial, 64), drawing(&literal(&partial), 64));
        assert!(search_projection(&partial, false, true, 64).contains("gitGraph"));
    }
    let merged = "◆ main:M ← main:C + fix:B [HEAD]";
    for width in 1..=64 {
        let drawn = drawing(&text, width);
        if width < ratatui::text::Line::raw(merged).width() {
            assert_eq!(drawn, drawing(&literal(&text), width));
        } else {
            assert!(drawn.contains(merged), "{drawn}");
            assert!(!drawn.contains("gitGraph"));
        }
        let settled = render_markdown(&text, width, &Theme::default());
        assert_eq!(
            render_projection(&text, width, &Theme::default(), DiffWrap::Column, true),
            settled
        );
    }
    assert!(search_text(&text, true).contains("commit id: A"));
    assert!(search_text(&text, false).contains("main:M"));
    assert_eq!(drawing(&text.replace('\n', "\r\n"), 55), drawing(&text, 55));
    let followed = format!("{text}\n~~~text\nrestore\ttabs\n~~~");
    for width in [20, 64] {
        let rows = render_markdown(&followed, width, &Theme::default());
        let at = rows
            .iter()
            .position(|r| r.to_string().contains("restore"))
            .unwrap();
        let (_, panel) = render_with_panel(
            &followed,
            width,
            &Theme::default(),
            DiffWrap::Column,
            false,
            Some(at),
        );
        assert_eq!(panel.unwrap().source, "restore\ttabs");
    }
}

#[test]
fn git_graph_rejects_controls_before_sanitizing_and_leaves_the_entire_code_block() {
    let valid = "~~~mermaid\ngitGraph\ncommit id: base\n~~~\n# Following";
    for invalid in [
        valid.replace("gitGraph", "gitGra\0ph"),
        valid.replace("gitGraph", "gitGra\rph"),
        valid.replace("mermaid", "mer\u{1b}maid"),
        valid.replace("base", "ba\u{7f}se"),
        valid.replace("base", "ba\u{202e}se"),
        valid.replace("base", "base\ncommit id: base"),
        valid.replace("base", "base\ncommit id: x\nrevert x"),
        valid.replace("base", "base\nmerge other id: side"),
        valid.replace("base", "base\n%%{init: {}}%%"),
    ] {
        let shown = drawing(&invalid, 70);
        assert_eq!(
            shown,
            drawing(&invalid.replace("maid\n", "maid extra\n"), 70)
        );
        assert!(
            shown.contains("gitGraph") && shown.contains("Following"),
            "{shown}"
        );
        assert!(search_text(&invalid, false).contains("gitGraph"));
    }
}

#[test]
fn opening_mermaid_block_projects_only_when_closed_and_keeps_the_next_paragraph() {
    let partial = "```mermaid\nflowchart LR\n  A --> B\n";
    let text = format!("{partial}```\n\nThat is the flow.");
    assert!(drawing(partial, 70).contains("A --> B"));
    assert!(search_text(partial, false).contains("flowchart LR"));
    let graph = drawing(&text, 70);
    assert!(graph.starts_with("┌───┐"), "{graph}");
    assert!(graph.contains("│ A │───▶│ B │"));
    assert!(graph.ends_with("\n\nThat is the flow."));
    assert_eq!(search_text(&text, false), "A\nB\n\nThat is the flow.");
    assert_eq!(search_text(&text, true), text);
}

#[test]
fn adjacent_fences_keep_one_gap_between_formulas_and_before_a_final_diagram() {
    let source = concat!(
        "The area is:\n\n```latex\nx^2\n```\n\nand the root:\n\n",
        "```latex\n\\sqrt{x}\n```\n\n```latex\na+b\n```\n\n",
        "- parse\n- render\n\n```mermaid\nflowchart LR\n  A --> B\n```",
    );
    for width in [28, 58, 100] {
        let rendered = drawing(source, width);
        let rows = rendered.lines().map(str::trim).collect::<Vec<_>>();
        assert_eq!(
            &rows[..14],
            [
                "The area is:",
                "",
                "│ x²",
                "",
                "and the root:",
                "",
                "│ √x",
                "",
                "│ a+b",
                "",
                "• parse",
                "• render",
                "",
                "┌───┐    ┌───┐"
            ]
        );
        assert_eq!(rows.len(), 16, "{rendered}");
        assert_eq!(rows[14], "│ A │───▶│ B │");
        assert_eq!(rows[15], "└───┘    └───┘");
    }
    assert_eq!(search_text(source, true), source);
}

#[test]
fn diagram_search_tracks_only_labels_between_math_tables_and_code() {
    let md = r"Cost $x^2$
~~~MERMAID
flowchart LR
%% private comment
leftHidden[Start] -->|next| rightHidden[Finish]
~~~
| col |
| --- |
| cell |
```text
A --> B
```";
    let found = search_text(md, false);
    let rows = drawing(md, 86);
    for view in [found.as_ref(), &rows] {
        for visible in [
            "Cost x²", "Start", "Finish", "next", "col", "cell", "A --> B",
        ] {
            assert!(view.contains(visible), "{visible}: {view}");
        }
        for hidden in [
            "leftHidden",
            "rightHidden",
            "private comment",
            "flowchart",
            "MERMAID",
        ] {
            assert!(!view.contains(hidden), "{hidden}: {view}");
        }
    }
    let graph = "```mermaid\nsequenceDiagram\nA->>B: Run tests\nB-->>A: Done\n```";
    for width in 0..=100 {
        let view = drawing(graph, width);
        assert!(
            !view.is_empty() && !view.contains("sequenceDiagram"),
            "{view}"
        );
    }
    assert!(search_text(graph, false).contains("Run tests"));
}

#[test]
fn unsupported_or_nested_diagrams_always_leave_code_and_following_blocks_intact() {
    for md in [
        "````md\n```mermaid\nflowchart LR\nA --> B\n```\n````",
        "```mermaid {theme=dark}\nflowchart LR\nA --> B\n```",
        "```mermaid\nflowchart LR\nA --> B\nclick A href \"https://example.org\"\n```",
        "```mermaid\nflowchart LR\nA --> B\nC -->\n```",
        "~~~mermaid\nflowchart LR\nA --> B\n```\n~~~",
    ] {
        let md = format!("{md}\n# Following");
        assert!(drawing(&md, 100).contains("A --> B"), "{md}");
        let found = search_text(&md, false);
        assert!(
            found.contains("A --> B") && found.ends_with("Following"),
            "{found}"
        );
    }
    let text = format!(
        "flowchart LR\nA --> B\n{}```\nfollowing",
        "\n".repeat(diagram::MAX_BYTES)
    );
    let mut cursor = text.split('\n');
    assert!(diagram_block("```mermaid", &mut cursor, 100, true).is_none());
    assert_eq!(cursor.next(), Some("flowchart LR"));
    assert_eq!(cursor.next(), Some("A --> B"));
    let md = "```mermaid\nflowchart LR\nA --> B\nC[bad\u{1b}[31m]\n```";
    assert!(!drawing(md, 100).contains('\u{1b}'));
    assert!(!search_text(md, false).contains('\u{1b}'));
}

#[test]
fn timeline_and_state_find_match_only_completed_visible_diagrams() {
    use super::search_projection;
    for (body,visible,hidden) in [
        ("timeline\ntitle Goals\n2027 : First release\n: Next release", "Next release", "timeline"),
        ("stateDiagram-v2\n[*] --> internal_id\nstate \"Ready\" as internal_id\ninternal_id --> [*]", "Ready", "internal_id")
    ] {
        let partial = format!("~~~mermaid\n{body}\n~~");
        assert!(drawing(&partial,90).contains(hidden));
        assert!(search_projection(&partial,false,true,90).contains(hidden));
        let text=format!("{partial}~\n\n# After");
        let view=drawing(&text,90);
        let found=search_projection(&text,false,true,90);
        for label in [visible,"After"]{
            assert!(view.contains(label) && found.contains(label),"{view:?} {found:?}");
        }
        assert!(!view.contains(hidden) && !found.contains(hidden));
        assert!(search_text(&text,true).contains(hidden));
        assert_eq!(drawing(&text.replace('\n',"\r\n"),90),view);
    }
    let tiny = "~~~mermaid\ntimeline\n2027 : Event\n~~~";
    assert!(search_projection(tiny, false, true, 5).contains("timeline"));
    assert_eq!(
        drawing(tiny, 5),
        drawing(&tiny.replace("mermaid", "mermaid extra"), 5)
    );
}

#[test]
fn schedule_find_tracks_rendered_titles_and_dates_until_source_or_tiny_width() {
    use super::search_projection;
    let body = "~~~mermaid\ngantt\ntitle Sprint\nsection Prep\nBuild :done, private_id, 2024-02-28, 2d\nShip :milestone, after private_id, 0d\n";
    let text = format!("{body}~~~\n# After");
    for width in [8, 28, 80] {
        let visible = search_projection(&text, false, true, width);
        assert!(!visible.contains("private_id"));
        assert!(
            visible.contains("2024-03-01")
                && visible.contains("Build [done]")
                && visible.contains("After")
        );
        assert!(drawing(&text, width).contains('◆'));
        assert!(search_projection(&text, true, true, width).contains("private_id"));
        assert!(search_projection(body, false, true, width).contains("private_id"));
    }
    assert!(search_projection(&text, false, true, 7).contains("private_id"));
    let invalid = text.replace("after private_id", "after undefined");
    assert!(drawing(&invalid, 80).contains("after undefined"));
    assert!(drawing(&invalid, 80).contains("Build :done, private_id"));
}
