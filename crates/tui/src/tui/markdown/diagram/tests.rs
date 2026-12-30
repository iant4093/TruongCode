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
fn git_graph_tracks_exact_branches_both_parents_and_final_checkout() {
    let source = r#"gitGraph
        commit id: "A"
        branch fix
        commit id: "B"
        checkout main
        commit id: "C"
        merge fix id: "M"
        branch work/edge
        commit id: "D"
        switch fix
        commit id: "E"
        checkout main"#;
    let graph = diagram(source);
    assert_eq!(
        output(&graph, 80),
        "● main:A\n● fix:B ← main:A\n● main:C ← main:A\n\
         ◆ main:M ← main:C + fix:B [HEAD]\n● work/edge:D ← main:M\n● fix:E ← fix:B"
    );
    for item in [
        "main:A",
        "fix:B",
        "main:C",
        "main:M",
        "work/edge:D",
        "fix:E",
    ] {
        assert!(graph.text().contains(item), "{item}");
    }
}

#[test]
fn git_graph_requires_a_bounded_unambiguous_history_without_inventing_ids() {
    for bad in [
        "",
        "commit",
        "commit id:",
        "commit id: \"\"",
        "commit id: a id: b",
        "commit id: a\ncommit id: \"a\"",
        "commit id: a\nbranch main",
        "branch first\ncommit id: a",
        "commit id: a\ncheckout lost",
        "commit id: a\nbranch fix\nbranch fix",
        "commit id: a\nswitch main extra",
        "commit id: a\nbranch fix",
        "commit id: a\nmerge missing id: b",
        "commit id: a\nmerge main id: b",
        "commit id: a\nbranch fix\nmerge main id: b",
        "commit id: a\nbranch fix\ncommit id: b\nswitch main\nmerge fix",
        "commit id: a\nbranch fix\ncommit id: b\nswitch main\nmerge fix id: a",
        "commit id: a\nbranch fix\ncommit id: b\nswitch main\nmerge fix id: c\nmerge fix id: d",
        "commit id: a\nbranch fix\ncommit id: b\nswitch main\ncommit id: c\ncherry-pick id: b",
        "commit id: a\nbranch fix order: 3",
        "commit id: a type: HIGHLIGHT",
        "commit id: \"unterminated",
        "commit id: \"a\" tag: \"release\"",
        "commit id: \"\u{202e}right\"",
        "commit id: a\u{1b}b",
        "commit id: a\nbranch ../trunk\ncommit id: b",
        "commit id: \"b; touch never\"",
        "commit id: $(never)",
        "commit id: https://invalid",
    ] {
        assert!(parse(&format!("gitGraph\n{bad}")).is_none(), "{bad:?}");
    }
    let mut history = String::from("gitGraph:");
    for n in 0..MAX_NODES {
        history.push_str(&format!("\ncommit id: {n}"));
    }
    assert!(parse(&history).is_some());
    assert!(parse(&format!("{history}\ncommit id: extra")).is_none());
    let switches = "\nswitch main".repeat(MAX_ROWS);
    assert!(parse(&format!("gitGraph\ncommit id: a{switches}")).is_none());
    let padding = " ".repeat(MAX_BYTES);
    assert!(parse(&format!("gitGraph\n{padding}commit id: a")).is_none());
    let long_id = "a".repeat(65);
    assert!(parse(&format!("gitGraph\ncommit id: {long_id}")).is_none());
}

