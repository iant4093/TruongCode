//! Keep live results and their effective limits together when the MCP table
//! cannot fit. Only human output consults the terminal width.
use super::{
    display, mcp_timeout, render_table,
    stats::layout::{cells, line},
    yes_no,
};
use std::io::{self, Write};

const GUIDE: &str = concat!(
    "`mcp list` connects enabled servers to report live counts. Disabled servers remain stopped. ",
    "Sign in to a remote HTTP server with `opencode-rs mcp auth <server>` or sign out with ",
    "`opencode-rs mcp logout <server>`. Stored OAuth tokens refresh silently."
);

pub(super) fn render(
    out: &mut impl Write,
    list: &mcp_timeout::Report,
    columns: Option<usize>,
) -> io::Result<()> {
    let headers = [
        "NAME",
        "TRANSPORT",
        "ENABLED",
        "CONNECTED",
        "STATUS",
        "AUTH",
        "TOOLS",
        "PROMPTS",
        "RESOURCES",
        "TEMPLATES",
    ];
    let rows: Vec<Vec<String>> = list
        .servers
        .iter()
        .map(|entry| {
            let server = &entry.server;
            vec![
                server.name.clone(),
                server.transport.clone(),
                yes_no(server.enabled).to_owned(),
                yes_no(server.connected).to_owned(),
                server.status.clone(),
                server.auth.state.clone(),
                server.tools.to_string(),
                server.prompts.to_string(),
                server.resources.to_string(),
                server.resource_templates.to_string(),
            ]
        })
        .collect();
    let table = render_table(&headers, &rows);
    let limits: Vec<Vec<String>> = list
        .servers
        .iter()
        .map(|entry| {
            let time = &entry.timeout_ms;
            vec![
                entry.server.name.clone(),
                time.startup.to_string(),
                time.catalog.to_string(),
                time.execution.to_string(),
            ]
        })
        .collect();
    let timeouts = render_table(&["NAME", "STARTUP", "CATALOG", "EXECUTION"], &limits);
    let width = columns.unwrap_or(usize::MAX);
    if columns.is_some()
        && table
            .lines()
            .chain(timeouts.lines())
            .any(|row| cells(row) > width)
    {
        stacked(out, list, width)?;
    } else {
        write!(out, "{table}\nTimeouts in milliseconds\n{timeouts}")?;
        for (heading, errors) in [("Errors", true), ("Auth notes", false)] {
            let mut started = false;
            for row in &list.servers {
                let server = &row.server;
                let detail = if errors {
                    &server.error
                } else {
                    &server.auth.message
                };
                if let Some(message) = detail {
                    if !started {
                        writeln!(out, "\n{heading}:")?;
                        started = true;
                    }
                    line(
                        out,
                        width,
                        &format!(
                            "  {}: {}",
                            display::label(&server.name),
                            diagnostic(message, columns)
                        ),
                    )?;
                }
            }
        }
    }
    writeln!(out)?;
    if cells(GUIDE) <= width {
        return writeln!(out, "{GUIDE}");
    }
    line(out, width, "Enabled servers connect for live counts.")?;
    line(out, width, "Disabled servers stay stopped.")?;
    if list
        .servers
        .iter()
        .any(|entry| entry.server.transport == "streamable_http")
    {
        line(out, width, "Sign in or out on remote HTTP servers")?;
        line(out, width, "  opencode-rs mcp auth <server>")?;
        line(out, width, "  opencode-rs mcp logout <server>")?;
        line(out, width, "Stored OAuth tokens refresh silently.")?;
    }
    Ok(())
}

// Manager diagnostics are already secret-free. Bound visible notes before
// wrapping and keep untrusted control characters out of the terminal.
fn diagnostic(text: &str, columns: Option<usize>) -> String {
    if columns.is_some() {
        if let Some((end, _)) = text.char_indices().nth(280) {
            return format!("{}…", display::label(&text[..end]));
        }
    }
    display::label(text).into_owned()
}

