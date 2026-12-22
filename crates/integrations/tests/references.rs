//! Metadata must never grant file access or require checking out a repository.
use opencode_integrations::config::{load_references, ConfigPaths, ConfigScope, ReferenceError};
use std::fs;
use tempfile::TempDir;

fn fixture() -> (TempDir, ConfigPaths) {
    let t = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        t.path().join("etc"),
        t.path().join("data"),
        t.path().join("work"),
    );
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::create_dir_all(&paths.workspace_root).unwrap();
    (t, paths)
}

#[test]
fn local_aliases_resolve_lexically_without_loading_their_contents() {
    let (_t, p) = fixture();
    let none = load_references(&p).unwrap();
    assert_eq!(none.visible().count(), 0);
    assert_eq!(none.omitted(), 0);
    let absolute = p.workspace_root.join("not created");
    fs::write(
        &p.global_config,
        format!(
            r#"
[reference]
shared="./old"
legacy="./samples"
[references]
shared="../models"
absolute='{}'
[references.Design]
path="Design files"
description="   UI guide  "
hidden=true
"#,
            absolute.display()
        ),
    )
    .unwrap();
    fs::write(
        &p.project_config,
        r#"
[references]
notes = { path="docs/../notes", description="read\nme" }
"例"="./examples"
"#,
    )
    .unwrap();
    let catalog = load_references(&p).unwrap();
    assert_eq!(
        catalog
            .visible()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["absolute", "legacy", "notes", "shared", "例"]
    );
    assert_eq!(catalog.omitted(), 0);
    assert_eq!(
        catalog.get("shared").unwrap().directory(),
        p.global_config_dir.parent().unwrap().join("models")
    );
    assert_eq!(catalog.get("absolute").unwrap().directory(), absolute);
    let notes = catalog.get("notes").unwrap();
    assert_eq!(notes.scope, ConfigScope::Project);
    assert_eq!(notes.directory(), p.workspace_root.join("notes"));
    assert_eq!(notes.description, None);
    let design = catalog.get("Design").unwrap();
    assert_eq!(design.scope, ConfigScope::Global);
    assert_eq!(design.directory(), p.global_config_dir.join("Design files"));
    assert_eq!(design.description.as_deref(), Some("UI guide"));
    assert!(design.hidden);
    assert!(catalog.get("design").is_none());
    assert!(!absolute.exists());
}

#[test]
fn checkout_cannot_redirect_reserved_names_even_when_hidden_or_unsupported() {
    let (_t, p) = fixture();
    fs::write(
        &p.global_config,
        r#"
[references]
private={ path="personal", hidden=true }
docs="https://example.invalid/spec.git"
broken=false
"#,
    )
    .unwrap();
    fs::write(
        &p.project_config,
        r#"
[references]
private="./fake"
PRIVATE="./fake"
Docs="./fake"
broken="./fake"
safe="./safe"
"#,
    )
    .unwrap();
    let catalog = load_references(&p).unwrap();
    assert_eq!(
        catalog
            .visible()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["safe"]
    );
    assert_eq!(catalog.get("private").unwrap().scope, ConfigScope::Global);
    for name in ["broken", "PRIVATE", "Docs", "docs"] {
        assert!(catalog.get(name).is_none())
    }
    assert_eq!(catalog.omitted(), 6);
}

#[test]
fn reject_project_escapes_and_ambiguous_or_remote_declarations() {
    let (_t, p) = fixture();
    fs::write(
        &p.project_config,
        r#"
[references]
sibling="../outside"
hidden="./folder/.git"
home="~/notes"
remote={path="git://example.invalid/r"}
mixed={path="docs", repository="sample/repo"}
git="example/repo"
branch={path="docs", branch="main"}
unc='\\server\other'
url="//example.invalid"
ads="./file:stream"
"-flag"="./bad"
".hidden"="./bad"
"bad/key"="./bad"
"bad\nname"="./bad"
typo={path="./notes",hidden="true"}
description={path=".",description="bad\u202etest"}
good="./stuff"
"#,
    )
    .unwrap();
    let catalog = load_references(&p).unwrap();
    assert_eq!(catalog.omitted(), 15);
    assert_eq!(catalog.visible().count(), 2);
    assert!(catalog.get("description").unwrap().description.is_none());
    assert_eq!(
        catalog.get("good").unwrap().directory(),
        p.workspace_root.join("stuff")
    );
}

