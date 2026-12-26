use super::*;
use opencode_core::image::encode_base64;
use serde_json::json;

const ROOT: &str = "skill://acme/billing/refunds/SKILL.md";
const WORKSHEET: &str = "skill://acme/billing/refunds/forms/receipt.bin";
const DOCUMENT: &str = "---\nname: refunds\ndescription: Review receipts\n---\n# Review\n";
const BINARY: &[u8] = b"\x00\xfe\x8b\xff";

fn descriptor(uri: &str, bytes: &[u8]) -> Value {
    json!({"uri": uri, "digest": format!("sha256:{:x}", Sha256::digest(bytes)), "size": bytes.len()})
}

fn listing(bytes: &[u8]) -> Value {
    json!({
        "uri": ROOT,
        "frontmatter": {"name": "refunds", "description": "Review receipts"},
        "resources": [descriptor(WORKSHEET, BINARY), descriptor(ROOT, bytes)]
    })
}

fn skill() -> McpSkill {
    McpSkill::parse("billing", &listing(DOCUMENT.as_bytes())).unwrap()
}

fn text(uri: &str, body: &str) -> Value {
    json!({"contents":[{"uri":uri,"text":body}]})
}

fn blob(uri: &str, bytes: &[u8]) -> Value {
    json!({"contents":[{"uri":uri,"blob":encode_base64(bytes)}]})
}

#[test]
fn beta_example_verifies_the_published_size_digest_and_fields() {
    // MCP Skills beta, worked example. This checks the external digest
    // independently of the synthetic descriptor builder.
    let uri = "skill://pdf-processing/SKILL.md";
    let source = "---\nname: pdf-processing\ndescription: Extract, fill, and assemble PDF documents\n---\n\n# PDF processing\n\nChoose the matching template from `templates/`.\n";
    let entry = json!({
        "uri":uri,
        "frontmatter": {"name":"pdf-processing","description":"Extract, fill, and assemble PDF documents"},
        "resources": [{"uri":uri,"size":151,
            "digest":"sha256:99b737495721155ece826d57521e2d66141ebdc1344a400487481ea2642ab19e"}]
    });
    let parsed = McpSkill::parse("docs-server", &entry).unwrap();
    let result = json!({
        "resultType":"complete", "cacheScope":"public", "ttlMs":300000,
        "contents":[{"uri":uri,"text":source,"mimeType":"text/markdown"}]
    });
    assert_eq!(parsed.verify(None, &result).unwrap(), source.as_bytes());
    assert_eq!(parsed.files().count(), 0);
}

#[test]
fn static_skills_resolve_only_exact_listed_files() {
    let skill = skill();
    assert_eq!(skill.server(), "billing");
    assert_eq!(skill.uri(), ROOT);
    assert_eq!(skill.name(), "refunds");
    assert_eq!(skill.description(), "Review receipts");
    assert_eq!(skill.files().collect::<Vec<_>>(), ["forms/receipt.bin"]);
    assert_eq!(skill.file_uri(None), Some(ROOT));
    assert_eq!(skill.file_uri(Some("forms/receipt.bin")), Some(WORKSHEET));
    assert_eq!(
        skill.verify(None, &text(ROOT, DOCUMENT)).unwrap(),
        DOCUMENT.as_bytes()
    );
    assert_eq!(
        skill
            .verify(None, &blob(ROOT, DOCUMENT.as_bytes()))
            .unwrap(),
        DOCUMENT.as_bytes()
    );
    assert_eq!(
        skill
            .verify(Some("forms/receipt.bin"), &blob(WORKSHEET, BINARY))
            .unwrap(),
        BINARY
    );
    for path in [
        "",
        MANIFEST,
        ROOT,
        WORKSHEET,
        "/forms/receipt.bin",
        "forms/receipt.bin/",
        "./forms/receipt.bin",
        "forms/RECEIPT.bin",
        "forms/missing",
        "forms/../SKILL.md",
    ] {
        assert!(skill.file_uri(Some(path)).is_none());
        assert!(skill.verify(Some(path), &blob(WORKSHEET, BINARY)).is_err());
    }
}

