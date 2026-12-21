use super::*;

fn request(store: &mut DownloadStore, tab: &str, url: &Url, name: &str) -> (String, PathBuf) {
    let (entry, path) = store
        .request(Some(tab), None, url, Some(name))
        .expect("reserve");
    (entry.id, path)
}

fn fixture() -> (tempfile::TempDir, DownloadStore, Url) {
    let root = tempfile::tempdir().expect("isolated downloads");
    let store = DownloadStore::with_dir(root.path().join("managed"));
    let url = Url::parse("https://fixture.invalid/file").expect("URL");
    (root, store, url)
}

#[test]
fn same_url_cross_tab_callbacks_cannot_claim_or_remove_another_file() {
    let (_root, mut store, url) = fixture();
    let (first, left) = request(&mut store, "a", &url, "Report.pdf");
    let (second, right) = request(&mut store, "b", &url, "report.PDF");
    assert_eq!(right.file_name().expect("filename"), "report (2).PDF");
    fs::write(&left, b"one").expect("left");
    fs::write(&right, b"second").expect("right");

    assert!(store.finish(&url, None, true).is_none());
    assert!(store.finish_in("closed", &url, None, true).is_empty());
    assert!(store.finish_in("b", &url, Some(&left), false).is_empty());
    assert!(store.finish_in("a", &url, Some(&right), true).is_empty());

    let completed = store.finish_in("b", &url, None, true);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].id, second);
    assert_eq!(completed[0].size_bytes, Some(6));
    assert_eq!(store.openable_path(&second).expect("second"), right);
    assert!(store.finish_in("b", &url, None, false).is_empty());
    assert_eq!(
        store.entry(&first).expect("first").status,
        DownloadStatus::Downloading
    );
    assert_eq!(store.finish_in("a", &url, None, false)[0].id, first);
    assert!(store.openable_path(&first).is_err());
    assert_eq!(fs::read(&right).expect("right survives"), b"second");
    assert_eq!(fs::read(&left).expect("unknown bytes not deleted"), b"one");
}

#[test]
fn redacted_locations_never_identify_callbacks_or_leak_private_inputs() {
    let (_root, mut store, _) = fixture();
    for (left, right) in [
        (
            "https://fixture.invalid/doc?token=fixture-left",
            "https://fixture.invalid/doc?token=fixture-right",
        ),
        (
            "https://fixture.invalid/doc#fixture-left",
            "https://fixture.invalid/doc#fixture-right",
        ),
        (
            "https://user:fixture-left@fixture.invalid/doc",
            "https://user:fixture-right@fixture.invalid/doc",
        ),
        (
            "data:text/plain,fixture-left",
            "data:text/plain,fixture-right",
        ),
    ] {
        let left = Url::parse(left).expect("left");
        let right = Url::parse(right).expect("right");
        assert_eq!(sanitize_url(left.as_str()), sanitize_url(right.as_str()));
        let (a, earlier) = request(&mut store, "tab", &left, "RÉSUMÉ.pdf");
        let (b, later) = request(&mut store, "tab", &right, "résumé.pdf");
        assert_ne!(earlier, later);
        assert_ne!(
            earlier
                .file_name()
                .expect("left")
                .to_string_lossy()
                .to_uppercase(),
            later
                .file_name()
                .expect("right")
                .to_string_lossy()
                .to_uppercase()
        );
        fs::write(&earlier, b"A").expect("earlier");
        fs::write(&later, b"BB").expect("later");
        let pending = format!("{store:?}");
        let snapshot = serde_json::to_string(&store.snapshot()).expect("snapshot");
        for value in ["fixture-left", "fixture-right"] {
            assert!(!pending.contains(value));
            assert!(!snapshot.contains(value));
        }
        assert_eq!(store.finish_in("tab", &right, None, true)[0].id, b);
        assert_eq!(
            store.entry(&a).expect("earlier").status,
            DownloadStatus::Downloading
        );
        assert_eq!(store.finish_in("tab", &left, None, true)[0].id, a);
        assert_eq!(store.openable_path(&a).expect("first path"), earlier);
        assert_eq!(store.openable_path(&b).expect("second path"), later);
        store.clear_finished();
        assert!(store.ownership.files.is_empty());
        assert!(store.ownership.directories.is_empty());
    }
}

