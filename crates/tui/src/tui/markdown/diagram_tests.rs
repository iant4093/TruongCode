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
    assert!(diagram_block("```mermaid", &mut cursor).is_none());
    assert_eq!(cursor.next(), Some("flowchart LR"));
    assert_eq!(cursor.next(), Some("A --> B"));
    let md = "```mermaid\nflowchart LR\nA --> B\nC[bad\u{1b}[31m]\n```";
    assert!(!drawing(md, 100).contains('\u{1b}'));
    assert!(!search_text(md, false).contains('\u{1b}'));
}
