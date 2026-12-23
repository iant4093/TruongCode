//! Offline release notes, delivered with the standalone executable.
//! Never read release content from a project, runtime env, or the network.
use super::{display, print_json_listing, print_listing, CliError, CLI_VERSION};
use std::io::Write;

#[derive(serde::Serialize)]
pub(crate) struct Release {
    pub(crate) version: &'static str,
    pub(crate) items: Vec<String>,
}

pub(crate) const EMPTY: &str = "No highlights were bundled with this build.";

fn decode(encoded: Option<&str>) -> Vec<String> {
    // Guard local builds too. These bounds mirror scripts/highlights.mjs.
    let Some(raw) = encoded.filter(|s| s.len() <= 8192) else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<String>>(raw) else {
        return Vec::new();
    };
    if items.len() > 60
        || items.iter().any(|item| {
            item.trim().is_empty()
                || item.chars().count() > 200
                || display::label(item) != item.as_str()
        })
    {
        return Vec::new();
    }
    items
}

pub(crate) fn embedded() -> Release {
    Release {
        version: CLI_VERSION,
        items: decode(option_env!("TRUONGCODE_CLI_HIGHLIGHTS")),
    }
}

pub(super) fn command(json: bool) -> Result<i32, CliError> {
    let release = embedded();
    if json {
        return print_json_listing(&release);
    }
    print_listing(|out| {
        writeln!(
            out,
            "TruongCode {} · What's new",
            display::label(release.version)
        )?;
        if release.items.is_empty() {
            writeln!(out, "{EMPTY}")?;
        }
        for item in &release.items {
            writeln!(out, "- {item}")?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_highlights_reject_malformed_instructions_and_unsafe_terminal_content() {
        for invalid in [
            "",
            "{}",
            "[null]",
            "[3]",
            r#"["ok",""]"#,
            r#"["ok","\n"]"#,
            r#"["ok","x\u001b[2J"]"#,
            r#"["X\u009b30m"]"#,
            r#"["\u202eexe"]"#,
            r#"["foo\u2028bar"]"#,
        ] {
            assert!(decode(Some(invalid)).is_empty(), "{invalid:?}");
        }
        for items in [
            vec!["a".repeat(201)],
            vec!["x".to_owned(); 61],
            vec!["🌱".repeat(200); 11],
        ] {
            let raw = serde_json::to_string(&items).unwrap();
            assert!(decode(Some(&raw)).is_empty());
        }
        assert!(decode(None).is_empty());
        assert_eq!(
            decode(Some(r#"["修正 🌱","One & two","$(echo example)"]"#)),
            ["修正 🌱", "One & two", "$(echo example)"]
        );
    }
}
