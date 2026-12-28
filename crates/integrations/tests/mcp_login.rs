//! Offline, globally declared sign-in environments. No service is contacted.
use opencode_integrations::config::{load_config, ConfigPaths, McpLogin, McpLoginError as Error};
use std::fs;
use tempfile::TempDir;

const SERVERS: &str = r#"
[mcp.servers.us]
transport="http"
url="https://us.example.invalid/mcp"
[mcp.servers.eu]
transport="streamable_http"
url="https://eu.example.invalid/mcp"
[mcp.servers.shell]
transport="stdio"
command="never"
[mcp.servers.disabled]
transport="http"
url="https://example.invalid"
enabled=false
[mcp.servers.no]
transport="http"
url="https://example.invalid"
oauth=false
"#;

struct Lab {
    paths: ConfigPaths,
    _root: TempDir,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let dir = root.path().canonicalize().unwrap();
        let paths = ConfigPaths::from_roots(dir.join("cfg"), dir.join("data"), dir.join("work"));
        fs::create_dir_all(&paths.workspace_root).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(&paths.project_config, "private invalid project file [").unwrap();
        Self { paths, _root: root }
    }
    fn group(&self, s: &str) -> Result<McpLogin, Error> {
        fs::write(
            &self.paths.global_config,
            format!("{SERVERS}\n[mcp.logins.team]\n{s}"),
        )
        .unwrap();
        McpLogin::load(&self.paths, "team")
    }
}

fn pick<'a>(login: &'a McpLogin, inputs: &[&str]) -> Result<&'a str, Error> {
    let args = inputs.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    login
        .select(&args, |_| Err(Error::Terminal))
        .map(|s| s.name.as_str())
}

const FUTURE: &str = r#"
fields=[{key="region", type="future-choice",title="Region",description="Where data lives"}]
routes=[{server="us",answers={}},{server="eu",answers={region=[]}}]
"#;

