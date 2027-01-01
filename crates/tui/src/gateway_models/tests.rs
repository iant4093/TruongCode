use super::*;
use opencode_integrations::config::{
    catalog_for,
    discovery::{DiscoveredModel, Source},
};
use std::fs;
use tempfile::TempDir;

fn fixture() -> (TempDir, ConfigPaths) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let paths =
        ConfigPaths::from_roots(dir.join("settings"), dir.join("data"), dir.join("project"));
    fs::create_dir_all(&paths.workspace_root).unwrap();
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    (root, paths)
}

fn listing() -> Preview {
    Preview {
        source: Source::Models,
        models: vec![DiscoveredModel {
            id: "demo/test".to_owned(),
            upstream: None,
            context_window: Some(8192),
            max_input: None,
            max_output: Some(4096),
            tools: Some(true),
            pdf: None,
            vision: None,
            reasoning: None,
            efforts: None,
            input_cost_per_mtok: None,
            output_cost_per_mtok: None,
        }],
        omitted: 3,
    }
}

fn request(paths: &ConfigPaths) -> Request {
    Request::capture(paths, &catalog_for(paths).unwrap(), "openrouter").unwrap()
}

#[test]
fn preview_and_invalid_ids_leave_settings_accounts_and_models_absent() {
    let (_root, paths) = fixture();
    let review = request(&paths).project(listing()).unwrap();
    assert_eq!(review.provider(), "openrouter");
    assert_eq!(review.models().len(), 1);
    assert_eq!(review.omitted(), 3);
    assert!(review.current(&paths, &catalog_for(&paths).unwrap()));
    assert!(review.install("openrouter/demo/test").is_err());
    assert!(!paths.user_model_catalog().exists());
    assert!(!paths.auth_file.exists());
    assert!(!paths.global_config.exists());
    assert_eq!(fs::read_dir(&paths.global_config_dir).unwrap().count(), 0);
}

#[test]
fn catalog_change_reopens_by_exact_route_and_undo_only_reverts_its_own_bytes() {
    let (_root, paths) = fixture();
    let file = paths.user_model_catalog();
    let original = catalog_for(&paths).unwrap();
    let a = request(&paths).project(listing()).unwrap();
    let b = request(&paths).project(listing()).unwrap();
    let installed = a.install("demo/test").unwrap();
    assert!(installed.current());
    assert_eq!(installed.id(), "demo/test");
    assert_eq!(installed.catalog(), &catalog_for(&paths).unwrap());
    assert_eq!(
        installed.catalog().model(installed.id()).unwrap().provider,
        "openrouter"
    );
    assert!(!b.current(&paths, &original));
    assert!(b.install("demo/test").is_err());
    installed.rollback().unwrap();
    assert!(!file.exists());
    assert_eq!(catalog_for(&paths).unwrap(), original);
    let comment = "# custom preferences\r\nextra = 'keep this'\r\n";
    commit_preference_change(&file, None, Some(comment)).unwrap();
    let installed = request(&paths)
        .project(listing())
        .unwrap()
        .install("demo/test")
        .unwrap();
    assert!(fs::read_to_string(&file)
        .unwrap()
        .contains("extra = 'keep this'"));
    installed.rollback().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), comment);
    let installed = request(&paths)
        .project(listing())
        .unwrap()
        .install("demo/test")
        .unwrap();
    let written = fs::read_to_string(&file).unwrap();
    commit_preference_change(&file, Some(&written), Some("# external\n")).unwrap();
    assert!(!installed.current());
    assert_eq!(installed.rollback(), Err(ROLLBACK));
    assert_eq!(fs::read_to_string(&file).unwrap(), "# external\n");
    assert!(!paths.auth_file.exists() && !paths.global_config.exists());
}

#[test]
fn changed_comment_checkout_and_explicit_catalog_invalidate_anonymous_review() {
    let (root, paths) = fixture();
    let first = request(&paths);
    let file = paths.user_model_catalog();
    commit_preference_change(&file, None, Some("# changed\n")).unwrap();
    assert!(first.project(listing()).is_err());
    let routed = request(&paths).project(listing()).unwrap();
    let other = paths.clone().with_model_catalog(&file);
    let current = catalog_for(&paths).unwrap();
    assert!(!routed.current(&other, &current));
    assert!(Request::capture(&other, &current, "openrouter").is_err());
    assert!(Request::capture(&paths, &current, "openai").is_err());
    fs::rename(&paths.workspace_root, root.path().join("moved")).unwrap();
    fs::create_dir(&paths.workspace_root).unwrap();
    assert!(!routed.current(&paths, &current));
    assert!(routed.install("demo/test").is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "# changed\n");
}

#[test]
fn model_review_rejects_workspace_configuration_and_child_paths() {
    let (_root, paths) = fixture();
    let disguised = ConfigPaths::from_roots(
        paths.workspace_root.join("config"),
        &paths.data_dir,
        &paths.workspace_root,
    );
    fs::create_dir_all(&disguised.global_config_dir).unwrap();
    let current = catalog_for(&paths).unwrap();
    assert!(Request::capture(&disguised, &current, "vercel").is_err());
    let mut different = current.clone();
    different.models[0].max_output = 1;
    assert!(Request::capture(&paths, &different, "openrouter").is_err());
}

#[cfg(unix)]
#[test]
fn linked_catalog_is_never_accepted_even_when_bytes_are_identical() {
    let (root, paths) = fixture();
    let file = paths.user_model_catalog();
    let outside = root.path().join("outside.toml");
    commit_preference_change(&file, None, Some("# saved\n")).unwrap();
    let pending = request(&paths).project(listing()).unwrap();
    fs::rename(&file, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &file).unwrap();
    assert!(pending.install("demo/test").is_err());
    assert!(Request::capture(&paths, &catalog_for(&paths).unwrap(), "vercel").is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "# saved\n");
}
