use super::*;

fn diagram(input: &str) -> Diagram {
    parse(input).unwrap_or_else(|| panic!("unsupported fixture: {input}"))
}

fn output(item: &Diagram, width: usize) -> String {
    let lines = item.render(width, &Theme::default());
    assert!(
        lines.iter().all(|line| line.width() <= width),
        "width {width}"
    );
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn opening_lr_fixture_has_framed_nodes_no_leading_blank_and_reversible_direction() {
    let flow = diagram("flowchart LR\n  A --> B\n");
    assert_eq!(
        output(&flow, 80),
        "┌───┐    ┌───┐\n│ A │───▶│ B │\n└───┘    └───┘"
    );
    assert_eq!(flow.text(), "A\nB");
    let reverse = diagram("graph RL; A --> B");
    assert!(output(&reverse, 20).contains("│ B │◀───│ A │"));
    for (direction, first, last, arrow) in [
        ("TB", "A", "B", "▼"),
        ("TD", "A", "B", "▼"),
        ("BT", "B", "A", "▲"),
    ] {
        let shown = output(&diagram(&format!("flowchart {direction}\n A --> B")), 45);
        assert!(shown.find(first).unwrap() < shown.find(arrow).unwrap());
        assert!(shown.find(arrow).unwrap() < shown.find(last).unwrap());
    }
}

#[test]
fn shaped_branches_merges_and_cycles_have_one_expansion_and_all_return_links() {
    let source = "flowchart TD
        %% a hidden comment
        source([Open]) --> check{Ready?}
        check -->|yes| cache[(Save)]
        check -- no --> retry[[Repair]]
        retry -. retry .-> check
        cache ==> finish((Done))
        retry --> finish";
    let flow = diagram(source);
    let text = flow.text();
    let shown = output(&flow, 90);
    for word in [
        "Open", "Ready?", "Save", "Repair", "retry", "yes", "no", "Done",
    ] {
        assert!(
            text.contains(word) && shown.contains(word),
            "{word}: {shown}"
        );
    }
    for hidden in ["source", "cache", "finish", "comment", "flowchart", "-->"] {
        assert!(!text.contains(hidden) && !shown.contains(hidden));
    }
    assert_eq!(shown.matches("Ready?").count(), 1);
    assert_eq!(shown.matches("↩ #").count(), 2);
    assert!(shown.contains("↩ #2"));
    assert!(shown.contains("◇") && shown.contains("▤"));
    let feedback = output(&diagram("graph TD; A-->B; B-->A; C-->C; D"), 80);
    assert!(feedback.contains("↩ #1") && feedback.contains("↩ #3") && feedback.contains('D'));
}

#[test]
fn chain_labels_group_fanout_and_forward_declarations_never_expose_hidden_aliases() {
    let flow = diagram("graph LR; a == important ==> b -.->|async| c; a[Fetch]; b[Build]; c[Push]");
    assert!(output(&flow, 100).contains("━ important ━▶"));
    assert!(output(&flow, 100).contains("┄ async ┄▶"));
    assert_eq!(flow.text(), "Fetch\nBuild\nPush\nimportant\nasync");
    let group = diagram("flowchart TB\n A & B --> C & D");
    assert_eq!(group.edges.len(), 4);
    let drawing = output(&group, 96);
    assert_eq!(drawing.matches("▶").count(), 4);
    assert_eq!(drawing.matches("↩").count(), 2);
    assert!(output(&diagram("graph LR; X <--> Y --- Z"), 60).contains("◀──▶"));
    assert_eq!(diagram("graph LR; A --- xray").text(), "A\nxray");
}

#[test]
fn sequence_uses_aliases_direction_order_self_messages_and_dashed_replies() {
    let seq = diagram(
        "sequenceDiagram
        autonumber
        actor hidden as Visitor
        participant api as Edge service
        participant db as Cache
        hidden->>api: Request
        api->>api: validate()
        api->>db: lookup
        db-->>hidden: Cached result",
    );
    let drawn = output(&seq, 100);
    for title in [
        "Visitor",
        "Edge service",
        "Cache",
        "1. Request",
        "2. validate()",
        "3. lookup",
        "4. Cached result",
    ] {
        assert!(
            seq.text().contains(title) && drawn.contains(title),
            "{drawn}"
        );
    }
    assert!(!seq.text().contains("hidden") && !drawn.contains("hidden"));
    assert!(drawn.contains("┼") && drawn.contains("◀┄") && drawn.contains("─▶"));
    assert!(drawn.find("Request").unwrap() < drawn.find("Cached result").unwrap());
    let self_only = diagram("sequenceDiagram\nA->>A: repeat");
    for width in 1..=26 {
        let shown = output(&self_only, width);
        assert!(
            shown.replace('\n', "").contains("repeat"),
            "{width}: {shown}"
        );
    }
}

#[test]
fn diagrams_reflow_without_cutting_visible_text_or_splitting_wide_graphemes() {
    let flow = diagram("flowchart LR\n a[消息] -->|café| b[☕]\n b --> c[done]");
    let seq = diagram("sequenceDiagram\nparticipant x as 消息\nx->>x: café\nx-->>y: ☕");
    for graph in [flow, seq] {
        assert!(output(&graph, 0).is_empty());
        assert!(output(&graph, 1).replace('\n', "").contains("\\u{6d88}"));
        for width in (2..=92).chain([usize::MAX]) {
            let drawn = output(&graph, width);
            let joined = drawn.lines().map(str::trim).collect::<String>();
            assert!(
                joined.contains("消息") && joined.contains("☕"),
                "{width}: {drawn}"
            );
            assert!(!drawn.contains('…'));
            assert!(!drawn.chars().any(|c| c != '\n' && c.is_control()));
        }
    }
}

#[test]
fn unknown_unsafe_and_incomplete_statements_fall_back_as_one_fence() {
    for bad in [
        "",
        "flowchart TD",
        "flowchart XYZ\nA-->B",
        "stateDiagram-v2\nA-->B",
        "graph LR\nA --->",
        "graph LR\nA---oB",
        "graph LR\nA---xB",
        "graph LR\nA --> B[unfinished",
        "graph LR\nA --> B|oops",
        "graph LR\nA --> B\nC(((broken))",
        "graph LR\nA[one]; A[two]",
        "graph LR\nsubgraph Group\nA --> B\nend",
        "graph LR\nA --> B; style A fill:red",
        "graph LR\nA --> B\nclick A callback",
        "graph LR\nA --> B\nunparsed command",
        "graph LR\nA --> B[<br/>]",
        "graph LR\nA --> B[https://example.test]",
        "graph LR\nA --> B[\"//example.test\"]",
        "graph LR\nA --> B[bare\rcarriage]",
        "graph LR\nA --> B[javascript:alert]",
        "graph LR\nA --> B[\x1b[31m]",
        "graph LR\nA --> B[unsafe\u{202e}]",
        "graph LR\nA --> B[\u{200b}]",
        "%%{init: {}}%%\nflowchart LR\nA-->B",
        "flowchart LR\nA[\"unterminated]",
        "sequenceDiagram\nA->>B: ok\nincomplete",
        "sequenceDiagram\nA->>B:",
        "sequenceDiagram\nA->>B: ok\nalt x",
        "sequenceDiagram\nA->>B: <img src=x>",
        "sequenceDiagram\nA->>B: ok\nB-->>",
        "graph TB\nA:::red --> B",
    ] {
        assert!(parse(bad).is_none(), "accepted {bad:?}");
    }
}

#[test]
fn hostile_sources_are_bounded_before_graph_expansion_and_drawing() {
    let fan = "a & b & c & d & e & f & g & h";
    assert!(parse(&format!("graph LR\n{fan} -->|{}| {fan}", "y".repeat(170))).is_none());
    let too_many_nodes = (0..=MAX_NODES)
        .map(|n| format!("N{n}"))
        .collect::<Vec<_>>()
        .join(" --> ");
    assert!(parse(&format!("graph TD\n{too_many_nodes}")).is_none());
    assert!(parse(&format!("graph TD\n{}", "A-->B\n".repeat(MAX_EDGES + 1))).is_none());
    assert!(parse(&format!("graph TD\n{}", "A\n".repeat(MAX_ROWS))).is_none());
    assert!(parse(&format!("graph TD\nA[{}]", "x".repeat(193))).is_none());
    assert!(parse(&format!("flowchart LR\n{}", " ".repeat(MAX_BYTES))).is_none());
    let dense = diagram(&format!(
        "graph TD\n{}",
        "A -->|retry| A\n".repeat(MAX_EDGES)
    ));
    for width in [1, 8, 33, 80, usize::MAX] {
        let visible = output(&dense, width);
        assert_eq!(
            visible.replace('\n', "").matches("retry").count(),
            MAX_EDGES
        );
        assert!(visible.len() < MAX_BYTES);
    }
}

#[test]
fn mixed_operators_and_wrapping_retain_every_label_and_bound_every_cell() {
    let arrows = diagram("sequenceDiagram\nactor Caller\nparticipant Service\nCaller-xService: dropped\nService<<-->>Caller: pair\nService->>Service: check");
    let ordinary = output(&arrows, 100);
    for mark in ["×", "◀", "┄", "▶", "check"] {
        assert!(ordinary.contains(mark), "{ordinary}");
    }
    let joined = diagram("flowchart LR\r\n\tStart[\"Plan (draft)\"] -->|再試行| End[done]\r\n");
    assert!(joined.text().contains("Plan (draft)"));
    for width in 1..=65 {
        output(&arrows, width);
        output(&joined, width);
        for grapheme in ["e\u{301}", "家", "👩‍💻", "☕"] {
            let shape = diagram(&format!(
                "sequenceDiagram\nparticipant Name as {grapheme}\nName->>Name: {grapheme}"
            ));
            let image = output(&shape, width);
            if width >= 2 {
                assert_eq!(image.matches(grapheme).count(), 2, "{width}: {image}");
            }
        }
    }
}