#[test]
fn origin_content_and_metadata_are_bound_independent_of_order() {
    let original = skill();
    assert_eq!(original.version().len(), 71);
    assert!(original.version().starts_with("sha256:"));
    let mut entry = listing(DOCUMENT.as_bytes());
    entry["resources"].as_array_mut().unwrap().reverse();
    assert_eq!(McpSkill::parse("billing", &entry).unwrap(), original);
    assert_ne!(
        McpSkill::parse("other", &entry).unwrap().version(),
        original.version()
    );
    for (field, change) in [
        ("uri", json!("skill://acme/billing/refunds/forms/other")),
        ("digest", json!(format!("sha256:{}", "a".repeat(64)))),
        ("size", json!(BINARY.len() + 1)),
    ] {
        let mut changed = entry.clone();
        changed["resources"][1][field] = change;
        assert_ne!(
            McpSkill::parse("billing", &changed).unwrap().version(),
            original.version()
        );
    }
    entry["frontmatter"]["description"] = json!("A different label");
    let changed = McpSkill::parse("billing", &entry).unwrap();
    assert_ne!(changed.version(), original.version());
    assert!(changed.verify(None, &text(ROOT, DOCUMENT)).is_err());
    let moved = serde_json::from_str(&entry.to_string().replace("acme", "client")).unwrap();
    assert_ne!(
        McpSkill::parse("billing", &moved).unwrap().version(),
        changed.version()
    );
}

#[test]
fn secure_root_and_relative_paths_are_never_normalized() {
    for address in [
        ROOT,
        "skill://refunds/SKILL.md",
        "github://owner/repo/skills/refunds/SKILL.md",
    ] {
        assert!(McpSkill::valid_uri(address));
    }
    for bad in [
        "",
        "refunds/SKILL.md",
        "skill:/refunds/SKILL.md",
        "skill:///refunds/SKILL.md",
        "1skill://refunds/SKILL.md",
        "file://refunds/SKILL.md",
        "uI://refunds/SKILL.md",
        "skill://u:p@host/refunds/SKILL.md",
        "skill://docs/refunds/SKILL.md#fragment",
        "skill://docs/refunds/SKILL.md?a",
        "skill://../refunds/SKILL.md",
        "skill://a//refunds/SKILL.md",
        "skill://refunds/skill.md",
        "skill://refunds/SKILL.md/",
        "skill://REfunds/SKILL.md",
        "skill://-foo/SKILL.md",
        "skill://foo-/SKILL.md",
        "skill://foo--bar/SKILL.md",
        "skill://foo_bar/SKILL.md",
        "skill://doc\ns/refunds/SKILL.md",
    ] {
        assert!(!McpSkill::valid_uri(bad), "{bad:?}");
    }
    assert!(!McpSkill::valid_uri(&format!(
        "skill://{}/SKILL.md",
        "x".repeat(65)
    )));
    assert!(McpSkill::valid_uri(&format!(
        "skill://{}/SKILL.md",
        "x".repeat(64)
    )));
    assert!(!McpSkill::valid_uri(&format!(
        "skill://{}/a/SKILL.md",
        "x".repeat(2048)
    )));
    for path in [
        "",
        "/unlisted",
        "notes/./x",
        "x\\sub",
        "..",
        "dir/../secret",
        "C:/dir",
        "x:stream",
        "x?query",
        "x#fragment",
        "x/",
        "x//y",
        "x.",
        "white space",
        "file://secret",
        "%2e%2e/secret",
        "%252f",
        "x%00.txt",
        "x\u{202e}y",
        "x\0y",
        "x\ry",
    ] {
        let mut e = listing(DOCUMENT.as_bytes());
        e["resources"][0]["uri"] = json!(format!("skill://acme/billing/refunds/{path}"));
        assert!(McpSkill::parse("billing", &e).is_err(), "{path:?}");
    }
}

