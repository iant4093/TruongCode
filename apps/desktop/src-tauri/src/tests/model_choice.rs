use super::*;
use crate::app::{EffortTarget, ModelPresetInput};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_and_preset_switches_require_the_displayed_endpoint_key_source_and_model() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let file = fixture.paths.model_catalog.as_deref().unwrap();
    let original = std::fs::read_to_string(file).unwrap();
    let prefs = &fixture.paths.global_config;
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    let settings = "# keep this\nreasoning_effort = 'default'\n";
    std::fs::write(prefs, settings).unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let reviewed = runtime.bootstrap().await.unwrap();
    let target = || EffortTarget {
        session_id: Some(id),
        workspace: reviewed.workspace_path.clone(),
        agent: reviewed.agent.clone(),
        model: reviewed.model_id.clone(),
    };
    let preset = || ModelPresetInput {
        workspace: reviewed.workspace_path.clone(),
        session_id: Some(id),
        provider: "anthropic".into(),
        effort: "default".into(),
    };
    for changed in [
        original.replace("http://127.0.0.1", "https://private-destination.invalid"),
        original.replace(TEST_API_KEY_ENV, "PRIVATE_KEY_SOURCE"),
        original.replace("context_window = 100000", "context_window = 50000"),
        original.replace(CHEAP_MODEL, "other-model"),
        "[[providers]]\nid=\"private-invalid".to_owned(),
    ] {
        assert_ne!(changed, original);
        std::fs::write(file, &changed).unwrap();
        for input in [None, Some(preset())] {
            let error = runtime
                .set_model_for(CHEAP_MODEL, input, Some(target()))
                .await
                .unwrap_err();
            assert!(error.contains("provider changed"), "{error}");
            assert!(!error.to_lowercase().contains("private"));
            let state = runtime.bootstrap().await.unwrap();
            assert_eq!(state.model_id, reviewed.model_id);
            assert_eq!(state.session.as_ref().unwrap().id, id);
            assert_eq!(state.session.as_ref().unwrap().model_id, TEST_MODEL);
            assert_eq!(std::fs::read_to_string(file).unwrap(), changed);
            assert_eq!(std::fs::read_to_string(prefs).unwrap(), settings);
        }
    }
    // Unrelated additions do not invalidate this exact choice.
    std::fs::write(file,format!("{original}\n[[models]]\nid='other'\nprovider='anthropic'\ncontext_window=2000\nmax_output=256\n")).unwrap();
    let switched = runtime
        .set_model_for(CHEAP_MODEL, Some(preset()), Some(target()))
        .await
        .unwrap();
    assert_eq!(switched.model_id, CHEAP_MODEL);
    assert_eq!(switched.session.unwrap().id, id);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