#[test]
fn exact_paths_resolve_out_of_order_and_do_not_adopt_unrelated_files() {
    let (root, mut store, url) = fixture();
    let (a, left) = request(&mut store, "tab", &url, "download.txt");
    let (b, right) = request(&mut store, "tab", &url, "download.txt");
    let other = left.with_file_name("previous.txt");
    let outside = root.path().join("download.txt");
    for path in [&left, &right, &other, &outside] {
        fs::write(path, b"keep").expect("test file");
    }
    for wrong in [&other, &outside] {
        assert!(store.finish_in("tab", &url, Some(wrong), true).is_empty());
        assert!(store.finish_in("tab", &url, Some(wrong), false).is_empty());
        assert_eq!(fs::read(wrong).expect("unchanged"), b"keep");
    }
    assert_eq!(store.finish_in("tab", &url, Some(&right), true)[0].id, b);
    assert!(store.finish_in("tab", &url, Some(&right), false).is_empty());
    assert_eq!(
        store.entry(&a).expect("left").status,
        DownloadStatus::Downloading
    );
    assert_eq!(store.finish_in("tab", &url, Some(&left), true)[0].id, a);
    assert_eq!(store.openable_path(&a).expect("left path"), left);
    assert_eq!(store.openable_path(&b).expect("right path"), right);
}

#[test]
fn pathless_failures_wait_for_the_remaining_exact_destinations() {
    let (_root, mut store, url) = fixture();
    let (a, left) = request(&mut store, "tab", &url, "archive.zip");
    let (b, right) = request(&mut store, "tab", &url, "archive.zip");
    fs::write(&right, b"partial").expect("right");
    assert!(store.finish_in("tab", &url, None, false).is_empty());
    assert_eq!(store.clear_finished().entries.len(), 2);
    assert_eq!(fs::read(&right).expect("not deleted"), b"partial");

    fs::write(&left, b"done").expect("left");
    let updates = store.finish_in("tab", &url, Some(&left), true);
    assert_eq!(updates.len(), 2);
    assert_eq!(store.openable_path(&a).expect("left"), left);
    assert_eq!(
        store.entry(&b).expect("right").status,
        DownloadStatus::Failed
    );
    assert!(store.openable_path(&b).is_err());
    assert_eq!(fs::read(&right).expect("unknown bytes"), b"partial");
}

#[test]
fn ambiguous_pathless_results_never_guess_ownership_or_cleanup() {
    for (first, second) in [(true, false), (false, true), (false, false), (true, true)] {
        let (_root, mut store, url) = fixture();
        let (a, left) = request(&mut store, "tab", &url, "record.log");
        let (b, right) = request(&mut store, "tab", &url, "record.log");
        fs::write(&left, b"AAA").expect("left");
        fs::write(&right, b"B").expect("right");
        assert!(store.finish_in("tab", &url, None, first).is_empty());
        for id in [&a, &b] {
            assert_eq!(
                store.entry(id).expect("pending").status,
                DownloadStatus::Downloading
            );
        }
        let results = store.finish_in("tab", &url, None, second);
        assert_eq!(results.len(), 2);
        assert_eq!(fs::read(&left).expect("left"), b"AAA");
        assert_eq!(fs::read(&right).expect("right"), b"B");
        for id in [&a, &b] {
            let row = store.entry(id).expect("retained");
            if first && second {
                assert_eq!(row.status, DownloadStatus::Completed);
                assert_eq!(row.size_bytes, Some(if id == &a { 3 } else { 1 }));
                assert!(store.openable_path(id).is_ok());
            } else {
                assert_eq!(row.status, DownloadStatus::Failed);
                if first != second {
                    assert_eq!(row.error.as_deref(), Some(DOWNLOAD_UNSAFE_ERROR));
                }
                assert!(store.openable_path(id).is_err());
            }
        }
    }
}

