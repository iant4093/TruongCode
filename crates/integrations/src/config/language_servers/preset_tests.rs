use super::{resolve_with_tool, ConfigError, Language, LspConfig, Path};

fn load(global: &str, project: &str) -> Result<LspConfig, ConfigError> {
    let settings = |text: &str| text.parse::<toml::Table>().unwrap().remove("lsp");
    resolve_with_tool(
        settings(global),
        settings(project),
        Path::new("config.toml"),
        None,
    )
}

#[test]
fn installed_presets_route_each_document_to_the_expected_stdio_command() {
    for (name, program, argument, file, expected) in [
        ("gopls", "gopls", None, "main.GO", "go"),
        ("clangd", "clangd", None, r"C:\src\main.C", "c"),
        ("clangd", "clangd", None, "public.H", "c"),
        ("clangd", "clangd", None, "public.Hh", "cpp"),
        ("clangd", "clangd", None, r"C:\src\api.HPP", "cpp"),
        ("clangd", "clangd", None, "app.CXX", "cpp"),
        ("clangd", "clangd", None, "app.c++", "cpp"),
        (
            "bash",
            "bash-language-server",
            Some("start"),
            "task.sh",
            "shellscript",
        ),
        (
            "bash",
            "bash-language-server",
            Some("start"),
            "task.BASH",
            "shellscript",
        ),
        (
            "yaml-ls",
            "yaml-language-server",
            Some("--stdio"),
            "site.yml",
            "yaml",
        ),
        (
            "yaml-ls",
            "yaml-language-server",
            Some("--stdio"),
            "site.YAML",
            "yaml",
        ),
        ("lua-ls", "lua-language-server", None, "init.lua", "lua"),
        ("zls", "zls", None, "build.zig", "zig"),
        ("nixd", "nixd", None, "default.nix", "nix"),
        ("texlab", "texlab", None, "main.tex", "latex"),
        ("texlab", "texlab", None, "refs.bib", "bibtex"),
        ("tinymist", "tinymist", Some("lsp"), "doc.typ", "typst"),
        (
            "terraform",
            "terraform-ls",
            Some("serve"),
            "main.tf",
            "terraform",
        ),
        (
            "terraform",
            "terraform-ls",
            Some("serve"),
            "dev.tfvars",
            "terraform-vars",
        ),
    ] {
        let config = load(&format!("[lsp.{name}]"), "").unwrap();
        let (slot, id) = config.route(Path::new(file)).unwrap();
        assert!(matches!(slot, Language::Configured(_)));
        assert_eq!(id, expected, "{file}");
        let server = config.server(slot).unwrap();
        assert_eq!(server.command, program);
        assert_eq!(server.args, argument.as_slice());
        assert!(server.env.is_empty() && server.initialization.is_none());
        assert!(!config.navigation_enabled);
        assert_eq!(config.servers.len(), 4);
    }
}

#[test]
fn presets_require_trusted_global_tables_and_respect_disabled_routes_in_settings() {
    let project = r#"
        [lsp.clangd]
        disabled = true
        [lsp.gopls]
        command = ["untrusted"]
        extensions = ["rs"]
        env = { KEY = "untrusted" }
        initialization = { flag = "untrusted" }
        [lsp.yaml-ls]
        [lsp.lua-ls]
        disabled = false
    "#;
    let defaults = LspConfig::default().without_root();
    for global in ["", "lsp=true", "[lsp]"] {
        assert_eq!(load(global, project).unwrap(), defaults);
    }
    let global = r#"
        [lsp.clangd]
        [lsp.gopls]
        env = { KEY = "private-env" }
        initialization = { flag = "private-option" }
    "#;
    let config = load(global, project).unwrap();
    for file in ["main.c", "main.hpp", "go.mod", "other.lua", "site.yaml"] {
        assert_eq!(config.route(Path::new(file)), None);
    }
    assert_eq!(
        config.route(Path::new("a.rs")),
        Some((Language::Rust, "rust"))
    );
    let (slot, id) = config.route(Path::new("main.go")).unwrap();
    assert_eq!(id, "go");
    let server = config.server(slot).unwrap();
    assert_eq!(server.command, "gopls");
    assert_eq!(server.env["KEY"], "private-env");
    assert_eq!(
        server.initialization.as_ref().unwrap()["flag"],
        "private-option"
    );
    let rows = config.server_routes();
    assert_eq!(rows.len(), 5);
    let clang = rows.iter().find(|row| row.id == "clangd").unwrap();
    assert!(clang.disabled);
    assert_eq!(
        clang.extensions,
        ["c", "c++", "cc", "cpp", "cxx", "h", "h++", "hh", "hpp", "hxx"]
    );
    let go = rows.iter().find(|row| row.id == "gopls").unwrap();
    assert!(!go.disabled);
    assert_eq!(go.extensions, ["go"]);
    let serialized = serde_json::to_string(&rows).unwrap();
    for hidden in ["private-", "untrusted", "command", "env", "initialization"] {
        assert!(!serialized.contains(hidden));
    }
    for project in ["[lsp]\ngopls=false", "lsp=false"] {
        let off = load(global, project).unwrap();
        assert!(off.route(Path::new("main.go")).is_none());
        assert!(off
            .server_routes()
            .iter()
            .any(|r| r.id == "gopls" && r.disabled));
    }
}

#[test]
fn preset_names_do_not_change_custom_commands_extensions_or_document_ids() {
    let global = r#"
        [lsp.gopls]
        command = ["my-go", "custom"]
        extensions = ["go", ".goX"]
        [lsp.clangd]
        command = ["my-c"]
        extensions = ["c"]
        [lsp.bash]
        command = ["my-shell"]
        extensions = ["sh"]
        language_id = "custom-sh"
    "#;
    let config = load(global, "").unwrap();
    for (file, id, program) in [
        ("x.go", "gopls", "my-go"),
        ("x.GOX", "gopls", "my-go"),
        ("x.c", "clangd", "my-c"),
        ("x.sh", "custom-sh", "my-shell"),
    ] {
        let (slot, actual) = config.route(Path::new(file)).unwrap();
        assert_eq!(actual, id);
        let server = config.server(slot).unwrap();
        assert_eq!(server.command, program);
        if program == "my-go" {
            assert_eq!(server.args, ["custom"]);
        } else {
            assert!(server.args.is_empty());
        }
    }
    for file in ["main.cpp", "main.h", "script.bash"] {
        assert!(config.route(Path::new(file)).is_none());
    }
}

#[test]
fn incomplete_or_conflicting_presets_fail_closed_without_disclosing_options() {
    for invalid in [
        "[lsp.gopls]\ncommand=['private-arg']",
        "[lsp.gopls]\nextensions=['go']",
        "[lsp.gopls]\nlanguage_id='go'",
        "[lsp.gopls]\nunknown='private-value'",
        "[lsp.gopls]\nenv={Mixed_Api_Key='private-value'}",
        "[lsp.unlisted]",
        "[lsp]\nclangd=true",
        "[lsp.clangd]\n[lsp.custom]\ncommand=['private-arg']\nextensions=['.HPP']",
        "[lsp.custom]\ncommand=['private-arg']\nextensions=['.GO']\n[lsp.gopls]",
    ] {
        let error = load(invalid, "lsp=false").unwrap_err();
        assert!(!format!("{error:?}").contains("private-"));
    }
}
