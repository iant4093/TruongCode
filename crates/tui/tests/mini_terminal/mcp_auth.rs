use super::*;

#[path = "mcp_login.rs"]
mod mcp_login;

#[path = "mcp_redirect.rs"]
mod mcp_redirect;

use opencode_integrations::mcp::{
    OAuthTokenStore, StoredServerAuth, StoredTokens, MCP_OAUTH_FILE_NAME,
};
use serde_json::json;
use tokio::net::TcpListener;

const OMITTED: &str = r#"
[mcp.servers.local]
transport = "stdio"
command = "never-start-a-process"
[mcp.servers.disabled]
transport = "streamable_http"
url = "http://127.0.0.1:9/mcp"
enabled = false
[mcp.servers.public]
transport = "streamable_http"
url = "http://127.0.0.1:9/mcp"
oauth = false
[mcp.servers."unsafe\u202ename"]
transport = "streamable_http"
url = "http://127.0.0.1:9/mcp"
[mcp.servers.malformed]
transport = "streamable_http"
url = "file:///invalid"
[mcp.servers.embedded]
transport = "streamable_http"
url = "http://synthetic-name:synthetic-value@127.0.0.1:9/mcp"
"#;

fn registrations(base: &str) -> String {
    format!(
        r#"{OMITTED}
[mcp.servers.zulu]
transport = "streamable_http"
url = "{base}/mcp"
[mcp.servers.zulu.oauth]
client_id = "picker-test"
auth_server_metadata_url = "{base}/metadata"

[mcp.servers.alpha]
transport = "streamable_http"
url = "{base}/other"
"#
    )
}

fn saved(url: &str, value: &str) -> StoredServerAuth {
    StoredServerAuth {
        server_url: url.into(),
        resource: None,
        tokens: StoredTokens {
            access_token: value.into(),
            refresh_token: None,
            token_type: None,
            scope: None,
            expires_at: None,
        },
        client: None,
        discovery: None,
        updated_at: 1,
    }
}

fn setup(root: &Path, config: &str) -> (ConfigPaths, OAuthTokenStore) {
    let paths = export_workspace(root);
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(&paths.global_config, config).unwrap();
    fs::write(
        &paths.project_config,
        "[mcp.servers.project-only]\ntransport = 'http'\nurl = 'http://127.0.0.1:9/mcp'\n",
    )
    .unwrap();
    let store = OAuthTokenStore::new(paths.data_dir.join(MCP_OAUTH_FILE_NAME));
    (paths, store)
}

#[test]
fn only_fully_interactive_global_oauth_servers_are_offered_and_cancellation_is_local() {
    let base = "http://127.0.0.1:9";
    for case in [
        "none",
        "timeout",
        "redirected",
        "cancel",
        "invalid",
        "decline",
        "named",
        "registration",
        "rotated",
    ] {
        let root = tempfile::tempdir().unwrap();
        let config = registrations(base);
        let (paths, store) = setup(root.path(), if case == "none" { OMITTED } else { &config });
        let mut old = saved(&format!("{base}/mcp"), "synthetic-original");
        store.write_server("zulu", &old).unwrap();
        let mut expired = saved(&format!("{base}/other"), "synthetic-expired");
        expired.tokens.expires_at = Some(1);
        store.write_server("alpha", &expired).unwrap();
        let mut args = vec!["mcp", "auth", "--no-browser"];
        if case == "named" {
            args.push("zulu");
        } else if case == "timeout" {
            args.extend(["--timeout", "0"]);
        }
        let command = export_command(root.path(), &paths.workspace_root, &args);
        let mut term = Pty::attach(command, case == "redirected");
        match case {
            "none" => wait_for_export_exit(&mut term, 0),
            "timeout" => wait_for_export_exit(&mut term, 1),
            "redirected" => assert!(finish_export(&mut term, 1).is_empty()),
            _ => {
                if case != "named" {
                    term.wait("Select MCP server");
                    term.wait("1. alpha (saved sign-in, needs authentication)");
                    term.wait("2. zulu (saved sign-in)");
                    term.wait("Choose a server number");
                    term.send(match case {
                        "cancel" => b"\r",
                        "invalid" => b"0\r",
                        _ => b"2\r",
                    });
                }
                if !matches!(case, "cancel" | "invalid") {
                    term.wait("MCP server `zulu` has a saved sign-in. Re-authenticate? [y/N]");
                    match case {
                        "registration" => {
                            fs::write(&paths.global_config, config.replace("/mcp", "/changed"))
                                .unwrap();
                            term.send(b"yes\r");
                        }
                        "rotated" => {
                            old.tokens.access_token = "synthetic-rotated".into();
                            store.write_server("zulu", &old).unwrap();
                            term.send(b"y\r");
                        }
                        "named" => term.send(b"no\r"),
                        _ => term.send(b"\r"),
                    }
                }
                let failure = matches!(case, "registration" | "rotated" | "invalid");
                wait_for_export_exit(&mut term, i32::from(failure));
            }
        }
        let text = String::from_utf8_lossy(&term.bytes);
        let expected = match case {
            "none" => "No enabled OAuth-capable MCP servers",
            "timeout" => "--timeout must be at least 1 second",
            "redirected" => "Pass an MCP server name",
            "registration" => "registration changed",
            "rotated" => "sign-in changed",
            "invalid" => "Choose a listed MCP server number",
            _ => "Cancelled.",
        };
        assert!(text.contains(expected), "{case}: {text}");
        if matches!(case, "none" | "timeout" | "redirected" | "named") {
            assert!(!text.contains("Select MCP server"));
        }
        for omitted in [
            "synthetic-",
            "project-only",
            "http://",
            "unsafe",
            "malformed",
            "embedded",
            "disabled",
            "public",
            "never-start",
            "Starting OAuth",
            "Waiting for sign-in",
            "\u{202e}",
        ] {
            assert!(!text.contains(omitted), "{case}: {text}");
        }
        assert_eq!(store.read_server("alpha").unwrap(), Some(expired));
        assert_eq!(store.read_server("zulu").unwrap(), Some(old));
    }
}

