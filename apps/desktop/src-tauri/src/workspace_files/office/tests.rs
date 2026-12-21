use super::super::{read_file, MAX_READ_BYTES};
use super::*;
use std::{
    fs,
    io::{Cursor, Write},
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in parts {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if *name == "link" {
            writer
                .add_symlink(name, "../private", options)
                .expect("link");
        } else {
            writer.start_file(name, options).expect("part");
            writer.write_all(contents.as_bytes()).expect("body");
        }
    }
    writer.finish().expect("zip").into_inner()
}

fn build(kind: OfficeKind, main: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let manifest = format!(
        r#"<Types><Override PartName="/{}" ContentType="{}"/></Types>"#,
        kind.main(),
        kind.content_type()
    );
    let mut parts = vec![
        ("[Content_Types].xml", manifest.as_str()),
        (kind.main(), main),
    ];
    parts.extend_from_slice(extra);
    archive(&parts)
}

fn docx(body: &str) -> Vec<u8> {
    build(
        OfficeKind::Document,
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
        ),
        &[],
    )
}

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[test]
fn word_preview_preserves_layout_and_inert_text_only() {
    let bytes = docx(
        r#"
      <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr>
        <w:r><w:t>A &amp; B </w:t></w:r><w:r><w:t>&#x1F980;</w:t></w:r>
      </w:p>
      <w:p><w:pPr><w:numPr><w:ilvl w:val="3"/></w:numPr></w:pPr>
        <w:r><w:t>List</w:t><w:tab/><w:t>item</w:t></w:r></w:p>
      <w:del><w:p><w:r><w:t>deleted</w:t></w:r></w:p></w:del>
      <w:p><w:r><w:instrText>irrelevant field code</w:instrText></w:r>
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r>
        <w:hyperlink r:id="rId3"><w:r><w:t>Link label</w:t><w:br/><w:t>&lt;script&gt;</w:t></w:r></w:hyperlink>
      </w:p>
      <w:tbl><w:tr><w:tc><w:p><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r></w:p></w:tc>
        <w:tc><w:p/></w:tc></w:tr></w:tbl>"#,
    );
    let folder = tempfile::tempdir().expect("dir");
    fs::write(folder.path().join("test.DOCX"), &bytes).expect("file");
    let file = read_file(folder.path(), "test.DOCX").expect("file viewer");
    assert!(file.binary && file.content.is_empty() && !file.truncated);
    let wire = serde_json::to_value(&file).expect("serialize");
    assert_eq!(
        wire["office"],
        serde_json::json!({
            "kind":"document","truncated":false,"sections":[{"name":"Document","blocks":[
              {"kind":"heading","level":2,"text":"A & B 🦀"},
              {"kind":"bullet","level":3,"text":"List\titem"},
              {"kind":"text","level":0,"text":"Link label\n<script>"},
              {"kind":"table","rows":[["One\nTwo",""]]}
            ]}]
        })
    );
    assert_eq!(file, serde_json::from_value(wire).expect("round trip"));
}

