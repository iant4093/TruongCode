//! Scalability/coverage regression tests for the `@file` workspace index (T4.6).
//!
//! Before: `list_workspace_files` walked the whole workspace, sorted every path
//! and returned the alphabetically-first `limit` entries, so a monorepo with a
//! noisy `apps/desktop/...` tree starved `crates/`, `src/`, `docs/` and
//! `tests/` completely. Now the walk is bounded and the selection round-robins
//! across the directory tree; `search_workspace_files` answers `@` queries
//! server-side with the same fuzzy ranking as `filter_files`.

use opencode_tui::tui::completions::{
    filter_files, list_workspace_files, search_workspace_files, MAX_WORKSPACE_FILES,
};
use tempfile::TempDir;

/// Build a miniature monorepo: a large alphabetically-early `apps/` tree plus
/// sparse files in `crates/`, `src/`, `docs/`, `tests/`, ignored payloads and
/// root-level files.
fn monorepo() -> TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let write = |relative: &str| {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "x").expect("write");
    };
    for index in 0..300 {
        write(&format!(
            "apps/desktop/src/components/Component_{index:03}.tsx"
        ));
    }
    write("crates/tui/src/tui.rs");
    write("crates/tui/src/main.rs");
    write("crates/core/src/lib.rs");
    for index in 0..30 {
        for page in 0..3 {
            write(&format!("docs/guide_{index}/page_{page}.md"));
        }
    }
    for index in 0..40 {
        for case in 0..2 {
            write(&format!("tests/case_{index}/test_{case}.rs"));
        }
    }
    for index in 0..20 {
        for module in 0..2 {
            write(&format!("src/module_{index}/file_{module}.rs"));
        }
    }
    write("README.md");
    write("package.json");
    for index in 0..50 {
        write(&format!("node_modules/pkg/m_{index}.js"));
        write(&format!("target/debug/out_{index}.o"));
    }
    std::fs::write(root.join(".gitignore"), "node_modules/\ntarget/\n").expect("gitignore");
    temp
}

fn filter(files: &[String], query: &str) -> Vec<String> {
    filter_files(files, query, 10)
        .into_iter()
        .map(|matched| matched.path)
        .collect()
}

#[test]
fn directory_diverse_index_covers_every_top_level_directory() {
    let temp = monorepo();
    let root = temp.path();
    let files = list_workspace_files(root, MAX_WORKSPACE_FILES);
    assert_eq!(files.len(), MAX_WORKSPACE_FILES);

    let count = |prefix: &str| files.iter().filter(|path| path.starts_with(prefix)).count();
    for prefix in ["apps/", "crates/", "docs/", "src/", "tests/"] {
        assert!(
            count(prefix) > 0,
            "top-level directory `{prefix}` must be represented: {files:?}"
        );
    }
    // Not the old alphabetical prefix: apps/ has 300 files but cannot take the
    // whole index.
    assert!(
        count("apps/") < MAX_WORKSPACE_FILES,
        "apps/ must not consume the whole listing: {} of {}",
        count("apps/"),
        files.len()
    );
    assert!(count("docs/") >= 10, "docs/ coverage: {}", count("docs/"));
    assert!(
        count("tests/") >= 10,
        "tests/ coverage: {}",
        count("tests/")
    );
    assert!(
        count("crates/") >= 2,
        "crates/ coverage: {}",
        count("crates/")
    );
    assert!(count("src/") >= 10, "src/ coverage: {}", count("src/"));

    // Ignored payloads and hidden files never enter the index.
    assert!(!files.iter().any(|path| path.starts_with("node_modules/")));
    assert!(!files.iter().any(|path| path.starts_with("target/")));
    assert!(!files.iter().any(|path| path.contains(".gitignore")));
    // Root files are still included.
    assert!(files.contains(&"README.md".to_owned()));

    // A deep/rare directory is reachable by the same filtering the composer
    // does over the returned slice.
    assert!(
        filter(&files, "tui").contains(&"crates/tui/src/tui.rs".to_owned()),
        "@tui must match in a 10k-style monorepo: {:?}",
        filter(&files, "tui")
    );
    assert!(
        filter(&files, "guide_17")
            .iter()
            .any(|path| path.starts_with("docs/guide_17/")),
        "@guide_17 must match: {:?}",
        filter(&files, "guide_17")
    );
    assert!(
        filter(&files, "case_19")
            .iter()
            .any(|path| path.starts_with("tests/case_19/")),
        "@case_19 must match: {:?}",
        filter(&files, "case_19")
    );
    assert!(
        filter(&files, "module_15")
            .iter()
            .any(|path| path.starts_with("src/module_15/")),
        "@module_15 must match: {:?}",
        filter(&files, "module_15")
    );

    // Duplicates would waste slots and confuse React keys downstream.
    let mut unique = files.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), files.len(), "index must be duplicate-free");

    // Same input, same deterministic ordering.
    assert_eq!(files, list_workspace_files(root, MAX_WORKSPACE_FILES));
}

