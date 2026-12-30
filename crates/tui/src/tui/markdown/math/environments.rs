//! Keep rows distinct in the same text projection used for wrapping and Find.
//! Only a cell's own separators terminate it. Nested groups and environments
//! go through the ordinary formula parser with its existing depth limit.
use super::{operand, Parser, Stop, MAX_LINES, MAX_OUTPUT};

const MAX_COLUMNS: usize = 24;
const END: &[char] = &['\\', 'e', 'n', 'd'];

#[derive(PartialEq, Eq)]
enum Kind {
    Matrix,
    Cases,
    Aligned,
    Gathered,
}

impl Parser<'_> {
    pub(super) fn at_cell_boundary(&self) -> bool {
        let rest = &self.chars[self.index..];
        matches!(rest, ['&', ..] | ['\\', '\\', ..]) || rest.starts_with(END)
    }

    fn environment_name(&mut self) -> Option<String> {
        self.spaces();
        if self.take()? != '{' {
            return None;
        }
        let start = self.index;
        let n = self.chars[start..].iter().position(|&ch| ch == '}')?;
        self.index += n + 1;
        Some(self.chars[start..start + n].iter().collect())
    }

    pub(super) fn environment(&mut self, depth: u8, in_cell: bool) -> Option<String> {
        let name = self.environment_name()?;
        let (kind, left, right) = match name.as_str() {
            "matrix" | "smallmatrix" => (Kind::Matrix, "", ""),
            "pmatrix" => (Kind::Matrix, "(", ")"),
            "bmatrix" => (Kind::Matrix, "[", "]"),
            "Bmatrix" => (Kind::Matrix, "{", "}"),
            "vmatrix" => (Kind::Matrix, "│", "│"),
            "Vmatrix" => (Kind::Matrix, "║", "║"),
            "cases" => (Kind::Cases, "{", ""),
            "align" | "align*" | "aligned" => (Kind::Aligned, "", ""),
            "gather" | "gather*" | "gathered" => (Kind::Gathered, "", ""),
            _ => return None,
        };
        let mut out = left.to_owned();
        let mut width = None;
        for row in 0..MAX_LINES {
            let cells = self.cells(depth)?;
            match kind {
                Kind::Matrix if *width.get_or_insert(cells.len()) != cells.len() => return None,
                Kind::Cases if cells.len() > 2 => return None,
                Kind::Gathered if cells.len() != 1 => return None,
                _ => {}
            }
            if row != 0 {
                out.push_str("; ");
            }
            if kind == Kind::Aligned {
                aligned(&cells, &mut out)?;
            } else {
                for (column, cell) in cells.iter().enumerate() {
                    if cell.trim().is_empty() {
                        return None;
                    }
                    if column != 0 {
                        out.push_str(", ");
                    }
                    out.push_str(cell.trim());
                }
            }
            if out.len() > MAX_OUTPUT {
                return None;
            }
            if self.chars[self.index..].starts_with(&['\\', '\\']) {
                self.index += 2;
                self.spaces();
                // A final row break is valid. Optional TeX row spacing is
                // unsupported and must not be mistaken for a matrix entry.
                if matches!(self.chars.get(self.index), Some('[' | '*')) {
                    return None;
                }
            }
            if !self.chars[self.index..].starts_with(END) {
                continue;
            }
            self.index += END.len();
            if self.environment_name()? != name {
                return None;
            }
            out.push_str(right);
            // Bare environments need grouping when nested in another row
            // or when a script would otherwise appear to affect one cell.
            if left.is_empty() && (in_cell || matches!(self.chars.get(self.index), Some('^' | '_')))
            {
                return Some(operand(&out));
            }
            return Some(out);
        }
        None
    }

    fn cells(&mut self, depth: u8) -> Option<Vec<String>> {
        let mut cells = Vec::new();
        for _ in 0..MAX_COLUMNS {
            cells.push(self.parts(depth, Stop::Cell)?);
            if self.chars.get(self.index) != Some(&'&') {
                return Some(cells);
            }
            self.index += 1;
        }
        None
    }
}

fn aligned(cells: &[String], out: &mut String) -> Option<()> {
    for (index, pair) in cells.chunks(2).enumerate() {
        let left = pair[0].trim();
        let right = pair.get(1).map(|s| s.trim());
        if right == Some("") || (left.is_empty() && right.is_none()) {
            return None;
        }
        if index != 0 {
            out.push_str(", ");
        }
        out.push_str(left);
        if let Some(value) = right {
            if !left.is_empty() {
                out.push(' ');
            }
            // The common x&=1 spelling aligns on the relation itself.
            let mut chars = value.chars();
            let first = chars.next()?;
            out.push(first);
            if "=≈≡≤≥≠<>".contains(first)
                && chars
                    .as_str()
                    .starts_with(|c: char| !c.is_whitespace() && !"=<>".contains(c))
            {
                out.push(' ');
            }
            out.push_str(chars.as_str());
        }
    }
    Some(())
}
