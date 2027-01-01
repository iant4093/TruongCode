use super::*;
use std::fs;

fn changed_fixture() -> RepoFixture {
    let fixture = RepoFixture::new();
    fixture.write("tracked.txt", "before\n");
    fixture.write(".gitattributes", "*.txt filter=probe diff=probe\n");
    fixture.commit("fixture");
    fixture.write("tracked.txt", "after the review\n");
    fixture
}

#[test]
fn review_child_is_independent_of_credentials_and_git_environment() {
    let mut command = Command::new("git");
    let inherited = [
        "ANTHROPIC_API_KEY",
        "SERVICE_API_KEY",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_SSH_COMMAND",
        "GIT_EXTERNAL_DIFF",
        "GIT_CONFIG_COUNT",
        "GIT_INDEX_FILE",
        "GIT_EXEC_PATH",
        "GIT_ASKPASS",
    ];
    for name in inherited {
        command.env(name, "private-value");
    }
    isolation::harden(&mut command);
    let env: HashMap<_, _> = command
        .get_envs()
        .map(|(key, value)| (key.to_str().unwrap(), value.and_then(|v| v.to_str())))
        .collect();
    for name in inherited {
        assert!(!env.contains_key(name), "{name}")
    }
    assert_eq!(env.get("GIT_ALLOW_PROTOCOL"), Some(&Some("")));
    assert_eq!(env.get("GIT_NO_LAZY_FETCH"), Some(&Some("1")));
    assert_eq!(env.get("GIT_CONFIG_NOSYSTEM"), Some(&Some("1")));
    assert_eq!(env.get("GIT_CONFIG_GLOBAL"), Some(&Some(null_config())));
    assert_eq!(env.get("GIT_OPTIONAL_LOCKS"), Some(&Some("0")));
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    for value in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "submodule.recurse=false",
        "status.submoduleSummary=false",
    ] {
        assert!(args.contains(&value));
    }
}

#[test]
fn review_refuses_checkout_filters_includes_promisors_and_unsafe_configuration() {
    for (name, value) in [
        ("filter.probe.clean", "echo unsafe > filter-ran"),
        ("filter.probe.process", "echo unsafe > filter-ran"),
        ("filter.probe.smudge", "echo unsafe > filter-ran"),
        ("include.path", "extra.cfg"),
        ("includeIf.onbranch:other.path", "extra.cfg"),
        ("remote.origin.promisor", "true"),
        ("extensions.partialclone", "origin"),
        ("extensions.worktreeConfig", "true"),
        ("core.alternateRefsCommand", "echo unsafe > filter-ran"),
    ] {
        let fixture = changed_fixture();
        fixture.git(&["config", name, value]);
        for source in [ReviewSource::Uncommitted, ReviewSource::Branch] {
            let error =
                review_git_changes(&fixture.workspace, Uuid::new_v4(), source, None).unwrap_err();
            assert!(!error.to_string().contains(value), "{name}: {error}");
        }
        assert!(!fixture.workspace.join("filter-ran").exists());
    }
}

#[test]
fn review_rechecks_configuration_between_discovery_and_diff() {
    let fixture = changed_fixture();
    let repo = detect_repo(&fixture.workspace, Instant::now() + MAX_REVIEW_GIT_TIME)
        .unwrap()
        .unwrap();
    fixture.git(&["config", "filter.probe.clean", "echo unsafe > filter-ran"]);
    assert!(collect_tracked(&repo.runner, "HEAD", false, None, None).is_err());
    assert!(collect_worktree_paths(&repo.runner, &repo, true, None, None).is_err());
    assert!(!fixture.workspace.join("filter-ran").exists());
}

