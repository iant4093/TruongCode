//! Sheet cells use stored values only. There is no calculation or external
//! data resolution. Bound sparse indices before growing any row or column.
use super::{
    append,
    xml::{walk, Element, Token},
    Budget, OfficeBlock, OfficeSection, Package, MAX_CELL, MAX_CELLS, MAX_COLUMNS, MAX_ROWS,
};

const SHARED: &str = "xl/sharedStrings.xml";

#[derive(Default)]
pub(super) struct Value {
    text: String,
    clipped: bool,
}

impl Value {
    fn push(&mut self, value: &str) {
        if !self.clipped {
            self.clipped = append(&mut self.text, value, MAX_CELL);
        }
    }
}

fn rich_text(parents: &[String]) -> bool {
    parents.last().is_some_and(|name| name == "t") && !parents.iter().any(|name| name == "rPh")
}

pub(super) fn shared(package: &mut Package<'_>) -> Option<Vec<Value>> {
    if !package.has(SHARED) {
        return Some(Vec::new());
    }
    let mut values = Vec::new();
    let mut value: Option<Value> = None;
    walk(&package.xml(SHARED)?, "sst", |parents, token| {
        match token {
            Token::Open(tag) if tag.name == "si" && parents.len() == 1 => {
                if values.len() >= 100_000 {
                    return None;
                }
                value = Some(Value::default());
            }
            Token::Text(text) if rich_text(parents) => {
                if let Some(value) = value.as_mut() {
                    value.push(text);
                }
            }
            Token::Close("si") if parents.len() == 1 => values.push(value.take()?),
            _ => {}
        }
        Some(())
    })?;
    Some(values)
}

fn integer(value: &str) -> Option<usize> {
    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse::<usize>().ok().filter(|n| *n != 0)
}

fn column(reference: &str, row: usize) -> Option<usize> {
    let split = reference.find(|c: char| c.is_ascii_digit())?;
    let (letters, number) = reference.split_at(split);
    if !(1..=3).contains(&letters.len()) || integer(number)? != row {
        return None;
    }
    let mut col = 0;
    for ch in letters.bytes() {
        if !ch.is_ascii_uppercase() {
            return None;
        }
        col = col * 26 + usize::from(ch - b'A' + 1);
    }
    Some(col)
}

struct Cell {
    kind: String,
    data: Value,
}

impl Cell {
    fn display(self, shared: &[Value], budget: &mut Budget) -> Option<String> {
        let value = self.data.text;
        budget.truncated |= self.data.clipped;
        if value.is_empty() {
            return Some(value);
        }
        Some(match self.kind.as_str() {
            "s" => {
                let entry = shared.get(value.trim().parse::<usize>().ok()?)?;
                budget.truncated |= entry.clipped;
                entry.text.clone()
            }
            "b" if matches!(value.trim(), "1" | "true") => "TRUE".into(),
            "b" if matches!(value.trim(), "0" | "false") => "FALSE".into(),
            "str" | "inlineStr" | "d" | "n" | "e" => value,
            _ => return None,
        })
    }
}

fn hide_columns(tag: &Element<'_>, hidden: &mut [bool; MAX_COLUMNS]) -> Option<()> {
    let first = integer(tag.get("min")?)?;
    let last = integer(tag.get("max")?)?;
    if last < first {
        return None;
    }
    if first <= MAX_COLUMNS {
        hidden[first - 1..last.min(MAX_COLUMNS)].fill(true);
    }
    Some(())
}

pub(super) fn render(
    xml: &str,
    shared: &[Value],
    section: &mut OfficeSection,
    budget: &mut Budget,
) -> Option<()> {
    let mut rows = Vec::new();
    let mut row = None;
    let mut cell = None;
    let mut number = 0usize;
    let mut next = 1usize;
    let mut hidden = [false; MAX_COLUMNS];
    let mut data_seen = false;
    walk(xml, "worksheet", |parents, event| {
        match event {
            Token::Open(tag)
                if tag.name == "col"
                    && parents == ["worksheet", "cols"]
                    && tag.enabled("hidden") =>
            {
                if data_seen {
                    return None;
                }
                hide_columns(&tag, &mut hidden)?;
            }
            Token::Open(tag) if tag.name == "sheetData" && parents == ["worksheet"] => {
                if data_seen {
                    return None;
                }
                data_seen = true;
            }
            Token::Open(tag) if tag.name == "row" && parents == ["worksheet", "sheetData"] => {
                let index = match tag.get("r") {
                    Some(s) => integer(s)?,
                    None => number.checked_add(1)?,
                };
                if index <= number {
                    return None;
                }
                number = index;
                next = 1;
                if number > MAX_ROWS || budget.cells == MAX_CELLS {
                    budget.truncated = true;
                } else if !tag.enabled("hidden") {
                    row = Some(Vec::new());
                }
            }
            Token::Open(tag) if tag.name == "c" && parents == ["worksheet", "sheetData", "row"] => {
                let Some(row) = row.as_mut() else {
                    return Some(());
                };
                let col = match tag.get("r") {
                    Some(reference) => column(reference, number)?,
                    None => next,
                };
                if col < next {
                    return None;
                }
                next = col.checked_add(1)?;
                if col > MAX_COLUMNS {
                    budget.truncated = true;
                } else if !hidden[col - 1] {
                    row.resize(col - 1, String::new());
                    cell = Some(Cell {
                        kind: tag.get("t").unwrap_or("n").to_owned(),
                        data: Value::default(),
                    });
                }
            }
            Token::Text(text) => {
                if let Some(cell) = cell.as_mut() {
                    if (cell.kind == "inlineStr"
                        && rich_text(parents)
                        && parents.get(4).is_some_and(|s| s == "is"))
                        || (cell.kind != "inlineStr"
                            && parents == ["worksheet", "sheetData", "row", "c", "v"])
                    {
                        cell.data.push(text);
                    }
                }
            }
            Token::Close("c") if parents == ["worksheet", "sheetData", "row"] => {
                if let Some(cell) = cell.take() {
                    row.as_mut()?.push(cell.display(shared, budget)?);
                }
            }
            Token::Close("row") if parents == ["worksheet", "sheetData"] => {
                if let Some(row) = row.take().filter(|r| !r.is_empty()) {
                    while rows.len() + 1 < number && budget.cells < MAX_CELLS {
                        budget.add_row(&mut rows, vec![String::new()]);
                    }
                    budget.add_row(&mut rows, row);
                }
            }
            _ => {}
        }
        Some(())
    })?;
    if !rows.is_empty() {
        budget.push(section, OfficeBlock::Table { rows });
    }
    Some(())
}