// Two responses exercise the browser callback without launching a browser.
// The test controls exactly when the registration or saved account changes.
async fn reply(listener: &TcpListener, expected: &str, response: serde_json::Value) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    tokio::time::timeout(Duration::from_secs(8), async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        assert!(line.starts_with(expected));
        let mut len = 0;
        loop {
            line.clear();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = value.trim().parse::<usize>().unwrap();
            }
        }
        assert!(len < 16384);
        stream.read_exact(&mut vec![0; len]).await.unwrap();
        let body = response.to_string();
        let message = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(message.as_bytes()).await.unwrap();
    }).await.unwrap();
}

fn callback_url(term: &mut Pty, base: &str) -> reqwest::Url {
    term.wait(&format!("{base}/authorize?"));
    term.wait("\n");
    let text = String::from_utf8_lossy(&term.bytes);
    let line = text.lines().find(|line| line.starts_with(base)).unwrap();
    let auth = reqwest::Url::parse(line).unwrap();
    let query = auth
        .query_pairs()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(query["client_id"], "picker-test");
    let mut callback = reqwest::Url::parse(&query["redirect_uri"]).unwrap();
    assert_eq!(callback.host_str(), Some("127.0.0.1"));
    assert_eq!(callback.path(), "/callback");
    callback
        .query_pairs_mut()
        .append_pair("state", &query["state"]);
    callback
}

async fn callback(term: &mut Pty, base: &str) {
    submit_callback(callback_url(term, base), false).await;
}