#[test]
fn review_skips_submodules_and_never_runs_checkout_hooks_monitor_or_diff_drivers() {
    let fixture = changed_fixture();
    let child = fixture.workspace.join("nested");
    fs::create_dir(&child).unwrap();
    git_in(&child, &["init", "-q", "-b", "main"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    fixture.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{},nested", head.trim()),
    ]);
    fixture.git(&["commit", "-q", "-m", "track gitlink"]);
    fixture.write("nested/dirty", "will not be read");
    let hooks = fixture.root.join("hooks");
    fs::create_dir(&hooks).unwrap();
    for name in ["post-index-change", "fsmonitor"] {
        let path = hooks.join(name);
        fs::write(&path, "#!/bin/sh\necho unsafe > \"$0.invoked\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let hook_path = hooks.to_string_lossy().replace('\\', "/");
    let monitor_path = format!("{hook_path}/fsmonitor");
    for path in [&fixture.workspace, &child] {
        git_in(path, &["config", "core.hooksPath", &hook_path]);
        git_in(path, &["config", "core.fsmonitor", &monitor_path]);
    }
    for name in ["diff.external", "diff.probe.textconv", "diff.probe.command"] {
        fixture.git(&["config", name, "echo unsafe > helper-ran"]);
    }
    for source in [ReviewSource::Uncommitted, ReviewSource::Branch] {
        let review = fixture.review(source, None);
        assert_eq!(paths(&review), vec!["tracked.txt"]);
        assert!(file(&review, "tracked.txt")
            .diff
            .contains("+after the review"));
    }
    assert!(!fixture.workspace.join("helper-ran").exists());
    assert!(!hooks.join("post-index-change.invoked").exists());
    assert!(!hooks.join("fsmonitor.invoked").exists());
}

#[test]
fn untracked_reads_reject_escapes_and_hardlinks_but_support_deep_unicode_names() {
    let fixture = RepoFixture::new();
    let root = fs::canonicalize(&fixture.workspace).unwrap();
    let other = fixture.root.join("outside");
    fs::write(&other, "not in scope").unwrap();
    fs::hard_link(&other, root.join("hard")).unwrap();
    assert!(untracked::read(&root, "hard").is_none());
    assert!(untracked::read(&root, "../outside").is_none());
    assert!(untracked::read(&root, ".git/config").is_none());
    let deep = format!("{}identifier Δ.txt", "component/".repeat(26));
    fixture.write(&deep, "plain draft");
    assert!(
        matches!(untracked::read(&root,&deep),Some(untracked::Contents::File(s)) if s==b"plain draft")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&fixture.root, root.join("redirect")).unwrap();
        assert!(untracked::read(&root, "redirect/outside").is_none());
        symlink("../outside", root.join("link")).unwrap();
        assert!(
            matches!(untracked::read(&root,"link"),Some(untracked::Contents::Link(name)) if name=="../outside")
        );
    }
}

#[test]
fn guarded_review_has_no_denied_names_content_or_counts_in_either_source() {
    let f = RepoFixture::new();
    f.write("forbidden-old", "old renamed body\n");
    f.write("before", "other rename\n");
    f.write("forbidden-deleted", "deleted\n");
    f.write("forbidden-tracked", "before\n");
    f.write("available", "a\n");
    f.commit("fixture");
    f.git(&["checkout", "-qb", "forbidden-branch"]);
    f.git(&["mv", "forbidden-old", "new"]);
    f.git(&["mv", "before", "forbidden-new"]);
    f.remove("forbidden-deleted");
    f.write("available", "b\n");
    f.write("forbidden-tracked", "after\n");
    f.write("forbidden-unstaged", "hidden addition\n");
    f.write("elsewhere", "visible addition\n");
    for source in [ReviewSource::Uncommitted, ReviewSource::Branch] {
        let result =
            review_git_changes_guarded(&f.workspace, Uuid::new_v4(), source, None, |path| {
                !path.contains("forbidden")
            })
            .unwrap();
        assert_eq!(paths(&result), vec!["available", "elsewhere"]);
        assert_eq!(result.totals.additions, 2);
        assert_eq!(result.totals.deletions, 1);
        let wire = serde_json::to_string(&result).unwrap();
        assert!(
            !wire.contains("forbidden")
                && !wire.contains("hidden addition")
                && !wire.contains("renamed body")
        );
        let all_hidden =
            review_git_changes_guarded(&f.workspace, Uuid::new_v4(), source, None, |path| {
                path == "."
            })
            .unwrap();
        assert!(all_hidden.files.is_empty());
        assert_eq!(all_hidden.totals.additions, 0);
        assert_eq!(all_hidden.totals.deletions, 0);
    }
}

#[test]
fn guarded_review_checks_root_before_metadata_and_omits_git_diagnostics() {
    let f = RepoFixture::new();
    let calls = std::cell::Cell::new(0);
    let error = review_git_changes_guarded(
        &f.root.join("private-name"),
        Uuid::new_v4(),
        ReviewSource::Uncommitted,
        None,
        |path| {
            calls.set(calls.get() + 1);
            assert_eq!(path, ".");
            false
        },
    )
    .unwrap_err();
    assert_eq!(calls.get(), 1);
    assert!(!error.to_string().contains("private-name"));
    f.write("permitted", "ok\n");
    f.write("private-name", "private content\n");
    let review = review_git_changes_guarded(
        &f.workspace,
        Uuid::new_v4(),
        ReviewSource::Uncommitted,
        None,
        |p| p != "private-name",
    )
    .unwrap();
    assert_eq!(paths(&review), vec!["permitted"]);
    f.commit("fixture");
    let error = review_git_changes_guarded(
        &f.workspace,
        Uuid::new_v4(),
        ReviewSource::Branch,
        Some("private-branch"),
        |_| true,
    )
    .unwrap_err();
    assert!(!error.to_string().contains("private-branch"));
}

#[test]
fn guarded_review_limits_visible_files_after_filtering_and_rechecks_before_reads() {
    let f = RepoFixture::new();
    f.write("initial", "start\n");
    f.commit("fixture");
    for i in 0..MAX_REVIEW_FILES + 6 {
        f.write(&format!("bulk/{i:04}"), "unchanged\n");
    }
    let visited = std::cell::RefCell::new(std::collections::HashSet::new());
    let review = review_git_changes_guarded(
        &f.workspace,
        Uuid::new_v4(),
        ReviewSource::Uncommitted,
        None,
        |path| {
            if path == "." {
                return true;
            }
            let first = visited.borrow_mut().insert(path.to_owned());
            match path {
                "bulk/0000" => false,
                "bulk/0001" => first,
                _ => true,
            }
        },
    )
    .unwrap();
    assert!(review.totals.truncated);
    assert_eq!(visited.borrow().len(), MAX_REVIEW_FILES + 2);
    assert_eq!(review.totals.files, MAX_REVIEW_FILES - 1);
    assert_eq!(review.files[0].path, "bulk/0002");
    assert_eq!(review.totals.additions, (MAX_REVIEW_FILES - 1) as u64);
}

#[test]
fn autocrlf_probe_is_scoped_bounded_and_rejects_unrecognized_values() {
    let fixture = changed_fixture();
    fixture.git(&["config", "core.autocrlf", "input"]);
    let repo = detect_repo(&fixture.workspace, Instant::now() + MAX_REVIEW_GIT_TIME)
        .unwrap()
        .unwrap();
    assert!(!git_base_commands_allowed(None, |cmd| !cmd.contains("core.autocrlf")));
    let runner = &repo.runner;
    runner.load_autocrlf().unwrap();
    assert_eq!(runner.autocrlf.get(), Some(&"core.autocrlf=input"));
    for verb in ["status", "diff"] {
        let command = runner.command(&[verb]);
        assert!(command.get_args().any(|arg| arg == "core.autocrlf=input"));
        let vars = command.get_envs().collect::<Vec<_>>();
        assert!(!vars
            .iter()
            .any(|(key, _)| *key == "HOME" || *key == "USERPROFILE"));
        assert!(vars
            .iter()
            .any(|(key, value)| *key == "GIT_CONFIG_NOSYSTEM" && value.is_some_and(|v| v == "1")));
    }
    for value in ["private-value", &"x".repeat(300)] {
        std::fs::write(
            fixture.workspace.join(".git/config"),
            format!("[core]\n autocrlf = {value}\n"),
        )
        .unwrap();
        let error = listed_git_status(&fixture.workspace, &["tracked.txt"], |_| true, |_| true)
            .unwrap_err();
        assert!(!error.to_string().contains(value));
    }
}
