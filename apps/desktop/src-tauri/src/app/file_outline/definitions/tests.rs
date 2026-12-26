use super::*;

#[test]
fn viewer_points_skip_split_surrogates_line_ends_and_unpainted_columns() {
    let source = "a🦀b\r\n\nlast\n";
    for (line, column) in [(1, 1), (1, 2), (1, 4), (3, 4)] {
        assert!(point(source, line, column));
    }
    for (line, column) in [
        (0, 1),
        (1, 0),
        (1, 3),
        (1, 5),
        (1, 6),
        (2, 1),
        (3, 5),
        (4, 1),
        (usize::MAX, 1),
    ] {
        assert!(!point(source, line, column));
    }
    let long = "a".repeat(8300);
    assert!(point(&long, 1, 8193));
    assert!(!point(&long, 1, 8194));
}

#[test]
fn returned_names_must_also_be_valid_in_the_source_viewer() {
    for path in ["safe/üñí🦀.rs", "src/module.rs"] {
        assert!(viewer_path("/repo", path));
        assert!(viewer_path("C:/repo", path));
    }
    for path in [
        "src/\u{2028}name.rs",
        "src/hi\u{200b}.rs",
        "bad\u{feff}path.rs",
        "hidden\u{e0001}.rs",
    ] {
        assert!(!viewer_path("/repo", path));
    }
    for path in ["a*.rs", "src/a?b", "LPT².rs", "com¹.txt"] {
        assert!(viewer_path("/repo", path));
        assert!(!viewer_path("C:/repo", path));
        assert!(!viewer_path("//host/share/repo", path));
    }
    assert!(!viewer_path(&"x".repeat(8190), "src/test.rs"));
}

#[test]
fn only_published_unexpired_batches_can_open_files() {
    let mut batch = Batch {
        operation: &DEFINITION,
        lifetime: watch::channel(()).0,
        ready: None,
        entries: HashMap::new(),
    };
    assert!(!batch.current());
    // A newly booted Windows runner may have less uptime than MAX_AGE.
    // Advance the observation time from publication instead of backdating it.
    let ready = Instant::now();
    let tick = Duration::from_millis(1);
    batch.ready = Some(ready);
    assert!(batch.current());
    assert!(batch.current_at(ready));
    assert!(batch.current_at(ready + (MAX_AGE - tick)));
    assert!(!batch.current_at(ready + MAX_AGE));
    assert!(!batch.current_at(ready + MAX_AGE + tick));
}
