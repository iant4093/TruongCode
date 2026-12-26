use super::*;
use crate::tui::markdown::{render_markdown, sanitize, search_text, Theme};

fn shown(text: &str) -> String {
    render_markdown(text, 120, &Theme::default())
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn reference_links_fold_label_case_and_spaces_but_keep_exact_names_and_destinations() {
    let text="[CAFÉ   A]: <https://example.com/A?q=1&next=2>\r\n\n[First][café a] and [café A][] and [Café a].\n\n[cafe]: https://example.com/other";
    let url = "https://example.com/A?q=1&next=2";
    let rows = shown(text);
    assert!(rows.contains(&format!("and Café a\n({url}).")), "{rows}");
    let view = rows.replace('\n', " ");
    let expected = format!("First ({url}) and café A ({url}) and Café a ({url}).");
    assert!(view.contains(&expected), "{view}");
    assert!(view.contains("[cafe]: https://example.com/other"));
    assert_eq!(view.matches(url).count(), 3);
    let find = search_text(text, false);
    assert!(find.contains(&expected));
    assert!(!find.contains("CAFÉ   A"));
    assert_eq!(search_text(text, true), sanitize(text));
    assert_eq!(key("ΚΣ Straße"), key("κς STRASSE"));
    assert_ne!(key("i"), key("ı"));
    assert_ne!(key("i"), key("İ"));
}

#[test]
fn reference_links_leave_code_images_escapes_math_and_existing_links_alone() {
    let body = r#"`[x][r]` and [visible][r]
``[y][r]``
\[z][r]
![icon][r]
[r](https://example.com/first)
[unknown][elsewhere]
    [verbatim][r]
~~~txt
[stored][r]
[r]: https://example.com/inside
~~~
$$
[math][r]
$$

[r]: https://example.com/last"#;
    let mapped = resolve(body).unwrap();
    assert_eq!(
        mapped,
        body.replace("[visible][r]", "[visible](https://example.com/last)")
            .replace("[r]: https://example.com/last", "")
    );
    let view = shown(body);
    assert_eq!(view.matches("https://example.com/last").count(), 1);
    for literal in [
        "[x][r]",
        "[y][r]",
        "[z][r]",
        "![icon][r]",
        "[unknown][elsewhere]",
        "[verbatim][r]",
        "[stored][r]",
        "[r]: https://example.com/inside",
    ] {
        assert!(view.contains(literal), "{literal} missing from {view}");
    }
}

#[test]
fn reference_links_leave_ambiguous_incomplete_or_untrusted_input_literal() {
    for raw in [
        "[R]: https://one.example\n[r]: https://two.example",
        "[ẞ]: https://one.example\n[SS]: https://two.example\n[r]: https://valid.example",
        "[r]: https://one.example\n[r]: https://two.example/$name",
        "[r]: https://",
        "[r]: https://test.invalid/a(b",
        "[r]: https://test.invalid/a|b",
        "[r]: javascript:alert",
        "[r]: file:///tmp/local",
        "[r]: https://person@host.test",
        "[r]: https://example.com/ extra",
        "[r]: https://example.com/\u{202e}x",
        "[r]: https://e\u{1b}xample.com",
        "[r]: https://example.com/\u{9b}31m",
        "[r]: https://example.com\n`open code",
        "```\n[r]: https://example.com",
    ] {
        let text = format!("[show][r]\n\n{raw}");
        let view = shown(&text);
        assert!(view.contains("[show][r]"), "{view}");
        assert!(view.contains("[r]:"), "{view}");
        assert!(!view.chars().any(|ch| ch.is_control() && ch != '\n'));
        assert!(search_text(&text, false).contains("[show][r]"));
    }
    for raw in [
        "[[nested]][r]",
        "![image][r]",
        "[r][unknown]",
        "[broken][r",
        "`[r]`",
        "\\[r]",
    ] {
        let text = format!("{raw}\n\n[r]: https://example.com");
        assert_eq!(resolve(&text), None);
    }
}

#[test]
fn reference_links_bound_work_and_never_apply_a_partial_expansion() {
    let url = "https://example.com/";
    for body in [
        format!("{}\n\n[r]: {url}", "[r] ".repeat(MAX_LINKS + 1)),
        format!("{}\n\n[r]: {url}{}", "[r] ".repeat(64), "x".repeat(1100)),
        format!("[r]\n\n[r]: {url}{}", "x".repeat(MAX_URL)),
        format!("[r]\n\n[r]: {url}\n{}", "x".repeat(MAX_MESSAGE)),
        format!(
            "[r]\n\n[r]: {url}\n{}",
            "[x]".repeat(MAX_CANDIDATES * 2 + 2)
        ),
        format!("[r]\n\n[r]: {url}\n[{}]: {url}", "x".repeat(MAX_LABEL + 1)),
        format!(
            "[r]\n\n[r]: {url}\n{}",
            (0..MAX_DEFINITIONS)
                .map(|n| format!("[{n}]: {url}\n"))
                .collect::<String>()
        ),
    ] {
        assert_eq!(resolve(&body), None);
        assert!(search_text(&body, false).contains("[r]: "));
    }
    let valid = format!("{}\n\n[r]: {url}", "[r] ".repeat(MAX_LINKS));
    assert_eq!(resolve(&valid).unwrap().matches(url).count(), MAX_LINKS);
}
