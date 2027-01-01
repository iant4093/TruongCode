use super::*;
use crate::cli::{Cli, Command};
use clap::Parser;
use opencode_integrations::config::{
    catalog_for,
    discovery::{DiscoveredModel, Preview, Source},
};
use std::fs;
use tempfile::TempDir;

const WIRE: &str = "sample/language-v2";
const KEY: &str = "fixture-credential-for-models";

fn sample(id: &str) -> Preview {
    Preview {
        source: Source::Models,
        omitted: 2,
        models: vec![DiscoveredModel {
            id: id.into(),
            upstream: None,
            context_window: Some(8192),
            max_input: Some(6200),
            max_output: Some(2048),
            tools: Some(true),
            pdf: Some(true),
            vision: Some(true),
            reasoning: None,
            efforts: None,
            input_cost_per_mtok: Some(1.25),
            output_cost_per_mtok: Some(4.25),
        }],
    }
}

fn fixture() -> (TempDir, ConfigPaths) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let paths =
        ConfigPaths::from_roots(dir.join("settings"), dir.join("data"), dir.join("project"));
    fs::create_dir_all(&paths.workspace_root).unwrap();
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    paths.auth_store().save_api_key("vercel", KEY).unwrap();
    paths
        .auth_store()
        .save_api_key("openrouter", "other-test-profile")
        .unwrap();
    (root, paths)
}

fn review(paths: &ConfigPaths, catalog: &ModelCatalog, provider: &str) -> Review {
    Request::capture(paths, catalog, provider)
        .unwrap()
        .project(sample(WIRE))
        .unwrap()
}

#[test]
fn public_model_flags_require_an_unambiguous_action_provider_and_output() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["truongcode", "models"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    for args in [
        &["--available"][..],
        &["--add", WIRE],
        &["--provider", "vercel", "--add", WIRE, "--discover"],
        &["--provider", "vercel", "--add", WIRE, "--anonymous"],
        &["--provider", "vercel", "--discover", "--yes"],
        &["--provider", "vercel", "--ids", "--yes"],
        &["--provider", "vercel", "--add", WIRE, "--ids"],
        &["--provider", "vercel", "--add", WIRE, "--available"],
        &["--provider", "vercel", "--available", "--yes"],
        &["--provider", "vercel", "--available", "--anonymous"],
        &["--provider", "vercel", "--available", "--discover"],
        &["--provider", "vercel", "--yes"],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
    let Some(Command::Models(args)) =
        parse(&["--provider", "vercel", "--add", WIRE, "--yes", "--json"])
            .unwrap()
            .command
    else {
        panic!()
    };
    assert!(args.yes && args.json && !args.available && args.add.as_deref() == Some(WIRE));
    let Some(Command::Models(args)) = parse(&["--provider", "vercel", "--available", "--ids"])
        .unwrap()
        .command
    else {
        panic!()
    };
    assert!(args.available && args.ids && !args.yes && args.add.is_none());
}

#[test]
fn adding_same_wire_twice_preserves_reusable_choices_and_never_selects_a_model() {
    let (_root, paths) = fixture();
    let auth = fs::read(&paths.auth_file).unwrap();
    for (provider, expected) in [
        ("openrouter", WIRE),
        ("vercel", "vercel/sample/language-v2"),
    ] {
        let catalog = catalog_for(&paths).unwrap();
        let before = account(&paths, catalog.provider(provider).unwrap()).unwrap();
        let added = install(
            &paths,
            &catalog,
            review(&paths, &catalog, provider),
            WIRE,
            before,
            |row| {
                let details = describe(row);
                assert!(details.contains(expected));
                assert!(details.contains("6200 input") && details.contains("2048 output"));
                assert!(
                    details.contains("1.25 in, 4.25 out")
                        && details.contains("possible extra fees")
                );
                assert!(!details.contains(KEY));
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(added, expected);
        let live = catalog_for(&paths).unwrap();
        let row = live.model(expected).unwrap();
        assert_eq!(row.provider, provider);
        assert_eq!(
            super::super::model::resolve(&live, expected).unwrap().0,
            expected
        );
        assert!(review(&paths, &live, provider).models().is_empty());
        assert!(!paths.global_config.exists() && !paths.project_config.exists());
        assert_eq!(fs::read(&paths.auth_file).unwrap(), auth);
    }
}

#[test]
fn cancelled_unknown_and_changed_profile_requests_never_save_or_echo_private_text() {
    let (_root, paths) = fixture();
    let catalog = catalog_for(&paths).unwrap();
    let provider = "vercel";
    let capture = || review(&paths, &catalog, provider);
    let before = || account(&paths, catalog.provider(provider).unwrap()).unwrap();
    assert!(install(&paths, &catalog, capture(), WIRE, before(), |_| Ok(false)).is_err());
    let error = install(&paths, &catalog, capture(), KEY, before(), |_| {
        panic!("Unexpected confirmation")
    })
    .unwrap_err();
    assert!(!error.to_string().contains(KEY));
    let bad = Request::capture(&paths, &catalog, provider)
        .unwrap()
        .project(sample(&format!("sample/{KEY}")))
        .unwrap();
    assert!(!safe(&paths, &bad));
    let err = install(&paths, &catalog, capture(), WIRE, before(), |_| {
        paths
            .auth_store()
            .save_api_key(provider, "different-profile")
            .unwrap();
        Ok(true)
    })
    .unwrap_err();
    assert_eq!(err.to_string(), message(CHANGED).to_string());
    assert!(!paths.user_model_catalog().exists());
    let err = install(&paths, &catalog, capture(), WIRE, before(), |_| {
        crate::tui::commit_preference_change(
            &paths.user_model_catalog(),
            None,
            Some("# user edit\n"),
        )
        .unwrap();
        Ok(true)
    })
    .unwrap_err();
    assert!(!err.to_string().contains(KEY));
    assert_eq!(
        fs::read_to_string(paths.user_model_catalog()).unwrap(),
        "# user edit\n"
    );
}

#[test]
fn public_gateway_rolling_alias_can_be_selected_verbatim_after_install() {
    let (_root, paths) = fixture();
    let catalog = catalog_for(&paths).unwrap();
    let id = "~lab/super-long-latest:tee";
    let mut preview = sample(id);
    preview.models[0].context_window = Some(2_000_000);
    preview.models[0].max_output = Some(1_800_000);
    let review = Request::capture(&paths, &catalog, "openrouter")
        .unwrap()
        .project(preview)
        .unwrap();
    let before = account(&paths, catalog.provider("openrouter").unwrap()).unwrap();
    let added = install(&paths, &catalog, review, id, before, |row| {
        let info = describe(row);
        assert!(info.contains("rolling alias") && info.contains("256,000 tokens"));
        Ok(true)
    })
    .unwrap();
    let live = catalog_for(&paths).unwrap();
    assert_eq!(added, "openrouter/~lab/super-long-latest:tee");
    assert_eq!(
        super::super::model::resolve(&live, &added).unwrap().0,
        added
    );
    assert_eq!(
        live.provider("openrouter").unwrap().model_aliases[&added],
        id
    );
}
