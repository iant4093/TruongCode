use super::{
    xml::{walk, Token},
    Budget, OfficeKind, MAX_PACKAGE, MAX_SHEETS, MAX_SLIDES,
};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
};
use zip::{CompressionMethod, ZipArchive};

const MAX_PART: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_DIRECTORY: usize = 2 * 1024 * 1024;
const MAX_INFLATED: usize = 16 * 1024 * 1024;
const MAX_RELATIONSHIPS: usize = 4096;

pub(super) struct Package<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    remaining: usize,
}

// Validate the small, single-disk package envelope before the general-purpose
// ZIP reader allocates entry metadata. Office previews do not need ZIP64.
fn envelope(data: &[u8]) -> Option<(usize, usize)> {
    if data.len() > MAX_PACKAGE || !data.starts_with(b"PK\x03\x04") {
        return None;
    }
    let scan = &data[data.len().saturating_sub(65_535 + 22)..];
    let end = &scan[scan.windows(4).rposition(|v| v == b"PK\x05\x06")?..];
    if end.len() < 22 || end[4..8] != [0; 4] || end[8..10] != end[10..12] {
        return None;
    }
    let count = usize::from(u16::from_le_bytes(end[10..12].try_into().ok()?));
    let size = u32::from_le_bytes(end[12..16].try_into().ok()?) as usize;
    let start = u32::from_le_bytes(end[16..20].try_into().ok()?) as usize;
    let comment = usize::from(u16::from_le_bytes(end[20..22].try_into().ok()?));
    if !(1..=MAX_ENTRIES).contains(&count)
        || size > MAX_DIRECTORY
        || size < count * 46
        || end.len() != comment + 22
        || start.checked_add(size)? != data.len() - end.len()
        || !data.get(start..)?.starts_with(b"PK\x01\x02")
    {
        return None;
    }
    Some((start, count))
}