#[test]
fn spreadsheet_uses_visible_sheet_order_shared_text_sparse_cells_and_stored_values() {
    let book = r#"<workbook><sheets>
        <sheet name="Q&amp;A" r:id="A"/><sheet name="Hidden" state="veryHidden" r:id="Z"/>
        <sheet name="Summary" r:id="B"/>
        </sheets></workbook>"#;
    let rels = format!(
        r#"<Relationships>
        <Relationship Type="{REL}/worksheet" Id="B" Target="worksheets/sheet1.xml"/>
        <Relationship Type="{REL}/worksheet" Id="A" Target="/xl/worksheets/sheet2.xml"/>
        <Relationship Type="{REL}/hyperlink" Id="unused" TargetMode="External" Target="https://example.invalid"/>
        </Relationships>"#
    );
    let strings = r#"<sst><si><r><t>New </t></r><rPh><t>pronunciation</t></rPh><r><t>York</t></r></si></sst>"#;
    let first = r#"<worksheet><cols><col min="2" max="2" hidden="1"/></cols><sheetData>
      <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="str"><v>secret</v></c><c r="C1"><f>6*7</f><v>42</v></c>
        <c r="D1" t="b"><v>1</v></c><c r="E1"><f>NOW()</f></c></row>
      <row r="2" hidden="true"><c t="str"><v>private</v></c></row>
      <row r="3"><c r="C3" t="inlineStr"><is><t>inline</t></is></c></row>
      </sheetData></worksheet>"#;
    let second = r#"<worksheet><sheetData><row><c t="b"><v>0</v></c><c r="C1"><v>3.25</v></c></row></sheetData></worksheet>"#;
    let bytes = build(
        OfficeKind::Spreadsheet,
        book,
        &[
            ("xl/_rels/workbook.xml.rels", &rels),
            ("xl/sharedStrings.xml", strings),
            ("xl/worksheets/sheet1.xml", second),
            ("xl/worksheets/sheet2.xml", first),
        ],
    );
    let data = preview(OfficeKind::Spreadsheet, &bytes).expect("workbook");
    assert!(!data.truncated);
    assert_eq!(data.sections.len(), 2);
    assert_eq!(data.sections[0].name, "Q&A");
    assert_eq!(data.sections[1].name, "Summary");
    let json = serde_json::to_value(data).expect("serialize");
    assert_eq!(
        json["sections"][0]["blocks"][0],
        serde_json::json!({"kind":"table","rows":[["New York","","42","TRUE",""],[""],["","","inline"]]})
    );
    assert_eq!(
        json["sections"][1]["blocks"][0]["rows"],
        serde_json::json!([["FALSE", "", "3.25"]])
    );
    assert!(!json.to_string().contains("example.invalid"));
}

