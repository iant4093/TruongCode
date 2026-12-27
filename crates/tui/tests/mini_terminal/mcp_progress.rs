use super::*;
use serde_json::{json, Value};
use std::io::BufRead;

const CONTROL: &str = "TRUONGCODE_TEST_PROGRESS_CONTROL";
const PRIVATE: &str = "PRIVATE_PROGRESS_MESSAGE";

fn config(root: &Path) -> String {
    let (_, module) = module_path!().split_once("::").unwrap();
    format!(
        r#"
[permissions.mcp]
fixture_scan="allow"

[mcp.servers.fixture]
protocol="2026-07-28"
transport="stdio"
command={}
args=["--exact","{module}::progress_stdio","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers.fixture.env]
{CONTROL}={}
"#,
        json!(std::env::current_exe().unwrap()),
        json!(root)
    )
}

// Hold each measurement until the real terminal has painted it. Never rely on
// a fixed sleep to expose intermediate progress before the completed result.
#[test]
fn progress_stdio() {
    let Some(root) = std::env::var_os(CONTROL) else {
        return;
    };
    let root = Path::new(&root);
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let message = serde_json::from_str::<Value>(&line).unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str() {
            Some("server/discover") => {
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
            }
            Some("tools/list") => json!({"resultType":"complete","tools":[
                {"name":"scan","description":"Measure items","inputSchema":{"type":"object","properties":{}}}
            ]}),
            Some("tools/call") if message["params"]["name"] == "scan" => {
                let token = message["params"]["_meta"]["progressToken"]
                    .as_str()
                    .unwrap();
                for (n, gate) in [(1, "advance"), (4, "finish")] {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","method":"notifications/progress",
                        "params":{"progressToken":token,"progress":n,"total":4,"message":PRIVATE}})
                    );
                    std::io::stdout().flush().unwrap();
                    let deadline = Instant::now() + Duration::from_secs(15);
                    while !root.join(gate).exists() {
                        assert!(Instant::now() < deadline);
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                json!({"resultType":"complete","content":[{"type":"text","text":"scan complete"}]})
            }
            _ => json!({"resultType":"complete","isError":true}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
        std::io::stdout().flush().unwrap();
    }
    std::process::exit(0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collapsed_mcp_progress_stays_numeric_private_and_live_for_both_layouts() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(paths.global_config, config(root)).unwrap();
        let cassette = root.join("progress.jsonl");
        fs::write(&cassette, approval_cassette("fixture_scan", json!({}))).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"measure items\r");
        screen.check(
            &mut term,
            &["fixture_scan", "running", "MCP 25%"],
            &[PRIVATE, "MCP progress"],
        );
        assert_eq!(server.request_count(), 1);
        fs::write(root.join("advance"), []).unwrap();
        screen.check(
            &mut term,
            &["fixture_scan", "running", "MCP 100%"],
            &[PRIVATE, "MCP 25%"],
        );
        assert_eq!(server.request_count(), 1);
        fs::write(root.join("finish"), []).unwrap();
        screen.check(
            &mut term,
            &["All done", "● ready"],
            &[PRIVATE, "MCP 25%", "MCP 100%"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("MCP 25%") && !primary.contains("MCP 100%"));
        assert!(!String::from_utf8_lossy(&term.bytes).contains(PRIVATE));
        assert_eq!(server.request_count(), 2);
        let followup = server.recorded_requests()[1].json().to_string();
        assert!(followup.contains("scan complete"));
        for omitted in [PRIVATE, "MCP 25%", "MCP 100%", "MCP progress"] {
            assert!(!followup.contains(omitted));
        }
        server.shutdown().await;
    }
}