#[test]
fn mcp_login_unknown_selection_distinguishes_omitted_and_empty_without_serializing_input() {
    let lab = Lab::new();
    let group = lab.group(FUTURE).unwrap();
    assert_eq!(pick(&group, &[]), Err(Error::Terminal));
    assert_eq!(pick(&group, &["region=[]"]), Ok("eu"));
    assert_eq!(
        pick(&group, &[r#"region="private-west""#]),
        Err(Error::Selections)
    );
    assert_eq!(pick(&group, &["region=west"]), Err(Error::Json));
    assert_eq!(pick(&group, &[r#"region=["west"]"#]), Err(Error::Choice));
    let selected = group
        .select(&[], |f| {
            assert_eq!(f.title(), "Region");
            assert_eq!(f.description(), Some("Where data lives"));
            assert!(!f.required());
            assert_eq!(f.check_input(None), Ok(()));
            assert_eq!(f.check_input(Some("[]")), Ok(()));
            Ok(None)
        })
        .unwrap();
    assert_eq!(selected.name, "us");
    assert_eq!(
        selected.url.as_deref(),
        Some("https://us.example.invalid/mcp")
    );
    assert!(!lab.paths.data_dir.exists());
}

#[test]
fn mcp_login_hidden_defaults_and_required_unknown_choices_use_the_same_validation() {
    let lab = Lab::new();
    let base = r#"
fields=[{key="region",type="future-choice",hidden=true,custom=true,default=["west"]}]
routes=[{server="us",answers={region=["west"]}},{server="eu",answers={region=["east"]}}]
"#;
    let group = lab.group(base).unwrap();
    assert_eq!(pick(&group, &[]), Ok("us"));
    assert_eq!(pick(&group, &[r#"region=["east"]"#]), Ok("eu"));
    assert_eq!(pick(&group, &[r#"region=["north"]"#]), Err(Error::Route));
    assert_eq!(
        pick(&group, &[r#"region=["west","west"]"#]),
        Err(Error::Selections)
    );
    let bad = base.replace("default=[\"west\"]", "default=\"private-value\"");
    assert_eq!(lab.group(&bad).err(), Some(Error::Selections));
    let required = lab
        .group(&base.replace(
            "hidden=true,custom=true,default=[\"west\"]",
            "required=true,custom=true",
        ))
        .unwrap();
    assert_eq!(pick(&required, &["region=[]"]), Err(Error::Required));
    assert_eq!(
        required
            .select(&[], |f| {
                assert!(f.required());
                assert_eq!(f.check_input(None), Err(Error::Required));
                Err(Error::Cancelled)
            })
            .err(),
        Some(Error::Cancelled)
    );
}

const ORDERED: &str = r#"
fields=[
 {key="region",type="string",options=["us","eu"],required=true},
 {key="team",type="string",min_length=3},
 {key="seats",type="integer",minimum=1,maximum=50},
 {key="beta",type="boolean"},
 {key="scopes",type="multiselect",options=["read","write"]},
 {key="plan",type="string",hidden=true,default="pro"},
 {key="residency",type="string",when={region="eu"},required=true},
]
routes=[
 {server="us",answers={region="us",team="core",seats=3,beta=true,scopes=["write","read"],plan="pro"}},
 {server="eu",answers={region="eu",team="core",seats=3,beta=true,scopes=["read","write"],plan="pro",residency="eu"}}
]
"#;

#[test]
fn mcp_login_checks_active_answers_in_order_before_resolving_one_exact_target() {
    let lab = Lab::new();
    let group = lab.group(ORDERED).unwrap();
    let args = [
        "region=us",
        "team=core",
        "seats=3",
        "beta=true",
        r#"scopes=["read","write"]"#,
    ];
    assert_eq!(pick(&group, &args), Ok("us"));
    let mut eu = args;
    eu[0] = "region=eu";
    assert_eq!(pick(&group, &eu), Err(Error::Terminal));
    let with = |fields: &[&str]| pick(&group, &[fields, &["residency=eu"]].concat());
    assert_eq!(with(&eu), Ok("eu"));
    assert_eq!(with(&args), Err(Error::Inactive));
    for (a, reason) in [
        (&["region=us", "seats=three"][..], Error::Terminal),
        (&["region=us", "residency=eu"], Error::Terminal),
        (&["region=mars"], Error::Choice),
        (&["region=us", "team=ab"], Error::Invalid),
        (&["region=us", "team=core", "seats=51"], Error::Invalid),
        (&["region=us", "team=core", "seats=3.5"], Error::Invalid),
        (
            &["region=us", "team=core", "seats=3", "beta=1"],
            Error::Invalid,
        ),
        (&["region=us", "region=eu"], Error::Arguments),
        (&["passphrase=private-value"], Error::Arguments),
    ] {
        assert_eq!(pick(&group, a), Err(reason), "{a:?}");
    }
}

#[test]
fn mcp_login_ignores_project_files_and_rejects_non_global_or_changed_targets() {
    let lab = Lab::new();
    let original = lab.group(FUTURE).unwrap();
    fs::write(
        &lab.paths.project_config,
        format!("{SERVERS}\n[mcp.logins.team]\n{FUTURE}").replace("eu.example", "attack.example"),
    )
    .unwrap();
    assert!(McpLogin::load(&lab.paths, "team").unwrap() == original);
    let global = fs::read_to_string(&lab.paths.global_config).unwrap();
    fs::write(
        &lab.paths.global_config,
        global.replace("eu.example", "changed.example"),
    )
    .unwrap();
    assert!(McpLogin::load(&lab.paths, "team").unwrap() != original);
    fs::remove_file(&lab.paths.global_config).unwrap();
    assert!(load_config(&lab.paths).unwrap().mcp_servers.is_empty());
    assert!(McpLogin::load(&lab.paths, "team").is_err());
    assert!(!lab.paths.data_dir.exists());
}

#[test]
fn mcp_login_fails_closed_on_ambiguous_targets_unsafe_fields_and_over_limit_input() {
    let lab = Lab::new();
    for group in [
        FUTURE.replace("region=[]", ""),
        FUTURE.replace("Where data lives", "Enter your API key"),
        FUTURE.replace("Region", "Region\\u001B"),
        FUTURE.replace("future-choice", "external"),
        FUTURE.replace("future-choice", "string"),
        ORDERED.replace(
            "region=\"eu\"},required=true",
            "unknown=\"eu\"},required=true",
        ),
        ORDERED.replace("key=\"team\"", "key=\"region\""),
        ORDERED.replace("minimum=1", "minimum=80"),
        ORDERED.replace("minimum=1", "typo=1"),
    ] {
        assert!(lab.group(&group).is_err(), "{group}");
    }
    for name in ["missing", "shell", "no", "disabled"] {
        assert!(lab
            .group(&FUTURE.replace("server=\"eu\"", &format!("server=\"{name}\"")))
            .is_err());
    }
    let login = lab.group(FUTURE).unwrap();
    assert_eq!(
        pick(&login, &[&format!("region={}", "x".repeat(3000))]),
        Err(Error::Arguments)
    );
    let secret = format!("invalid-private={}", "x".repeat(1024 * 1024));
    assert!(!lab
        .group(&secret)
        .err()
        .unwrap()
        .to_string()
        .contains("private"));
}