#[test]
fn presentation_follows_relationship_ids_and_omits_invisible_content() {
    let main = r#"<p:presentation><p:sldIdLst>
        <p:sldId id="257" r:id="first"/><p:sldId id="258" r:id="skip"/><p:sldId id="259" r:id="last"/>
        </p:sldIdLst></p:presentation>"#;
    let rels = format!(
        r#"<Relationships>
        <Relationship Id="last" Type="{REL}/slide" Target="slides/slide1.xml"/>
        <Relationship Id="first" Type="{REL}/slide" Target="slides/slide3.xml"/>
        <Relationship Id="skip" Type="{REL}/slide" Target="slides/slide2.xml"/>
        </Relationships>"#
    );
    let slide = r#"<p:sld><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>First slide</a:t></a:r></a:p></p:txBody></p:sp>
        <p:sp><p:cNvPr hidden="1"/><a:p><a:r><a:t>hidden</a:t></a:r></a:p></p:sp>
        <p:sp><a:p><a:pPr lvl="1"><a:buChar char="•"/></a:pPr><a:r><a:t>Fact</a:t></a:r></a:p></p:sp>
        </p:spTree></p:cSld></p:sld>"#;
    let last = r#"<p:sld><p:cSld><p:spTree><a:tbl><a:tr><a:tc><a:p><a:r><a:t>End</a:t></a:r></a:p></a:tc></a:tr></a:tbl></p:spTree></p:cSld></p:sld>"#;
    let bytes = build(
        OfficeKind::Presentation,
        main,
        &[
            ("ppt/_rels/presentation.xml.rels", &rels),
            ("ppt/slides/slide3.xml", slide),
            (
                "ppt/slides/slide2.xml",
                &slide.replace("<p:sld>", r#"<p:sld show="0">"#),
            ),
            ("ppt/slides/slide1.xml", last),
        ],
    );
    let data = preview(OfficeKind::Presentation, &bytes).expect("slides");
    assert_eq!(data.sections.len(), 2);
    assert_eq!(data.sections[0].name, "Slide 1");
    assert_eq!(
        data.sections[0].blocks,
        vec![
            OfficeBlock::Heading {
                text: "First slide".into(),
                level: 1
            },
            OfficeBlock::Bullet {
                text: "Fact".into(),
                level: 1
            }
        ]
    );
    assert_eq!(data.sections[1].name, "Slide 3");
    assert_eq!(
        data.sections[1].blocks,
        vec![OfficeBlock::Table {
            rows: vec![vec!["End".into()]]
        }]
    );
}

#[test]
fn binary_fallback_preserves_old_payloads_and_size_limits() {
    let dir = tempfile::tempdir().expect("root");
    let root = dir.path();
    let body = "<p><r><t>plain</t></r></p>";
    let bytes = docx(body);
    for name in [
        "not-doc.zip",
        "old.doc",
        "macros.docm",
        "wrong.xlsx",
        "other.pptx",
    ] {
        fs::write(root.join(name), &bytes).expect("write");
        let file = read_file(root, name).expect("binary");
        assert!(file.binary && file.office.is_none() && file.content.is_empty());
        let value = serde_json::to_value(&file).expect("serialize");
        assert!(value.get("office").is_none());
        assert_eq!(file, serde_json::from_value(value).expect("old payload"));
    }
    fs::write(root.join("file.docx"), "x".repeat(MAX_READ_BYTES + 10)).expect("text");
    let text = read_file(root, "file.docx").expect("text");
    assert_eq!(text.content.len(), MAX_READ_BYTES);
    assert!(!text.binary && text.office.is_none() && text.truncated);
    fs::write(root.join("file.docx"), &bytes).expect("large");
    fs::OpenOptions::new()
        .write(true)
        .open(root.join("file.docx"))
        .expect("file")
        .set_len((MAX_PACKAGE + 1) as u64)
        .expect("set length");
    let huge = read_file(root, "file.docx").expect("binary");
    assert!(huge.binary && huge.office.is_none() && huge.content.is_empty());
    fs::write(root.join("empty.docx"), docx("<p/>")).expect("empty");
    assert!(read_file(root, "empty.docx")
        .expect("read")
        .office
        .is_none());
}

#[test]
fn refuses_links_macro_parts_ambiguous_and_oversized_zip_metadata() {
    let kind = OfficeKind::Document;
    let main = "<document><body><p><r><t>ok</t></r></p></body></document>";
    assert!(preview(kind, &build(kind, main, &[])).is_some());
    for name in [
        "link",
        "word/vbaProject.bin",
        "word/VBAPROJECT.BIN",
        "word/../word/extra.xml",
        "/private",
        "word\\other",
        "WORD/Document.XML",
    ] {
        let bytes = build(kind, main, &[(name, "unused")]);
        assert!(preview(kind, &bytes).is_none(), "{name}");
    }
    let manifest = format!(
        r#"<Types><Override PartName="/{}" ContentType="{}"/><Override PartName="/other" ContentType="application/vnd.ms-word.document.macroEnabled.main+xml"/></Types>"#,
        kind.main(),
        kind.content_type()
    );
    assert!(preview(
        kind,
        &archive(&[
            ("[Content_Types].xml", manifest.as_str()),
            (kind.main(), main)
        ])
    )
    .is_none());
    let valid = build(kind, main, &[]);
    for i in 0..valid.len() {
        assert!(preview(kind, &valid[..i]).is_none(), "{i}");
    }
    let mut too_many = valid.clone();
    let end = too_many.len() - 22;
    too_many[end + 8..end + 12].fill(255);
    assert!(preview(kind, &too_many).is_none());
    let mut bad_crc = valid;
    let header = bad_crc
        .windows(4)
        .rposition(|w| w == b"PK\x01\x02")
        .expect("central");
    bad_crc[header + 16] ^= 1;
    assert!(preview(kind, &bad_crc).is_none());
    let large = docx(&format!("{}<p><t>x</t></p>", " ".repeat(4 * 1024 * 1024)));
    assert!(large.len() < MAX_READ_BYTES);
    assert!(preview(kind, &large).is_none());
}

#[test]
fn xml_rejects_dtd_unresolved_entities_excessive_depth_and_malformed_structure() {
    let kind = OfficeKind::Document;
    let valid = "<document><body><p><r><t>ok</t></r></p></body></document>";
    for xml in [
        format!(r#"<!DOCTYPE document [<!ENTITY unsafe SYSTEM "file:///private">]>{valid}"#),
        format!("<?xml-stylesheet href=\"https://example.invalid/\"?>{valid}"),
        valid.replace("ok", "&missing;"),
        valid.replace("ok", "&#0;"),
        valid.replace("ok", "&#x110000;"),
        valid.replace("ok", "\u{1}"),
        valid.replace("<p>", "<p key=\"a\" key=\"b\">"),
        valid.replace("</r>", "</wrong>"),
        valid.replace(
            "ok",
            &format!("{}text{}", "<d>".repeat(65), "</d>".repeat(65)),
        ),
        valid.replace("</document>", ""),
        format!("{valid}{valid}"),
        format!("{valid}trailing"),
    ] {
        assert!(preview(kind, &build(kind, &xml, &[])).is_none());
    }
}

fn workbook(relationship: &str, sheet: &str) -> Vec<u8> {
    build(
        OfficeKind::Spreadsheet,
        r#"<workbook><sheets><sheet name="Data" r:id="id1"/></sheets></workbook>"#,
        &[
            (
                "xl/_rels/workbook.xml.rels",
                &format!("<Relationships>{relationship}</Relationships>"),
            ),
            ("xl/worksheets/sheet1.xml", sheet),
        ],
    )
}

#[test]
fn rejects_outside_or_ambiguous_relationships_and_bad_cell_references() {
    let kind = OfficeKind::Spreadsheet;
    let sheet =
        r#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#;
    let rel = format!(
        r#"<Relationship Type="{REL}/worksheet" Id="id1" Target="worksheets/sheet1.xml"/>"#
    );
    assert!(preview(kind, &workbook(&rel, sheet)).is_some());
    for target in [
        "../xl/worksheets/sheet1.xml",
        "/xl/worksheets/../sharedStrings.xml",
        "https://example.invalid",
        "file:///private",
        "//outside/sheet1.xml",
        "worksheets/%2E%2E/doc.xml",
        "worksheets/sheet1.xml?x",
    ] {
        let xml = rel.replace("worksheets/sheet1.xml", target);
        assert!(preview(kind, &workbook(&xml, sheet)).is_none());
    }
    for xml in [
        rel.repeat(2),
        rel.replace("/>", " TargetMode=\"External\"/>"),
        rel.replace("/worksheet\"", "/hyperlink\""),
        String::new(),
    ] {
        assert!(preview(kind, &workbook(&xml, sheet)).is_none());
    }
    for cell in [
        "A0",
        "1",
        "A2",
        "A99999999999999999999999999",
        "A-1",
        "?1",
        "LONG1",
    ] {
        assert!(
            preview(kind, &workbook(&rel, &sheet.replace("A1", cell))).is_none(),
            "{cell}"
        );
    }
}

#[test]
fn output_limits_preserve_unicode_and_do_not_expand_sparse_ranges() {
    let bytes = docx(&format!("<p><t>{}</t></p>", "💡".repeat(2200)));
    let data = preview(OfficeKind::Document, &bytes).expect("long paragraph");
    assert!(data.truncated);
    let OfficeBlock::Text { text, .. } = &data.sections[0].blocks[0] else {
        panic!("paragraph");
    };
    assert_eq!(text.len(), MAX_PARAGRAPH);
    let bytes = docx(&"<p><t>x</t></p>".repeat(MAX_BLOCKS + 1));
    let data = preview(OfficeKind::Document, &bytes).expect("block count");
    assert_eq!(data.sections[0].blocks.len(), MAX_BLOCKS);
    assert!(data.truncated);
    let bytes = docx(
        &format!("<p><t>{}</t></p>", "w".repeat(MAX_PARAGRAPH))
            .repeat(MAX_TEXT / MAX_PARAGRAPH + 1),
    );
    let data = preview(OfficeKind::Document, &bytes).expect("text count");
    assert_eq!(data.sections[0].blocks.len(), MAX_TEXT / MAX_PARAGRAPH);
    assert!(data.truncated);
    let sheet = format!(
        r#"<worksheet><sheetData><row><c r="A1" t="inlineStr"><is><t>{}</t></is></c>
        <c r="XFD1"><v>9000</v></c></row><row r="1048576"><c><v>8888</v></c></row></sheetData></worksheet>"#,
        "✨".repeat(900)
    );
    let rel = format!(
        r#"<Relationship Type="{REL}/worksheet" Id="id1" Target="worksheets/sheet1.xml"/>"#
    );
    let data = preview(OfficeKind::Spreadsheet, &workbook(&rel, &sheet)).expect("sparse");
    let OfficeBlock::Table { rows } = &data.sections[0].blocks[0] else {
        panic!("table");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 1);
    assert_eq!(rows[0][0], "✨".repeat(MAX_CELL / 3));
    assert!(data.truncated);
}
