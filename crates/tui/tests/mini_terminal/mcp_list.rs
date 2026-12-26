use super::*;
use ratatui::text::Span;

fn list(root: &Path, paths: &ConfigPaths, columns: u16, redirect: bool, json: bool) -> String {
    let mut command = export_command(root, &paths.workspace_root, &["mcp", "list"]);
    command.env_remove("PICKER_TEST_API_KEY");
    if json {
        command.arg("--json");
    }
    let mut term = Pty::attach_at_width(command, redirect, columns);
    let text = if redirect {
        let out = finish_export(&mut term, 0);
        assert!(term.bytes.is_empty());
        String::from_utf8(out).unwrap()
    } else {
        wait_for_export_exit(&mut term, 0);
        String::from_utf8(term.bytes.clone())
            .unwrap()
            .replace("\r\n", "\n")
    };
    assert!(!text.contains("PRIVATE_"));
    assert!(!text.contains(['\x1b', '\u{202e}']));
    if !redirect && !json {
        for row in text.lines() {
            assert!(
                Span::raw(row).width() <= usize::from(columns),
                "{columns} columns {row:?}"
            );
        }
    }
    text
}

#[test]
fn mcp_status_records_fit_the_output_device_and_leave_redirects_and_json_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(
        &paths.project_config,
        "[mcp.servers.PRIVATE_ignored]\ninvalid=true\n",
    )
    .unwrap();
    let empty = list(root.path(), &paths, 32, false, false);
    assert!(empty.starts_with("No MCP servers configured"));
    fs::write(&paths.global_config, concat!(
        "[mcp.servers.zulu]\ntransport='stdio'\ncommand='PRIVATE_never_execute'\nenabled=false\n",
        "timeout={startup=11000,catalog=22000,execution=33000}\n",
        "[mcp.servers.alpha]\ntransport='streamable_http'\nurl='https://example.invalid/PRIVATE_never_contact'\nenabled=false\n",
        "timeout={startup=44000,catalog=55000,execution=66000}\n"
    )).unwrap();
    let redirected = list(root.path(), &paths, 25, true, false);
    assert!(redirected.starts_with("NAME"));
    assert!(redirected.contains("Timeouts in milliseconds"));
    assert_eq!(redirected, list(root.path(), &paths, 260, false, false));
    let medium = list(root.path(), &paths, 150, false, false);
    assert!(medium.starts_with("NAME"));
    for width in [32, 48, 80] {
        let text = list(root.path(), &paths, width, false, false);
        let (alpha, zulu) = text.split_once("○ zulu · disabled").unwrap();
        assert!(alpha.starts_with("○ alpha · disabled"));
        assert!(alpha.contains("Remote HTTP") && !alpha.contains("Local process"));
        assert!(zulu.contains("Local process (stdio)"));
        assert!(alpha.contains("startup 44000") && alpha.contains("execution 66000"));
        assert!(zulu.contains("startup 11000") && zulu.contains("execution 33000"));
        assert_eq!(text.matches("templates 0").count(), 2);
        if width >= 48 {
            assert!(text
                .lines()
                .any(|line| line.trim() == "opencode-rs mcp auth <server>"));
            assert!(text
                .lines()
                .any(|line| line.trim() == "opencode-rs mcp logout <server>"));
        }
        assert!(!text.contains("TRANSPORT"));
    }
    let json = list(root.path(), &paths, 25, false, true);
    assert_eq!(json, list(root.path(), &paths, 25, true, true));
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let servers = parsed["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0]["name"], "alpha");
    assert_eq!(servers[1]["name"], "zulu");
    assert!(servers.iter().all(|s| s["status"] == "disabled"));
}