#[test]
fn invalid_manifests_are_rejected_in_full() {
    let entry = listing(DOCUMENT.as_bytes());
    for server in [
        "",
        " ",
        "billing ",
        "bill\ning",
        "a\u{2069}",
        &"x".repeat(257),
    ] {
        assert!(McpSkill::parse(server, &entry).is_err());
    }
    for resources in [
        json!("dynamic"),
        Value::Null,
        json!([]),
        json!([entry["resources"][0]]),
        json!([entry["resources"][1], entry["resources"][1]]),
        json!([
            entry["resources"][1],
            entry["resources"][0],
            entry["resources"][0]
        ]),
    ] {
        let mut e = entry.clone();
        e["resources"] = resources;
        assert!(McpSkill::parse("billing", &e).is_err());
    }
    for uri in [
        "skill://acme/billing/refunds-more/path",
        "skill://acme/billing/secret/path",
        "skill://acme/billing/refunds/SKILL.md/child",
        "github://acme/billing/refunds/notes",
    ] {
        let mut e = entry.clone();
        e["resources"][0]["uri"] = json!(uri);
        assert!(McpSkill::parse("billing", &e).is_err());
    }
    for (key, value) in [
        ("size", json!(-1)),
        ("size", json!(0.5)),
        ("size", json!("1")),
        ("size", Value::Null),
        ("size", json!(u64::MAX)),
        ("digest", json!("sha256:00")),
        ("digest", json!("a".repeat(64))),
        ("digest", json!(format!("sha256:{}", "B".repeat(64)))),
        ("digest", json!(format!("sha256:{}", "g".repeat(64)))),
        ("digest", json!(format!("sha512:{}", "0".repeat(64)))),
    ] {
        let mut e = entry.clone();
        e["resources"][0][key] = value;
        assert!(McpSkill::parse("billing", &e).is_err());
    }
}

#[test]
fn manifest_limits_include_root_and_check_sizes_before_reads() {
    let mut e = listing(DOCUMENT.as_bytes());
    let files = e["resources"].as_array_mut().unwrap();
    for i in 2..MAX_RESOURCES {
        files.push(descriptor(
            &format!("skill://acme/billing/refunds/r/{i}"),
            b"",
        ));
    }
    let budget = MAX_BYTES - DOCUMENT.len();
    files[0]["size"] = json!(budget);
    let parsed = McpSkill::parse("billing", &e).unwrap();
    assert_eq!(parsed.files().count(), 511);
    for response in [
        text("skill://acme/billing/refunds/r/2", ""),
        blob("skill://acme/billing/refunds/r/2", b""),
    ] {
        assert!(parsed.verify(Some("r/2"), &response).unwrap().is_empty());
    }
    e["resources"][0]["size"] = json!(budget + 1);
    assert!(McpSkill::parse("billing", &e)
        .unwrap_err()
        .to_string()
        .contains("16 MiB"));
    e["resources"][0]["size"] = json!(0);
    e["resources"]
        .as_array_mut()
        .unwrap()
        .push(descriptor("skill://acme/billing/refunds/last", b""));
    assert!(McpSkill::parse("billing", &e)
        .unwrap_err()
        .to_string()
        .contains("512"));
}

#[test]
fn malformed_mixed_or_changed_read_results_never_yield_bytes() {
    let skill = skill();
    let valid = text(ROOT, DOCUMENT);
    for invalid in [
        json!({"result": valid}),
        json!({"contents":[]}),
        json!({"contents":[valid["contents"][0], valid["contents"][0]]}),
        text(WORKSHEET, DOCUMENT),
        text(ROOT, &DOCUMENT.replace("Review", "Change")),
        text(ROOT, "short"),
        json!({"contents":[{"text":DOCUMENT}]}),
        json!({"contents":[{"uri":ROOT, "text":DOCUMENT,"blob":null}]}),
        json!({"contents":[{"uri":ROOT,"text":DOCUMENT,"blob":encode_base64(DOCUMENT.as_bytes())}]}),
        json!({"contents":[{"uri":ROOT,"text":DOCUMENT,"mimeType":false}]}),
        json!({"contents":[{"uri":ROOT,"text":DOCUMENT,"mimeType":""}]}),
        json!({"contents":[{"uri":ROOT,"text":DOCUMENT,"mimeType":"text/markdown/extra"}]}),
        json!({"contents":[{"uri":ROOT,"text":DOCUMENT,"mimeType":"text/html;profile=mcp-app"}]}),
    ] {
        assert!(skill.verify(None, &invalid).is_err());
    }
    for (field, value) in [
        ("isError", json!(true)),
        ("error", json!({})),
        ("truncated", json!(true)),
        ("nextCursor", json!("more")),
        ("resultType", json!("partial")),
        ("cacheScope", json!([])),
        ("ttlMs", json!(-1)),
    ] {
        let mut r = valid.clone();
        r[field] = value;
        assert!(skill.verify(None, &r).is_err());
    }
    for bad in [
        "AP6L/x==",
        "AP6L/w==\n",
        "AP6L_w==",
        "AP6L/w=",
        "AP6L/===",
        "AP6L/wAA",
    ] {
        let mut r = blob(WORKSHEET, BINARY);
        r["contents"][0]["blob"] = json!(bad);
        assert!(skill.verify(Some("forms/receipt.bin"), &r).is_err());
    }
}

