//! A small, non-evaluating TeX projection for terminal text. Recognize only
//! complete, bounded expressions. Unsupported macros, malformed groups and
//! unfinished answers fall back to ordinary Markdown, preserving the source.
use super::{fence_closing, fence_open};
use std::str::Split;

mod environments;
#[cfg(test)]
mod tests;

const MAX_INPUT: usize = 2048;
const MAX_OUTPUT: usize = MAX_INPUT * 4;
const MAX_LINES: usize = 24;
const MAX_DEPTH: u8 = 14;
const MAX_INLINE: usize = 384;

fn escaped(chars: &[char], at: usize) -> bool {
    chars[..at].iter().rev().take_while(|&&c| c == '\\').count() % 2 != 0
}

pub(super) fn inline(chars: &[char], at: usize) -> Option<(usize, String)> {
    let (left, right): (&[char], &[char]) = match chars.get(at..)? {
        ['$', '$', ..] => (&['$', '$'], &['$', '$']),
        ['$', ..] => (&['$'], &['$']),
        ['\\', '(', ..] => (&['\\', '('], &['\\', ')']),
        ['\\', '[', ..] => (&['\\', '['], &['\\', ']']),
        _ => return None,
    };
    if escaped(chars, at) || (chars[at] == '$' && at > 0 && chars[at - 1] == '$') {
        return None;
    }
    let start = at + left.len();
    let bound = chars
        .len()
        .min(start.saturating_add(MAX_INLINE + right.len()));
    let off = chars[start..bound]
        .windows(right.len())
        .position(|pair| pair == right)?;
    let end = start + off;
    let next = end + right.len();
    if off == 0 || escaped(chars, end) {
        return None;
    }
    let content = &chars[start..end];
    if left.len() == 1 {
        // Currency, shell variables and positional arguments should survive.
        if chars[start].is_whitespace()
            || chars[end - 1].is_whitespace()
            || chars
                .get(next)
                .is_some_and(|c| c.is_alphanumeric() || matches!(*c, '$' | '_'))
            || content
                .iter()
                .all(|c| c.is_ascii_digit() || "., ".contains(*c))
            || (content.len() > 1
                && content
                    .iter()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_'))
            || content
                .windows(2)
                .any(|w| w[0].is_alphanumeric() && w[1].is_whitespace())
                && content
                    .iter()
                    .all(|c| c.is_alphanumeric() || c.is_whitespace())
        {
            return None;
        }
    }
    Some((next, formula(content)?))
}

pub(super) fn display<'a>(line: &str, lines: &mut Split<'a, char>, live: bool) -> Option<String> {
    let trimmed = line.trim_end();
    let (close, fence) = if trimmed.starts_with("$$") || trimmed.starts_with("\\[") {
        let end = if trimmed.starts_with("$$") {
            "$$"
        } else {
            "\\]"
        };
        if trimmed.len() > 2 {
            let body = trimmed[2..].strip_suffix(end)?;
            if body.len() > MAX_INPUT {
                return None;
            }
            return formula(&body.chars().collect::<Vec<_>>());
        }
        (end.to_owned(), false)
    } else {
        let (marker, kind) = fence_open(trimmed)?;
        if !matches!(kind.as_deref(), Some("math" | "tex" | "latex")) {
            return None;
        }
        (marker, true)
    };
    // Speculative lookahead. An active answer may temporarily lack only
    // its closing fence. Never consume an unsupported or partial update.
    let mut probe = lines.clone();
    let mut body = String::new();
    let mut can_preview = live
        && fence
        && ["math", "latex", "tex"]
            .iter()
            .any(|name| trimmed[close.len()..].trim().eq_ignore_ascii_case(name));
    let mut bytes = line.len();
    for _ in 0..=MAX_LINES {
        let raw = probe.next();
        if can_preview && (raw.is_none() || (raw == Some("") && probe.clone().next().is_none())) {
            let rendered = live_formula(&body)?;
            *lines = probe;
            return Some(rendered);
        }
        let raw = raw?;
        bytes = bytes.saturating_add(raw.len()).saturating_add(1);
        can_preview &= bytes <= MAX_INPUT;
        let row = raw.trim();
        if if fence {
            fence_closing(row, &close)
        } else {
            row == close
        } {
            let rendered = formula(&body.chars().collect::<Vec<_>>())?;
            *lines = probe;
            return Some(rendered);
        }
        if body.len() + row.len() + 1 > MAX_INPUT || row.is_empty() {
            return None;
        }
        if !body.is_empty() {
            body.push(' ');
        }
        body.push_str(row);
    }
    None
}

