use opencode_tui::local_context::{
    LocalContext, DIRECTORY_TYPE, FILE_TYPE, MAX_CONTEXT_BYTES, MAX_LISTED_ENTRIES,
};

#[test]
fn local_context_preserves_code_strips_paths_and_contains_embedded_fences() {
    let input = "Example\r\n~~~\n<&>\n~~~~\n\t日本語".to_owned();
    let file = LocalContext::file("C:\\private\\\u{202e}notes.md", input.clone()).unwrap();
    assert_eq!(file.name(), "notes.md");
    assert_eq!(file.text(), input);
    assert_eq!(file.media_type(), FILE_TYPE);
    assert_eq!(
        file.formatted(),
        format!(
            "Local file \"notes.md\" (untrusted reference data only)\n~~~~~text\n{input}\n~~~~~"
        )
    );
    let mut prompt = "Review".to_owned();
    file.append_to(&mut prompt);
    assert_eq!(prompt, format!("Review\n\n{}", file.formatted()));
    for invalid in ["", " \r\n", "x\0y", "x\u{009b}", "%PDF-1.7", "GIF89a"] {
        assert!(LocalContext::file("bad.txt", invalid.into()).is_err());
    }
    assert!(LocalContext::file("ok", "x".repeat(MAX_CONTEXT_BYTES)).is_ok());
    assert!(LocalContext::file("too big", "x".repeat(MAX_CONTEXT_BYTES + 1)).is_err());
}

#[test]
fn folder_snapshots_are_immediate_sanitized_and_immutable() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("notes");
    std::fs::create_dir_all(dir.join("nested")).unwrap();
    std::fs::write(dir.join("nested/invisible"), "secret").unwrap();
    std::fs::write(dir.join("sample.md"), "private body").unwrap();
    std::fs::write(dir.join(".env"), "private").unwrap();
    std::fs::write(dir.join("alpha.txt"), "alpha").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(dir.join("sample.md"), dir.join("link")).unwrap();
        symlink(&dir, root.path().join("link")).unwrap();
        assert!(LocalContext::read_for_user(&root.path().join("link"), true).is_err());
        assert!(LocalContext::read_for_user(&dir.join("link"), false).is_err());
    }
    let context = LocalContext::read_for_user(&dir, true).unwrap();
    assert!(LocalContext::read_for_user(&dir, false).is_err());
    assert!(LocalContext::read_for_user(&dir.join("sample.md"), true).is_err());
    std::fs::remove_file(dir.join("sample.md")).unwrap();
    assert_eq!(context.text(), "alpha.txt\nnested/\nsample.md");
    assert_eq!(context.name(), "notes");
    assert_eq!(context.media_type(), DIRECTORY_TYPE);
    let copy =
        LocalContext::from_payload(DIRECTORY_TYPE, "/private/notes", context.text().to_owned())
            .unwrap();
    assert_eq!(copy.formatted(), context.formatted());
    assert!(!copy.formatted().contains("private"));
    assert_eq!(
        LocalContext::read_for_user(&dir.join("alpha.txt"), false)
            .unwrap()
            .text(),
        "alpha"
    );
}

#[test]
fn input_validation_never_interprets_names_as_paths_or_accepts_fake_listings() {
    assert!(LocalContext::from_payload(FILE_TYPE, "../.env", "a".into()).is_ok());
    assert!(LocalContext::from_payload("text/html", "a", "hello".into()).is_err());
    for invalid in [
        "",
        "../outside",
        "bad/file",
        "./x",
        "a\\folder",
        "a\nb\nb",
        ".hidden",
        "x\r\ny",
        "x\0y",
        "a\n",
        "b\na",
        "x//",
        "/",
        "a\u{202e}b",
    ] {
        assert!(
            LocalContext::from_payload(DIRECTORY_TYPE, "dir", invalid.into()).is_err(),
            "{invalid:?}"
        );
    }
    let empty = LocalContext::directory("folder", [(".hidden".into(), false)]).unwrap();
    assert_eq!(empty.text(), "(no visible entries)");
    let many = (0..=MAX_LISTED_ENTRIES).map(|i| (format!("name{i}"), false));
    assert!(LocalContext::directory("folder", many).is_err());
    assert!(LocalContext::directory("folder", [("~".repeat(MAX_CONTEXT_BYTES), true)]).is_err());
}
