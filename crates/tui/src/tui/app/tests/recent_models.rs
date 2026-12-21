use super::*;
use crate::tui::{
    app::workspace_host::directory_id,
    favorites::recent,
    preference_store::{self, StoreLock},
};
use opencode_storage::snapshots::workspace_hash;
use std::fs;

fn files(host: &Host) -> (PathBuf, PathBuf) {
    let root = &host.runtime.workspace_root;
    let id = directory_id(root).unwrap();
    let name = format!(
        "tui-recent-models-{}-{:x}-{:x}.json",
        workspace_hash(root),
        id.device,
        id.file
    );
    let directory = &host.runtime.loaded.paths.data_dir;
    (
        directory.join(&name),
        directory.join(format!(".{name}.lock")),
    )
}

#[tokio::test]
async fn explicit_picker_models_survive_multiple_choices_in_one_chat_without_promoting_f2() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let (file, lock) = files(&host);
    assert!(!file.exists() && !lock.exists());
    let original = host.session_id;
    type_into(&mut host.state, "private draft marker");
    host.switch_model("test-cheap".into(), true).await;
    host.switch_model("test-model".into(), true).await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "private draft marker");
    let saved = preference_store::read_private(&file, 64 * 1024)
        .unwrap()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(
        json,
        serde_json::json!([
            {"model":"test-model","provider":"anthropic"},
            {"model":"test-cheap","provider":"anthropic"}
        ])
    );
    drop(host);
    let mut next = test_host(&fixture).await;
    assert_eq!(next.state.recent_models, ["test-model", "test-cheap"]);
    host_key_plain(&mut next, KeyCode::F(2)).await;
    assert_eq!(next.state.model_id, "test-cheap");
    assert_eq!(fs::read(&file).unwrap(), saved);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn recent_models_are_scoped_to_a_specific_checkout_and_exact_provider() {
    let provider = MockAnthropic::start().await;
    let mut fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.switch_model("test-cheap".into(), true).await;
    host.switch_model("test-model".into(), true).await;
    let (first, _) = files(&host);
    let saved = fs::read(&first).unwrap();
    host.state
        .catalog_models
        .iter_mut()
        .find(|m| m.id == "test-cheap")
        .unwrap()
        .provider = "different".into();
    recent::restore(&mut host.state, &host.runtime);
    assert_eq!(host.state.recent_models, ["test-model"]);
    drop(host);
    let previous = fixture.workspace.clone();
    fixture.workspace = previous.with_file_name("elsewhere");
    fs::create_dir(&fixture.workspace).unwrap();
    fs::copy(
        previous.join("opencode.toml"),
        fixture.workspace.join("opencode.toml"),
    )
    .unwrap();
    let next = test_host(&fixture).await;
    assert_eq!(next.state.recent_models, ["test-model"]);
    let (other, _) = files(&next);
    assert_ne!(other, first);
    assert!(!other.exists());
    assert_eq!(fs::read(&first).unwrap(), saved);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn recent_models_never_replace_locked_corrupt_or_oversized_preferences() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let (file, lock) = files(&host);
    let hold = StoreLock::acquire(&lock).unwrap();
    host.switch_model("test-cheap".into(), true).await;
    assert_eq!(host.state.model_id, "test-cheap");
    assert!(!file.exists());
    drop(hold);
    host.switch_model("test-model".into(), true).await;
    for bad in [
        b"not json".to_vec(),
        vec![b' '; 65537],
        br#"[{"provider":"bad\n","model":"test-model"}]"#.to_vec(),
    ] {
        fs::write(&file, &bad).unwrap();
        assert!(recent::record(&host.runtime, &host.runtime.model).is_err());
        assert_eq!(fs::read(&file).unwrap(), bad);
    }
    assert!(provider.turn_requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn recent_models_refuse_symlinks_and_hard_links_without_reading_or_replacing() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let (file, _) = files(&host);
    let private = file.with_extension("elsewhere");
    let old = br#"[{"model":"test-cheap","provider":"anthropic"}]"#;
    let temp = tempfile::NamedTempFile::new_in(private.parent().unwrap()).unwrap();
    fs::write(temp.path(), old).unwrap();
    temp.persist(&private).unwrap();
    for symlink in [true, false] {
        if symlink {
            std::os::unix::fs::symlink(&private, &file).unwrap();
        } else {
            fs::hard_link(&private, &file).unwrap();
        }
        recent::restore(&mut host.state, &host.runtime);
        assert_eq!(host.state.recent_models, ["test-model"]);
        assert!(recent::record(&host.runtime, &host.runtime.model).is_err());
        assert_eq!(fs::read(&private).unwrap(), old);
        assert_eq!(fs::symlink_metadata(&file).unwrap().is_symlink(), symlink);
        fs::remove_file(&file).unwrap();
    }
}
