//! An interactive group never prompts for a key. Selection is separate from
//! permission to open the existing server's browser sign-in.
use super::*;

fn group() -> String {
    let base = "http://127.0.0.1:9";
    format!(
        r#"{}
[mcp.logins.team]
fields=[{{key="region",type="future-choice",custom=true,title="Region",description="Where data lives"}}]
routes=[{{server="zulu",answers={{}}}},{{server="alpha",answers={{region=["private-zone"]}}}}]
"#,
        registrations(base)
    )
}

#[test]
fn mcp_group_optional_and_required_prompts_are_private_and_need_fresh_browser_consent() {
    for case in ["skip", "required", "escape", "changed", "rejected", "alias"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = if matches!(case, "required" | "escape") {
            group()
                .replace("custom=true", "custom=true,required=true")
                .replace("{server=\"zulu\",answers={}},", "")
        } else {
            group()
        };
        let (paths, store) = setup(&root, &config);
        let args = if case == "alias" {
            vec!["login", "team", "--method=mcp"]
        } else {
            vec!["auth", "login", "team", "--method=mcp"]
        };
        let mut term = Pty::attach(export_command(&root, &paths.workspace_root, &args), false);
        term.wait("MCP sign-in");
        term.wait("Region");
        term.wait("Where data lives");
        term.wait("JSON array");
        term.wait("Local choice");
        if matches!(case, "required" | "escape") {
            term.send(b"\r");
            term.wait("requires a nonempty answer");
            term.wait("Local choice");
        }
        if case == "escape" {
            term.send(b"\x1b");
            wait_for_export_exit(&mut term, 1);
        } else {
            if case == "rejected" {
                term.send(b"\"private-zone\"\r");
                term.wait("Expected selections");
                term.wait("Local choice");
            }
            let skipped = case == "skip";
            term.send(if skipped {
                b"\r"
            } else {
                b"[\"private-zone\"]\r"
            });
            term.wait(if skipped {
                "Sign in to MCP server zulu?"
            } else {
                "Sign in to MCP server alpha?"
            });
            term.wait("Choice: No");
            if case == "changed" {
                fs::write(
                    &paths.global_config,
                    config.replace("Where data lives", "Updated form"),
                )
                .unwrap();
                term.send(b"y\r");
                wait_for_export_exit(&mut term, 1);
            } else {
                term.send(b"\r");
                wait_for_export_exit(&mut term, 0);
            }
        }
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(
            text.contains(if case == "changed" {
                "registration changed"
            } else {
                "Cancelled."
            }),
            "{case} {text}"
        );
        assert!(
            !text.contains("private-zone")
                && !text.contains("Starting OAuth")
                && !text.contains("project-only")
        );
        assert!(!store.path().exists() && !paths.auth_file.exists());
    }
}

#[test]
fn account_visibility_keeps_unlisted_key_values_out_of_group_titles() {
    let root = tempfile::tempdir().unwrap();
    let config = group().replace("title=\"Region\"", "title=\"SelectFieldArea\"");
    let (paths, store) = setup(root.path(), &config);
    let mut command = export_command(
        root.path(),
        &paths.workspace_root,
        &["login", "team", "--method=mcp"],
    );
    command.env("UNLISTED_API_KEY", " FieldArea ");
    let mut term = Pty::attach(command, false);
    wait_for_export_exit(&mut term, 1);
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(output.contains("global config.toml"));
    for omitted in [
        "FieldArea",
        "Where data lives",
        "Local choice",
        "Starting OAuth",
    ] {
        assert!(!output.contains(omitted));
    }
    assert!(!paths.auth_file.exists() && store.read_all_servers().unwrap().is_empty());
}

#[test]
fn mcp_group_titles_matching_private_accounts_are_never_displayed() {
    for mode in ["saved", "header", "provider"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let marker = "private-match";
        let mut config = group().replace("Where data lives", marker);
        if mode == "header" {
            config
                .push_str("\n[mcp.servers.alpha.headers]\nAuthorization='Bearer private-match'\n");
        }
        let (paths, store) = setup(&root, &config);
        if mode == "saved" {
            store
                .write_server("other", &saved("http://127.0.0.1:9", marker))
                .unwrap();
        }
        let mut cmd = export_command(
            &root,
            &paths.workspace_root,
            &["login", "team", "--method=mcp"],
        );
        if mode == "provider" {
            cmd.env("ANTHROPIC_API_KEY", marker);
        }
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(output.contains("global config.toml"), "{mode}: {output}");
        assert!(!output.contains(marker) && !output.contains("Local choice"));
        assert!(store.read_server("alpha").unwrap().is_none());
    }
}

