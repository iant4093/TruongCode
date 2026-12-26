//! Only child instances of this test executable act as MCP servers.
#[path = "support/mod.rs"]
mod provider;
#[path = "cli_mcp_skills/runtime.rs"]
mod runtime;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, Write},
    process::Command,
};

use opencode_integrations::{
    config::ConfigPaths,
    mcp::{McpProtocol, McpServerConfig},
};
use serde_json::{json, Value};
use tempfile::TempDir;

const URI: &str = "skill://docs/guide/SKILL.md";
const HIDDEN: &str = "skill://other/guide/SKILL.md";
const CUSTOM: &str = "docs://team/guide/SKILL.md";
const UNLISTED: &str = "Docs+v1://Product/guide/SKILL.md";
const BODY: &str = "---\nname: guide\ndescription: Build notes\n---\n\nView only.\n";
const FILE: &str = "examples/info.txt";

// Fixed SHA-256 digests keep the CLI fixture independent of the verifier.
fn support(mode: &str) -> (String, &'static str) {
    match mode {
        "control" => (
            "demo\u{1b}]8;;evil\u{7}\u{202e}".into(),
            "503eb3e3f196f1f9ac82fe114c14139a0002ccfa1e5e74dd8d5f78b742e54729",
        ),
        "binary" => (
            "a\0b".into(),
            "59b271ae1bbcb1d31d41929817f4b16fb439eb4f31520b5ad1d5ce98920a7138",
        ),
        "limit" => (
            "x".repeat(65536),
            "1f8745f0d2d1387ec1af2211a3cf417b2e9e885e853472649c1d979d0e9370e3",
        ),
        "large" => (
            "x".repeat(65537),
            "1abe08ebecf1c18cab71f6fe28aaddf20268f85bad78bb9a72f88ca47c874662",
        ),
        "api" => (
            "private-provider-value".into(),
            "907b07dbf87c915701db1732b6f09fff8e43f914f102fe8935ef71f74328b91a",
        ),
        "env" => (
            "private-server-value".into(),
            "00da7476893de3cb1a73cd1a8aec1bc557781e1c738658b96a3e6b70d3bb95f1",
        ),
        "saved" => (
            "private-saved-value".into(),
            "1e04ed7ddfa634edf72339063ba5cef05a0a3572f91811191e47165736a07d78",
        ),
        _ => (
            "A checked snippet.\n".into(),
            "c72af3819dcce86a8546f57135f90c43fb7748af3bbdc8ef879a4ced41cc1c7c",
        ),
    }
}

fn manifest(uri: &str, mode: &str) -> Value {
    let (text, digest) = support(mode);
    let base = uri.strip_suffix("SKILL.md").unwrap();
    let description = if mode == "metadata" {
        "private-provider-value"
    } else {
        "Build notes"
    };
    json!({
        "uri":uri,"frontmatter":{"name":"guide","description":description},
        "resources":[
            {"uri":uri,"size":BODY.len(),"digest":"sha256:fa5245cbe1c07466f16bcf3c4c979dbad2c059efb0f5d878e0f8ce1857f94c5c"},
            {"uri":format!("{base}{FILE}"),"size":text.len(),"digest":format!("sha256:{digest}")}
        ]
    })
}

