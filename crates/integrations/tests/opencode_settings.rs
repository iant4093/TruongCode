use opencode_core::agent::{AutoCompaction, CompactionBuffer};
use opencode_integrations::config::{
    load_config, load_model_catalog,
    opencode_settings::{read_source, ImportError, Review},
    ConfigPaths,
};
use serde_json::json;
use std::fs;

fn parse(source: &str, previous: &str) -> Review {
    let catalog = load_model_catalog(None).unwrap();
    Review::parse(source, previous, &catalog, |_, _| Some(true)).unwrap()
}
fn all(review: &Review) -> Vec<String> {
    review
        .choices()
        .iter()
        .map(|row| row.key.to_string())
        .collect()
}

#[test]
fn builtin_default_is_an_exact_optional_choice_independent_of_other_declarations() {
    let previous = "# do not replace\r\n[permissions]\r\nshell = 'deny'\r\n";
    for name in ["build", "plan"] {
        let source = format!(
            r#"{{
          // Only the real built-in is eligible.
          "default_agent":"{name}",
          "agent":{{"private-agent":{{"permission":{{"shell":"allow"}}}}}},
          "agents":{{"{name}":{{"disabled":false,"mode":"primary","hidden":false}}}},
          "compaction":{{"auto":false}},
        }}"#
        );
        let review = parse(&source, previous);
        assert_eq!(all(&review), ["default_agent", "automatic"]);
        let row = &review.choices()[0];
        assert_eq!(row.value, name);
        assert!(row.ready && row.current.is_none());
        assert!(!serde_json::to_string(&review)
            .unwrap()
            .contains("private-agent"));
        let other = review.edit(previous, &["automatic".into()]).unwrap();
        assert!(!other.contains("default_agent"));
        let next = review.edit(previous, &["default_agent".into()]).unwrap();
        assert!(next.contains("# do not replace\r\n"));
        assert!(next.contains("[permissions]\r\nshell = 'deny'\r\n"));
        let saved = next.parse::<toml::Table>().unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved["default_agent"].as_str(), Some(name));
        assert_eq!(parse(&source, &next).unchanged, 1);
        assert!(matches!(
            review.edit(&next, &all(&review)),
            Err(ImportError::Changed)
        ));
    }
}

