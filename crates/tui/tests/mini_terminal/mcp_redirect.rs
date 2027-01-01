//! Exercise the explicit terminal return path only with a fake local client.
use super::*;

#[tokio::test]
async fn mcp_private_redirect_accepts_exact_or_schemeless_and_rechecks_the_reviewed_account() {
    for case in [
        "bare",
        "full",
        "cancel",
        "timeout",
        "changed",
        "denied",
        "interrupt",
    ] {
        let root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config = registrations(&base);
        let (paths, store) = setup(root.path(), &config);
        let secs = if case == "timeout" { "1" } else { "30" };
        let cmd = export_command(
            root.path(),
            &paths.workspace_root,
            &["mcp", "auth", "zulu", "--paste-redirect", "--timeout", secs],
        );
        let mut term = Pty::attach(cmd, false);
        term.wait("Starting OAuth sign-in for MCP server");
        reply(&listener,"GET /metadata ",json!({
            "issuer":base,"authorization_endpoint":format!("{base}/authorize"),
            "token_endpoint":format!("{base}/token"),"token_endpoint_auth_methods_supported":["none"]
        })).await;
        let mut callback = callback_url(&mut term, &base);
        term.wait("Input is hidden");
        let address = callback.socket_addrs(|| None).unwrap()[0];
        assert!(TcpListener::bind(address).await.is_err());
        assert!(!store.path().exists());
        if case == "denied" {
            callback
                .query_pairs_mut()
                .append_pair("error", "access_denied")
                .append_pair("error_description", "private-denial");
        } else {
            callback
                .query_pairs_mut()
                .append_pair("code", "synthetic-manual-code");
        }
        let link = callback.as_str();
        match case {
            "timeout" => {
                term.send(b"private-draft");
            }
            "cancel" => term.send(b"private-draft\x1b"),
            "interrupt" => term.send(b"private-draft\x03"),
            "denied" => term.send(format!("{link}\r").as_bytes()),
            _ => {
                // A stale browser tab and a multiline paste cannot finish the
                // pending sign-in. Correction stays on the same authorization.
                term.send(
                    format!(
                        "\x1b[200~{}\x1b[201~\r",
                        link.replace("state=", "state=wrong-")
                    )
                    .as_bytes(),
                );
                term.wait("URL did not match");
                term.send(format!("\x1b[200~{link}\nprivate-draft\x1b[201~\r").as_bytes());
                term.wait("URL did not match");
                assert!(!store.path().exists());
                if case == "bare" {
                    term.send(
                        format!(
                            "\x1b[200~{}\x1b[201~\r",
                            link.strip_prefix("http://").unwrap()
                        )
                        .as_bytes(),
                    );
                } else {
                    term.send(format!("private-draft\x15{link}\r").as_bytes());
                }
                if case == "changed" {
                    fs::write(&paths.global_config, config.replace("/mcp", "/other-path")).unwrap();
                }
                reply(&listener,"POST /token ",json!({
                    "access_token":"synthetic-manual-saved","token_type":"Bearer","expires_in":3600
                })).await;
            }
        }
        let exit = match case {
            "cancel" | "interrupt" => 130,
            "full" | "bare" => 0,
            _ => 1,
        };
        wait_for_export_exit(&mut term, exit);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains("\x1b[?2004l"));
        for marker in [
            "synthetic-manual",
            "private-draft",
            "private-denial",
            "state=wrong-",
        ] {
            assert!(!text.contains(marker), "{case} echoed private input");
        }
        if exit == 0 {
            let saved = store.read_server("zulu").unwrap().unwrap();
            assert_eq!(saved.tokens.access_token, "synthetic-manual-saved");
            assert_eq!(saved.server_url, format!("{base}/mcp"));
        } else {
            assert!(!store.path().exists());
            if case == "timeout" {
                assert!(text.contains("timed out"));
            }
            if case == "changed" {
                assert!(text.contains("changed"));
            }
        }
        drop(TcpListener::bind(address).await.unwrap());
    }
}
