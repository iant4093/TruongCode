//! Process-level coverage of exact Git review command permissions.
use opencode_tui::cli::committed::{BRANCH_UNAVAILABLE, UNAVAILABLE};
use std::{
    fs,
    process::{Command, Output},
};
use tempfile::TempDir;

const DIFF:&str="git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative";

struct Project {
    root: TempDir,
}

impl Project {
    fn new() -> Self {
        let project = Self {
            root: TempDir::new().unwrap(),
        };
        fs::create_dir_all(project.root.path().join("config/opencode-rs")).unwrap();
        let scope = project.root.path().join("repo/scope");
        fs::create_dir_all(&scope).unwrap();
        project.git(&["init", "-q", "-b", "main"]);
        fs::write(scope.join("alpha one.txt"), "original\n").unwrap();
        fs::write(scope.join("beta.txt"), "original two\n").unwrap();
        project.git(&["add", "scope"]);
        project.git(&["commit", "-qm", "base"]);
        project.git(&["checkout", "-qb", "feature"]);
        fs::write(scope.join("alpha one.txt"), "private marker\n").unwrap();
        fs::write(scope.join("beta.txt"), "changed\n").unwrap();
        project.git(&["commit", "-qam", "changes"]);
        project
    }

    fn command(&self, exe: &str, subdir: &str) -> Command {
        let mut cmd = Command::new(exe);
        let root = self.root.path();
        cmd.current_dir(root.join("repo").join(subdir))
            .env_clear()
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("APPDATA", root.join("config"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for key in [
            "PATH",
            "TMPDIR",
            "TEMP",
            "TMP",
            "SystemRoot",
            "WINDIR",
            "PATHEXT",
            "COMSPEC",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self
            .command("git", "")
            .args([
                "-c",
                "user.name=Local",
                "-c",
                "user.email=local@example.test",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn review(&self, source: &str, subdir: &str, deny: &str) -> Output {
        let rule = format!("[permissions]\nshell = {{ '{deny}' = 'deny' }}\n");
        let config = self.root.path().join("config/opencode-rs/config.toml");
        fs::write(&config, &rule).unwrap();
        let output = self
            .command(env!("CARGO_BIN_EXE_opencode-rs"), subdir)
            .args(["review", "--source", source, "--json"])
            .output()
            .unwrap();
        assert_eq!(fs::read_to_string(config).unwrap(), rule);
        output
    }

    fn assert_clean(&self) {
        for state in ["data", "state"] {
            assert!(!self.root.path().join(state).exists());
        }
        assert_eq!(self.git(&["status", "--porcelain"]), "");
    }
}

fn failed(output: &Output, reason: &str) {
    assert!(
        !output.status.success() && output.stdout.is_empty(),
        "{output:?}"
    );
    let error = std::str::from_utf8(&output.stderr).unwrap().trim();
    assert_eq!(error, format!("error: {reason}"));
    assert!(!error.contains("private") && !error.contains("alpha"));
}

#[test]
fn cli_exact_command_denials_hide_the_whole_review_and_keep_operation_checks() {
    let project = Project::new();
    let base = project.git(&["rev-parse", "main"]);
    let head = project.git(&["rev-parse", "HEAD"]);
    for (source, reference, error) in [
        ("branch", base.clone(), BRANCH_UNAVAILABLE),
        ("committed", format!("{base}..{head}"), UNAVAILABLE),
    ] {
        let batch =
            format!("{DIFF} --numstat -z {reference} -- scope/alpha one.txt scope/beta.txt");
        let patch = format!(
            "{DIFF} --unified=3 --src-prefix=a/ --dst-prefix=b/ {reference} -- scope/beta.txt"
        );
        for denied in ["git diff", "git diff --name-status", &batch, &patch] {
            failed(&project.review(source, "", denied), error);
        }
        let output = project.review(source, "", "git diff -- scope/alpha one.txt");
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["totals"]["files"], 1);
        assert_eq!(report["files"][0]["path"], "scope/beta.txt");
        assert!(!report.to_string().contains("private marker"));
    }
    project.assert_clean();
}

#[test]
fn cli_nested_branch_checks_logical_and_checkout_spellings_for_the_same_patch() {
    let project = Project::new();
    let base = project.git(&["rev-parse", "main"]);
    let patch = format!("--unified=3 --src-prefix=a/ --dst-prefix=b/ {base}");
    for denied in [
        format!("{DIFF} {patch} -- alpha one.txt"),
        format!("{DIFF}=scope/ {patch} -- scope/alpha one.txt"),
        "git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- scope/".into(),
    ]{
        failed(&project.review("branch","scope",&denied),BRANCH_UNAVAILABLE);
    }
    let accepted = project.review("branch", "scope", &format!("{DIFF} {patch} -- other.txt"));
    assert!(accepted.status.success(), "{accepted:?}");
    let report: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(report["totals"]["files"], 2);
    assert_eq!(report["files"][0]["path"], "alpha one.txt");
    project.assert_clean();
}

#[test]
fn cli_worktree_reads_current_staged_and_untracked_files_without_history_or_hidden_data() {
    use opencode_tui::cli::committed::WORKTREE_UNAVAILABLE;
    let project = Project::new();
    let root = project.root.path().join("repo");
    let folder = root.join("scope");
    fs::write(folder.join("alpha one.txt"), "staged but not live\n").unwrap();
    fs::write(folder.join("beta.txt"), "staged only\n").unwrap();
    project.git(&["add", "scope"]);
    fs::write(folder.join("alpha one.txt"), "working edit\n").unwrap();
    fs::write(folder.join("untracked.txt"), "local file\n").unwrap();
    fs::write(folder.join(".env.local"), "PRIVATE_FIXTURE_MARKER\n").unwrap();
    fs::write(root.join("outside.txt"), "OUTSIDE_FIXTURE_MARKER\n").unwrap();
    let before = project.git(&["status", "--porcelain"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let head = project.git(&["rev-parse", "HEAD"]);
    for reference in ["HEAD", &head] {
        let names = format!("{DIFF} --name-status -z {reference} -- .");
        let stat =
            format!("{DIFF}=scope/ --numstat -z {reference} -- scope/alpha one.txt scope/beta.txt");
        let patch =
            format!("{DIFF} --unified=3 --src-prefix=a/ --dst-prefix=b/ {reference} -- beta.txt");
        for command in [names, stat, patch] {
            failed(
                &project.review("uncommitted", "scope", &command),
                WORKTREE_UNAVAILABLE,
            );
        }
    }
    let accepted = project.review("uncommitted", "scope", "git merge-base");
    assert!(accepted.status.success(), "{accepted:?}");
    let report: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(report["current_branch"], "feature");
    assert_eq!(report["bases"], serde_json::json!(["main"]));
    assert_eq!(report["totals"]["files"], 3);
    let text = String::from_utf8(accepted.stdout).unwrap();
    for expected in ["+working edit", "+staged only", "+local file"] {
        assert!(text.contains(expected), "{text}");
    }
    for omitted in [
        "staged but not live",
        "PRIVATE_FIXTURE",
        "OUTSIDE_FIXTURE",
        ".env.local",
        "scope/",
        "core.longpaths",
    ] {
        assert!(!text.contains(omitted), "{text}");
    }
    let denied = project.review("uncommitted", "scope", "git status -- scope/untracked.txt");
    assert!(
        denied.status.success() && !String::from_utf8_lossy(&denied.stdout).contains("local file")
    );
    let missing = project
        .command(env!("CARGO_BIN_EXE_opencode-rs"), "scope")
        .args([
            "review",
            "--source",
            "uncommitted",
            "--json",
            &uuid::Uuid::new_v4().to_string(),
        ])
        .output()
        .unwrap();
    failed(&missing, WORKTREE_UNAVAILABLE);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(project.git(&["status", "--porcelain"]), before);
    for state in ["data", "state"] {
        assert!(!project.root.path().join(state).exists());
    }
}