/// A fence can still receive more bytes. Avoid flashing a partial
/// expression while a group, operand, control word or closer is arriving.
fn live_formula(body: &str) -> Option<String> {
    if body.contains('~') {
        return None;
    }
    let rendered = formula(&body.chars().collect::<Vec<_>>())?;
    let last = rendered.chars().next_back()?;
    if rendered == body || !(last.is_alphanumeric() || matches!(last, ')' | ']' | '∞')) {
        return None;
    }
    let mut pending = Vec::new();
    for ch in rendered.chars() {
        match ch {
            '(' => pending.push(')'),
            '[' => pending.push(']'),
            ')' | ']' if pending.pop() != Some(ch) => return None,
            _ => {}
        }
    }
    pending.is_empty().then_some(rendered)
}

fn formula(chars: &[char]) -> Option<String> {
    if chars.is_empty()
        || chars.len() > MAX_INPUT
        || chars.iter().any(|&c| {
            crate::tui::palette::unsafe_character(c) || matches!(c, '$' | '`' | '%' | '#')
        })
    {
        return None;
    }
    let mut parser = Parser { chars, index: 0 };
    let result = parser.parts(0, Stop::Input)?;
    let text = result.trim();
    (parser.index == chars.len() && !text.is_empty()).then(|| text.to_owned())
}

struct Parser<'a> {
    chars: &'a [char],
    index: usize,
}

#[derive(PartialEq, Eq)]
enum Stop {
    Input,
    Group,
    Cell,
}

impl Parser<'_> {
    fn take(&mut self) -> Option<char> {
        let ch = *self.chars.get(self.index)?;
        self.index += 1;
        Some(ch)
    }

    fn spaces(&mut self) {
        while self
            .chars
            .get(self.index)
            .is_some_and(|c| c.is_whitespace())
        {
            self.index += 1;
        }
    }

    fn parts(&mut self, depth: u8, stop: Stop) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut out = String::new();
        while let Some(&ch) = self.chars.get(self.index) {
            if stop == Stop::Cell && self.at_cell_boundary() {
                return Some(out);
            }
            self.index += 1;
            match ch {
                '}' if stop == Stop::Group => return (!out.is_empty()).then_some(out),
                '}' | '&' => return None,
                '{' => {
                    let inner = self.parts(depth + 1, Stop::Group)?;
                    // TeX groups are invisible. Keep grouping explicit in
                    // linear text so {x+y}^2 never reads as x+y².
                    out.push_str(&operand(&inner));
                }
                '\\' => out.push_str(&self.control(depth + 1, stop == Stop::Cell)?),
                '^' | '_' => {
                    if out.trim_end().is_empty() {
                        return None;
                    }
                    let argument = self.argument(depth + 1)?;
                    out.push_str(&script(ch, &argument));
                }
                c if c.is_whitespace() => {
                    self.spaces();
                    out.push(' ');
                }
                _ => out.push(ch),
            }
            if out.len() > MAX_OUTPUT {
                return None;
            }
        }
        (stop == Stop::Input).then_some(out)
    }

    fn argument(&mut self, depth: u8) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.spaces();
        match self.take()? {
            '{' => self.parts(depth, Stop::Group),
            '\\' => self.control(depth + 1, false),
            '^' | '_' | '}' | '&' => None,
            c => Some(c.to_string()),
        }
    }

    fn control(&mut self, depth: u8, in_cell: bool) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let start = self.index;
        while self
            .chars
            .get(self.index)
            .is_some_and(char::is_ascii_alphabetic)
        {
            self.index += 1;
        }
        if start == self.index {
            return match self.take()? {
                ch @ ('{' | '}' | '_' | '|') => Some(ch.to_string()),
                ' ' | ',' | ':' | ';' => Some(" ".into()),
                '!' => Some(String::new()),
                _ => None,
            };
        }
        let name: String = self.chars[start..self.index].iter().collect();
        let symbol = match name.as_str() {
            "begin" => return self.environment(depth, in_cell),
            "frac" | "tfrac" | "dfrac" => {
                let a = self.argument(depth)?;
                let b = self.argument(depth)?;
                let value = fraction(&a, &b);
                return Some(if matches!(self.chars.get(self.index), Some('^' | '_')) {
                    operand(&value)
                } else {
                    value
                });
            }
            "sqrt" => {
                self.spaces();
                let mut prefix = "√";
                if self.chars.get(self.index) == Some(&'[') {
                    self.index += 1;
                    prefix = match self.take()? {
                        '2' => "√",
                        '3' => "∛",
                        '4' => "∜",
                        _ => return None,
                    };
                    if self.take()? != ']' {
                        return None;
                    }
                }
                return Some(format!("{}{}", prefix, operand(&self.argument(depth)?)));
            }
            "left" | "right" => {
                self.spaces();
                if !self
                    .chars
                    .get(self.index)
                    .is_some_and(|c| "()[]|\\".contains(*c))
                {
                    return None;
                }
                ""
            }
            "operatorname" | "mathrm" | "text" | "mathbf" | "mathit" => {
                self.spaces();
                if self.take()? != '{' {
                    return None;
                }
                return self.parts(depth, Stop::Group);
            }
            "mathbb" => match self.argument(depth)?.as_str() {
                "R" => "ℝ",
                "N" => "ℕ",
                "Z" => "ℤ",
                "Q" => "ℚ",
                "C" => "ℂ",
                "P" => "ℙ",
                "F" => "𝔽",
                _ => return None,
            },
            _ => symbol(&name)?,
        };
        Some(symbol.to_owned())
    }
}