fn safe_name(name: &str) -> bool {
    let name = name.strip_suffix('/').unwrap_or(name);
    !name.is_empty()
        && name.len() <= 512
        && !name.contains(['\\', ':', '\0'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && !name.to_ascii_lowercase().contains("vbaproject")
}

impl<'a> Package<'a> {
    pub(super) fn open(data: &'a [u8], kind: OfficeKind) -> Option<Self> {
        let (start, count) = envelope(data)?;
        let mut archive = ZipArchive::new(Cursor::new(data)).ok()?;
        if archive.len() != count
            || archive.offset() != 0
            || archive.central_directory_start() != start as u64
            || archive.has_overlapping_entries().ok()?
        {
            return None;
        }
        let mut names = HashSet::new();
        for index in 0..count {
            let part = archive.by_index_data(index).ok()?;
            let name = part.name().ok()?;
            if !safe_name(&name)
                || name.as_bytes() != part.name_raw()
                || !names.insert(name.to_ascii_lowercase())
                || part.encrypted()
                || part.is_symlink()
                || part.header_start() >= start as u64
                || !matches!(
                    part.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
            {
                return None;
            }
        }
        let mut package = Self {
            archive,
            remaining: MAX_INFLATED,
        };
        let mut found = false;
        let types = package.xml("[Content_Types].xml")?;
        walk(&types, "Types", |parents, event| {
            if let Token::Open(element) = event {
                if let Some(mime) = element.get("ContentType") {
                    let lower = mime.to_ascii_lowercase();
                    if lower.contains("macroenabled") || lower.contains("vbaproject") {
                        return None;
                    }
                    if parents.len() == 1
                        && element.name == "Override"
                        && element.get("PartName").and_then(|p| p.strip_prefix('/'))
                            == Some(kind.main())
                    {
                        if found || mime != kind.content_type() {
                            return None;
                        }
                        found = true;
                    }
                }
            }
            Some(())
        })?;
        found.then_some(package)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    pub(super) fn xml(&mut self, name: &str) -> Option<String> {
        let part = self.archive.by_name(name).ok()?;
        let length = usize::try_from(part.size()).ok()?;
        if !part.is_file() || length == 0 || length > MAX_PART || length > self.remaining {
            return None;
        }
        self.remaining -= length;
        let mut xml = String::with_capacity(length);
        // Read through EOF (including the CRC check) and reject inflated
        // data longer or shorter than the declared size.
        part.take(length as u64 + 1).read_to_string(&mut xml).ok()?;
        (xml.len() == length).then_some(xml)
    }

    pub(super) fn sections(
        &mut self,
        kind: OfficeKind,
        budget: &mut Budget,
    ) -> Option<Vec<(String, String)>> {
        let (root, list, entry, base, subdir, relation, limit) = match kind {
            OfficeKind::Spreadsheet => (
                "workbook",
                "sheets",
                "sheet",
                "xl",
                "worksheets",
                "worksheet",
                MAX_SHEETS,
            ),
            OfficeKind::Presentation => (
                "presentation",
                "sldIdLst",
                "sldId",
                "ppt",
                "slides",
                "slide",
                MAX_SLIDES,
            ),
            OfficeKind::Document => return None,
        };
        let mut selected = Vec::new();
        let mut ids = HashSet::new();
        let mut ordinal = 0;
        walk(&self.xml(kind.main())?, root, |parents, token| {
            let Token::Open(tag) = token else {
                return Some(());
            };
            if tag.name != entry || parents != [root, list] {
                return Some(());
            }
            ordinal += 1;
            if kind == OfficeKind::Spreadsheet
                && !matches!(tag.get("state"), None | Some("visible"))
            {
                return Some(());
            }
            if selected.len() == limit {
                budget.truncated = true;
                return Some(());
            }
            let id = tag.relationship()?;
            if id.is_empty() || id.len() > 128 || !ids.insert(id.to_owned()) {
                return None;
            }
            let title = if kind == OfficeKind::Spreadsheet {
                let name = tag.get("name")?.trim();
                if name.is_empty() {
                    return None;
                }
                name.to_owned()
            } else {
                format!("Slide {ordinal}")
            };
            selected.push((title, id.to_owned()));
            Some(())
        })?;
        let mut parts = HashMap::new();
        let mut targets = HashSet::new();
        let mut count = 0;
        let rels = format!("{base}/_rels/{}.rels", kind.main().split_once('/')?.1);
        walk(&self.xml(&rels)?, "Relationships", |parents, token| {
            let Token::Open(tag) = token else {
                return Some(());
            };
            if tag.name != "Relationship" || parents.len() != 1 {
                return Some(());
            }
            count += 1;
            if count > MAX_RELATIONSHIPS {
                return None;
            }
            let id = tag.get("Id")?;
            if !ids.contains(id) {
                return Some(());
            }
            let rel_type = tag.get("Type")?;
            if !matches!(tag.get("TargetMode"), None | Some("Internal"))
                || ![
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/",
                    "http://purl.oclc.org/ooxml/officeDocument/relationships/",
                ]
                .iter()
                .any(|prefix| rel_type.strip_prefix(prefix) == Some(relation))
            {
                return None;
            }
            let target = tag.get("Target")?;
            let path = if let Some(abs) = target.strip_prefix('/') {
                abs.to_owned()
            } else {
                format!("{base}/{target}")
            };
            // No URI resolution, remote targets, absolute filesystem paths
            // or references to other kinds of package parts.
            let leaf = path.strip_prefix(&format!("{base}/{subdir}/"))?;
            if !safe_name(&path)
                || leaf.contains(['/', '?', '#', '%'])
                || !leaf.ends_with(".xml")
                || !targets.insert(path.clone())
                || parts.insert(id.to_owned(), path).is_some()
            {
                return None;
            }
            Some(())
        })?;
        selected
            .into_iter()
            .map(|(title, id)| Some((title, parts.remove(&id)?)))
            .collect()
    }
}
