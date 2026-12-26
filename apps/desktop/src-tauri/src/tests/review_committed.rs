//! A historical review can export its exact committed patch. It cannot
//! substitute the displayed checkout for missing context or image bytes.
use super::{
    review_image::{png, Host},
    *,
};
use opencode_storage::review::SessionReview;
use opencode_tui::cli::committed::UNAVAILABLE;
use std::fs;

const BASE: &str = "first\nsection\n2\n3\n4\nbefore\n6\n7\n8\n9\nlast\n";
const EDIT: &str = "first\nsection\n2\n3\n4\nafter\n6\n7\n8\n9\nlast\n";

fn git(host: &Host, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(host.path(""))
        .args([
            "-c",
            "user.name=TC Test",
            "-c",
            "user.email=tc@example.test",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

async fn feature() -> Host {
    let host = Host::start(|root| {
        fs::write(root.join("app.txt"), BASE).unwrap();
        fs::write(root.join("space.txt"), "a b\n").unwrap();
        fs::write(root.join("prior.txt"), "rename sentinel\n").unwrap();
    })
    .await;
    git(&host, &["checkout", "-qb", "feature"]);
    git(&host, &["mv", "prior.txt", "next.txt"]);
    fs::write(host.path("app.txt"), EDIT).unwrap();
    fs::write(host.path("space.txt"), "a  b\n").unwrap();
    fs::write(host.path("badge.png"), png()).unwrap();
    git(&host, &["add", "app.txt", "space.txt", "badge.png"]);
    git(&host, &["commit", "-qm", "committed changes"]);
    host
}

fn compare(host: &Host) -> Value {
    invoke_ipc(&host.main, "review_changes", host.query("committed")).unwrap()
}

fn prepare(host: &Host, review: &Value) -> Value {
    invoke_ipc(
        &host.main,
        "prepare_review_export",
        json!({
            "reviewTicket":review["review_ticket"], "scope":{"kind":"file","path":"app.txt"},
        }),
    )
    .unwrap()
}

fn save(host: &Host, ticket: &Value, path: &Path) -> Result<Value, Value> {
    invoke_ipc(
        &host.main,
        "export_reviewed_patch",
        json!({"saveTicket":ticket,"path":path}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_ipc_reviews_export_the_exact_revision_but_never_live_context_or_images() {
    let host = feature().await;
    let mut selected = host.query("committed");
    selected["base"] = json!("refs/heads/main");
    selected["ignoreWhitespace"] = json!(true);
    let filtered = invoke_ipc(&host.main, "review_changes", selected).unwrap();
    assert_eq!(filtered["base"], "refs/heads/main");
    assert_eq!(filtered["ignore_whitespace"], true);
    assert_eq!(filtered["totals"]["files"], 3);
    assert!(!filtered.to_string().contains("space.txt"));

    let review = compare(&host);
    assert_eq!(review["source"], "committed");
    assert_eq!(review["session_id"], host.session.to_string());
    assert_eq!(review["is_git"], true);
    assert_eq!(review["ignore_whitespace"], false);
    assert_eq!(review["current_branch"], "feature");
    assert_eq!(review["base"], "main");
    assert_eq!(review["label"], "Commits vs main");
    assert_eq!(review["totals"]["files"], 4);
    assert!(review["baseline"].is_null());
    assert!(review["review_ticket"].is_string());
    assert!(review.get("revision").is_none());
    assert!(!review
        .to_string()
        .contains(git(&host, &["rev-parse", "HEAD"]).trim()));
    let rows = review["files"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|f| f["path"] == "badge.png" && f["binary"] == true));
    assert!(rows
        .iter()
        .any(|f| f["path"] == "next.txt" && f["old_path"] == "prior.txt"));
    let ticket = prepare(&host, &review);

    // The on-disk file matches perfectly. Even so, it is not the source
    // of this review. A fallback to the checkout must be impossible.
    assert_eq!(
        invoke_ipc(
            &host.main,
            "read_review_context",
            json!({
                "reviewTicket":review["review_ticket"], "path":"app.txt"
            })
        )
        .unwrap_err(),
        "Full context is unavailable for this file."
    );
    host.refused(&review, "badge.png");
    fs::write(host.path("app.txt"), "staged marker\n").unwrap();
    git(&host, &["add", "app.txt"]);
    fs::write(host.path("app.txt"), "working marker\n").unwrap();
    fs::write(host.path("loose.txt"), "loose marker\n").unwrap();
    let status = git(&host, &["status", "--porcelain"]);
    let out = TempDir::new().unwrap();
    let destination = out.path().join("change.patch");
    let saved = save(&host, &ticket, &destination).unwrap();
    assert_eq!(saved["files"], 1);
    let review: SessionReview = serde_json::from_value(review).unwrap();
    let expected =
        crate::review_patch::assemble_review_patch(&review.files, Some("app.txt")).unwrap();
    assert!(expected.text.contains("+after"));
    assert_eq!(fs::read_to_string(&destination).unwrap(), expected.text);
    assert!(save(&host, &ticket, &destination).is_err());
    assert_eq!(git(&host, &["status", "--porcelain"]), status);
    assert_eq!(
        fs::read_to_string(host.path("app.txt")).unwrap(),
        "working marker\n"
    );
    host.runtime.begin_new_thread().await.unwrap();
    let draft = invoke_ipc(
        &host.main,
        "review_changes",
        json!({
            "source":"committed","expectedWorkspace":host.workspace
        }),
    )
    .unwrap();
    assert_eq!(draft["session_id"], json!(Uuid::nil()));
    assert_eq!(draft["files"], json!(review.files));
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_ipc_rejects_an_identical_patch_after_head_or_owner_movement() {
    let host = feature().await;
    let out = TempDir::new().unwrap();
    let destination = out.path().join("review.patch");
    fs::write(&destination, "unmodified").unwrap();
    let first = compare(&host);
    let ticket = prepare(&host, &first);
    git(
        &host,
        &["commit", "--allow-empty", "-qm", "same bytes, new revision"],
    );
    assert!(save(&host, &ticket, &destination).is_err());
    let next = compare(&host);
    assert_eq!(first["files"], next["files"]);
    let ticket = prepare(&host, &next);
    host.db().set_session_archived(host.session, true).unwrap();
    assert!(save(&host, &ticket, &destination).is_err());
    assert!(invoke_ipc(&host.main, "review_changes", host.query("committed")).is_err());
    host.db().set_session_archived(host.session, false).unwrap();
    let ticket = prepare(&host, &compare(&host));
    let session = host.session;
    let db = host.db();
    host.runtime
        .after_review_read(move || {
            db.move_session_to_workspace(session, "/another-workspace-marker")
                .unwrap();
        })
        .await;
    let denied = save(&host, &ticket, &destination).unwrap_err();
    assert!(!denied.to_string().contains("another-workspace-marker"));
    assert_eq!(fs::read_to_string(&destination).unwrap(), "unmodified");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_ipc_guards_the_active_owner_both_names_refs_and_policy_at_postcheck() {
    let host = feature().await;
    let invalid = Uuid::new_v4();
    let error = invoke_ipc(
        &host.main,
        "review_changes",
        json!({
            "source":"committed", "sessionId":invalid
        }),
    )
    .unwrap_err();
    assert!(!error.to_string().contains(&invalid.to_string()));
    for bad in ["HEAD^", "refs/heads/no-such-private-ref", " main", ""] {
        let mut args = host.query("committed");
        args["base"] = json!(bad);
        assert_eq!(
            invoke_ipc(&host.main, "review_changes", args).unwrap_err(),
            UNAVAILABLE
        );
    }
    let project = host.path("opencode.toml");
    let config = fs::read_to_string(&project).unwrap();
    for (action, name) in [("read", "prior.txt"), ("glob", "next.txt")] {
        fs::write(
            &project,
            format!("{config}\n[permissions]\n{action} = {{ '{name}' = 'deny' }}\n"),
        )
        .unwrap();
        let review = compare(&host);
        for hidden in ["prior.txt", "next.txt", "rename sentinel"] {
            assert!(!review.to_string().contains(hidden));
        }
        assert_eq!(review["totals"]["files"], 3);
    }
    fs::write(
        &project,
        format!("{config}\n[permissions]\nread = {{ '.git/refs/heads/main' = 'deny' }}\n"),
    )
    .unwrap();
    assert_eq!(
        invoke_ipc(&host.main, "review_changes", host.query("committed")).unwrap_err(),
        UNAVAILABLE
    );
    fs::write(&project, &config).unwrap();
    host.runtime
        .after_review_read(move || {
            fs::write(project, format!("{config}\n[permissions]\nread = 'deny'\n")).unwrap();
        })
        .await;
    let refusal = invoke_ipc(&host.main, "review_changes", host.query("committed")).unwrap_err();
    assert!(!refusal.to_string().contains("rename sentinel"));
    assert!(refusal.to_string().contains("review changed"));
    host.close().await;
}

fn branch(host: &Host) -> Value {
    invoke_ipc(&host.main, "review_changes", host.query("branch")).unwrap()
}

fn context(host: &Host, review: &Value) -> Result<Value, Value> {
    invoke_ipc(
        &host.main,
        "read_review_context",
        json!({
            "reviewTicket":review["review_ticket"],"path":"app.txt"
        }),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branch_ipc_keeps_live_context_but_only_the_reviewed_worktree_can_export() {
    let host = feature().await;
    fs::write(host.path("app.txt"), EDIT.replace("after", "staged marker")).unwrap();
    git(&host, &["add", "app.txt"]);
    fs::write(
        host.path("app.txt"),
        EDIT.replace("after", "working marker"),
    )
    .unwrap();
    fs::write(host.path("loose.txt"), "loose marker\n").unwrap();
    fs::write(host.path(".env.local"), "never publish\n").unwrap();
    let index = fs::read(host.path(".git/index")).unwrap();
    let review = branch(&host);
    assert_eq!(review["source"], "branch");
    assert_eq!(review["base"], "main");
    assert_eq!(review["label"], "vs main");
    assert_eq!(review["current_branch"], "feature");
    assert_eq!(review["bases"][0], "main");
    assert!(review.get("revision").is_none());
    assert!(review.to_string().contains("loose marker"));
    assert!(!review.to_string().contains("staged marker"));
    assert!(!review.to_string().contains("never publish"));
    let ticket = prepare(&host, &review);
    let full = context(&host, &review).unwrap();
    assert_eq!(full["review_ticket"], review["review_ticket"]);
    let diff = full["diff"].as_str().unwrap();
    assert!(
        diff.contains(" first\n")
            && diff.contains("-before\n+working marker\n")
            && diff.ends_with(" last\n"),
        "{diff}"
    );
    host.refused(&review, "badge.png");
    let out = TempDir::new().unwrap();
    let destination = out.path().join("selected.patch");
    let exported = save(&host, &ticket, &destination).unwrap();
    assert_eq!(exported["files"], 1);
    let patch = fs::read_to_string(&destination).unwrap();
    assert!(patch.contains("+working marker"));
    assert!(!patch.contains(" first\n") && !patch.contains("loose marker"));
    let ticket = prepare(&host, &review);
    // Even an edit outside the one-file export invalidates the review.
    fs::write(host.path("loose.txt"), "changed after review\n").unwrap();
    assert!(save(&host, &ticket, &destination).is_err());
    assert!(context(&host, &review).is_err());
    assert_eq!(fs::read_to_string(&destination).unwrap(), patch);
    assert_eq!(fs::read(host.path(".git/index")).unwrap(), index);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branch_ipc_rechecks_same_patch_base_head_and_post_read_changes_before_publication() {
    let host = feature().await;
    let out = TempDir::new().unwrap();
    let destination = out.path().join("original.patch");
    fs::write(&destination, "untouched").unwrap();
    let first = branch(&host);
    let ticket = prepare(&host, &first);
    let original = git(&host, &["rev-parse", "main"]);
    let next = git(
        &host,
        &[
            "commit-tree",
            "main^{tree}",
            "-p",
            "main",
            "-m",
            "new base identity",
        ],
    );
    git(&host, &["update-ref", "refs/heads/main", next.trim()]);
    assert!(context(&host, &first).is_err());
    assert!(save(&host, &ticket, &destination).is_err());
    let second = branch(&host);
    assert_eq!(first["files"], second["files"]);
    assert_eq!(first["base"], second["base"]);
    let ticket = prepare(&host, &second);
    // Move the base after the last worktree read but before disk I/O.
    let root = host.path("");
    host.runtime
        .after_review_read(move || {
            t68_git(&root, &["update-ref", "refs/heads/main", original.trim()]);
        })
        .await;
    let stale = save(&host, &ticket, &destination).unwrap_err();
    assert_eq!(stale, "The review changed. Refresh Review and try again.");
    let third = branch(&host);
    assert_eq!(third["files"], first["files"]);
    let ticket = prepare(&host, &third);
    git(
        &host,
        &["commit", "--allow-empty", "-qm", "new head identity"],
    );
    assert!(save(&host, &ticket, &destination).is_err());
    assert_eq!(third["files"], branch(&host)["files"]);
    assert_eq!(fs::read_to_string(&destination).unwrap(), "untouched");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branch_ipc_unknown_stale_and_denied_names_are_indistinguishable() {
    use opencode_tui::cli::committed::BRANCH_UNAVAILABLE;
    let host = feature().await;
    let name = "private-review-base";
    let mut args = host.query("branch");
    args["base"] = json!(name);
    let denied = || {
        let error = invoke_ipc(&host.main, "review_changes", args.clone()).unwrap_err();
        assert_eq!(error, BRANCH_UNAVAILABLE);
        assert!(!error.to_string().contains(name));
    };
    denied();
    git(&host, &["branch", name, "main"]);
    let first = invoke_ipc(&host.main, "review_changes", args.clone()).unwrap();
    assert_eq!(first["base"], name);
    let ticket = prepare(&host, &first);
    git(&host, &["branch", "-D", name]);
    let output = TempDir::new().unwrap();
    let destination = output.path().join("stale.patch");
    assert!(save(&host, &ticket, &destination).is_err());
    assert!(!destination.exists());
    denied();
    git(&host, &["branch", name, "main"]);
    let config = host.path("opencode.toml");
    let original = fs::read_to_string(&config).unwrap();
    let head = git(&host, &["rev-parse", "HEAD"]);
    let base = git(&host, &["rev-parse", "main"]);
    for (action, target) in [
        ("read", format!(".git/refs/heads/{name}")),
        ("glob", format!("refs/heads/{name}")),
        (
            "shell",
            format!("git merge-base {} {}", base.trim(), head.trim()),
        ),
    ] {
        fs::write(
            &config,
            format!("{original}\n[permissions]\n{action} = {{ '{target}' = 'deny' }}\n"),
        )
        .unwrap();
        denied();
    }
    fs::write(&config, original).unwrap();
    let ticket = prepare(&host, &branch(&host));
    host.db().set_session_archived(host.session, true).unwrap();
    assert!(save(&host, &ticket, &destination).is_err());
    assert!(invoke_ipc(&host.main, "review_changes", host.query("branch")).is_err());
    assert!(!destination.exists());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_comparison_commands_are_private_and_rechecked_before_export() {
    use opencode_tui::cli::committed::BRANCH_UNAVAILABLE;
    let host = feature().await;
    let out = TempDir::new().unwrap();
    let destination = out.path().join("save.patch");
    fs::write(&destination, "original").unwrap();
    let config = host.path("opencode.toml");
    let initial = fs::read_to_string(&config).unwrap();
    let head = git(&host, &["rev-parse", "HEAD"]).trim().to_owned();
    let base = git(&host, &["rev-parse", "main"]).trim().to_owned();
    let index = fs::read(host.path(".git/index")).unwrap();
    for (source, reference, unavailable) in [
        ("branch", base.clone(), BRANCH_UNAVAILABLE),
        ("committed", format!("{base}..{head}"), UNAVAILABLE),
    ] {
        let pattern=format!("git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative --unified=3 --src-prefix=a/ --dst-prefix=b/ {reference} -- prior.txt next.txt");
        let rule = format!("{initial}\n[permissions]\nshell = {{ '{pattern}' = 'deny' }}\n");
        let review = invoke_ipc(&host.main, "review_changes", host.query(source)).unwrap();
        let wire = review.to_string();
        for private in [
            &head,
            &base,
            &pattern,
            "--no-textconv",
            "core.longpaths",
            "issued",
        ] {
            assert!(!wire.contains(private), "{private}");
        }
        let ticket = prepare(&host, &review);
        let changed = config.clone();
        host.runtime
            .after_review_read(move || fs::write(changed, rule).unwrap())
            .await;
        // A full review precedes this single-file export. Even the command
        // for a different, renamed file must still be permitted.
        assert_eq!(
            save(&host, &ticket, &destination).unwrap_err(),
            "The review changed. Refresh Review and try again."
        );
        assert_eq!(fs::read_to_string(&destination).unwrap(), "original");
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
        let denied = invoke_ipc(&host.main, "review_changes", host.query(source)).unwrap_err();
        assert_eq!(denied, unavailable);
        assert!(!denied.to_string().contains(&reference));
        fs::write(&config, &initial).unwrap();
    }
    assert_eq!(fs::read(host.path(".git/index")).unwrap(), index);
    host.close().await;
}

fn historical(host: &Host, review: &Value, path: &str) -> Result<Value, Value> {
    invoke_ipc(
        &host.main,
        "read_committed_review_context",
        json!({"reviewTicket":review["review_ticket"],"path":path}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_context_uses_only_the_reviewed_head_and_preserves_patch_export() {
    let host = feature().await;
    let review = compare(&host);
    fs::write(host.path("app.txt"), "private staged version\n").unwrap();
    git(&host, &["add", "app.txt"]);
    fs::write(host.path("app.txt"), "private uncommitted version\n").unwrap();
    let index = fs::read(host.path(".git/index")).unwrap();
    assert!(context(&host, &review).is_err());
    let reply = historical(&host, &review, "app.txt").unwrap();
    assert_eq!(reply["review_ticket"], review["review_ticket"]);
    assert_eq!(reply["path"], "app.txt");
    let expanded = reply["diff"].as_str().unwrap();
    assert!(
        expanded.contains(" first\n")
            && expanded.contains("-before\n+after\n")
            && expanded.ends_with(" last\n"),
        "{expanded}"
    );
    assert!(!expanded.contains("private"));
    assert!(historical(&host, &review, "space.txt").unwrap()["diff"].is_null());
    for path in [
        "",
        "../app.txt",
        "./app.txt",
        "App.txt",
        "badge.png",
        "next.txt",
        "prior.txt",
        ".git/HEAD",
        "opencode.toml",
    ] {
        let error = historical(&host, &review, path).unwrap_err();
        assert_eq!(error, "Full context is unavailable for this file.");
    }
    fs::remove_file(host.path("app.txt")).unwrap();
    assert_eq!(historical(&host, &review, "app.txt").unwrap(), reply);
    let ticket = prepare(&host, &review);
    let out = tempfile::tempdir().unwrap();
    let unsupported = out.path().join("patch.diff");
    assert!(save(&host, &ticket, &unsupported)
        .unwrap_err()
        .to_string()
        .contains(".patch"));
    assert!(!unsupported.exists());
    let ticket = prepare(&host, &review);
    let dest = out.path().join("review.patch");
    save(&host, &ticket, &dest).unwrap();
    let patch = fs::read_to_string(dest).unwrap();
    assert!(patch.contains("-before\n+after\n"));
    assert!(
        !patch.contains(" first\n") && !patch.contains(" last\n") && !patch.contains("private")
    );
    assert_eq!(fs::read(host.path(".git/index")).unwrap(), index);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_context_rejects_superseded_tickets_changed_head_and_a_late_veto() {
    let host = feature().await;
    let review = compare(&host);
    let current = compare(&host);
    assert!(historical(&host, &review, "app.txt").is_err());
    git(
        &host,
        &["commit", "--allow-empty", "-qm", "identical files"],
    );
    assert!(historical(&host, &current, "app.txt").is_err());
    let fresh = compare(&host);
    assert_eq!(current["files"], fresh["files"]);
    assert!(historical(&host, &fresh, "app.txt").is_ok());
    let branch = branch(&host);
    assert!(historical(&host, &branch, "app.txt").is_err());
    let mut options = host.query("committed");
    options["ignoreWhitespace"] = json!(true);
    let ignored = invoke_ipc(&host.main, "review_changes", options).unwrap();
    assert!(historical(&host, &ignored, "app.txt").is_err());
    let config = host.path("opencode.toml");
    let original = fs::read_to_string(&config).unwrap();
    let fresh = compare(&host);
    host.runtime
        .after_review_read(move || {
            fs::write(
                config,
                format!("{original}\n[permissions]\nread = {{ 'app.txt' = 'deny' }}\n"),
            )
            .unwrap();
        })
        .await;
    let error = historical(&host, &fresh, "app.txt")
        .unwrap_err()
        .to_string();
    assert!(!error.contains("app.txt") && !error.contains("after") && !error.contains("first"));
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_context_refuses_exact_tree_or_blob_command_denials_without_exposing_ids() {
    let host = feature().await;
    let config = host.path("opencode.toml");
    let original = fs::read_to_string(&config).unwrap();
    let head = git(&host, &["rev-parse", "HEAD"]);
    let oid = git(&host, &["rev-parse", "HEAD:app.txt"]);
    for deny in [
        "git ls-tree".into(),
        "git cat-file".into(),
        format!("git ls-tree -l -z --full-tree {} -- app.txt", head.trim()),
        format!("git cat-file blob {}", oid.trim()),
    ] {
        fs::write(
            &config,
            format!("{original}\n[permissions]\nshell = {{ '{deny}' = 'deny' }}\n"),
        )
        .unwrap();
        let review = compare(&host);
        assert!(review.to_string().contains("app.txt"));
        let error = historical(&host, &review, "app.txt").unwrap_err();
        assert_eq!(error, "Full context is unavailable for this file.");
    }
    host.close().await;
}