#[test]
fn mock_mcp_skills() {
    let Ok(mode) = std::env::var("TEST_SKILL_MODE") else {
        return;
    };
    let mode = mode.strip_prefix("mock-").unwrap();
    let mut trace = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::var_os("TEST_SKILL_TRACE").unwrap())
        .unwrap();
    assert!(std::env::var_os("SYNTHETIC_API_KEY").is_none());
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let method = request["method"].as_str().unwrap();
        let uri = request["params"]["uri"].as_str().unwrap_or_default();
        writeln!(trace, "{method} {uri}").unwrap();
        if request.get("id").is_none() {
            continue;
        }
        let mut response = json!({"jsonrpc":"2.0","id":request["id"]});
        let mut result = match method {
            "server/discover" => {
                assert_eq!(
                    request["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"]
                        ["extensions"]["io.modelcontextprotocol/skills"],
                    if mode == "off" {
                        Value::Null
                    } else {
                        json!({})
                    }
                );
                let mut caps = json!({"resources":{}});
                if !matches!(mode, "unsupported" | "off") {
                    caps["extensions"] = json!({"io.modelcontextprotocol/skills":{}});
                }
                json!({"supportedVersions":["2026-07-28"],"capabilities":caps})
            }
            "resources/list" => json!({"resources":[]}),
            "resources/templates/list" => json!({"resourceTemplates":[]}),
            "skills/list" => {
                if mode == "replace" {
                    let path = std::env::var_os("TEST_SKILL_CONFIG").unwrap();
                    let config = fs::read_to_string(&path).unwrap();
                    fs::write(path, config.replace("skills = true", "skills = false")).unwrap();
                }
                if mode == "custom" {
                    json!({"skills":[manifest(CUSTOM,mode),manifest(URI,mode),
                        manifest("https://elsewhere.invalid/guide/SKILL.md",mode),
                        manifest("file://elsewhere/guide/SKILL.md",mode)]})
                } else {
                    json!({"skills":[manifest(URI,mode)]})
                }
            }
            "skills/get" => json!({"skill":manifest(if mode=="wrong" {HIDDEN} else {uri},mode)}),
            "resources/read" => {
                let text = if mode == "corrupt" {
                    "private-corrupt-file".into()
                } else if uri.ends_with("/SKILL.md") {
                    BODY.into()
                } else {
                    support(mode).0
                };
                json!({"contents":[{"uri":uri,"text":text}]})
            }
            other => panic!("unexpected method {other}"),
        };
        result["resultType"] = json!("complete");
        if mode == "error" && method == "server/discover" {
            response["error"] = json!({"code":-32000,"message":"private-error-body\u{1b}[2J"});
        } else {
            response["result"] = result;
        }
        writeln!(stdout, "{response}").unwrap();
        stdout.flush().unwrap();
    }
    std::process::exit(0);
}

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            root.path().join("work"),
        );
        fs::create_dir_all(&paths.workspace_root).unwrap();
        fs::write(&paths.project_config, "[invalid project").unwrap();
        Self { root, paths }
    }
    fn trace(&self, name: &str) -> String {
        fs::read_to_string(self.root.path().join(format!("{name}.calls"))).unwrap_or_default()
    }
    fn config(&self, entries: &[(&str, &str)]) -> String {
        let mut servers = BTreeMap::new();
        for &(name, mode) in entries {
            let mut config = McpServerConfig::stdio(
                name,
                std::env::current_exe().unwrap().display().to_string(),
            );
            config.protocol = Some(McpProtocol::Modern);
            config.enabled = mode != "disabled";
            config.skills = mode != "off";
            config.args = [
                "--exact",
                "mock_mcp_skills",
                "--nocapture",
                "--format",
                "terse",
                "--test-threads=1",
            ]
            .map(String::from)
            .into();
            config
                .env
                .insert("TEST_SKILL_MODE".into(), format!("mock-{mode}"));
            config.env.insert(
                "TEST_SKILL_TRACE".into(),
                self.root
                    .path()
                    .join(format!("{name}.calls"))
                    .display()
                    .to_string(),
            );
            if mode == "replace" {
                config.env.insert(
                    "TEST_SKILL_CONFIG".into(),
                    self.paths.global_config.display().to_string(),
                );
            }
            config
                .env
                .insert("TEST_SKILL_SECRET".into(), "private-server-value".into());
            servers.insert(name, config);
        }
        toml::to_string(&BTreeMap::from([(
            "mcp",
            BTreeMap::from([("servers", servers)]),
        )]))
        .unwrap()
    }
    fn write(&self, entries: &[(&str, &str)]) {
        fs::create_dir_all(&self.paths.global_config_dir).unwrap();
        fs::write(&self.paths.global_config, self.config(entries)).unwrap();
    }
    fn command(&self, args: &[&str]) -> Command {
        let root = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(["mcp", "skills"])
            .args(args)
            .current_dir(&self.paths.workspace_root)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("APPDATA", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("SYNTHETIC_API_KEY", "private-provider-value");
        command
    }
    fn run(&self, args: &[&str], success: bool) -> String {
        let root = self.root.path();
        let result = self.command(args).output().unwrap();
        let out = String::from_utf8(result.stdout).unwrap();
        let err = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.success(), success, "{args:?} {err}");
        assert!(!out.contains("private-") && !err.contains("private-"));
        assert!(
            !out.contains(['\u{1b}', '\u{202e}', '\r', '\0'])
                && !err.contains(['\u{1b}', '\u{202e}', '\r', '\0'])
        );
        assert!(!root.join("state").exists());
        assert!(!self.paths.global_skills_dir.exists());
        if success {
            assert!(err.is_empty(), "{err}");
            out
        } else {
            assert!(out.is_empty());
            assert!(!err.is_empty());
            err
        }
    }
    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        serde_json::from_str(&self.run(&args, true)).unwrap()
    }
}