async fn submit_callback(mut callback: reqwest::Url, declined: bool) {
    if declined {
        callback
            .query_pairs_mut()
            .append_pair("error", "access_denied");
    } else {
        callback
            .query_pairs_mut()
            .append_pair("code", "synthetic-code");
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    assert_eq!(client.get(callback).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn picked_sign_in_saves_only_the_reviewed_entry_and_preserves_later_changes() {
    for case in [
        "first",
        "arrow",
        "replace",
        "added",
        "removed",
        "rotated",
        "registration",
    ] {
        let root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{base}/mcp");
        let config = registrations(&base);
        let (paths, store) = setup(root.path(), &config);
        fs::write(&paths.project_config, "private-project-malformed [").unwrap();
        let reconnect = !matches!(case, "first" | "added" | "arrow");
        if reconnect {
            store
                .write_server("zulu", &saved(&url, "synthetic-original"))
                .unwrap();
        }
        let command = export_command(
            root.path(),
            &paths.workspace_root,
            &["mcp", "auth", "--no-browser", "--timeout", "15"],
        );
        let mut term = Pty::attach(command, false);
        term.wait("Choose a server number");
        assert!(!String::from_utf8_lossy(&term.bytes).contains("http://"));
        if case == "arrow" {
            term.send(b"\x1b[B");
            WorkbenchScreen::new().wait(&mut term, &[">   2. zulu (not signed in)"]);
            term.send(b"\r");
        } else {
            term.send(b"2\r");
        }
        if reconnect {
            term.wait("Re-authenticate? [y/N]");
            term.send(b"yes\r");
        }
        // Drain the final picker frame before waiting for the HTTP request.
        // The complete registration name must agree with the reviewed choice.
        term.wait("Starting OAuth sign-in for MCP server `zulu`");
        reply(
            &listener,
            "GET /metadata ",
            json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "token_endpoint_auth_methods_supported": ["none"]
            }),
        )
        .await;
        callback(&mut term, &base).await;
        let unrelated = saved(&format!("{base}/other"), "synthetic-other");
        store.write_server("alpha", &unrelated).unwrap();
        match case {
            "added" | "rotated" => store
                .write_server("zulu", &saved(&url, "synthetic-newer"))
                .unwrap(),
            "removed" => assert!(store.remove_server("zulu").unwrap()),
            "registration" => {
                fs::write(&paths.global_config, config.replace("/mcp", "/reassigned")).unwrap()
            }
            _ => {}
        }
        let prior = fs::read(store.path()).unwrap();
        reply(
            &listener,
            "POST /token ",
            json!({"access_token":"synthetic-replacement","token_type":"Bearer","expires_in":3600}),
        )
        .await;
        let success = matches!(case, "first" | "replace" | "arrow");
        wait_for_export_exit(&mut term, i32::from(!success));
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(!text.contains("synthetic-") && !text.contains("private-project"));
        assert_eq!(store.read_server("alpha").unwrap(), Some(unrelated));
        if success {
            assert!(text.contains("Signed in to MCP server `zulu`"));
            let result = store.read_server("zulu").unwrap().unwrap();
            assert_eq!(result.server_url, url);
            assert_eq!(result.tokens.access_token, "synthetic-replacement");
        } else {
            assert!(text.contains("changed") && !text.contains("Signed in to MCP server"));
            assert_eq!(fs::read(store.path()).unwrap(), prior);
        }
    }
}

#[test]
fn compact_mcp_picker_rechecks_the_visible_registration_after_resize_and_confirmation() {
    let base = "http://127.0.0.1:9";
    for action in ["escape", "decline", "rotate"] {
        let root = tempfile::tempdir().unwrap();
        let config = format!(
            "{}\n[mcp.servers.zzzu-synthetic-current]\ntransport='streamable_http'\nurl='{base}/other'\n",
            registrations(base)
        );
        let (paths, store) = setup(root.path(), &config);
        let account = saved(&format!("{base}/mcp"), "synthetic-current");
        store.write_server("zulu", &account).unwrap();
        let before = fs::read(store.path()).unwrap();
        let command = export_command(
            root.path(),
            &paths.workspace_root,
            &["mcp", "auth", "--no-browser"],
        );
        let mut term = Pty::attach_with_size(command, false, geometry(14, 18));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(14.try_into().unwrap(), 18.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(
            &mut term,
            &[
                "MCP server",
                "1 / 2",
                ">   1. alpha",
                "(not signed in)",
                "Esc cancels",
            ],
        );
        if action == "escape" {
            term.send(b"\x1b");
        } else {
            term.send(b"\x1b[A");
            let ready = [">   2. zulu", "(saved sign-in)", "Enter selects"];
            screen.wait(&mut term, &ready);
            // Neither Enter queued before a resize can confirm the server.
            for width in [17, 18] {
                term.set_geometry(14, width);
                screen
                    .parser
                    .set_size(14.try_into().unwrap(), width.try_into().unwrap());
                term.send(b"\r");
                if width == 17 {
                    screen.check(&mut term, &["Enlarge"], &["Enter selects"]);
                } else {
                    screen.wait(&mut term, &ready);
                }
            }
            term.send(b"\r");
            term.wait("MCP server `zulu` has a saved sign-in. Re-authenticate? [y/N]");
            if action == "rotate" {
                fs::write(&paths.global_config, config.replace("/mcp", "/changed")).unwrap();
                term.send(b"yes\r");
            } else {
                term.send(b"n\r");
            }
        }
        wait_for_export_exit(&mut term, i32::from(action == "rotate"));
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains(if action == "rotate" {
            "registration changed"
        } else {
            "Cancelled."
        }));
        assert_eq!(
            text.matches("Re-authenticate?").count(),
            usize::from(action != "escape")
        );
        for hidden in [
            "synthetic-",
            "http://",
            "project-only",
            "Starting OAuth",
            "Waiting for sign-in",
        ] {
            assert!(!text.contains(hidden));
        }
        assert!(fs::read(store.path()).unwrap() == before);
    }
}

#[test]
fn compact_mcp_picker_does_not_accept_a_truncated_saved_status() {
    let root = tempfile::tempdir().unwrap();
    let base = "http://127.0.0.1:9";
    let name = "a".repeat(76) + "-tail";
    let config = registrations(base).replace("servers.alpha]", &format!("servers.{name}]"));
    let (paths, store) = setup(root.path(), &config);
    let mut expired = saved(&format!("{base}/other"), "synthetic-expired");
    expired.tokens.expires_at = Some(1);
    store.write_server(&name, &expired).unwrap();
    let before = fs::read(store.path()).unwrap();
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["mcp", "auth", "--no-browser"],
    );
    let mut term = Pty::attach_with_size(command, false, geometry(14, 18));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(14.try_into().unwrap(), 18.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.check(
        &mut term,
        &[
            "MCP server",
            "-tail",
            "(saved sign-in,",
            "Enlarge for name",
            "Esc cancels",
        ],
        &["tion)", "Enter selects"],
    );
    term.send(b"aa\r\x15\x1b[A");
    screen.wait(
        &mut term,
        &[">   2. zulu", "(not signed in)", "Enter selects"],
    );
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 0);
    let text = String::from_utf8_lossy(&term.bytes);
    assert!(text.contains("Cancelled."));
    assert!(!text.contains("Re-authenticate?") && !text.contains("synthetic-"));
    assert!(fs::read(store.path()).unwrap() == before);
}

#[test]
fn mcp_search_and_arrows_only_select_a_visible_trusted_registration() {
    let base = "http://127.0.0.1:9";
    for action in ["search", "arrow", "empty", "escape", "rotate"] {
        let root = tempfile::tempdir().unwrap();
        // Even a configured name that repeats an existing credential must
        // stay out of the result list and its filter.
        let config = format!(
            "{}\n[mcp.servers.zzzu-synthetic-current]\ntransport='streamable_http'\nurl='{base}/other'\n",
            registrations(base)
        );
        let (paths, store) = setup(root.path(), &config);
        let account = saved(&format!("{base}/mcp"), "synthetic-current");
        store.write_server("zulu", &account).unwrap();
        let command = export_command(
            root.path(),
            &paths.workspace_root,
            &["mcp", "auth", "--no-browser"],
        );
        let mut term = Pty::attach(command, false);
        term.set_geometry(17, 45);
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(17.try_into().unwrap(), 45.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(
            &mut term,
            &[
                "Select MCP server",
                "1. alpha (not signed in)",
                "2. zulu (saved sign-in)",
                "Choose a server number",
            ],
        );
        let previous = fs::read(store.path()).unwrap();
        match action {
            "empty" => {
                term.send(b"project-only\r");
                screen.wait(&mut term, &["No MCP servers found", "Try another search"]);
                term.send(b"\x03");
            }
            "escape" => term.send(b"\x1b"),
            _ => {
                if action == "arrow" {
                    term.send(b"\x1b[B");
                    screen.wait(&mut term, &[">   2. zulu"]);
                } else {
                    term.send(b"UL");
                    screen.check(&mut term, &["2. zulu (saved sign-in)"], &["alpha"]);
                }
                if action == "rotate" {
                    fs::write(&paths.global_config, config.replace("/mcp", "/changed")).unwrap();
                }
                term.send(b"\r");
                term.wait("MCP server `zulu` has a saved sign-in. Re-authenticate? [y/N]");
                term.send(if action == "rotate" { b"yes\r" } else { b"n\r" });
            }
        }
        wait_for_export_exit(&mut term, i32::from(action == "rotate"));
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains(if action == "rotate" {
            "registration changed"
        } else {
            "Cancelled."
        }));
        for forbidden in [
            "synthetic-",
            "project-only",
            "http://",
            "Starting OAuth",
            "Waiting for sign-in",
            "never-start",
        ] {
            assert!(!text.contains(forbidden));
        }
        assert!(!Pty::primary(&term.bytes).contains("Select MCP server"));
        assert!(fs::read(store.path()).unwrap() == previous);
    }
}

