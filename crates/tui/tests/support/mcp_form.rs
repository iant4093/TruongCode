//! A real stdio child scoped to these local tests only.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

const CHILD: &str = "TRUONGCODE_TEST_MCP_FORM";
const TAG: &str = "fixture-2d9c";
pub(super) const ANSWER: &str = "LOCAL_PRIVATE_ANNOTATION";
pub(super) const QUESTION: &str = "PRIVATE_FORM_PROMPT";
pub(super) const STATE: &str = "INTERNAL_ROUTE_STATE";

pub(super) fn config() -> String {
    let (_, module) = module_path!().split_once("::").unwrap();
    format!(
        r#"
[permissions.mcp]
calendar_choose="allow"

[mcp.servers.calendar]
protocol="2026-07-28"
transport="stdio"
command={}
args=["--exact","{module}::stdio","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers.calendar.env]
{CHILD}="{TAG}"
"#,
        json!(std::env::current_exe().unwrap())
    )
}

fn call(params: &Value) -> Value {
    if params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"]
        != json!({"form":{}})
    {
        return json!({"resultType":"complete","content":[{"type":"text","text":"headless"}]});
    }
    if let Some(responses) = params.get("inputResponses") {
        let outcome = if params["requestState"] != STATE || params["arguments"] != json!({}) {
            "mismatch"
        } else if responses == &json!({"choose":{"action":"accept","content":{"note":ANSWER}}}) {
            "confirmed note"
        } else if responses == &json!({"choose":{"action":"decline"}}) {
            "declined note"
        } else {
            "mismatch"
        };
        return json!({"resultType":"complete","content":[{"type":"text","text":outcome}]});
    }
    json!({"resultType":"input_required", "requestState":STATE, "inputRequests":{
        "choose":{"method":"elicitation/create","params":{
            "message":QUESTION,
            "requestedSchema":{"type":"object","properties":{"note":{"type":"string","maxLength":48}},"required":["note"]}
        }}
    }})
}

#[test]
fn stdio() {
    if std::env::var(CHILD).as_deref() != Ok(TAG) {
        return;
    }
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str() {
            Some("server/discover") => {
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
            }
            Some("tools/list") => json!({"resultType":"complete","tools":[
                {"name":"choose","description":"Choose a note","inputSchema":{"type":"object","properties":{}}}
            ]}),
            Some("tools/call") if message["params"]["name"] == "choose" => call(&message["params"]),
            _ => json!({"resultType":"complete","isError":true}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
        io::stdout().flush().unwrap();
    }
    std::process::exit(0);
}