#[test]
fn inspection_is_global_opt_in_only_and_empty_or_invalid_requests_have_no_side_effects() {
    let lab = Lab::new();
    fs::write(
        &lab.paths.project_config,
        lab.config(&[("project", "good")]),
    )
    .unwrap();
    assert_eq!(lab.json(&[]), json!({"servers":[]}));
    lab.run(&["project"], false);
    assert!(!lab.root.path().join("cfg").exists());
    lab.write(&[("one", "good"), ("disabled", "disabled"), ("old", "off")]);
    for args in [
        vec!["project"],
        vec!["disabled"],
        vec!["old"],
        vec!["ONE"],
        vec!["one "],
        vec!["--uri", URI],
        vec!["one", "--file", FILE],
        vec!["one", "--uri", "https://private-invalid.edu/guide/SKILL.md"],
        vec!["one", "--uri", "file://docs/guide/SKILL.md"],
        vec!["one", "--uri", "skill://docs/%2e%2e/guide/SKILL.md"],
        vec![
            "one",
            "--uri",
            "skill://docs/guide/SKILL.md?token=private-invalid",
        ],
        vec!["one", "--uri", "skill://docs/guide/anything.txt"],
        vec![
            "one",
            "--uri",
            "skill://private-provider-value/guide/SKILL.md",
        ],
    ] {
        lab.run(&args, false);
    }
    for file in [
        "SKILL.md", "../x", "/tmp/doc", "a//b", "a\\b", "e:doc", "a/%2F", "./x", "x/..",
    ] {
        lab.run(&["one", "--uri", URI, "--file", file], false);
    }
    for server in ["one", "project", "disabled", "old"] {
        assert_eq!(lab.trace(server), "");
    }
    assert!(!lab.root.path().join("data").exists());
}

