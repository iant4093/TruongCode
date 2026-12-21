//! Text runs and tables shared by WordprocessingML and DrawingML.
use super::{
    append,
    xml::{walk, Element, Token},
    Budget, OfficeBlock, OfficeSection, MAX_CELL, MAX_COLUMNS, MAX_PARAGRAPH, MAX_ROWS,
};

#[derive(Default)]
struct Paragraph {
    text: String,
    heading: Option<u8>,
    bullet: bool,
    indent: u8,
}

impl Paragraph {
    fn style(&mut self, tag: &Element<'_>) {
        let val = tag.get("val").unwrap_or_default();
        match tag.name {
            "pStyle" => {
                let style = val.to_ascii_lowercase();
                if style == "title" {
                    self.heading = Some(1);
                } else if let Some(suffix) = style.strip_prefix("heading") {
                    self.heading = Some(suffix.trim().parse::<u8>().unwrap_or(1).clamp(1, 6));
                } else if style.starts_with("listbullet") || style.starts_with("listnumber") {
                    self.bullet = true;
                }
            }
            "outlineLvl" => {
                if let Ok(level @ 0..=8) = val.parse::<u8>() {
                    self.heading = Some((level + 1).min(6));
                }
            }
            "numPr" | "buChar" | "buAutoNum" => self.bullet = true,
            "numId" if val == "0" => self.bullet = false,
            "ilvl" => self.indent = val.parse::<u8>().unwrap_or(0).min(8),
            "pPr" => {
                if let Some(level) = tag.get("lvl").and_then(|v| v.parse::<u8>().ok()) {
                    self.indent = level.min(8);
                    self.bullet = true;
                }
            }
            "buNone" => self.bullet = false,
            _ => {}
        }
    }

    fn finish(self, section: &mut OfficeSection, budget: &mut Budget) {
        let value = self.text.trim();
        if value.is_empty() {
            return;
        }
        let text = budget.text(value, MAX_PARAGRAPH);
        if text.is_empty() {
            return;
        }
        let block = if let Some(level) = self.heading {
            OfficeBlock::Heading { text, level }
        } else if self.bullet {
            OfficeBlock::Bullet {
                text,
                level: self.indent,
            }
        } else {
            OfficeBlock::Text { text, level: 0 }
        };
        budget.push(section, block);
    }
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
    row: Option<Vec<String>>,
    cell: Option<String>,
}

pub(super) fn render(
    xml: &str,
    slide: bool,
    section: &mut OfficeSection,
    budget: &mut Budget,
) -> Option<bool> {
    let mut paragraph: Option<Paragraph> = None;
    let mut table: Option<Table> = None;
    let mut skip = None;
    let mut visible = true;
    let mut hidden_shape = false;
    let mut title = false;
    let mut hidden_run = false;
    let root = if slide { "sld" } else { "document" };
    let container = if slide { "spTree" } else { "body" };
    walk(xml, root, |parents, token| {
        if let Some(depth) = skip {
            if parents.len() == depth && matches!(token, Token::Close(_)) {
                skip = None;
            }
            return Some(());
        }
        if parents.is_empty() && slide {
            if let Token::Open(tag) = token {
                visible = !matches!(tag.get("show"), Some("0" | "false" | "off"));
            }
            return Some(());
        }
        if !visible || !parents.iter().any(|p| p == container) {
            return Some(());
        }
        match token {
            Token::Open(tag) => match tag.name {
                "del" | "moveFrom" | "extLst" | "Fallback" | "instrText" | "delText"
                | "fldSimple" | "pPrChange" | "rPrChange" => skip = Some(parents.len()),
                "sp" if slide => {
                    hidden_shape = false;
                    title = false;
                }
                "cNvPr" if slide && tag.enabled("hidden") => hidden_shape = true,
                "ph" if slide => title = matches!(tag.get("type"), Some("title" | "ctrTitle")),
                "tbl" if table.is_some() => {
                    // A nested table is not flattened into the containing row.
                    budget.truncated = true;
                    skip = Some(parents.len());
                }
                "tbl" => table = Some(Table::default()),
                "tr" => {
                    if let Some(table) = table.as_mut() {
                        if table.rows.len() >= MAX_ROWS {
                            budget.truncated = true;
                            skip = Some(parents.len());
                        } else {
                            table.row = Some(Vec::new());
                        }
                    }
                }
                "tc" => {
                    if let Some(table) = table.as_mut() {
                        if table.row.as_ref()?.len() >= MAX_COLUMNS {
                            budget.truncated = true;
                            skip = Some(parents.len());
                        } else {
                            table.cell = Some(String::new());
                        }
                    }
                }
                "p" if hidden_shape || paragraph.is_some() => skip = Some(parents.len()),
                "p" => {
                    paragraph = Some(Paragraph {
                        heading: title.then_some(1),
                        ..Default::default()
                    })
                }
                "r" => hidden_run = false,
                "vanish" | "webHidden" if parents.iter().any(|p| p == "r") => {
                    hidden_run = !matches!(tag.get("val"), Some("0" | "false" | "off"));
                }
                "br" | "cr" | "tab" if !hidden_run => {
                    if let Some(p) = paragraph.as_mut() {
                        let text = if tag.name == "tab" { "\t" } else { "\n" };
                        budget.truncated |= append(&mut p.text, text, MAX_PARAGRAPH);
                    }
                }
                _ => {
                    if let Some(p) = paragraph.as_mut() {
                        p.style(&tag);
                    }
                }
            },
            Token::Text(value) if !hidden_run && parents.last().is_some_and(|p| p == "t") => {
                if let Some(p) = paragraph.as_mut() {
                    budget.truncated |= append(&mut p.text, value, MAX_PARAGRAPH);
                }
            }
            Token::Close("sp") if slide => {
                hidden_shape = false;
                title = false;
            }
            Token::Close("r") => hidden_run = false,
            Token::Close("p") => {
                let p = paragraph.take()?;
                if let Some(table) = table.as_mut() {
                    if let Some(cell) = table.cell.as_mut() {
                        if !cell.is_empty() {
                            budget.truncated |= append(cell, "\n", MAX_CELL);
                        }
                        budget.truncated |= append(cell, p.text.trim(), MAX_CELL);
                    }
                } else {
                    p.finish(section, budget);
                }
            }
            Token::Close("tc") => {
                if let Some(table) = table.as_mut() {
                    table.row.as_mut()?.push(table.cell.take()?);
                }
            }
            Token::Close("tr") => {
                if let Some(table) = table.as_mut() {
                    budget.add_row(&mut table.rows, table.row.take()?);
                }
            }
            Token::Close("tbl") => {
                let rows = table.take()?.rows;
                if !rows.is_empty() {
                    budget.push(section, OfficeBlock::Table { rows });
                }
            }
            _ => {}
        }
        Some(())
    })?;
    Some(visible)
}
