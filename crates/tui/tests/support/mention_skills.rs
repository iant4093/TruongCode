//! A disposable peer used only by the skill picker and its private PTY.
//! The menu may inspect a listing. It has no reason to request content.
use opencode_integrations::mcp::{McpProtocol, McpServerConfig};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, Write},
    path::Path,
};

const TRACE: &str = "TRUONGCODE_TEST_MENTION_TRACE";

pub fn config(trace: &Path, name: &str) -> String {
    let mut peer =
        McpServerConfig::stdio(name, std::env::current_exe().unwrap().display().to_string());
    peer.protocol = Some(McpProtocol::Modern);
    peer.skills = true;
    let module = module_path!().split_once("::").unwrap().1;
    peer.args = vec![
        "--exact".into(),
        format!("{module}::mention_skills_peer"),
        "--nocapture".into(),
        "--format".into(),
        "terse".into(),
        "--test-threads=1".into(),
    ];
    peer.env.insert(TRACE.into(), trace.display().to_string());
    let servers = BTreeMap::from([(name, peer)]);
    toml::to_string(&BTreeMap::from([(
        "mcp",
        BTreeMap::from([("servers", servers)]),
    )]))
    .unwrap()
}

pub fn assert_list_only(trace: &Path, count: usize) {
    let calls = fs::read_to_string(trace).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|method| *method == "skills/list")
            .count(),
        count,
        "{calls}"
    );
    assert!(
        calls.lines().all(|method| matches!(
            method,
            "server/discover" | "skills/list" | "resources/list" | "resources/templates/list"
        )),
        "{calls}"
    );
}

fn manifest(name: &str) -> Value {
    let uri = format!("skill://origin/hidden-parent/{name}/SKILL.md");
    json!({
        "uri":uri,
        "frontmatter":{"name": name, "description":"HIDDEN_SERVER_INSTRUCTIONS"},
        "resources":[{"uri":uri, "size":64, "digest":format!("sha256:{}", "a".repeat(64))}]
    })
}

#[test]
fn mention_skills_peer() {
    let Some(path) = std::env::var_os(TRACE) else {
        return;
    };
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let request: Value = serde_json::from_str(&line).unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let method = request["method"].as_str().unwrap();
        writeln!(log, "{method}").unwrap();
        let mut result = match method {
            "server/discover" => json!({
                "supportedVersions":["2026-07-28"],
                "capabilities": {"resources":{}, "extensions":{"io.modelcontextprotocol/skills":{}}}
            }),
            "resources/list" => json!({"resources":[]}),
            "resources/templates/list" => json!({"resourceTemplates":[]}),
            "skills/list" => json!({"skills":[manifest("guide"),manifest("review")]}),
            _ => panic!("the skill menu must not read or invoke {method}"),
        };
        result["resultType"] = json!("complete");
        let response = json!({"jsonrpc":"2.0","id":id,"result":result});
        writeln!(output, "{response}").unwrap();
        output.flush().unwrap();
    }
    std::process::exit(0);
}