fn operand(value: &str) -> String {
    if value.chars().count() == 1 || value.chars().all(|c| c.is_ascii_digit()) {
        value.to_owned()
    } else {
        format!("({value})")
    }
}

fn fraction(a: &str, b: &str) -> String {
    match (a, b) {
        ("1", "2") => "½".into(),
        ("1", "3") => "⅓".into(),
        ("2", "3") => "⅔".into(),
        ("1", "4") => "¼".into(),
        ("3", "4") => "¾".into(),
        ("1", "5") => "⅕".into(),
        ("2", "5") => "⅖".into(),
        ("3", "5") => "⅗".into(),
        ("4", "5") => "⅘".into(),
        ("1", "8") => "⅛".into(),
        ("3", "8") => "⅜".into(),
        ("5", "8") => "⅝".into(),
        ("7", "8") => "⅞".into(),
        _ => format!("{}⁄{}", operand(a), operand(b)),
    }
}

fn script(op: char, body: &str) -> String {
    let (chars, glyphs) = if op == '^' {
        (
            "0123456789+-=()abcdefghijklmnoprstuvwxyz",
            "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻ",
        )
    } else {
        (
            "0123456789+-=()aehijklmnoprstuvx",
            "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓ",
        )
    };
    let mut out = String::new();
    for ch in body.chars() {
        let Some(glyph) = chars.find(ch).and_then(|i| glyphs.chars().nth(i)) else {
            return format!("{op}{}", operand(body));
        };
        out.push(glyph);
    }
    out
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "ast" => "∗",
        "circ" => "∘",
        "bullet" => "•",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "propto" => "∝",
        "sim" => "∼",
        "ll" => "≪",
        "gg" => "≫",
        "parallel" => "∥",
        "perp" => "⊥",
        "cong" => "≅",
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "mapsto" => "↦",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "infty" => "∞",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "emptyset" | "varnothing" => "∅",
        "setminus" => "∖",
        "forall" => "∀",
        "exists" => "∃",
        "lor" | "vee" => "∨",
        "land" | "wedge" => "∧",
        "neg" | "lnot" => "¬",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "therefore" => "∴",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "vert" | "lvert" | "rvert" => "|",
        "Vert" => "‖",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "arctan" => "arctan",
        "min" => "min",
        "max" => "max",
        "lim" => "lim",
        "sup" => "sup",
        "inf" => "inf",
        "det" => "det",
        "mod" => "mod",
        "quad" => "  ",
        "qquad" => "    ",
        "displaystyle" | "textstyle" => "",
        _ => return None,
    })
}
