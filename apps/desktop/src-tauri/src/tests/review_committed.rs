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
