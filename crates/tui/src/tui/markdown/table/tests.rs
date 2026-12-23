use super::*;
use crate::tui::markdown::{render_markdown, search_text};

fn visible(doc: &str, width: usize) -> Vec<String> {
    render_markdown(doc, width, &Theme::default())
        .into_iter()
        .map(|l| l.to_string())
        .collect()
}

#[test]
fn markdown_tables_align_styled_unicode_and_leave_the_source_exact() {
    let text = "Name | Score | Model\n:--- | ---: | :---:\n**京都** | 7 | `A|B`\nx\\|y | 23 | c";
    let theme = Theme::default();
    let lines = render_markdown(text, 80, &theme);
    assert_eq!(
        lines.iter().map(Line::to_string).collect::<Vec<_>>(),
        [
            "┌──────┬───────┬───────┐",
            "│ Name │ Score │ Model │",
            "├──────┼───────┼───────┤",
            "│ 京都 │     7 │  A|B  │",
            "├──────┼───────┼───────┤",
            "│ x|y  │    23 │   c   │",
            "└──────┴───────┴───────┘",
        ]
    );
    assert!(lines.iter().all(|l| l.width() == lines[0].width()));
    let span = |value| {
        lines
            .iter()
            .flat_map(|l| &l.spans)
            .find(|s| s.content == value)
            .unwrap()
    };
    assert!(span("京都").style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(span("A|B").style.bg, Some(theme.inline_code_bg));
    assert_eq!(
        search_text(text, false),
        "Name\nScore\nModel\n京都\n7\nA|B\nx|y\n23\nc"
    );
    assert_eq!(search_text(text, true), text);
    assert_eq!(
        cells(r"| a\\|b | c\\\|d |").unwrap(),
        [r"a\\", "b", r"c\\|d"]
    );
}

#[test]
fn markdown_tables_keep_incomplete_rows_visible_and_ignore_fences() {
    let head = "| Left | Right |\n| :--- | ---: |\n| ok | done |";
    for unfinished in ["| incomplete", "| open | `half |", "more | than | expected"] {
        let doc = format!("{head}\n{unfinished}");
        let rows = visible(&doc, 80);
        assert!(rows[0].starts_with('┌'));
        assert_eq!(rows.last().unwrap(), unfinished);
        assert!(search_text(&doc, false).ends_with(unfinished));
    }
    let fenced = format!("```txt inaccessible\n{head}\n```");
    assert!(visible(&fenced, 80)
        .iter()
        .any(|l| l.contains("| :--- | ---: |")));
    let found = search_text(&fenced, false);
    assert!(found.contains("| :--- | ---: |") && !found.contains("inaccessible"));
    // A following fence may have exactly as many pipes as a valid row.
    // Its metadata must never get treated as ordinary cell text.
    for marker in ["~~~", "```"] {
        let document = format!("{head}\n{marker}txt | SECRET_METADATA\ncode | literal\n{marker}");
        let shown = search_text(&document, false);
        assert!(shown.contains("code | literal") && !shown.contains("SECRET_METADATA"));
        assert!(visible(&document, 80)
            .iter()
            .all(|l| !l.contains("SECRET_METADATA")));
    }
    for invalid in [
        "a | b\n:---: | nope",
        "a | b\n--- | --: | ---",
        "only \\| literal\n--- | ---",
        "# Heading | markdown\n--- | ---",
        "- list | item\n--- | ---",
        "| | |\n|---|---|",
        "name | value\n----",
    ] {
        assert!(
            !visible(invalid, 48).iter().any(|l| l.starts_with('┌')),
            "{invalid}"
        );
    }
}

#[test]
fn markdown_tables_wrap_losslessly_or_stack_without_splitting_graphemes() {
    let doc="| identifier | sequence |\n|--|--|\n| **cafe\u{301}**_longword | α👩‍💻123456789 |\n| other | 終了 |";
    let theme = Theme::default();
    let expected = search_text(doc, false).replace('\n', "");
    for width in [1, 2, 5, 6, 9, 15, 17, 20, 26, 100] {
        let lines = render_markdown(doc, width, &theme);
        assert!(
            lines.iter().all(|line| line.width() <= width.max(2)),
            "{width} {lines:?}"
        );
        let mut projected = String::new();
        visit(&lines, 0, &theme, |_, _, span| {
            projected.push_str(&span.content);
            true
        });
        assert_eq!(projected, expected, "{width}");
        for glyph in ["e\u{301}", "👩‍💻"] {
            assert!(
                lines.iter().any(|line| line.to_string().contains(glyph)),
                "{width}"
            );
        }
    }
    let narrow = visible(doc, 15);
    assert_eq!(&narrow[..2], ["1 · identifier", "2 · sequence"]);
    assert!(narrow.iter().any(|line| line == "2 · 終了"));
    assert!(visible(doc, 17)[0].starts_with('┌'));
}

#[test]
fn markdown_tables_bound_parse_and_expansion_without_discarding_input() {
    let wide = format!(
        "|{}\n|{}\nkeep",
        "header|".repeat(MAX_COLUMNS + 1),
        "---|".repeat(MAX_COLUMNS + 1)
    );
    assert_eq!(search_text(&wide, false), wide);
    let too_large = format!("A|B\n---|---\n{}|end", "x".repeat(MAX_CELL + 1));
    assert!(search_text(&too_large, false).ends_with("|end"));
    let rows = format!("a | b\n--|--\n{}last|remain", "ok|here\n".repeat(MAX_ROWS));
    assert!(search_text(&rows, false).ends_with("ok|here\nlast|remain"));
    let oversize = format!(
        "alpha | bravo\n---|---\n{}",
        "ok|here\n".replace("ok", &"a".repeat(MAX_CELL)).repeat(18)
    );
    let mut source = oversize.split('\n');
    let table = parse(source.next().unwrap(), &mut source, &Theme::default()).unwrap();
    assert_eq!(table.rows.len(), 16);
    assert_eq!(source.count(), 4);
    let rendered = table.render(17, &Theme::default());
    assert_eq!(rendered[0].to_string(), "1 · alpha");
    assert_eq!(
        rendered
            .iter()
            .filter(|l| l.to_string() == "2 · here")
            .count(),
        15
    );
}