#[test]
fn listings_do_not_read_bodies_or_connect_disabled_and_unrelated_servers() {
    let lab = Lab::new();
    lab.write(&[
        ("one", "good"),
        ("two", "good"),
        ("off", "off"),
        ("disabled", "disabled"),
        ("legacy", "unsupported"),
        ("failed", "error"),
    ]);
    let original = fs::read(&lab.paths.global_config).unwrap();
    let text = lab.run(&["two", "--log-level", "trace"], true);
    assert!(text.contains(URI) && text.contains("Build notes"));
    assert!(lab.trace("one").is_empty());
    assert!(lab.trace("failed").is_empty());
    let report = lab.json(&[]);
    let servers = report["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 4);
    assert_eq!(servers[0]["server"], "failed");
    assert_eq!(servers[0]["status"], "unavailable");
    assert_eq!(servers[1]["status"], "unsupported");
    for (row, name) in servers[2..].iter().zip(["one", "two"]) {
        assert_eq!(row["server"], name);
        assert_eq!(
            row["skills"],
            json!([{"uri":URI,"name":"guide","description":"Build notes","file_count":1}])
        );
        let trace = lab.trace(name);
        assert!(trace.contains("skills/list"));
        assert!(!trace.contains("skills/get") && !trace.contains("resources/read"));
    }
    assert!(lab.trace("off").is_empty() && lab.trace("disabled").is_empty());
    assert_eq!(fs::read(&lab.paths.global_config).unwrap(), original);
    assert!(!lab.root.path().join("data").exists());
}

#[test]
fn verified_file_reads_stay_on_the_exact_named_server_even_for_identical_uris() {
    let lab = Lab::new();
    lab.write(&[("docs-one", "good"), ("docs_one", "good")]);
    let root = lab.json(&["docs-one", "--uri", URI]);
    assert_eq!(root["server"], "docs-one");
    assert_eq!(root["file"], "SKILL.md");
    assert_eq!(root["files"], json!([FILE]));
    assert_eq!(root["text"], BODY);
    assert!(lab.trace("docs_one").is_empty());
    let text = lab.run(&["docs_one", "--uri", HIDDEN, "--file", FILE], true);
    assert!(text.contains(HIDDEN) && text.contains(FILE) && text.contains("A checked snippet."));
    assert!(!text.contains("View only."));
    let calls = lab.trace("docs_one");
    assert!(calls.contains(&format!("skills/get {HIDDEN}")));
    assert!(calls.contains("resources/read skill://other/guide/examples/info.txt"));
    assert_eq!(calls.matches("resources/read").count(), 1);
    assert!(!lab.trace("docs-one").contains(HIDDEN));
    lab.run(&["docs_one", "--uri", URI, "--file", "other.txt"], false);
    assert_eq!(lab.trace("docs_one").matches("resources/read").count(), 1);
}

#[test]
fn ambiguous_identity_and_registration_changes_never_release_or_redirect_a_read() {
    let lab = Lab::new();
    lab.write(&[("one", "good"), (" one ", "off")]);
    for name in ["one", " one "] {
        lab.run(&[name, "--uri", URI], false);
        assert!(lab.trace(name).is_empty());
    }
    lab.write(&[("one", "replace")]);
    lab.run(&["one", "--uri", HIDDEN], false);
    let trace = lab.trace("one");
    assert!(trace.contains("skills/list"));
    assert!(!trace.contains("skills/get") && !trace.contains("resources/read"));
    lab.write(&[("one", "wrong")]);
    lab.run(&["one", "--uri", URI], false);
    assert!(!lab.trace("one").contains("resources/read"));
}

#[test]
fn private_corrupt_oversized_and_non_text_content_is_withheld_in_both_formats() {
    let lab = Lab::new();
    fs::create_dir_all(&lab.paths.data_dir).unwrap();
    let saved = "[providers.demo]\napi_key = \"private-saved-value\"\n";
    fs::write(&lab.paths.auth_file, saved).unwrap();
    let args = ["one", "--uri", URI, "--file", FILE];
    lab.write(&[("one", "limit")]);
    assert_eq!(lab.json(&args)["text"].as_str().unwrap().len(), 65536);
    for mode in [
        "corrupt", "control", "binary", "large", "api", "env", "saved",
    ] {
        lab.write(&[("one", mode)]);
        let mut args = args.to_vec();
        lab.run(&args, false);
        args.push("--json");
        lab.run(&args, false);
    }
    assert_eq!(lab.trace("one").matches("resources/read").count(), 15);
    lab.write(&[("one", "metadata")]);
    lab.run(&["one"], false);
    lab.run(&["one", "--json"], false);
    assert_eq!(fs::read_to_string(&lab.paths.auth_file).unwrap(), saved);
}

#[test]
fn custom_identifiers_keep_exact_server_and_resource_spelling_for_listed_and_hidden_files() {
    let lab = Lab::new();
    lab.write(&[
        ("docs-one", "custom"),
        ("docs_one", "custom"),
        ("disabled", "disabled"),
    ]);
    let before = fs::read(&lab.paths.global_config).unwrap();
    let catalog = lab.json(&["docs-one"]);
    let skills = catalog["servers"][0]["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 2);
    assert_eq!(skills[0]["uri"], CUSTOM);
    assert_eq!(skills[1]["uri"], URI);
    let text = lab.run(&["docs-one"], true);
    assert!(text.contains(CUSTOM) && text.contains(URI) && !text.contains("elsewhere"));
    let trace = lab.trace("docs-one");
    assert!(!trace.contains("skills/get") && !trace.contains("resources/read"));
    assert!(lab.trace("docs_one").is_empty());
    let root = lab.json(&["docs-one", "--uri", CUSTOM]);
    assert_eq!(root["server"], "docs-one");
    assert_eq!(root["uri"], CUSTOM);
    assert_eq!(root["files"], json!([FILE]));
    assert_eq!(root["text"], BODY);
    assert!(lab
        .trace("docs-one")
        .contains(&format!("resources/read {CUSTOM}")));
    assert!(lab.trace("docs_one").is_empty());
    let body = lab.run(&["docs_one", "--uri", UNLISTED, "--file", FILE], true);
    assert!(body.contains(UNLISTED) && body.contains(FILE) && body.contains("A checked snippet."));
    let trace = lab.trace("docs_one");
    assert!(trace.contains(&format!("skills/get {UNLISTED}")));
    assert!(trace.contains("resources/read Docs+v1://Product/guide/examples/info.txt"));
    assert_eq!(trace.matches("resources/read").count(), 1);
    assert!(!lab.trace("docs-one").contains(UNLISTED));
    assert!(lab.trace("disabled").is_empty());
    assert_eq!(fs::read(&lab.paths.global_config).unwrap(), before);
    assert!(!lab.paths.data_dir.exists());
}

#[test]
fn custom_identifiers_reject_transport_urls_aliases_controls_and_private_values() {
    let lab = Lab::new();
    lab.write(&[("docs", "custom")]);
    for uri in [
        "HTTP://example.invalid/guide/SKILL.md",
        "Https://example.invalid/guide/SKILL.md",
        "git+https://example.invalid/guide/SKILL.md",
        "Wss://example.invalid/guide/SKILL.md",
        "FILE://example/guide/SKILL.md",
        "C://example/guide/SKILL.md",
        "docs://team/../guide/SKILL.md",
        "docs://team/%2f/guide/SKILL.md",
        "docs://team/guide/SKILL.md?private-url",
        "docs://team/guide/SKILL.md#private-url",
        "docs://te\u{202e}am/guide/SKILL.md",
        "docs://te\u{1b}am/guide/SKILL.md",
        "docs://private-provider-value/guide/SKILL.md",
        "docs://private-server-value/guide/SKILL.md",
    ] {
        lab.run(&["docs", "--uri", uri], false);
    }
    lab.run(&["DOCS", "--uri", CUSTOM], false);
    lab.run(&["--uri", CUSTOM], false);
    assert!(lab.trace("docs").is_empty());
    lab.write(&[("docs", "wrong")]);
    lab.run(&["docs", "--uri", UNLISTED], false);
    assert!(!lab.trace("docs").contains("resources/read"));
    for mode in ["control", "corrupt", "env", "api"] {
        lab.write(&[("docs", mode)]);
        lab.run(&["docs", "--uri", CUSTOM, "--file", FILE, "--json"], false);
    }
    assert_eq!(lab.trace("docs").matches("resources/read").count(), 4);
}

#[test]
fn closing_a_custom_identifier_listing_or_verified_body_pipe_is_silent() {
    let lab = Lab::new();
    lab.write(&[("docs", "custom")]);
    for args in [
        vec!["docs"],
        vec!["docs", "--uri", CUSTOM],
        vec!["docs", "--uri", CUSTOM, "--file", FILE, "--json"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let result = lab.command(&args).stdout(writer).output().unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
    }
    assert_eq!(lab.trace("docs").matches("resources/read").count(), 2);
    assert!(!lab.root.path().join("state").exists());
    assert!(!lab.paths.global_skills_dir.exists());
}