fn stacked(out: &mut impl Write, list: &mcp_timeout::Report, width: usize) -> io::Result<()> {
    for (index, entry) in list.servers.iter().enumerate() {
        if index > 0 {
            writeln!(out)?;
        }
        let server = &entry.server;
        let status = match server.status.as_str() {
            "connected" => "●",
            "disabled" => "○",
            _ => "×",
        };
        line(
            out,
            width,
            &format!(
                "{status} {} · {}",
                display::label(&server.name),
                display::label(&server.status)
            ),
        )?;
        let transport = match server.transport.as_str() {
            "stdio" => "Local process (stdio)",
            "streamable_http" => "Remote HTTP",
            _ => "Unknown transport",
        };
        let auth = match server.auth.state.as_str() {
            "needs_auth" => "sign-in required",
            state => state,
        };
        line(
            out,
            width,
            &format!("  {transport} · auth {}", display::label(auth)),
        )?;
        line(
            out,
            width,
            &format!(
                "  tools {} · prompts {} · resources {} · templates {}",
                server.tools, server.prompts, server.resources, server.resource_templates
            ),
        )?;
        let time = &entry.timeout_ms;
        line(
            out,
            width,
            &format!(
                "  Timeouts (ms) · startup {} · catalog {} · execution {}",
                time.startup, time.catalog, time.execution
            ),
        )?;
        for (label, message) in [
            ("Error", &server.error),
            ("Auth note", &server.auth.message),
        ] {
            if let Some(note) = message {
                line(
                    out,
                    width,
                    &format!("  {label} · {}", diagnostic(note, Some(width))),
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::inventory::{McpAuthRow, McpServerRow};
    use mcp_timeout::{Effective, Entry, Report};

    fn entry(name: &str, status: &str) -> Entry {
        let connected = status == "connected";
        Entry {
            server: McpServerRow {
                name: name.into(),
                transport: if connected {
                    "stdio"
                } else {
                    "streamable_http"
                }
                .into(),
                enabled: status != "disabled",
                connected,
                status: status.into(),
                auth: McpAuthRow {
                    state: if status == "failed" {
                        "needs_auth"
                    } else {
                        "none"
                    }
                    .into(),
                    message: (status == "failed").then(|| "Try signing in\u{202e}\nagain".into()),
                },
                tools: if connected { 14 } else { 0 },
                prompts: if connected { 2 } else { 0 },
                resources: if connected { 9 } else { 0 },
                resource_templates: if connected { 3 } else { 0 },
                error: (status == "failed")
                    .then(|| format!("Offline\x1b[2J {}END", "記".repeat(600))),
            },
            timeout_ms: Effective {
                startup: 12000,
                catalog: 24000,
                execution: 150000,
            },
        }
    }

    fn show(report: &Report, width: Option<usize>) -> String {
        let mut bytes = Vec::new();
        render(&mut bytes, report, width).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn narrow_lists_keep_status_counts_and_safe_diagnostics_under_their_server() {
        let report = Report {
            servers: vec![
                entry("alpha", "connected"),
                entry("beta", "failed"),
                entry("gamma", "disabled"),
            ],
        };
        let human = show(&report, Some(70));
        let (alpha, rest) = human.split_once("× beta · failed").unwrap();
        let (beta, gamma) = rest.split_once("○ gamma · disabled").unwrap();
        assert!(alpha.starts_with("● alpha · connected\n"));
        assert!(alpha.contains("Local process (stdio)"));
        assert!(alpha.contains("tools 14 · prompts 2 · resources 9 · templates 3"));
        assert!(beta.contains("Remote HTTP · auth sign-in required"));
        assert!(beta.contains("Offline") && beta.contains("Try signing in"));
        assert!(!gamma.contains("Offline") && !alpha.contains("Offline"));
        assert_eq!(human.matches("startup 12000").count(), 3);
        assert_eq!(human.matches("catalog 24000").count(), 3);
        assert_eq!(human.matches("execution 150000").count(), 3);
        for width in [8, 16, 24, 44, 70, 80, 120, 160] {
            let text = show(&report, Some(width));
            assert!(
                text.lines().all(|row| cells(row) <= width),
                "{width} {text}"
            );
            assert!(!text.contains(['\x1b', '\u{202e}']));
            assert!(text.contains('…') && !text.contains("END"));
        }
        let redirected = show(&report, None);
        assert!(redirected.starts_with("NAME"));
        assert!(redirected.contains("\nErrors:\n  beta: Offline"));
        assert!(redirected.contains("END\n\nAuth notes:\n  beta: Try signing in  again"));
        assert!(!redirected.contains(['\x1b', '\u{202e}']));
    }

    #[test]
    fn actual_display_width_decides_the_boundary_including_long_unicode_names() {
        let name = "工作室".repeat(14);
        let report = Report {
            servers: vec![entry(&name, "disabled")],
        };
        let redirected = show(&report, None);
        let boundary = redirected.lines().take(2).map(cells).max().unwrap();
        assert!(show(&report, Some(boundary)).starts_with("NAME"));
        assert!(show(&report, Some(boundary - 1)).starts_with("○ "));
        assert_eq!(show(&report, Some(512)), redirected);
        let tiny = show(&report, Some(22));
        assert_eq!(tiny.matches('室').count(), 14);
        assert!(tiny.lines().all(|line| cells(line) <= 22));
    }
}