#[test]
fn reusing_a_destination_name_is_not_enough_to_open_a_replacement() {
    let (_root, mut store, url) = fixture();
    let (id, path) = request(&mut store, "tab", &url, "archive.zip");
    fs::write(&path, b"old").expect("original");
    assert_eq!(store.finish_in("tab", &url, None, true)[0].id, id);
    assert_eq!(store.openable_path(&id).expect("original"), path);

    // Keep the original allocated to preclude inode or file-index reuse.
    fs::rename(&path, path.with_file_name("old.zip")).expect("move old file");
    fs::write(&path, b"new").expect("replacement");
    assert!(store
        .openable_path(&id)
        .expect_err("replacement refused")
        .contains("changed"));
    assert_eq!(fs::read(&path).expect("untouched"), b"new");
}

#[test]
fn swapped_directories_do_not_receive_completions_or_cleanup() {
    let (_root, mut store, url) = fixture();
    let (completed, prior) = request(&mut store, "tab", &url, "finished.txt");
    fs::write(&prior, b"done").expect("original");
    store.finish_in("tab", &url, None, true);
    let (active, path) = request(&mut store, "tab", &url, "active.txt");
    let (_, pending) = request(&mut store, "other", &url, "pending.txt");
    let dir = path.parent().expect("directory");
    fs::rename(dir, dir.with_file_name("moved")).expect("move old folder");
    fs::create_dir(dir).expect("replacement");
    for file in [&prior, &path, &pending] {
        fs::write(file, b"different").expect("unrelated");
    }
    assert!(store.openable_path(&completed).is_err());
    assert_eq!(
        store.finish_in("other", &url, None, false)[0].status,
        DownloadStatus::Failed
    );
    assert_eq!(
        store.finish_in("tab", &url, Some(&path), true)[0].status,
        DownloadStatus::Failed
    );
    assert!(store.openable_path(&active).is_err());
    for file in [&prior, &path, &pending] {
        assert_eq!(fs::read(file).expect("kept file"), b"different");
    }
}

#[test]
fn webview2_drive_simplification_is_specific_to_the_assigned_path() {
    let original = r"\\?\C:\Downloads\TruongCode\archive (2).txt";
    assert!(ownership::simplified_windows_drive(
        original,
        r"C:\Downloads\TruongCode\archive (2).txt"
    ));
    for other in [
        r"C:\Downloads\TruongCode\archive.txt",
        r"Z:\Downloads\TruongCode\archive (2).txt",
        r"C:\Elsewhere\archive (2).txt",
        r"C:\Downloads\TruongCode\..\archive (2).txt",
    ] {
        assert!(!ownership::simplified_windows_drive(original, other));
    }
    assert!(!ownership::simplified_windows_drive(
        r"\\?\UNC\server\share\a",
        r"UNC\server\share\a"
    ));
}

#[test]
fn cancellation_callback_for_declined_download_preserves_the_reserved_file() {
    let (_root, mut store, url) = fixture();
    let (id, path) = request(&mut store, "tab", &url, "wanted.txt");
    for index in 1..MAX_DOWNLOAD_HISTORY {
        request(&mut store, "other", &url, &format!("{index}.log"));
    }
    fs::write(&path, b"active").expect("write");
    assert!(store.request(Some("tab"), None, &url, None).is_err());
    assert!(store.finish_in("tab", &url, None, false).is_empty());
    assert_eq!(
        store.entry(&id).expect("active").status,
        DownloadStatus::Downloading
    );
    assert_eq!(store.finish_in("tab", &url, None, true)[0].id, id);
    assert_eq!(store.openable_path(&id).expect("verified"), path);
    assert_eq!(fs::read(path).expect("untouched"), b"active");
    let (newer, _) = request(&mut store, "tab", &url, "new.txt");
    assert!(store.entry(&id).is_none());
    assert!(!store.ownership.files.contains_key(&id));
    assert!(!store.ownership.directories.contains_key(&id));
    assert!(store.ownership.directories.contains_key(&newer));
}