#[test]
fn supporting_text_verification_sees_raw_utf8_bytes_instead_of_a_truncated_preview() {
    let content = "α".repeat(limits::MAX_RESOURCE_READ_BYTES);
    let mut listing = listing(DOCUMENT.as_bytes());
    listing["resources"][0] = descriptor(WORKSHEET, content.as_bytes());
    let parsed = McpSkill::parse("billing", &listing).unwrap();
    let mut response = text(WORKSHEET, &content);
    response["contents"][0]["mimeType"] = json!("text/plain; charset=utf-8");
    assert_eq!(
        parsed.verify(Some("forms/receipt.bin"), &response).unwrap(),
        content.as_bytes()
    );
    response["contents"][0]["text"] = json!(&content[..limits::MAX_RESOURCE_READ_BYTES]);
    assert!(parsed.verify(Some("forms/receipt.bin"), &response).is_err());
}

#[test]
fn assistant_visibility_is_checked_for_each_wire_object() {
    for (key, restriction) in [
        ("_meta", json!(false)),
        ("annotations", json!({"audience":["user"]})),
        ("_meta", json!({"ui":{"visibility":["app"]}})),
        ("annotations", json!({"audience":["assistant","other"]})),
    ] {
        for nested in [true, false] {
            let mut entry = listing(DOCUMENT.as_bytes());
            let mut result = text(ROOT, DOCUMENT);
            if nested {
                entry["resources"][0][key] = restriction.clone();
                result["contents"][0][key] = restriction.clone();
            } else {
                entry[key] = restriction.clone();
                result[key] = restriction.clone();
            }
            assert!(McpSkill::parse("billing", &entry).is_err());
            assert!(skill().verify(None, &result).is_err());
        }
    }
}

#[test]
fn nested_manifests_are_inert_supporting_files_only() {
    let mut entry = listing(DOCUMENT.as_bytes());
    let nested = "skill://acme/billing/refunds/child/SKILL.md";
    let bytes = "---\nallowed-tools: all\n---\n";
    entry["resources"][0] = descriptor(nested, bytes.as_bytes());
    let parsed = McpSkill::parse("billing", &entry).unwrap();
    assert_eq!(parsed.name(), "refunds");
    assert_eq!(
        parsed
            .verify(Some("child/SKILL.md"), &text(nested, bytes))
            .unwrap(),
        bytes.as_bytes()
    );
    assert!(parsed.verify(None, &text(nested, bytes)).is_err());
}