#[test]
fn git_graph_uses_cell_width_and_preserves_independent_merge_ancestry() {
    let graph = diagram(
        "gitGraph:\ncommit id: 初\nbranch 変更\ncommit id: 修正\n\
                         switch main\nmerge 変更 id: 統合\nswitch 変更\ncommit id: 次\n\
                         checkout main\nmerge 変更 id: 再び",
    );
    let display = output(&graph, 100);
    assert!(display.contains("◆ main:統合 ← main:初 + 変更:修正"));
    assert!(display.contains("● 変更:次 ← 変更:修正"));
    let last = "◆ main:再び ← main:統合 + 変更:次 [HEAD]";
    assert!(display.ends_with(last), "{display}");
    let width = layout::cells(last);
    assert!(graph.fits(width, true));
    assert!(!graph.fits(width - 1, true));
    assert!(!graph.fits(100, false));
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

#[test]
fn timeline_groups_quoted_events_continuations_and_wide_periods() {
    let timeline = diagram("Timeline LR\ntitle Ship\nsection Build\n09:30 : 'Step: one' : O'Brien\n: \"Tests: green\"\n公開 : 👩‍🚀 e\u{301}tage\nLater");
    assert_eq!(
        timeline.text(),
        "Ship\nBuild\n09:30\nStep: one\nO'Brien\nTests: green\n公開\n👩‍🚀 e\u{301}tage\nLater"
    );
    let wide = output(&timeline, 56);
    assert!(
        wide.lines()
            .any(|row| row.contains("09:30") && row.contains("Step: one")),
        "{wide}"
    );
    assert!(wide.contains("公開") && wide.contains("👩‍🚀 e\u{301}tage"));
    for width in 0..=100 {
        let drawn = output(&timeline, width);
        assert_eq!(timeline.fits(width, true), width >= 6);
        assert!(!timeline.fits(width, false));
        if width >= 6 {
            assert!(
                drawn.contains("👩‍🚀") && drawn.contains("e\u{301}"),
                "{drawn}"
            );
            assert_eq!(drawn.matches('●').count(), 3);
        }
    }
}

#[test]
fn states_resolve_aliases_markers_notes_and_choices_through_cycles() {
    let state = diagram("stateDiagram-v2\ndirection LR\n[*] --> build_id\nbuild_id --> gate : check\nstate \"Compile\" as build_id\nstate gate <<choice>>\ngate --> [*] : passed\ngate --> build_id : retry\nnote right of gate: Decide");
    assert_eq!(state.nodes.len(), 4);
    assert_eq!(state.edges.len(), 4);
    for label in [
        "●",
        "Compile",
        "gate — Decide",
        "◎",
        "check",
        "passed",
        "retry",
    ] {
        assert!(state.text().contains(label), "{label}");
        assert!(output(&state, 100).contains(label), "{label}");
    }
    assert!(!state.text().contains("build_id"));
    assert!(output(&state, 100).contains('◇'));
    let nested = diagram("stateDiagram\n[*] --> Deploy\nstate Deploy {\n[*]-->Start\nStart: 準備\nnote left of Start\nRead docs\nTest\nend note\nStart --> [*]\n}\nDeploy --> [*]");
    assert!(nested.text().contains("Deploy › 準備 — Read docs · Test"));
    assert_eq!(nested.nodes[nested.edges[0].to].title(), "Deploy › ●");
    assert_eq!(nested.nodes[nested.edges[3].from].title(), "Deploy › ◎");
    for width in 0..=90 {
        output(&nested, width);
        output(&state, width);
    }
}

#[test]
fn timelines_and_states_reject_partial_or_ambiguous_input_atomically() {
    for invalid in [
        "timeline\nsection first",
        "timeline\ntitle Test\n: orphan",
        "timeline TD\nperiod : ok\nsection next\n: orphan",
        "timeline\none : ok : ",
        "timeline\none : \"unfinished",
        "timeline\none : ok\n: <img>",
        "timeline\none : [link](abc)",
        "timeline\none : ok\n: https://example.com",
        "timeline\none : one\n: x\u{202e}",
        "stateDiagram\nA --> B\nB -->",
        "stateDiagram\nA --> B : ",
        "stateDiagram-v2\nA --> B --> C",
        "stateDiagram-v2\nA --> B\nC : <i>",
        "stateDiagram\nstate \"Alias\" as a\nstate \"Conflict\" as a",
        "stateDiagram\nA --> B\nnote right of C: missing",
        "stateDiagram\nA --> B\nnote right of B\npartial",
        "stateDiagram\nstate A {\nA --> B\n}",
        "stateDiagram\nstate P {\nA --> B",
        "stateDiagram\nstate P {\nstate P {\nA --> B\n}\n}",
        "stateDiagram\nA --> B\nclick B callback",
    ] {
        assert!(parse(invalid).is_none(), "unexpected diagram {invalid}");
    }
    assert!(parse(&format!("timeline\nperiod{}", " : event".repeat(MAX_ROWS))).is_none());
}
