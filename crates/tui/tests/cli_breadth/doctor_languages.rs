use super::*;

async fn doctor(env: &CliEnv, json: bool) -> String {
    let args = if json {
        &["doctor", "--json"][..]
    } else {
        &["doctor"][..]
    };
    let output = env.run(args, &[("TEST_API_KEY", "hidden-key-12345")]).await;
    assert_success(&output, "doctor language configuration");
    for text in [stdout_of(&output), stderr_of(&output)] {
        for hidden in [
            "hidden-key-12345",
            "CONFIDENTIAL",
            "untrusted",
            "private-program",
            "private-argument",
        ] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    stdout_of(&output)
}

#[tokio::test]
async fn doctor_languages_distinguishes_project_veto_from_unconfigured_or_disabled_routes() {
    let env = CliEnv::new();
    env.set_global_config(
        r#"
default_model = "test-model"
[lsp]
tool = true
pyright = false
[lsp.rust-analyzer]
extensions = ["RS", ".metal"]
[lsp.deno]
command = ["private-program", "private-argument"]
extensions = [".ts","jsx"]
env = { CONFIDENTIAL = "CONFIDENTIAL" }
initialization = { token = "CONFIDENTIAL" }
"#,
    );
    let global: Value = serde_json::from_str(&doctor(&env, true).await).unwrap();
    assert_eq!(global["languages"]["navigation_requested"], true);
    assert_eq!(global["languages"]["navigation_enabled"], true);
    assert_eq!(global["languages"]["project_veto"], false);
    env.write_workspace_file(
        "opencode.toml",
        r#"
[lsp]
tool = false
deno = false
[lsp.untrusted]
command = ["untrusted"]
extensions = ["go"]
"#,
    );
    let local: Value = serde_json::from_str(&doctor(&env, true).await).unwrap();
    let settings = &local["languages"];
    assert_eq!(settings["navigation_requested"], true);
    assert_eq!(settings["navigation_enabled"], false);
    assert_eq!(settings["project_veto"], true);
    let routes = settings["routes"].as_array().unwrap();
    let route = |id: &str| routes.iter().find(|r| r["id"] == id).unwrap();
    assert_eq!(route("deno")["extensions"], json!(["jsx", "ts"]));
    assert_eq!(route("deno")["disabled"], true);
    assert_eq!(route("pyright")["disabled"], true);
    assert_eq!(route("rust-analyzer")["extensions"], json!(["metal", "rs"]));
    assert_eq!(route("rust-analyzer")["disabled"], false);
    let text = doctor(&env, false).await;
    for phrase in [
        "blocked by project settings",
        "Server availability was not tested",
        "deno (disabled) .jsx .ts",
        "rust-analyzer (configured) .metal .rs",
    ] {
        assert!(text.contains(phrase), "{text}");
    }
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn doctor_languages_redacts_credential_collisions_and_reports_an_empty_configuration() {
    let env = CliEnv::new();
    env.set_global_config(
        r#"
default_model = "test-model"
[lsp]
tool = false
[lsp.hidden-key-12345]
command = ["private-program"]
extensions = ["hidden-key-12345"]
"#,
    );
    let global: Value = serde_json::from_str(&doctor(&env, true).await).unwrap();
    let settings = &global["languages"];
    assert_eq!(settings["navigation_requested"], false);
    assert_eq!(settings["navigation_enabled"], false);
    assert_eq!(settings["project_veto"], false);
    assert!(settings["routes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "[hidden]" && r["extensions"] == json!(["[hidden]"])));
    let text = doctor(&env, false).await;
    assert!(text.contains("Language navigation is off."));
    env.write_workspace_file("opencode.toml", "lsp = false\n");
    let disabled: Value = serde_json::from_str(&doctor(&env, true).await).unwrap();
    assert_eq!(disabled["languages"]["project_veto"], true);
    assert!(disabled["languages"]["routes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["disabled"] == true));
    assert!(!env.db_path().exists());
}