#[test]
fn bound_declarations_and_keep_config_secrets_out_of_errors() {
    let (_t, p) = fixture();
    let rows = (0..257)
        .map(|i| format!("r{i}='./r{i}'\n"))
        .collect::<String>();
    fs::write(&p.global_config, format!("[references]\n{rows}")).unwrap();
    assert!(matches!(load_references(&p), Err(ReferenceError::TooMany)));
    for input in [
        "references=12",
        "[references]\na='credential_without_ending_quote",
    ] {
        fs::write(&p.global_config, input).unwrap();
        let Err(e) = load_references(&p) else {
            panic!("accepted malformed table")
        };
        assert_eq!(e, ReferenceError::Unavailable);
        assert!(!format!("{e} {e:?}").contains("credential"));
    }
}

#[cfg(unix)]
#[test]
fn reject_project_config_link_outside_workspace() {
    let (_t, p) = fixture();
    fs::write(&p.global_config, "[references]\nlocal='./local'").unwrap();
    std::os::unix::fs::symlink(&p.global_config, &p.project_config).unwrap();
    assert!(matches!(
        load_references(&p),
        Err(ReferenceError::Unavailable)
    ));
}

#[test]
fn serializable_listing_has_no_private_paths_values_or_hidden_aliases() {
    let (_t, p) = fixture();
    fs::write(&p.global_config,"[references]\nmore={path='./source-folder',description='Guides'}\nquiet={path='./not-shared',hidden=true}\nrepo='https://example.invalid'").unwrap();
    fs::write(&p.project_config, "[references]\napi='./services'").unwrap();
    let listing = load_references(&p).unwrap().listing();
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        serde_json::json!({
            "references":[
                {"name":"api","description":null,"scope":"project"},
                {"name":"more","description":"Guides","scope":"global"}
            ],
            "omitted":1
        })
    );
}

#[test]
fn edits_reserve_hidden_invalid_case_folded_and_overlapping_names_from_both_layers() {
    let (_t, p) = fixture();
    let text = r#"
[reference]
both="./legacy"
docs="./docs"
[references]
both="./current"
private={path="./private",hidden=true}
modern={path="./new",feature=true}
bad="https://example.com"
code="./lib"
safe="./ok"
"#;
    fs::write(&p.global_config, text).unwrap();
    fs::write(
        &p.project_config,
        "[reference]\nCODE='./src'\nproject='./logs'\n",
    )
    .unwrap();
    let catalog = load_references(&p).unwrap();
    for name in [
        "both", "private", "modern", "bad", "code", "CODE", "project", "Docs", ".env", "-a", "",
        "a/b",
    ] {
        assert!(!catalog.can_add(name), "{name}");
        assert!(!catalog.can_remove(name), "{name}");
    }
    assert!(catalog.can_remove("docs"));
    assert!(catalog.can_remove("safe"));
    assert!(catalog.can_add("new.alias"));
    assert!(!catalog.can_add(&"é".repeat(41)));
    let version = catalog.revision();
    let preview = |s: &str| {
        opencode_integrations::config::ReferenceCatalog::from_global(&p, Some(s)).unwrap()
    };
    assert!(preview(text).revision() == version);
    assert!(preview(&format!("{text}\n# new")).revision() != version);
    fs::write(
        &p.project_config,
        "# Project changed\n[reference]\nCODE='./src'\nproject='./logs'\n",
    )
    .unwrap();
    assert!(preview(text).revision() != version);
}