async fn manual_sign_in(
    root: &Path,
    case: &str,
) -> (Pty, TcpListener, OAuthTokenStore, reqwest::Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (paths, store) = setup(root, &registrations(&base));
    let timeout = if matches!(
        case,
        "success" | "decline" | "failure" | "interrupt" | "resize"
    ) {
        "15"
    } else {
        "1"
    };
    let mut cmd = export_command(
        root,
        &paths.workspace_root,
        &["mcp", "auth", "zulu", "--no-browser", "--timeout", timeout],
    );
    match case {
        "dumb" => {
            cmd.env("TERM", "dumb");
        }
        "color" => {
            cmd.env("NO_COLOR", "1");
        }
        "motion" => {
            cmd.env("REDUCE_MOTION", "1");
        }
        "saved" | "invalid" => {
            fs::create_dir_all(&paths.data_dir).unwrap();
            let value = if case == "saved" {
                r#"{"animations":false}"#
            } else {
                "bad preferences"
            };
            fs::write(paths.data_dir.join("tui-view.json"), value).unwrap();
        }
        _ => {}
    }
    let mut term =
        Pty::attach_at_width(cmd, case == "pipe", if case == "narrow" { 26 } else { 90 });
    term.wait("Starting OAuth sign-in for MCP server");
    reply(
        &listener,
        "GET /metadata ",
        json!({
            "issuer":base,
            "authorization_endpoint":format!("{base}/authorize"),
            "token_endpoint":format!("{base}/token"),
            "token_endpoint_auth_methods_supported":["none"]
        }),
    )
    .await;
    let callback = callback_url(&mut term, &base);
    let printed = String::from_utf8_lossy(&term.bytes[..term.mark]);
    assert_eq!(printed.matches("/authorize?").count(), 1);
    assert!(!printed.contains("Waiting for sign-in") && !printed.contains('\x1b'));
    (term, listener, store, callback)
}

#[tokio::test]
async fn delayed_sign_in_progress_leaves_the_url_intact_and_clears_before_each_outcome() {
    for case in [
        "success",
        "decline",
        "failure",
        "timeout",
        "interrupt",
        "resize",
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, listener, store, url) = manual_sign_in(root.path(), case).await;
        term.wait("Waiting for sign-in .");
        if case == "success" {
            term.wait("\rWaiting for sign-in ..");
        }
        let code = match case {
            "interrupt" => {
                signal_owned_terminal(&mut term, libc::SIGINT);
                130
            }
            "timeout" => 1,
            "resize" | "decline" => {
                if case == "resize" {
                    term.resize(16, 22);
                    term.wait("\n");
                }
                submit_callback(url, true).await;
                1
            }
            _ => {
                submit_callback(url, false).await;
                let response = if case == "success" {
                    json!({"access_token":"synthetic-private-token","token_type":"Bearer","expires_in":3600})
                } else {
                    json!({"error":"invalid_grant"})
                };
                reply(&listener, "POST /token ", response).await;
                i32::from(case != "success")
            }
        };
        wait_for_export_exit(&mut term, code);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(!output.contains('\x1b') && !output.contains("synthetic-"));
        assert_eq!(output.matches("/authorize?").count(), 1);
        let last = if case == "resize" {
            output
                .rsplit_once("Waiting for sign-in")
                .unwrap()
                .1
                .split_once('\n')
                .unwrap()
                .1
        } else {
            let clear = format!("\r{}\r", " ".repeat("Waiting for sign-in ...".len()));
            output
                .rsplit_once(clear.as_str())
                .expect("clear before exit")
                .1
        };
        assert!(!last.contains("Waiting for sign-in"));
        let expected = match case {
            "success" => "Signed in to MCP server",
            "interrupt" => "OAuth sign-in cancelled",
            "timeout" => "sign-in timed out",
            "decline" | "resize" => "access_denied",
            _ => "error:",
        };
        assert!(last.contains(expected), "{case}: {last}");
        assert_eq!(
            store.read_server("zulu").unwrap().is_some(),
            case == "success"
        );
    }
}

