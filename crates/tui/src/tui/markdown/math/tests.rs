use super::*;
use crate::tui::{
    markdown::{inline_spans, render_markdown, search_text},
    theme::Theme,
};
use ratatui::style::Style;

fn lines(text: &str, width: usize) -> String {
    let rows = render_markdown(text, width, &Theme::default());
    for row in &rows {
        assert!(row.width() <= width, "row wider than {width}: {row}");
    }
    rows.into_iter()
        .map(|row| row.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn opening_formula_keeps_its_first_row_and_one_gap_before_prose() {
    let source = "```latex\nx^2\n```\n\nThat is the area.";
    for width in [24, 58, 100] {
        assert_eq!(lines(source, width), "│ x²\n\nThat is the area.");
    }
    assert_eq!(search_text(source, false), "x²\n\nThat is the area.");
    assert_eq!(search_text(source, true), source);
}

#[test]
fn terminal_math_agrees_with_visible_search_and_respects_source_mode() {
    let md = r"Mass $E=mc^2$, compare \(\alpha \le \frac{1}{2}\).

$$
\frac{a+b}{2}
$$

\[
x_i^2
\]

~~~latex
\sqrt{x}
~~~

Price $5 and $10, echo $HOME.";
    let visible = search_text(md, false);
    let rendered = lines(md, 70);
    for part in [
        "Mass E=mc², compare α ≤ ½.",
        "(a+b)⁄2",
        "xᵢ²",
        "√x",
        "Price $5 and $10, echo $HOME.",
    ] {
        assert!(rendered.contains(part), "{part} absent from {rendered}");
        assert!(visible.contains(part), "{part} absent from {visible}");
    }
    assert_eq!(search_text(md, true), md);
    assert!(!visible.contains("latex"));
    for width in 1..=18 {
        let narrow = lines(md, width);
        assert!(narrow.contains('α') && narrow.contains('½') && narrow.contains('√'));
    }
}

#[test]
fn inline_delimiters_do_not_rewrite_shell_expansions_prices_or_code() {
    for value in [
        r"$USER $PATH",
        r"export PATH=$HOME/bin:$PATH",
        r"echo $dir/$file",
        r"${HOME} and $PWD",
        r"echo $1 $2 and $10",
        r"\$35.00 and \$40.50",
        r"$12.99$ or $12$",
        "$ 3 + 4 $",
        r"$PATH$",
        r"\$x^2$",
        r"$x^2",
        r"\(x^2",
        r"$\unknown{secret}$",
        r"$x + \write18{ignored}$",
        r"$x_{i$",
    ] {
        assert_eq!(search_text(value, false), value, "{value}");
        assert_eq!(lines(value, 120), value, "{value}");
    }
    let input = "`$x^2$` and **$x^2$** and [cost](https://test.invalid/$a$)";
    let out = lines(input, 100);
    assert!(
        out.contains("$x^2$ and x² and cost (https://test.invalid/$a$)"),
        "{out}"
    );
    for message in [
        "~~~sh\necho $x^2$\n~~~",
        "~~~latex\nx^2",
        "~~~math\n\\notSupported{x^2}\n~~~",
    ] {
        assert!(lines(message, 60).contains("x^2"));
        assert!(search_text(message, false).contains("x^2"));
    }
}

#[test]
fn script_groups_symbols_and_radicals_render_without_running_any_macros() {
    for (input, expected) in [
        (r"\sum_{i=1}^n x_i^{n+1}", "∑ᵢ₌₁ⁿ xᵢⁿ⁺¹"),
        (r"\sqrt[3]{x + y}", "∛(x + y)"),
        (r"\frac{\sqrt{2}}{1+x}", "(√2)⁄(1+x)"),
        (r"{x+y}^2", "(x+y)²"),
        (r"\frac{x}{y}^2", "(x⁄y)²"),
        (r"\forall x \in \mathbb{R}, x^2 \geq 0", "∀ x ∈ ℝ, x² ≥ 0"),
        (r"\left(\frac{1}{4}\right) \times \pi", "(¼) × π"),
        (r"A_{row} \to B^{q}", "A_(row) → B^q"),
    ] {
        assert_eq!(
            formula(&input.chars().collect::<Vec<_>>()).as_deref(),
            Some(expected)
        );
    }
    let t = Theme::default();
    let spans = inline_spans("keep $a^2$ and $b_0$", Style::new(), &t);
    assert_eq!(
        spans
            .iter()
            .filter(|s| s.style.fg == Some(t.secondary))
            .count(),
        2
    );
    assert_eq!(lines("$$x^2$$", 70), "│ x²");
    assert!(lines(r"\[\alpha+\beta\]", 70).contains("α+β"));
    assert_eq!(search_text("~~~math\n\\gamma\n~~~", false), "γ");
}

#[test]
fn oversized_or_malformed_math_does_not_consume_following_markdown() {
    let large = "q".repeat(MAX_INPUT + 1);
    let nested = format!("{}x{}", "{".repeat(1000), "}".repeat(1000));
    let macros = r"\frac{1}{\frac{2}}";
    for input in [
        &large[..],
        &nested[..],
        macros,
        r"\sqrt[9]{1}",
        r"\input{remote}",
        r"\left",
        r"\frac",
        r"\up\u{0}",
    ] {
        assert!(formula(&input.chars().collect::<Vec<_>>()).is_none());
    }
    for raw in [
        format!("$$\n{large}\n$$"),
        format!("$$\n{nested}\n$$"),
        "\\[\nmissing close".to_owned(),
    ] {
        let message = format!("{raw}\n\n# **after** $x_5$");
        let visible = search_text(&message, false);
        assert!(visible.contains("after x₅"), "{visible}");
        assert!(lines(&message, 28).contains("after x₅"));
    }
}

#[test]
fn matrices_preserve_delimiters_and_row_order_inline_and_in_find() {
    for (name, left, right) in [
        ("matrix", "", ""),
        ("smallmatrix", "", ""),
        ("pmatrix", "(", ")"),
        ("bmatrix", "[", "]"),
        ("Bmatrix", "{", "}"),
        ("vmatrix", "│", "│"),
        ("Vmatrix", "║", "║"),
    ] {
        let md = format!(r"Use $\begin{{{name}}}a&b\\c&d\end{{{name}}}$ here.");
        let shown = format!("Use {left}a, b; c, d{right} here.");
        assert_eq!(lines(&md, 70), shown);
        assert_eq!(search_text(&md, false), shown);
        assert_eq!(search_text(&md, true), md);
    }
    let nested = r"\(\left[\begin{matrix}x^2&\begin{pmatrix}a\\b\end{pmatrix}\end{matrix}\right]\)";
    assert_eq!(lines(nested, 70), "[x², (a; b)]");
    let nested = r"$\begin{pmatrix}\begin{matrix}a&b\end{matrix}&c\end{pmatrix}$";
    assert_eq!(lines(nested, 70), "((a, b), c)");
    assert_eq!(lines(r"$\begin{matrix}a&b\end{matrix}^2$", 70), "(a, b)²");
}

#[test]
fn display_matrices_wrap_without_losing_unicode_cells_or_scripts() {
    let body = r"M=\begin{bmatrix}
        \frac{1}{2} & x_i^2 \\
        \sqrt{y} & \text{東京} \\
        \end{bmatrix}";
    let shown = "M=[½, xᵢ²; √y, 東京]";
    for (open, close) in [("$$", "$$"), (r"\[", r"\]"), ("~~~latex", "~~~")] {
        let md = format!("{open}\n{body}\n{close}");
        assert_eq!(search_text(&md, false), shown);
        assert_eq!(search_text(&md, true), md);
        assert_eq!(lines(&md, 45), format!("│ {shown}"));
        for width in 2..=28 {
            let compact = lines(&md, width).replace(['│', ' ', '\n'], "");
            assert_eq!(compact, shown.replace(' ', ""), "width {width}");
        }
    }
}

#[test]
fn equations_distinguish_alignment_points_from_matrix_columns() {
    for (input, expected) in [
        (
            r"\begin{aligned}x &= 1 \\ y &= 2\end{aligned}",
            "x = 1; y = 2",
        ),
        (r"\begin{align}x&=1 & y&=2\end{align}", "x = 1, y = 2"),
        (
            r"\begin{align}x&=-1\\y&=\sqrt{2}\end{align}",
            "x = -1; y = √2",
        ),
        (r"\begin{align*}a&=b+c\\ &=d\end{align*}", "a = b+c; = d"),
        (r"\begin{gather}x^2\\y_i\end{gather}", "x²; yᵢ"),
        (r"\begin{gather*}\alpha\\\beta\end{gather*}", "α; β"),
        (r"\begin{gathered}x=1\\y=2\end{gathered}", "x=1; y=2"),
        (
            r"f(x)=\begin{cases}x & x \ge 0 \\ -x & x < 0\end{cases}",
            "f(x)={x, x ≥ 0; -x, x < 0",
        ),
    ] {
        let md = format!("$${input}$$");
        assert_eq!(lines(&md, 70), format!("│ {expected}"));
        assert_eq!(search_text(&md, false), expected);
        for width in 1..=10 {
            let compact = lines(&md, width).replace(['│', ' ', '\n'], "");
            assert_eq!(compact, expected.replace(' ', ""), "width {width}");
        }
    }
}

#[test]
fn invalid_environments_and_misplaced_ampersands_stay_literal() {
    for input in [
        r"a&b",
        r"x^&",
        r"\frac&1",
        r"\text{A&B}",
        r"\begin{unknown}x\end{unknown}",
        r"\end{matrix}",
        r"\begin{matrix}\end{matrix}",
        r"\begin{matrix}a&b\end{pmatrix}",
        r"\begin{matrix}a&b\\c\end{matrix}",
        r"\begin{matrix}a&&b\end{matrix}",
        r"\begin{matrix}a&\end{matrix}",
        r"\begin{matrix}a\\[3pt]b\end{matrix}",
        r"\begin{matrix}a&\unsupported{x}\end{matrix}",
        r"\begin{matrix}\frac{1&2}{x}\end{matrix}",
        r"\begin{matrix}a\end{matrix}&b",
        r"\begin{cases}1&2&3\end{cases}",
        r"\begin{aligned}x&\end{aligned}",
        r"\begin{gather}x&=2\end{gather}",
    ] {
        assert!(
            formula(&input.chars().collect::<Vec<_>>()).is_none(),
            "{input}"
        );
        let md = format!("${input}$");
        assert_eq!(search_text(&md, false), md);
        assert_eq!(lines(&md, 100), md);
    }
}

#[test]
fn streamed_environment_requires_a_matching_end_and_never_consumes_prose() {
    use crate::tui::markdown::search_projection;

    let body = r"\begin{bmatrix}α&x^2\\y&z\end{bmatrix}";
    for (end, _) in body.char_indices() {
        let prefix = &body[..end];
        let mut source = prefix.split('\n');
        assert!(display("~~~math", &mut source, true).is_none(), "{prefix}");
        assert_eq!(source.next(), Some(prefix));
    }
    let live = format!("~~~math\n{body}");
    let shown = "[α, x²; y, z]";
    assert_eq!(search_projection(&live, false, true, 40), shown);
    assert!(search_projection(&live, false, false, 40).contains(body));
    let closed = format!("{live}\n~~~");
    assert_eq!(search_projection(&closed, false, false, 40), shown);
    let broken = format!("{live} &\n~~~\n\n# Next $x^2$");
    let visible = search_projection(&broken, false, true, 40);
    assert!(visible.contains(body) && visible.ends_with("Next x²"));
    assert_eq!(search_text(&broken, true), broken);
}

#[test]
fn matrix_dimensions_and_nested_environments_are_bounded() {
    let parse = |body: &str| {
        let tex = format!(r"\begin{{matrix}}{body}\end{{matrix}}");
        formula(&tex.chars().collect::<Vec<_>>())
    };
    for separator in ["&", r"\\"] {
        assert!(parse(&["a"; 24].join(separator)).is_some());
        assert!(parse(&["a"; 25].join(separator)).is_none());
    }
    let deep = format!(
        "{}x{}",
        r"\begin{pmatrix}".repeat(20),
        r"\end{pmatrix}".repeat(20)
    );
    assert!(parse(&deep).is_none());
}