#[test]
fn mcp_group_visible_fields_honor_conditions_defaults_retries_and_separate_confirmation() {
    for case in ["primary", "extra", "queued", "rotated", "too-long"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = format!(
            r#"{}
[mcp.logins.team]
fields=[
 {{key="name",type="string",title="Workspace",required=true,min_length=3}},
 {{key="size",type="integer",title="Seats",minimum=1,maximum=10,default=4}},
 {{key="eu",type="boolean",title="Use EU",required=true}},
 {{key="place",type="string",title="Location",when={{eu=true}},required=true}},
 {{key="plan",type="string",title="Silent plan",hidden=true,default="basic"}}
]
routes=[
 {{server="alpha",answers={{name="private-user",size=4,eu=false,plan="basic"}}}},
 {{server="zulu",answers={{name="private-user",size=4,eu=true,place="private-zone",plan="basic"}}}}
]
"#,
            registrations("http://127.0.0.1:9")
        );
        let (paths, store) = setup(&root, &config);
        let mut term = Pty::attach(
            export_command(
                &root,
                &paths.workspace_root,
                &["login", "team", "--method=mcp"],
            ),
            false,
        );
        term.wait("Workspace");
        term.wait("Local choice");
        if case == "too-long" {
            term.send(format!("{}\r", "x".repeat(2050)).as_bytes());
            wait_for_export_exit(&mut term, 1);
            assert!(String::from_utf8_lossy(&term.bytes).contains("length"));
            assert!(!store.path().exists());
            continue;
        }
        term.send(b"no\r");
        term.wait("length");
        term.wait("Local choice");
        term.send(b"private-user\r");
        term.wait("Seats");
        term.wait("configured default");
        term.wait("Local choice");
        term.send(b"0\r");
        term.wait("numeric range");
        term.wait("Local choice");
        term.send(b"\r");
        term.wait("Use EU");
        term.wait("Local choice");
        if case == "rotated" {
            store
                .write_server(
                    "alpha",
                    &saved("http://127.0.0.1:9/other", "private-replacement"),
                )
                .unwrap();
        }
        if case == "extra" {
            term.send(b"true\r");
            term.wait("Location");
            term.wait("Local choice");
            term.send(b"private-zone\r");
        } else if case == "queued" {
            term.send(b"false\ry\r");
        } else {
            term.send(b"false\r");
        }
        if case == "rotated" {
            wait_for_export_exit(&mut term, 1);
            assert_eq!(
                store
                    .read_server("alpha")
                    .unwrap()
                    .unwrap()
                    .tokens
                    .access_token,
                "private-replacement"
            );
        } else {
            if case != "queued" {
                term.wait(if case == "extra" {
                    "Sign in to MCP server zulu?"
                } else {
                    "Sign in to MCP server alpha?"
                });
                term.wait("Choice: No");
                term.send(b"\r");
            }
            wait_for_export_exit(&mut term, 0);
            assert!(!store.path().exists());
        }
        let text = String::from_utf8_lossy(&term.bytes);
        assert_eq!(text.contains("Location"), case == "extra");
        assert!(
            text.contains(if case == "rotated" {
                "sign-in changed"
            } else {
                "Cancelled."
            }),
            "{case}: {text}"
        );
        assert!(
            !text.contains("private-")
                && !text.contains("Silent plan")
                && !text.contains("Starting OAuth")
        );
    }
}

fn checklist() -> String {
    format!(
        r#"{}
[mcp.logins.tools]
fields=[
 {{key="access",type="multiselect",title="Capabilities",description="Choose workspace access",options=["read","write","audit"],required=true}},
 {{key="extras",type="multiselect",title="Extras",options=["report","index"]}}
]
routes=[
 {{server="alpha",answers={{access=["write"]}}}},
 {{server="zulu",answers={{access=["read"],extras=["report"]}}}}
]
"#,
        registrations("http://127.0.0.1:9")
    )
}

#[test]
fn mcp_group_checklist_toggles_all_recovers_from_empty_and_skips_optional_without_auto_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (paths, store) = setup(&root, &checklist());
    let mut term = Pty::attach_with_size(
        export_command(
            &root,
            &paths.workspace_root,
            &["auth", "login", "tools", "--method=mcp"],
        ),
        false,
        geometry(24, 70),
    );
    let mut screen = WorkbenchScreen::new();
    screen.wait(
        &mut term,
        &[
            "Capabilities",
            "Choose workspace access",
            "0 of 3 selected",
            "› [ ] read",
            "A All/None",
        ],
    );
    term.send(b" ");
    screen.wait(&mut term, &["1 of 3 selected", "› [x] read"]);
    term.send(b"\x1b[B\x1b[B ");
    screen.wait(&mut term, &["2 of 3 selected", "› [x] audit"]);
    term.send(b" ");
    screen.wait(&mut term, &["1 of 3 selected", "› [ ] audit"]);
    term.send(b"a");
    screen.wait(
        &mut term,
        &["3 of 3 selected", "[x] read", "[x] write", "[x] audit"],
    );
    term.send(b"A");
    screen.wait(&mut term, &["0 of 3 selected", "[ ] write"]);
    term.send(b"\r");
    screen.wait(&mut term, &["Please select at least one option"]);
    term.send(b"\x1b[A ");
    screen.check(
        &mut term,
        &["1 of 3 selected", "› [x] write"],
        &["Please select"],
    );
    term.send(b"\r");
    screen.wait(&mut term, &["Extras", "Optional", "Enter skips this field"]);
    term.send(b"\r");
    term.wait("Sign in to MCP server alpha?");
    term.wait("Choice: No");
    term.send(b"\r");
    wait_for_export_exit(&mut term, 0);
    assert!(!store.path().exists());
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(!output.contains("Starting OAuth") && !output.contains("project-only"));
}

