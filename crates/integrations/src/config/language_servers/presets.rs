//! Explicit global server names only. No probing, package managers or
//! workspace lookups. The ordinary lazy transport resolves each executable.

pub(super) struct Preset {
    name: &'static str,
    pub(super) program: &'static str,
    pub(super) args: &'static [&'static str],
    pub(super) documents: &'static [(&'static str, &'static str)],
}

pub(super) fn get(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.name == name)
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "gopls",
        program: "gopls",
        args: &[],
        // Matching .mod would also claim unrelated files such as Fortran modules.
        documents: &[("go", "go")],
    },
    Preset {
        name: "clangd",
        program: "clangd",
        args: &[],
        documents: &[
            ("c", "c"),
            ("h", "c"),
            ("cc", "cpp"),
            ("cpp", "cpp"),
            ("cxx", "cpp"),
            ("c++", "cpp"),
            ("hh", "cpp"),
            ("hpp", "cpp"),
            ("hxx", "cpp"),
            ("h++", "cpp"),
        ],
    },
    Preset {
        name: "bash",
        program: "bash-language-server",
        args: &["start"],
        documents: &[("sh", "shellscript"), ("bash", "shellscript")],
    },
    Preset {
        name: "yaml-ls",
        program: "yaml-language-server",
        args: &["--stdio"],
        documents: &[("yaml", "yaml"), ("yml", "yaml")],
    },
    Preset {
        name: "lua-ls",
        program: "lua-language-server",
        args: &[],
        documents: &[("lua", "lua")],
    },
    Preset {
        name: "zls",
        program: "zls",
        args: &[],
        documents: &[("zig", "zig")],
    },
    Preset {
        name: "nixd",
        program: "nixd",
        args: &[],
        documents: &[("nix", "nix")],
    },
    Preset {
        name: "texlab",
        program: "texlab",
        args: &[],
        documents: &[("tex", "latex"), ("bib", "bibtex")],
    },
    Preset {
        name: "tinymist",
        program: "tinymist",
        args: &["lsp"],
        documents: &[("typ", "typst")],
    },
    Preset {
        name: "terraform",
        program: "terraform-ls",
        args: &["serve"],
        documents: &[("tf", "terraform"), ("tfvars", "terraform-vars")],
    },
];