#[tokio::test]
async fn noninteractive_narrow_plain_and_reduced_motion_sign_ins_stay_static() {
    // Let the synthetic callback waits expire together.
    let mut running = Vec::new();
    for case in [
        "pipe", "narrow", "dumb", "color", "motion", "saved", "invalid",
    ] {
        let root = tempfile::tempdir().unwrap();
        let (term, _, store, _) = manual_sign_in(root.path(), case).await;
        running.push((root, case, term, store));
    }
    for (_root, case, mut term, store) in running {
        wait_for_export_exit(&mut term, 1);
        let output = String::from_utf8_lossy(&term.bytes).replace("\r\n", "\n");
        assert!(output.contains("sign-in timed out"), "{case}");
        assert!(
            !output.contains("Waiting for sign-in") && !output.contains(['\r', '\x1b']),
            "{case}"
        );
        assert!(!store.path().exists());
    }
}

#[test]
fn reconnect_cancellation_and_signals_restore_the_terminal_before_any_oauth_start() {
    let base = "http://127.0.0.1:9";
    for action in ["escape", "interrupt", "paste", "signal"] {
        let root = tempfile::tempdir().unwrap();
        let config = registrations(base);
        let (paths, store) = setup(root.path(), &config);
        let old = saved(&format!("{base}/mcp"), "synthetic-original");
        store.write_server("zulu", &old).unwrap();
        let mut command = export_command(
            root.path(),
            &paths.workspace_root,
            &["mcp", "auth", "zulu", "--no-browser"],
        );
        // SAFETY: restore only the test child's signal disposition using
        // async-signal-safe functions between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut term = Pty::attach(command, false);
        term.wait("Re-authenticate? [y/N]");
        term.wait("Choice: No");
        assert_ne!(flags(&term.slave), term.initial);
        if action == "paste" {
            term.send(b"\x1b[200~yes\rsynthetic-paste\x1b[201~");
        } else {
            term.send(b"\x1b[C");
            term.wait("Choice: Yes");
            assert!(term.child.try_wait().unwrap().is_none());
            match action {
                "escape" => term.send(b"\x1b"),
                "interrupt" => term.send(b"\x03"),
                _ => signal_owned_terminal(&mut term, libc::SIGTERM),
            }
        }
        let status = if action == "signal" {
            128 + libc::SIGTERM
        } else {
            0
        };
        wait_for_export_exit(&mut term, status);
        let out = String::from_utf8_lossy(&term.bytes);
        assert_eq!(out.contains("Cancelled."), action != "signal");
        assert_eq!(out.matches("\x1b[?2004h").count(), 1);
        assert_eq!(out.matches("\x1b[?2004l").count(), 1);
        for hidden in [
            "synthetic-",
            "http://",
            "Starting OAuth",
            "Waiting for sign-in",
            "Interrupted",
        ] {
            assert!(!out.contains(hidden));
        }
        assert_eq!(store.read_server("zulu").unwrap(), Some(old));
        assert_eq!(fs::read_to_string(&paths.global_config).unwrap(), config);
    }
}