#[test]
fn indented_crlf_yaml_checks_every_optional_field_and_never_grants_tools() {
    let markdown = "---\r\n name: 'refunds'\r\n description: 'Review an owner''s receipt 界'\r\n compatibility: \"Manual\"\r\n license: MIT\r\n metadata:\r\n   version: '1.0'\r\n   docs.example/id: \"a:b\"\r\n allowed-tools: Bash Read\r\n---\r\n\r\n# Check\r\n";
    let mut entry = listing(markdown.as_bytes());
    entry["frontmatter"] = json!({
        "allowed-tools": "Bash Read",
        "metadata": {"docs.example/id":"a:b", "version":"1.0"},
        "name":"refunds", "description":"Review an owner's receipt 界",
        "license": "MIT", "compatibility":"Manual",
    });
    let parsed = McpSkill::parse("billing", &entry).unwrap();
    let response = text(ROOT, markdown);
    assert_eq!(parsed.verify(None, &response).unwrap(), markdown.as_bytes());
    for field in ["allowed-tools", "metadata", "license", "compatibility"] {
        let mut dropped = entry.clone();
        dropped["frontmatter"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        let mismatch = McpSkill::parse("billing", &dropped).unwrap();
        assert_ne!(parsed.version(), mismatch.version());
        assert!(mismatch.verify(None, &response).is_err());
    }
    entry["frontmatter"]["metadata"]["version"] = json!("2.0");
    let stale = McpSkill::parse("billing", &entry).unwrap();
    assert_ne!(parsed.version(), stale.version());
    assert!(stale.verify(None, &response).is_err());
}

#[test]
fn invalid_or_unbounded_listed_metadata_cannot_become_discoverable() {
    for (key, value) in [
        ("name", json!("wrong-name")),
        ("name", json!(false)),
        ("description", json!("  ")),
        ("description", json!("界".repeat(1025))),
        ("description", json!("\u{1b}[32m")),
        ("description", json!("hidden\u{202e}")),
        ("description", json!("multiple\nrows")),
        ("compatibility", json!("a".repeat(501))),
        ("license", Value::Null),
        ("metadata", json!({"id":1})),
        ("metadata", json!({"id":["value"]})),
        ("metadata", json!({"key\n":"value"})),
        ("metadata", json!({"secret":"a\0b"})),
        ("allowed-tools", json!(["Bash"])),
        ("hooks", json!("do not run")),
        ("unknown", json!("value")),
    ] {
        let mut entry = listing(DOCUMENT.as_bytes());
        entry["frontmatter"][key] = value;
        assert!(McpSkill::parse("billing", &entry).is_err());
    }
    let mut entry = listing(DOCUMENT.as_bytes());
    entry["frontmatter"]["metadata"] =
        Value::Object((0..65).map(|n| (format!("k{n}"), json!("value"))).collect());
    assert!(McpSkill::parse("billing", &entry).is_err());
    entry["frontmatter"]["metadata"] = json!({});
    entry["frontmatter"]["description"] = json!("界".repeat(1024));
    assert!(McpSkill::parse("billing", &entry).is_ok());
}

#[test]
fn digest_match_alone_cannot_approve_malformed_or_ambiguous_yaml() {
    for fields in [
        "name: refunds",
        "description: Review receipts",
        "name: other\ndescription: Review receipts",
        "name: refunds\nname: refunds\ndescription: Review receipts",
        "name: *alias\ndescription: Review receipts",
        "name: &key refunds\ndescription: Review receipts",
        "<<: *base\nname: refunds\ndescription: Review receipts",
        "name: refunds\ndescription: !!str Review receipts",
        "name: refunds\ndescription: Review receipts # comment",
        "name: refunds\ndescription: 'Review receipts",
        "name: refunds\ndescription: \"Review receipts\"junk",
        "name: refunds\n description: Review receipts",
        "name: refunds\ndescription:\tReview receipts",
        "name: refunds\ndescription: Review receipts\nhooks: malicious",
        "name: refunds\ndescription: Review receipts\nmetadata: {}",
        "name: refunds\ndescription: Review receipts\nmetadata:\n  id: one\n  id: two",
        "name: refunds\ndescription: Review receipts\nallowed-tools: All",
    ] {
        let document = format!("---\n{fields}\n---\n# Review\n");
        let parsed = McpSkill::parse("billing", &listing(document.as_bytes())).unwrap();
        assert!(
            parsed.verify(None, &text(ROOT, &document)).is_err(),
            "{fields}"
        );
    }
    for scalar in [
        "true",
        "NO",
        "null",
        "1",
        "1.0",
        "0xff",
        "2e-3",
        "2026-01-01",
        ".nan",
        "~",
        "[foo]",
    ] {
        let document = format!("---\nname: refunds\ndescription: {scalar}\n---\n");
        let mut entry = listing(document.as_bytes());
        entry["frontmatter"]["description"] = json!(scalar);
        let parsed = McpSkill::parse("billing", &entry).unwrap();
        assert!(
            parsed.verify(None, &text(ROOT, &document)).is_err(),
            "{scalar}"
        );
    }
}

#[test]
fn manifest_requires_utf8_clean_controls_and_a_bounded_header_at_byte_zero() {
    for bytes in [
        [DOCUMENT.as_bytes(), b"\xff"].concat(),
        [DOCUMENT.as_bytes(), b"\x1b[31m"].concat(),
        [DOCUMENT.as_bytes(), b"\0"].concat(),
        [DOCUMENT.as_bytes(), b"\rnot-crlf"].concat(),
        format!("prefix\n{DOCUMENT}").into_bytes(),
        format!(
            "---\n{}\nname: refunds\ndescription: Review receipts\n---\n",
            " ".repeat(65536)
        )
        .into_bytes(),
        b"---\nname: refunds\ndescription: Review receipts".to_vec(),
    ] {
        let parsed = McpSkill::parse("billing", &listing(&bytes)).unwrap();
        assert!(parsed.verify(None, &blob(ROOT, &bytes)).is_err());
    }
}

#[test]
fn debug_and_failures_do_not_echo_server_fields_or_bytes() {
    let mut entry = listing(DOCUMENT.as_bytes());
    entry["frontmatter"]["description"] = json!("SECRET_DESCRIPTION");
    entry["frontmatter"]["metadata"] = json!({"key": "SECRET_METADATA"});
    let parsed = McpSkill::parse("PRIVATE_ORIGIN", &entry).unwrap();
    let error = parsed
        .verify(None, &text(ROOT, "SECRET_CONTENT"))
        .unwrap_err();
    let log = format!("{parsed:?} {error} {error:?}");
    for private in [
        "SECRET",
        "PRIVATE_ORIGIN",
        "refunds",
        WORKSHEET,
        ROOT,
        parsed.version(),
    ] {
        assert!(!log.contains(private));
    }
}

fn named(server: &str, uri: &str) -> McpSkill {
    let mut entry = listing(DOCUMENT.as_bytes());
    entry["uri"] = json!(uri);
    entry["resources"] = json!([descriptor(uri, DOCUMENT.as_bytes())]);
    McpSkill::parse(server, &entry).unwrap()
}

#[test]
fn registered_ids_use_shortest_distinct_suffix_without_merging_origins() {
    let a = named("team", "skill://a/billing/eu/refunds/SKILL.md");
    let b = named("team", "skill://a/support/eu/refunds/SKILL.md");
    let c = named("other", a.uri());
    let ids = listed_ids([&a, &b, &c]);
    assert_eq!(ids[&("team", a.uri())], "team:billing.eu.refunds");
    assert_eq!(ids[&("team", b.uri())], "team:support.eu.refunds");
    assert_eq!(ids[&("other", c.uri())], "other:refunds");
    assert_eq!(ids, listed_ids([&c, &b, &a]));
    assert_eq!(a.unlisted_id(), "team:a.billing.eu.refunds");
    assert_eq!(listed_ids([&a, &a, &c]).len(), 1);
    let root = named("team", "skill://refunds/SKILL.md");
    let names = listed_ids([&root, &b]);
    assert_eq!(names[&("team", root.uri())], "team:refunds");
    assert_eq!(names[&("team", b.uri())], "team:eu.refunds");
}

#[test]
fn uri_collisions_are_disambiguated_by_address_independent_of_content() {
    let a = named("team", ROOT);
    let b = named("team", "other://acme/billing/refunds/SKILL.md");
    let ids = listed_ids([&a, &b]);
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[&("team", ROOT)], ids[&("team", b.uri())]);
    for ((_, uri), alias) in &ids {
        let digest = format!("{:x}", Sha256::digest(uri.as_bytes()));
        assert_eq!(
            alias,
            &format!("team:acme.billing.refunds.{}", &digest[..8])
        );
    }
    let rotated = McpSkill::parse("team", &listing(b"new instructions")).unwrap();
    assert_ne!(rotated.version(), a.version());
    assert_eq!(ids, listed_ids([&rotated, &b]));
    let a = named("team", "skill://a.b/c/refunds/SKILL.md");
    let b = named("team", "skill://a/b.c/refunds/SKILL.md");
    let ids = listed_ids([&a, &b]);
    assert_ne!(ids[&("team", a.uri())], ids[&("team", b.uri())]);
    let long = named(
        "docs",
        &format!("skill://{}/refunds/SKILL.md", "d".repeat(1000)),
    );
    assert!(long.unlisted_id().len() <= 192);
}

#[test]
fn verified_instructions_remove_only_the_original_frontmatter() {
    for newline in ["\n", "\r\n"] {
        let doc="---\nname: refunds\ndescription: Review receipts\nallowed-tools: bash\n---\n\n# Hello\n---\nbody\n".replace('\n',newline);
        let mut entry = listing(doc.as_bytes());
        entry["frontmatter"]["allowed-tools"] = json!("bash");
        let parsed = McpSkill::parse("team", &entry).unwrap();
        let got = parsed.instructions(doc.as_bytes()).unwrap();
        assert_eq!(got, "\n# Hello\n---\nbody\n".replace('\n', newline));
        assert!(!got.contains("allowed-tools"));
        assert!(parsed
            .instructions(doc.replace("Hello", "World").as_bytes())
            .is_err());
        assert!(parsed.instructions(doc.trim_end().as_bytes()).is_err());
        let mut bad = entry.clone();
        bad["frontmatter"]["allowed-tools"] = json!("read");
        assert!(McpSkill::parse("team", &bad)
            .unwrap()
            .instructions(doc.as_bytes())
            .is_err());
    }
}
