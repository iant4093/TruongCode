//! Drive both login spellings across the real CLI with a synthetic browser.
use super::*;
use std::fs;

fn env_with_group(base: &str, fields: &str) -> TestEnv {
    env_with_routes(
        base,
        fields,
        r#"
 {server="other", answers={}},
 {server="protected",answers={region=[]}},
 {server="protected",answers={region=["private-zone"]}}
"#,
    )
}

fn env_with_routes(base: &str, fields: &str, routes: &str) -> TestEnv {
    let mut env = TestEnv::new();
    env.config_home = env.config_home.canonicalize().unwrap();
    env.write_oauth_config(base);
    let config = env.config_home.join("opencode-rs/config.toml");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!(
            r#"{original}
[mcp.servers.other]
transport="http"
url="{base}/other"

[mcp.logins.team]
fields=[{fields}]
routes=[{routes}]
"#
        ),
    )
    .unwrap();
    fs::write(
        env.workspace.join("opencode.toml"),
        "private invalid project file [",
    )
    .unwrap();
    env
}

const FIELD: &str = r#"{key="region",type="future-choice",custom=true,title="Region"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_group_sign_in_uses_explicit_and_hidden_selections_without_sending_the_answers() {
    for hidden in [false, true] {
        let mock = MockServer::start().await;
        let env = env_with_group(
            &mock.base,
            if hidden {
                r#"{key="region",type="future-choice",hidden=true,custom=true,default=["private-zone"]}"#
            } else {
                FIELD
            },
        );
        let args = if hidden {
            vec!["login", "team", "--method=mcp", "--no-browser"]
        } else {
            vec![
                "auth",
                "login",
                "team",
                "--method",
                "mcp",
                "--answer",
                "region=[]",
                "--no-browser",
            ]
        };
        let mut running = RunningAuth::spawn(&env, &args).await;
        let url = running.read_auth_url(Duration::from_secs(20)).await;
        let (query, status, _) = tokio::task::spawn_blocking(move || simulate_browser(&url))
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(query["resource"], format!("{}{MCP_PATH}", mock.base));
        let (status, out, err) = running.finish(Duration::from_secs(20)).await;
        assert_eq!(status.code(), Some(0), "{err}");
        assert!(out.contains("Signed in to MCP server \x60protected\x60"));
        let store = read_token_store(&env);
        assert_eq!(store["servers"].as_object().unwrap().len(), 1);
        assert_eq!(
            store["servers"][SERVER_NAME]["server_url"],
            query["resource"]
        );
        assert_regular_store(&env.auth_store_path());
        mock.with(|s| {
            assert!(s.pkce_verified);
            assert_eq!(s.registration_requests.len(), 1);
            assert_eq!(s.token_forms.len(), 1);
            let wire = format!(
                "{:?} {:?} {:?}",
                s.authorize_queries, s.registration_requests, s.token_forms
            );
            for marker in ["region", "private-zone"] {
                assert!(!wire.contains(marker) && !store.to_string().contains(marker));
            }
        });
        assert_no_tokens(
            &format!("{out}\n{err}"),
            &[
                "private-zone",
                "cli-access-token-3",
                "cli-refresh-token-3",
                "auth-code-cli-secret-2",
            ],
            "group login",
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_group_rechecks_the_same_form_after_callback_even_when_the_server_itself_is_unchanged()
{
    let mock = MockServer::start().await;
    let env = env_with_group(&mock.base, FIELD);
    let mut running = RunningAuth::spawn(
        &env,
        &[
            "login",
            "team",
            "--method=mcp",
            "--no-browser",
            "--answer",
            r#"region=["private-zone"]"#,
        ],
    )
    .await;
    let url = running.read_auth_url(Duration::from_secs(20)).await;
    let path = env.config_home.join("opencode-rs/config.toml");
    let old = fs::read_to_string(&path).unwrap();
    fs::write(&path, old.replace("title=\"Region\"", "title=\"Changed\"")).unwrap();
    let (_, status, _) = tokio::task::spawn_blocking(move || simulate_browser(&url))
        .await
        .unwrap();
    assert_eq!(status, 200);
    let (status, out, err) = running.finish(Duration::from_secs(20)).await;
    assert_eq!(status.code(), Some(1));
    assert!(out.is_empty() && err.contains("registration changed"));
    assert!(!err.contains("private-zone"));
    assert!(!env.auth_store_path().exists());
}

#[tokio::test]
async fn mcp_group_input_errors_and_unavailable_terminal_stop_before_contact_or_persistence() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let env = env_with_group(&base, FIELD);
    let bad = |args: &[&str], reason: &str, output: Output| {
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            output.stdout.is_empty() && err.contains(reason),
            "{args:?}: {err}"
        );
        assert!(!err.contains("private-"));
        assert!(!env.auth_store_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    };
    for (extra, reason) in [
        (&[][..], "interactive terminal"),
        (
            &["--answer", r#"region="private-zone""#],
            "Expected selections",
        ),
        (&["--answer", "region=private-no-json"], "Expected a JSON"),
        (
            &["--answer", "unknown=private-value"],
            "each declared field",
        ),
        (
            &["--answer", "region=[]", "--answer", "region=[]"],
            "each declared field",
        ),
        (
            &["--answer", r#"region=["private-other"]"#],
            "unique configured",
        ),
        (&["--answer", "region=[]"], "--no-browser"),
        (&["--profile", "private-never"], "omit --profile"),
    ] {
        let args = [&["auth", "login", "team", "--method=mcp"][..], extra].concat();
        bad(&args, reason, env.run_cli(&args).await);
    }
    let path = env.config_home.join("opencode-rs/config.toml");
    let old = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        old.replace("title=\"Region\"", "hidden=true,default=\"private-zone\""),
    )
    .unwrap();
    let args = ["login", "team", "--method=mcp", "--no-browser"];
    bad(&args, "Expected selections", env.run_cli(&args).await);
    fs::write(env.workspace.join("opencode.toml"), old).unwrap();
    fs::remove_file(&path).unwrap();
    bad(&args, "global config.toml", env.run_cli(&args).await);
    let args = ["login", "team", "--method=api", "--no-browser"];
    bad(&args, "only with --method mcp", env.run_cli(&args).await);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), socket.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn mcp_group_answers_respect_field_order_and_inactive_options_before_sign_in() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let env = env_with_routes(
        &format!("http://{}", listener.local_addr().unwrap()),
        r#"
        {key="region",type="string",options=["us","eu"],required=true},
        {key="team",type="string",min_length=3},
        {key="seats",type="integer",minimum=1,maximum=50},
        {key="beta",type="boolean"},
        {key="scopes",type="multiselect",options=["read","write"],default=["read"]},
        {key="plan",type="string",hidden=true,default="pro"},
        {key="eu-only",type="string",when={region="eu"}}
        "#,
        r#"{server="protected",answers={region="us",team="core",seats=3,beta=true,scopes=[],plan="pro"}},
            {server="other",answers={region="eu",team="ops",eu-only="yes",plan="pro"}}"#,
    );
    for (input, expected) in [
        ("region=us seats=three", "interactive terminal"),
        ("region=us eu-only=yes", "interactive terminal"),
        (
            "region=mars team=core seats=3 beta=true scopes=[]",
            "available options",
        ),
        ("region=us team=ab", "numeric range"),
        ("region=us team=core seats=three", "Expected a JSON"),
        ("region=us team=core seats=51", "numeric range"),
        (
            "region=us team=core seats=3 beta=true scopes=[] eu-only=yes",
            "field is inactive",
        ),
        (
            "region=us team=core seats=3 beta=true scopes=[]",
            "--no-browser",
        ),
    ] {
        let mut args = vec!["auth", "login", "team", "--method=mcp"];
        for value in input.split_whitespace() {
            args.extend(["--answer", value]);
        }
        let result = env.run_cli(&args).await;
        let error = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(1), "{input}: {error}");
        assert!(
            result.stdout.is_empty() && error.contains(expected),
            "{input}: {error}"
        );
        assert!(!error.contains("mars") && !error.contains("three"));
        assert!(!env.auth_store_path().exists());
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}