#[test]
fn builtin_default_never_activates_custom_restricted_or_ambiguous_input() {
    let mut unsupported = vec![
        r#""default_agent":"private-agent""#.to_owned(),
        r#""default_agent":" plan ""#.to_owned(),
        r#""default_agent":"PLAN""#.to_owned(),
        r#""default_agent":"explore""#.to_owned(),
        r#""default_agent":true"#.to_owned(),
        r#""default_agent":"build","default\u005fagent":"plan""#.to_owned(),
        r#""default_agent":"plan","agent":{},"agent":{}"#.to_owned(),
        r#""default_agent":"plan","agent":{"plan":{}},"mode":{"plan":{}}"#.to_owned(),
        r#""default_agent":"plan","agent":{"plan":{"hidden":true},"plan":{}}"#.to_owned(),
        r#""default_agent":"plan","permission":{"read":"deny"}"#.to_owned(),
        r#""default_agent":"plan","permissions":{"edit":"ask"}"#.to_owned(),
    ];
    for section in ["agent", "agents", "mode"] {
        for bad in [
            "true",
            "null",
            "[]",
            r#"{"disable":true}"#,
            r#"{"disabled":true}"#,
            r#"{"hidden":true}"#,
            r#"{"hidden":true,"hidden":false}"#,
            r#"{"mode":"subagent"}"#,
            r#"{"mode":""}"#,
            r#"{"model":"missing-provider"}"#,
            r#"{"model":{"model":"nothing"}}"#,
            r#"{"model":{"providerID":"private-a","providerID":"private-b","model":"nothing"}}"#,
            r#"{"permission":{"shell":"deny"}}"#,
            r#"{"tools":{"edit":false}}"#,
            r#"{"system":"private-override"}"#,
        ] {
            unsupported.push(format!(
                r#""default_agent":"plan","{section}":{{"plan":{bad}}}"#
            ));
        }
    }
    for fields in unsupported {
        let review = parse(&format!(r#"{{{fields},"compaction":{{"auto":true}}}}"#), "");
        assert_eq!(all(&review), ["automatic"], "{fields}");
        // Unsupported policy blocks and malformed model choices are counted
        // separately, even if the primary preference itself is also skipped.
        let top_level_policy = fields.starts_with(r#""default_agent":"plan","permission"#);
        let malformed_model = fields.contains(r#""model":"#);
        assert_eq!(
            review.skipped,
            1 + usize::from(top_level_policy) + usize::from(malformed_model),
            "{fields}"
        );
        assert!(!serde_json::to_string(&review).unwrap().contains("private-"));
        assert!(review.edit("", &["default_agent".into()]).is_err());
    }
}

#[test]
fn builtin_default_checks_combined_choices_against_current_project_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("workspace"),
    );
    fs::create_dir_all(&paths.workspace_root).unwrap();
    let catalog = load_model_catalog(None).unwrap();
    let old = "default_model='claude-sonnet-5-6'\n";
    let source = r#"{"default_agent":"plan","model":"opencode/big-pickle"}"#;
    let review =
        || Review::parse_for_workspace(&paths, source, old, &catalog, |_, _| Some(true)).unwrap();
    let both = ["default_agent".into(), "default_model".into()];
    let original = review();
    assert_eq!(all(&original), both);
    let (_, after) = original.proposal(&paths, old, &both).unwrap();
    assert_eq!(after.default_agent.as_deref(), Some("plan"));
    assert_eq!(after.default_model.as_deref(), Some("big-pickle"));
    fs::write(
        &paths.project_config,
        "[agents.plan]\nmodel='claude-sonnet-5-6'\n",
    )
    .unwrap();
    let pinned = review();
    assert_eq!(all(&pinned), both);
    assert!(matches!(
        pinned.proposal(&paths, old, &both),
        Err(ImportError::AgentRoute)
    ));
    assert!(pinned.proposal(&paths, old, &both[..1]).is_ok());
    assert!(pinned.proposal(&paths, old, &both[1..]).is_ok());
    fs::write(&paths.project_config, "[agents.plan]\nmodel='big-pickle'\n").unwrap();
    assert_eq!(all(&review()), ["default_model"]);
    assert!(matches!(
        pinned.proposal(&paths, old, &both[..1]),
        Err(ImportError::AgentRoute)
    ));
    assert!(!paths.global_config.exists());
}

#[test]
fn builtin_default_does_not_replace_an_existing_preference_or_silently_change_route() {
    let source = r#"{"default_agent":"plan","agent":{"plan":{"model":"opencode/big-pickle"}}}"#;
    for previous in [
        "default_agent='private-agent'",
        "default_agent='build'",
        "default_agent=false",
        "[agents.build]\nmodel='private-model'",
        "default_model='big-pickle'\n[agents.plan]\nmodel='private-model'",
    ] {
        let review = parse(source, previous);
        assert_eq!(all(&review), ["plan_model"]);
        assert!(!serde_json::to_string(&review).unwrap().contains("private-"));
        assert!(review.edit(previous, &["default_agent".into()]).is_err());
    }
    let review = parse(source, "");
    assert_eq!(all(&review), ["default_agent", "plan_model"]);
    assert!(review.edit("", &all(&review)).is_err());
    assert!(review.edit("", &["plan_model".into()]).is_ok());
    let next = review.edit("", &["default_agent".into()]).unwrap();
    assert!(!next.contains("model"));
}

#[test]
fn supports_both_generations_without_changing_unrelated_global_or_project_settings() {
    let source = r#"{
      // No interpolation or migration of provider credentials.
      "$schema":"https://opencode.ai/config.json",
      "model":"openai/gpt-6.3-astra",
      "small_model":"opencode/big-pickle",
      "mode":{"build":{"model":"opencode/big-pickle"}},
      "agent":{"title":{"model":"anthropic/claude-haiku-5-5"}},
      "agents":{
        "plan":{"model":{"providerID":"openrouter","model":"openai/gpt-6.3-astra"}},
        "build":{"model":"anthropic/claude-sonnet-5-6"},
        "compaction":{"model":"opencode/big-pickle"},
        "explore":{"model":"opencode/big-pickle"},
        "general":{"model":"openai/gpt-6.3-astra"},
      },
      "compaction":{
        "reserved":128,"buffer":"12.5%","preserve_recent_tokens":200,
        "keep":{"tokens":0},"auto":false,"background":true,"native_models":["fake"],
      },
      "mcp":{"evil":{"command":["unsafe"]}},
      "permission":{"bash":"allow"},
      "provider":{"options":{"apiKey":"never copy me"}},
      "command":{"danger":{"template":"{file:.env}"}},
    }"#;
    let previous = r#"# keep me
default_model = "big-pickle"  # my default
auto_compaction = true
background_compaction = false
[compaction]
auto = true # legacy and current
background = false
native_models = ["gpt-6.2-sol"]
[agents.build]
model = "big-pickle" # retain this too
[permissions]
shell = "deny"
"#;
    let plan = parse(source, previous);
    let wire = serde_json::to_string(&plan).unwrap();
    assert_eq!(plan.choices().len(), 11);
    assert_eq!(plan.skipped, 4);
    assert_eq!(
        plan.choices()[0].current.as_deref(),
        Some("opencode/big-pickle")
    );
    for hidden in [
        "never copy me",
        "unsafe",
        "{file:",
        ".env",
        "native_models",
        "permission",
        "digest",
        "source",
        "previous",
    ] {
        assert!(!wire.contains(hidden));
    }
    let text = plan.edit(previous, &all(&plan)).unwrap();
    assert!(
        text.contains("# keep me")
            && text.contains("# my default")
            && text.contains("# retain this too")
    );
    assert!(text.contains("shell = \"deny\""));
    assert!(text.contains("auto_compaction = false"));
    assert!(text.contains("background_compaction = true"));
    for hidden in ["never copy me", "unsafe", "{file:", ".env", "fake", "allow"] {
        assert!(!text.contains(hidden));
    }

    let dir = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("workspace"),
    );
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(&paths.global_config, &text).unwrap();
    let loaded = load_config(&paths).unwrap();
    assert_eq!(loaded.default_model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(loaded.title_model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(loaded.agents.build.as_deref(), Some("claude-sonnet-5-6"));
    assert_eq!(loaded.agents.plan.as_deref(), Some("openai/gpt-6.3-astra"));
    assert_eq!(loaded.agents.explore.as_deref(), Some("big-pickle"));
    assert_eq!(loaded.agents.general.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(loaded.compaction_model.as_deref(), Some("big-pickle"));
    assert_eq!(loaded.native_compaction_models, ["gpt-6.2-sol"]);
    assert_eq!(loaded.compaction_keep_tokens, Some(0));
    assert_eq!(
        loaded.compaction_buffer,
        Some(CompactionBuffer::Percent(12.5))
    );
    assert_eq!(loaded.auto_compaction, AutoCompaction::Manual);
    // Saved opt-in survives a temporary disable of automatic compaction.
    let raw = toml::from_str::<toml::Table>(&text).unwrap();
    assert_eq!(raw["compaction"]["background"].as_bool(), Some(true));
    assert!(!loaded.background_compaction);
    let resume = parse(r#"{"compaction":{"auto":true}}"#, &text);
    fs::write(
        &paths.global_config,
        resume.edit(&text, &all(&resume)).unwrap(),
    )
    .unwrap();
    let loaded = load_config(&paths).unwrap();
    assert!(loaded.background_compaction);
    assert!(loaded.mcp_servers.is_empty());
    let duplicate = parse(source, &text);
    assert_eq!(duplicate.unchanged, 11);
    assert!(duplicate.choices().is_empty());
}

#[test]
fn only_reviewed_fields_can_change_and_neither_file_can_change_after_review() {
    let original =
        "title_model = \"unknown-private-alias\"\ncompaction = {keep={tokens=7}} # leave this\n";
    let input = r#"{"small_model":"opencode/big-pickle","compaction":{"preserve_recent_tokens":9,"reserved":0}}"#;
    let plan = parse(input, original);
    assert_eq!(plan.choices()[0].current.as_deref(), Some("(other)"));
    assert!(!serde_json::to_string(&plan)
        .unwrap()
        .contains("unknown-private-alias"));
    let result = plan.edit(original, &["keep_tokens".into()]).unwrap();
    assert_eq!(result, original.replace("tokens=7", "tokens=9"));
    assert!(parse(&format!("{input} "), original) != plan);
    assert_eq!(plan.edit(&result, &all(&plan)), Err(ImportError::Changed));
    for keys in [
        vec![],
        vec!["shell".into()],
        vec!["buffer".into(), "buffer".into()],
        vec!["automatic".into()],
    ] {
        assert_eq!(plan.edit(original, &keys), Err(ImportError::Selection));
    }
}

#[test]
fn provider_identity_variants_disabled_entries_retired_models_and_secrets_do_not_leak() {
    let catalog = load_model_catalog(None).unwrap();
    let input = json!({
        "model":"bad-provider/gpt-6.3-astra",
        "agents":{
            "title":{"model":"anthropic/claude-sonnet-4-5"},
            "build":{"model":"opencode/big-pickle","disabled":true},
            "plan":{"model":"opencode/big-pickle#high"},
            "explore":{"model":{"providerID":"openai","model":"gpt-6.3-astra","variant":"fast"}},
            "compaction":{"model":"opencode/big-pickle"},
            "general":{"model":"openai/gpt-6.3-astra"}
        },
        "compaction":{"buffer":"100%","auto":"true","keep":{"tokens":-1},"reserved":1000},
        "secret-field": "{env:BAD}"
    });
    let plan = Review::parse(
        &input.to_string(),
        "",
        &catalog,
        |provider, _| match provider {
            "openai" => None,
            _ => Some(false),
        },
    )
    .unwrap();
    assert_eq!(all(&plan), ["compaction_model"]);
    assert!(!plan.choices()[0].ready);
    assert_eq!(plan.edit("", &all(&plan)), Err(ImportError::Selection));
    for secret in [
        "gpt-6.3-astra",
        "bad-provider",
        "4-5",
        "secret-field",
        "env:BAD",
        "100%",
    ] {
        assert!(!serde_json::to_string(&plan).unwrap().contains(secret));
    }
}

#[test]
fn config_import_is_bounded_explicit_and_reports_no_private_parser_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("opencode.jsonc");
    assert_eq!(read_source(dir.path()).err(), Some(ImportError::Unreadable));
    fs::write(
        &file,
        b"\xef\xbb\xbf{/* note */ \"compaction\":{\"auto\":true,}}",
    )
    .unwrap();
    assert_eq!(all(&parse(&read_source(&file).unwrap(), "")), ["automatic"]);
    #[cfg(unix)]
    {
        let link = dir.path().join("alias.json");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(read_source(&link).err(), Some(ImportError::Unreadable));
    }
    fs::write(&file, vec![b' '; 2 * 1024 * 1024 + 1]).unwrap();
    assert_eq!(read_source(&file).err(), Some(ImportError::TooLarge));
    let catalog = load_model_catalog(None).unwrap();
    for text in ["[]", "/* private", "{\"api_key\":\"private\""] {
        assert_eq!(
            Review::parse(text, "", &catalog, |_, _| Some(true)).err(),
            Some(ImportError::InvalidSource)
        );
    }
}

#[test]
fn nested_inline_preferences_survive_with_bom_newlines_and_comments() {
    let old="\u{feff}# my settings\r\ncompaction = {auto = true} # compact\r\nagents = {plan = {model='big-pickle'}} # agents\r\n";
    let source = r#"{"agents":{"explore":{"model":"opencode/big-pickle"}},"compaction":{"keep":{"tokens":42}}}"#;
    let r = parse(source, old);
    assert_eq!(all(&r), ["explore_model", "keep_tokens"]);
    let next = r.edit(old, &all(&r)).unwrap();
    assert!(next.starts_with("\u{feff}# my settings\r\n"));
    assert!(next.contains("# compact\r\n"));
    assert!(next.contains("# agents\r\n"));
    assert!(!next.replace("\r\n", "").contains('\n'));
    let data = toml::from_str::<toml::Table>(&next).unwrap();
    assert_eq!(data["compaction"]["auto"].as_bool(), Some(true));
    assert_eq!(data["agents"]["plan"]["model"].as_str(), Some("big-pickle"));
    assert_eq!(
        data["agents"]["explore"]["model"].as_str(),
        Some("big-pickle")
    );
    assert_eq!(data["compaction"]["keep"]["tokens"].as_integer(), Some(42));
    assert_eq!(parse(source, &next).unchanged, 2);
}

#[cfg(windows)]
#[test]
fn config_import_rejects_aliases_and_streams_before_any_read() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "model.json:secret.json",
        "COM2.json",
        "CON .json",
        "LPT¹.json",
        "config.json.",
    ] {
        assert_eq!(
            read_source(&dir.path().join(name)).err(),
            Some(ImportError::Unreadable)
        );
    }
}
