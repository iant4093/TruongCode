//! Read-only OOXML excerpts. Only a small set of named XML parts can contribute
//! plain text. Never unpack a file, run a macro or follow a URL.
mod package;
mod prose;
mod sheets;
mod xml;

#[cfg(test)]
mod tests;

use package::Package;
use serde::{Deserialize, Serialize};

pub(super) const MAX_PACKAGE: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 256 * 1024;
const MAX_PARAGRAPH: usize = 8 * 1024;
const MAX_CELL: usize = 2 * 1024;
const MAX_BLOCKS: usize = 2_000;
const MAX_CELLS: usize = 25_000;
const MAX_ROWS: usize = 500;
const MAX_COLUMNS: usize = 50;
const MAX_SLIDES: usize = 100;
const MAX_SHEETS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfficeKind {
    Document,
    Spreadsheet,
    Presentation,
}

impl OfficeKind {
    pub(super) fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Document),
            "xlsx" => Some(Self::Spreadsheet),
            "pptx" => Some(Self::Presentation),
            _ => None,
        }
    }

    fn main(self) -> &'static str {
        match self {
            Self::Document => "word/document.xml",
            Self::Spreadsheet => "xl/workbook.xml",
            Self::Presentation => "ppt/presentation.xml",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Document => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
            }
            Self::Spreadsheet => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"
            }
            Self::Presentation => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficePreview {
    pub kind: OfficeKind,
    pub sections: Vec<OfficeSection>,
    pub truncated: bool,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficeSection {
    pub name: String,
    pub blocks: Vec<OfficeBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OfficeBlock {
    Heading { text: String, level: u8 },
    Text { text: String, level: u8 },
    Bullet { text: String, level: u8 },
    Table { rows: Vec<Vec<String>> },
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    cells: usize,
    blocks: usize,
    truncated: bool,
}

fn append(output: &mut String, text: &str, limit: usize) -> bool {
    let spare = limit.saturating_sub(output.len());
    let end = text.floor_char_boundary(spare.min(text.len()));
    output.push_str(&text[..end]);
    end != text.len()
}

impl Budget {
    fn text(&mut self, value: &str, cap: usize) -> String {
        let mut text = String::new();
        self.truncated |= append(&mut text, value, cap.min(MAX_TEXT - self.bytes));
        self.bytes += text.len();
        text
    }

    fn push(&mut self, section: &mut OfficeSection, block: OfficeBlock) {
        if self.blocks < MAX_BLOCKS {
            section.blocks.push(block);
            self.blocks += 1;
        } else {
            self.truncated = true;
        }
    }

    fn add_row(&mut self, rows: &mut Vec<Vec<String>>, row: Vec<String>) {
        let count = row.len().min(MAX_COLUMNS).min(MAX_CELLS - self.cells);
        if rows.len() >= MAX_ROWS || count == 0 {
            self.truncated = true;
            return;
        }
        self.truncated |= count < row.len();
        self.cells += count;
        rows.push(
            row.iter()
                .take(count)
                .map(|cell| self.text(cell, MAX_CELL))
                .collect(),
        );
    }
}

pub(super) fn preview(kind: OfficeKind, bytes: &[u8]) -> Option<OfficePreview> {
    let mut package = Package::open(bytes, kind)?;
    let mut budget = Budget::default();
    let sections = match kind {
        OfficeKind::Document => {
            let mut section = OfficeSection {
                name: "Document".into(),
                ..Default::default()
            };
            prose::render(&package.xml(kind.main())?, false, &mut section, &mut budget)?;
            vec![section]
        }
        OfficeKind::Presentation | OfficeKind::Spreadsheet => {
            let parts = package.sections(kind, &mut budget)?;
            let strings = if kind == OfficeKind::Spreadsheet {
                sheets::shared(&mut package)?
            } else {
                Vec::new()
            };
            let mut result = Vec::new();
            for (name, path) in parts {
                if name.len() > MAX_TEXT - budget.bytes
                    || name.len() > 256
                    || budget.blocks == MAX_BLOCKS
                {
                    budget.truncated = true;
                    break;
                }
                let mut section = OfficeSection {
                    name: budget.text(&name, 256),
                    ..Default::default()
                };
                let xml = package.xml(&path)?;
                if kind == OfficeKind::Presentation {
                    if !prose::render(&xml, true, &mut section, &mut budget)? {
                        continue;
                    }
                } else {
                    sheets::render(&xml, &strings, &mut section, &mut budget)?;
                }
                result.push(section);
            }
            result
        }
    };
    sections
        .iter()
        .any(|s| !s.blocks.is_empty())
        .then_some(OfficePreview {
            kind,
            sections,
            truncated: budget.truncated,
        })
}