#[test]
fn mcp_group_checklist_uses_defaults_after_reset_and_ignores_paste_or_incomplete_frames() {
    for case in ["default", "clear", "small", "private", "cancel"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = checklist()
            .replace("required=true", "required=true,default=[\"read\"]")
            .replace("title=\"Extras\"", "title=\"Extras\",default=[\"report\"]")
            .replace("access=[\"write\"]", "access=[\"read\"],extras=[]");
        let (paths, store) = setup(&root, &config);
        let mut command = export_command(
            &root,
            &paths.workspace_root,
            &["login", "tools", "--method=mcp"],
        );
        command.env("NO_COLOR", "1");
        if case == "private" {
            command.env("ANTHROPIC_API_KEY", "audit");
        }
        let mut term = Pty::attach_at_width(command, false, if case == "small" { 36 } else { 120 });
        let mut screen = WorkbenchScreen::new();
        match case {
            "private" => {
                wait_for_export_exit(&mut term, 1);
                let output = String::from_utf8_lossy(&term.bytes);
                assert!(!output.contains("audit") && !output.contains("Capabilities"));
                assert!(output.contains("global config.toml"));
            }
            "cancel" => {
                screen.wait(&mut term, &["Capabilities"]);
                term.send(b"\x1b");
                wait_for_export_exit(&mut term, 1);
                assert!(String::from_utf8_lossy(&term.bytes).contains("Cancelled."));
            }
            _ => {
                if case == "small" {
                    screen.wait(&mut term, &["Enlarge to 44"]);
                    term.send(b"a\r");
                    term.resize(30, 120);
                }
                screen.wait(
                    &mut term,
                    &["Capabilities", "Enter uses the configured default"],
                );
                if case == "default" {
                    term.send(b"\x1b[200~private-answer\x1b[201~\r");
                    screen.wait(&mut term, &["Input rejected", "Backspace resets"]);
                    term.send(b"\x7f");
                    screen.wait(&mut term, &["Enter uses the configured default"]);
                }
                term.send(b"\r");
                screen.wait(&mut term, &["Extras", "Enter uses the configured default"]);
                if case == "clear" {
                    term.send(b"  ");
                    screen.wait(&mut term, &["0 of 2 selected"]);
                }
                term.send(b"\r");
                term.wait(if case == "clear" {
                    "Sign in to MCP server alpha?"
                } else {
                    "Sign in to MCP server zulu?"
                });
                term.wait("Choice: No");
                term.send(b"\r");
                wait_for_export_exit(&mut term, 0);
            }
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("private-answer"));
        assert!(!store.path().exists());
    }
}

#[tokio::test]
async fn mcp_group_confirmed_optional_and_checklist_answers_complete_only_the_reviewed_sign_in() {
    for case in ["skip", "select", "decline"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let selected = case == "select";
        let (name, settings) = if selected {
            ("tools", checklist())
        } else {
            ("team", group())
        };
        let (paths, store) = setup(&root, &settings.replace("http://127.0.0.1:9", &base));
        let mut term = Pty::attach(
            export_command(
                &root,
                &paths.workspace_root,
                &["auth", "login", name, "--method=mcp", "--no-browser"],
            ),
            false,
        );
        if selected {
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["Capabilities", "› [ ] read"]);
            term.send(b" ");
            screen.wait(&mut term, &["1 of 3 selected", "[x] read"]);
            term.send(b"\r");
            screen.wait(&mut term, &["Extras", "› [ ] report"]);
            term.send(b" ");
            screen.wait(&mut term, &["1 of 2 selected", "[x] report"]);
        } else {
            term.wait("Region");
            term.wait("Where data lives");
            term.wait("Enter skips this field");
            term.wait("Local choice");
        }
        term.send(b"\r");
        term.wait("Sign in to MCP server zulu?");
        term.wait("Choice: No");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        term.send(b"yes\r");
        term.wait("Starting OAuth sign-in for MCP server \x60zulu\x60");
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
        let declined = case == "decline";
        submit_callback(callback_url(&mut term, &base), declined).await;
        if !declined {
            reply(&listener,"POST /token ",json!({"access_token":"synthetic-signed-in","token_type":"Bearer","expires_in":3600})).await;
        }
        wait_for_export_exit(&mut term, i32::from(declined));
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(!text.contains("synthetic-") && !text.contains("private-zone"));
        assert!(store.read_server("alpha").unwrap().is_none());
        if declined {
            assert!(!store.path().exists());
            assert!(text.contains("access_denied"));
        } else {
            let auth = store.read_server("zulu").unwrap().unwrap();
            assert_eq!(auth.server_url, format!("{base}/mcp"));
            assert_eq!(auth.tokens.access_token, "synthetic-signed-in");
            assert!(text.contains("Signed in to MCP server \x60zulu\x60"));
        }
    }
}