#[test]
fn interactive_logout_rechecks_the_visible_oauth_account_on_each_boundary() {
    for case in [
        "cancel",
        "no",
        "queued",
        "removed",
        "changed",
        "rotated",
        "became-private",
        "local",
    ] {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config = format!(
            "{}\n[mcp.servers.hidden_header]\ntransport='streamable_http'\nurl='{base}/hidden'\nheaders={{Authorization='Bearer hidden_header'}}\n",
            registrations(&base),
        );
        let (paths, store) = setup(root.path(), &config);
        let original = saved(&format!("{base}/mcp"), "private-oauth");
        store.write_server("zulu", &original).unwrap();
        store
            .write_server_label_if_current("zulu", &original, None, Some("PrivateNickname"))
            .unwrap();
        for (name, url) in [
            ("alpha", format!("{base}/moved")),
            ("orphan", format!("{base}/old")),
            ("hidden_header", format!("{base}/hidden")),
            ("disabled", "http://127.0.0.1:9/mcp".into()),
        ] {
            store
                .write_server(name, &saved(&url, "unrelated-credential"))
                .unwrap();
        }
        let mut expected = store.read_all_servers().unwrap();
        let mut term = Pty::attach(
            export_command(root.path(), &paths.workspace_root, &["auth", "logout"]),
            false,
        );
        term.wait("Select integration to sign out");
        term.wait("1. MCP OAuth: zulu");
        term.wait("Integration number or name");
        match case {
            "cancel" => term.send(b"\x1b"),
            "queued" => term.send(b"1\ryes\r"),
            "removed" => {
                store.remove_server("zulu").unwrap();
                expected.remove("zulu");
                term.send(b"1\r");
            }
            _ => {
                term.send(b"zul\r");
                term.wait("Sign out of MCP server zulu and request token revocation? [y/N]");
                term.wait("Enter confirm");
                match case {
                    "changed" => {
                        fs::write(&paths.global_config, config.replace("/mcp", "/different"))
                            .unwrap()
                    }
                    "rotated" => {
                        let next = saved(&format!("{base}/mcp"), "rotated-credential");
                        store.write_server("zulu", &next).unwrap();
                        expected.insert("zulu".into(), next);
                    }
                    "became-private" => fs::write(
                        &paths.global_config,
                        config.replace("Bearer hidden_header", "Bearer zulu"),
                    )
                    .unwrap(),
                    "local" => {
                        expected.remove("zulu");
                    }
                    _ => {}
                }
                term.send(if case == "no" { b"\r" } else { b"yes\r" });
            }
        }
        wait_for_export_exit(&mut term, i32::from(case != "local"));
        let text = String::from_utf8_lossy(&term.bytes);
        for hidden in [
            "PrivateNickname",
            "private-oauth",
            "unrelated-credential",
            "rotated-credential",
            "hidden_header",
            "alpha",
            "disabled",
            "orphan",
            "project-only",
            &base,
        ] {
            assert!(!text.contains(hidden), "{case}: {hidden}");
        }
        if case == "local" {
            assert!(text.contains("local tokens deleted"));
        }
        assert_eq!(store.read_all_servers().unwrap(), expected);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_logout_routes_colliding_names_only_after_an_explicit_choice() {
    use opencode_integrations::mcp::oauth::StoredDiscovery;

    for mcp in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config =
            format!("[mcp.servers.openai]\ntransport='streamable_http'\nurl='{base}/mcp'\n");
        let (paths, store) = setup(root.path(), &config);
        let mut original = saved(&format!("{base}/mcp"), "synthetic-access");
        original.discovery = Some(StoredDiscovery {
            authorization_endpoint: format!("{base}/auth"),
            token_endpoint: format!("{base}/token"),
            registration_endpoint: None,
            revocation_endpoint: Some(format!("{base}/revoke")),
            issuer: None,
            resource: None,
        });
        store.write_server("openai", &original).unwrap();
        paths
            .auth_store()
            .save_profile("openai", "Work", "synthetic-key")
            .unwrap();
        let mut term = Pty::attach(
            export_command(root.path(), &paths.workspace_root, &["auth", "logout"]),
            false,
        );
        term.wait("1. Provider: openai");
        term.wait("2. MCP OAuth: openai");
        term.wait("Integration number or name");
        term.send(b"openai\r");
        WorkbenchScreen::new().check(
            &mut term,
            &[
                "Ambiguous. Use arrows to choose",
                "1. Provider: openai",
                "2. MCP OAuth: openai",
            ],
            &[],
        );
        if mcp {
            term.send(b"\x1b[B\r");
            term.wait("Sign out of MCP server openai and request token revocation? [y/N]");
        } else {
            term.send(b"\x1b[B\x1b[A\r");
            term.wait("Remove saved profile Work for openai? [y/N]");
        }
        term.wait("Enter confirm");
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
        term.send(b"yes\r");
        if mcp {
            reply(&listener, "POST /revoke ", json!({})).await;
        }
        wait_for_export_exit(&mut term, 0);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(!text.contains("synthetic-") && !text.contains(&base));
        assert_eq!(text.contains("token revoked"), mcp);
        assert_eq!(
            store.read_server("openai").unwrap(),
            (!mcp).then_some(original)
        );
        assert_eq!(
            paths
                .auth_store()
                .load()
                .unwrap()
                .providers
                .contains_key("openai"),
            mcp
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
}

#[test]
fn unicode_account_integration_filter_rechecks_the_whole_label_after_resize() {
    let root = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let config = registrations(&base).replace("servers.alpha", "servers.\"RÉSUMÉ\"");
    let (paths, store) = setup(root.path(), &config);
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["auth", "login", "--method", "browse"],
    );
    let mut term = Pty::attach(command, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(
        &mut term,
        &["MCP: RÉSUMÉ", "MCP: zulu", "Integration number or name"],
    );
    term.send("mcp: résu".as_bytes());
    screen.check(&mut term, &["MCP: RÉSUMÉ", "1 / 1"], &["MCP: zulu"]);
    for width in [17, 120] {
        term.set_geometry(30, width);
        screen
            .parser
            .set_size(30.try_into().unwrap(), width.try_into().unwrap());
        term.send(b"\r");
        if width == 17 {
            screen.check(&mut term, &["Enlarge"], &["MCP: RÉSUMÉ"]);
        } else {
            screen.check(&mut term, &["MCP: RÉSUMÉ", "1 / 1"], &["Open a browser"]);
        }
    }
    term.send(b"\r");
    term.wait("Open a browser to sign in to MCP server RÉSUMÉ? [y/N]");
    term.wait("Enter confirm");
    term.send(b"\r");
    wait_for_export_exit(&mut term, 0);
    assert!(!paths.auth_file.exists() && store.read_all_servers().unwrap().is_empty());
    assert!(!String::from_utf8_lossy(&term.bytes).contains("Starting OAuth"));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn account_visibility_excludes_unlisted_key_values_from_browse_without_connecting() {
    let root = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let config = registrations(&base).replace("servers.alpha", "servers.privatehill");
    let (paths, store) = setup(root.path(), &config);
    let catalog = root.path().join("catalog.toml");
    let mut text = String::new();
    for name in ["openai", "privatehill"] {
        text.push_str(&format!("[[providers]]\nid='{name}'\nkind='openai_compat'\nbase_url='{base}/v1'\napi_key_env='{name}_KEY'\n"));
    }
    fs::write(&catalog, text).unwrap();
    let mut command = export_command(
        root.path(),
        &paths.workspace_root,
        &["auth", "login", "--method", "browse"],
    );
    command
        .env("OPENCODE_RS_MODELS", catalog)
        .env("UNLISTED_API_KEY", "privatehill")
        .env("openai_KEY", "synthetic-openai");
    let mut term = Pty::attach(command, false);
    term.wait("MCP: zulu");
    term.wait("Popular: openai (env active)");
    term.wait("Integration number or name");
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 1);
    let output = String::from_utf8_lossy(&term.bytes);
    for private in [
        "privatehill",
        "synthetic-openai",
        "Starting OAuth",
        "http://",
    ] {
        assert!(!output.contains(private));
    }
    assert!(!paths.auth_file.exists() && store.read_all_servers().unwrap().is_empty());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn browse_login_groups_providers_and_mcp_without_prompting_for_the_wrong_account() {
    for case in ["api", "decline", "changed", "rotated", "cancel"] {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config=format!(
            "{}\n[mcp.servers.openai]\ntransport='streamable_http'\nurl='{base}/private-service'\n\
            [mcp.servers.private_oauth]\ntransport='streamable_http'\nurl='{base}/never'\n\
            [mcp.servers.private_header]\ntransport='streamable_http'\nurl='{base}/private-header'\nheaders={{Authorization='Bearer private_header'}}\n",
            registrations(&base)
        );
        let (paths, store) = setup(root.path(), &config);
        store
            .write_server("zulu", &saved(&format!("{base}/mcp"), "private_oauth"))
            .unwrap();
        let catalog = root.path().join("catalog.toml");
        let mut text = String::new();
        for name in ["custom", "anthropic", "openai", "private_env"] {
            text.push_str(&format!("[[providers]]\nid='{name}'\nkind='openai_compat'\nbase_url='{base}/v1'\napi_key_env='{name}_KEY'\n"));
        }
        fs::write(&catalog, text).unwrap();
        let args = if case == "api" {
            &["login", "--method=browse"][..]
        } else {
            &["auth", "login", "--method", "browse"][..]
        };
        let mut command = export_command(root.path(), &paths.workspace_root, args);
        command
            .env("OPENCODE_RS_MODELS", catalog)
            .env("anthropic_KEY", "private_env");
        let mut term = Pty::attach(command, false);
        term.wait("Connect an integration");
        for label in [
            "1. MCP: alpha (not signed in)",
            "2. MCP: openai (not signed in)",
            "3. MCP: zulu (saved sign-in)",
            "4. Popular: openai",
            "5. Popular: anthropic (env active)",
            "6. Services: custom",
            "Integration number or name",
        ] {
            term.wait(label);
        }
        match case {
            "api" => {
                term.send(b"openai\r");
                WorkbenchScreen::new().check(
                    &mut term,
                    &[
                        "Ambiguous. Use arrows to choose",
                        "2. MCP: openai",
                        "4. Popular: openai",
                    ],
                    &["3. MCP: zulu", "6. Services: custom"],
                );
                term.send(b"\x1b[B\r");
                term.wait("API key for provider `openai`");
                term.send(b"private_new_key\r");
                wait_for_export_exit(&mut term, 0);
                let auth = paths.auth_store().load().unwrap();
                assert!(auth.providers["openai"].api_key == "private_new_key");
                assert_eq!(auth.providers.len(), 1);
            }
            "cancel" => {
                term.send(b"\x1b");
                wait_for_export_exit(&mut term, 1);
            }
            "rotated" => {
                store
                    .write_server("zulu", &saved(&format!("{base}/mcp"), "rotated_secret"))
                    .unwrap();
                term.send(b"3\r");
                wait_for_export_exit(&mut term, 1);
                assert!(String::from_utf8_lossy(&term.bytes).contains("sign-in changed"));
            }
            _ => {
                term.send(b"2\r");
                term.wait("Open a browser to sign in to MCP server openai? [y/N]");
                term.wait("Enter confirm");
                if case == "changed" {
                    fs::write(
                        &paths.global_config,
                        config.replace("/private-service", "/different-service"),
                    )
                    .unwrap();
                    term.send(b"y\r");
                    wait_for_export_exit(&mut term, 1);
                    assert!(String::from_utf8_lossy(&term.bytes).contains("registration changed"));
                } else {
                    term.send(b"\r");
                    wait_for_export_exit(&mut term, 0);
                }
            }
        }
        let output = String::from_utf8_lossy(&term.bytes);
        if case != "api" {
            assert!(!paths.auth_file.exists() && !output.contains("API key for provider"));
        }
        for omitted in [
            "private_",
            "rotated_secret",
            "http://",
            "project-only",
            "Starting OAuth",
            "never-start",
            "unsafe",
            "disabled",
        ] {
            assert!(!output.contains(omitted), "{case}: {omitted}");
        }
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        assert_eq!(store.servers().unwrap(), ["zulu"]);
    }
}

#[test]
fn bare_login_browses_global_integrations_and_promotes_only_managed_go_keys() {
    for case in ["managed", "saved", "custom", "api", "separate", "no-mcp"] {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let local = format!("http://{}", listener.local_addr().unwrap());
        let (paths, store) = setup(
            root.path(),
            if case == "no-mcp" {
                OMITTED.to_owned()
            } else {
                registrations(&local)
            }
            .as_str(),
        );
        let mut catalog = String::new();
        for name in [
            "zeta",
            "opencode-go",
            "anthropic",
            "opencode",
            "openai",
            "alpha-custom",
        ] {
            let base = match (name, case) {
                ("opencode-go", "custom") | ("opencode", "separate") => local.as_str(),
                ("opencode-go", _) => "https://opencode.ai/inference/go/openai/v1",
                ("opencode", _) => "https://opencode.ai/inference/openai/v1",
                _ => local.as_str(),
            };
            catalog.push_str(&format!("[[providers]]\nid='{name}'\nkind='openai_compat'\nbase_url='{base}'\napi_key_env='SYNTHETIC_UNUSED_KEY'\n"));
        }
        let file = root.path().join("picker.toml");
        fs::write(&file, catalog).unwrap();
        if case == "saved" {
            paths
                .auth_store()
                .save_api_key("opencode-go", "private_go")
                .unwrap();
        }
        let before = fs::read(&paths.auth_file).ok();
        let args = match case {
            "api" => &["auth", "login", "--method", "api"][..],
            "saved" | "custom" => &["login"],
            _ => &["auth", "login"],
        };
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", file)
            .env_remove("SYNTHETIC_UNUSED_KEY");
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        match case {
            "api" => screen.check(
                &mut term,
                &[
                    "Choose a provider",
                    "1. alpha-custom",
                    "2. anthropic",
                    "5. opencode-go",
                    "Provider number or ID",
                ],
                &["MCP:", "Popular:"],
            ),
            "managed" => screen.check(
                &mut term,
                &[
                    "Connect an integration",
                    "1. MCP: alpha",
                    "2. MCP: zulu",
                    "3. Popular: opencode",
                    "4. Popular: openai",
                    "5. Popular: anthropic",
                    "6. Services: alpha-custom",
                    "7. Services: zeta",
                ],
                &["opencode-go"],
            ),
            "saved" => screen.check(
                &mut term,
                &[
                    "2. MCP: zulu",
                    "3. Popular: opencode-go (saved)",
                    "4. Popular: opencode",
                    "5. Popular: openai",
                ],
                &["private_go"],
            ),
            "no-mcp" => screen.check(
                &mut term,
                &[
                    "Connect an integration",
                    "1. Popular: opencode",
                    "2. Popular: openai",
                ],
                &["opencode-go", "MCP:"],
            ),
            _ => screen.check(
                &mut term,
                &[
                    "1. MCP: alpha",
                    "3. Popular: opencode",
                    "7. Services: opencode-go",
                    "8. Services: zeta",
                ],
                &["Popular: opencode-go"],
            ),
        }
        term.send(b"\x1b");
        wait_for_export_exit(&mut term, 1);
        assert!(fs::read(&paths.auth_file).ok() == before);
        let out = String::from_utf8_lossy(&term.bytes);
        for text in [
            "private_go",
            "project-only",
            "http://",
            "https://",
            "Starting OAuth",
            "API key for provider",
        ] {
            assert!(!out.contains(text), "{case}: {text}");
        }
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        assert!(!store.path().exists());
    }
}

#[test]
fn named_login_guards_global_server_consent_and_keeps_catalog_ids_first() {
    for case in [
        "short",
        "long",
        "changed",
        "folded-provider",
        "exact-provider",
        "changed-case",
        "partial",
        "disabled",
        "private",
        "only-project",
        "api",
        "redirected",
        "homonym",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut config = registrations(&base);
        config.push_str(&format!("\n[mcp.servers.private_header]\ntransport='streamable_http'\nurl='{base}/unavailable'\nheaders={{Authorization='Bearer private_header'}}\n"));
        if case == "homonym" {
            config.push_str(&format!(
                "\n[mcp.servers.ZULU]\ntransport='streamable_http'\nurl='{base}/other'\n"
            ));
        }
        let (paths, store) = setup(&root, &config);
        let name = match case {
            "disabled" => "public",
            "private" => "private_header",
            "only-project" => "project-only",
            "changed-case" | "folded-provider" => "ZULU",
            "partial" => "zul",
            _ => "zulu",
        };
        let mut args = if case == "long" {
            vec!["auth", "login", name]
        } else {
            vec!["login", name]
        };
        if case == "api" {
            args.push("--method=api");
        }
        let mut command = export_command(&root, &paths.workspace_root, &args);
        let provider = matches!(case, "exact-provider" | "folded-provider");
        if provider {
            let catalog = root.join("models.toml");
            fs::write(&catalog,format!("[[providers]]\nid='zulu'\nkind='openai_compat'\nbase_url='{base}/v1'\napi_key_env='ZULU_KEY'\n")).unwrap();
            command.env("OPENCODE_RS_MODELS", catalog);
        }
        let mut term = Pty::attach(command, case == "redirected");
        if provider {
            term.wait("API key for provider `zulu`");
            term.send(b"synthetic-profile-value\r");
            wait_for_export_exit(&mut term, 0);
            let auth = paths.auth_store().load().unwrap();
            assert!(auth.providers["zulu"].api_key == "synthetic-profile-value");
        } else if matches!(case, "short" | "long" | "changed") {
            term.wait("Open a browser to sign in to MCP server zulu? [y/N]");
            term.wait("Choice: No");
            if case == "changed" {
                fs::write(&paths.global_config, config.replace("/mcp\"", "/changed\"")).unwrap();
                term.send(b"y\r");
                wait_for_export_exit(&mut term, 1);
                assert!(String::from_utf8_lossy(&term.bytes).contains("registration changed"));
            } else {
                term.send(b"\r");
                wait_for_export_exit(&mut term, 0);
                assert!(String::from_utf8_lossy(&term.bytes).contains("Cancelled."));
            }
        } else if case == "redirected" {
            assert!(finish_export(&mut term, 1).is_empty());
        } else {
            wait_for_export_exit(&mut term, 1);
        }
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(!text.contains("Connect an integration") && !text.contains("Starting OAuth"));
        if !matches!(case, "short" | "long" | "changed") {
            assert!(!text.contains("Open a browser"), "{case}");
        }
        if !provider {
            assert!(!paths.auth_file.exists() && !text.contains("API key for provider"));
        }
        assert!(
            !text.contains("private_header") && !text.contains("synthetic-profile-value"),
            "{case}"
        );
        assert!(!store.path().exists());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