#[test]
fn search_helper_finds_deep_paths_and_respects_limit() {
    let temp = monorepo();
    let root = temp.path();

    let tui = search_workspace_files(root, "tui", 5);
    assert_eq!(
        tui.first().map(|matched| matched.path.as_str()),
        Some("crates/tui/src/tui.rs"),
        "rare deep @tui search must rank the exact file first: {tui:?}"
    );
    assert!(tui.len() <= 5);
    assert!(tui.iter().all(|matched| !matched
        .path
        .starts_with("apps/desktop/src/components/Component_0")));

    let case = search_workspace_files(root, "case_19", 5);
    assert!(
        case.iter()
            .any(|matched| matched.path.starts_with("tests/case_19/")),
        "search must reach a deep test directory: {case:?}"
    );
    assert!(search_workspace_files(root, "zzzz-no-such-path", 5).is_empty());
    assert!(search_workspace_files(root, "tui", 0).is_empty());
    assert_eq!(search_workspace_files(root, "tui", 1).len(), 1);
    assert!(search_workspace_files(root, "README", 5)
        .iter()
        .any(|matched| matched.path == "README.md"));
    // Ignored payloads are never searched.
    assert!(search_workspace_files(root, "pkg/m_4", 5).is_empty());
}

#[test]
fn small_workspace_listing_still_honours_gitignore_and_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    for (relative, body) in [
        ("src/main.rs", "fn main() {}"),
        ("src/lib.rs", ""),
        ("README.md", "# demo"),
        ("target/ignored.txt", ""),
        ("node_modules/pkg/index.js", ""),
        (".env", "SECRET=1"),
    ] {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, body).expect("write");
    }
    std::fs::write(root.join(".gitignore"), "target/\nnode_modules/\n").expect("gitignore");

    let files = list_workspace_files(root, MAX_WORKSPACE_FILES);
    assert!(files.contains(&"src/main.rs".to_owned()));
    assert!(files.contains(&"src/lib.rs".to_owned()));
    assert!(files.contains(&"README.md".to_owned()));
    assert!(!files.iter().any(|path| path.starts_with("target/")));
    assert!(!files.iter().any(|path| path.starts_with("node_modules/")));
    assert!(!files.iter().any(|path| path == ".env"));
    assert_eq!(list_workspace_files(root, 1).len(), 1);
    assert!(list_workspace_files(root, 0).is_empty());
}

#[test]
fn multi_thousand_file_workspace_stays_covered_and_bounded() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    // 4,000 tracked files across 8 top-level directories: under the candidate
    // budget, so the round-robin selection must cover every top-level dir even
    // though the first one alphabetically (`apps/`) holds half the files.
    for index in 0..2000 {
        let path = root
            .join("apps")
            .join(format!("dir_{:02}", index % 40))
            .join(format!("f_{index:03}.tsx"));
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "x").expect("write");
    }
    for top in [
        "crates", "src", "docs", "tests", "scripts", "packages", "tools",
    ] {
        for index in 0..250 {
            let path = root
                .join(top)
                .join(format!("d_{:02}", index % 10))
                .join(format!("f_{index:03}.rs"));
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, "x").expect("write");
        }
    }

    let files = list_workspace_files(root, MAX_WORKSPACE_FILES);
    assert_eq!(files.len(), MAX_WORKSPACE_FILES);
    for top in [
        "apps/",
        "crates/",
        "src/",
        "docs/",
        "tests/",
        "scripts/",
        "packages/",
        "tools/",
    ] {
        assert!(
            files.iter().any(|path| path.starts_with(top)),
            "top-level `{top}` must be represented in a 3,750-file workspace"
        );
    }
    assert!(
        filter(&files, "d_07")
            .iter()
            .any(|path| path.starts_with("crates/")),
        "deep crates query must match: {:?}",
        filter(&files, "d_07")
    );
}
