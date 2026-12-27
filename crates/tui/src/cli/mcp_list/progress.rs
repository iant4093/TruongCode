//! One opt-in status snapshot for slow MCP startup. Record only settled
//! states. The manager still owns every attempt until normal shutdown.

use super::{public_label, wrap, write_rows};
use crate::cli::stats::layout::error_columns;
use opencode_integrations::config::{load_config, ConfigPaths, McpServerConfig};
use opencode_integrations::mcp::{McpAuthState, McpManager, McpServerOutcome};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::Mutex,
    time::Duration,
};

type Registrations = BTreeMap<String, McpServerConfig>;

#[derive(Clone, Copy)]
enum Settled {
    Connected,
    Disabled,
    NeedsAuth,
    Failed,
}

impl Settled {
    fn status(self) -> (&'static str, &'static str) {
        match self {
            Self::Connected => ("✓", "connected"),
            Self::Disabled => ("○", "disabled"),
            Self::NeedsAuth => ("⚠", "needs authentication"),
            Self::Failed => ("✗", "failed"),
        }
    }
}

pub(in crate::cli) async fn connect(
    manager: &McpManager,
    enabled: &[McpServerConfig],
    registrations: &Registrations,
    paths: &ConfigPaths,
) -> Vec<McpServerOutcome> {
    let settled = Mutex::new(BTreeMap::new());
    let startup = manager.connect_all_observed(enabled, |outcome| {
        let status = match outcome {
            McpServerOutcome::Connected(_) => Settled::Connected,
            McpServerOutcome::Disabled { .. } => Settled::Disabled,
            McpServerOutcome::Failed { name, .. }
                if manager.auth_status(name).state == McpAuthState::NeedsAuth =>
            {
                Settled::NeedsAuth
            }
            McpServerOutcome::Failed { .. } => Settled::Failed,
        };
        if let Ok(mut finished) = settled.lock() {
            finished.insert(outcome.name().to_owned(), status);
        }
    });
    tokio::pin!(startup);
    tokio::select! {
        biased;
        done = &mut startup => return done,
        () = tokio::time::sleep(Duration::from_millis(500)) => {}
    }
    // A changed registration, a failed write, or a closed pipe must
    // never bypass the ordinary completion and shutdown path.
    if let Ok(done) = settled.lock() {
        let _ = preview(
            &mut io::stderr(),
            paths,
            registrations,
            &done,
            error_columns(),
        );
    }
    startup.await
}

fn preview(
    out: &mut impl Write,
    paths: &ConfigPaths,
    registrations: &Registrations,
    done: &BTreeMap<String, Settled>,
    columns: Option<usize>,
) -> io::Result<()> {
    let mut frame = Vec::new();
    render(&mut frame, registrations, done, columns)?;
    if !frame.is_empty()
        && load_config(paths).is_ok_and(|current| &current.mcp_servers == registrations)
    {
        out.write_all(&frame)?;
    }
    Ok(())
}

fn render(
    out: &mut impl Write,
    registrations: &Registrations,
    done: &BTreeMap<String, Settled>,
    columns: Option<usize>,
) -> io::Result<()> {
    let pending = registrations
        .iter()
        .filter(|(name, server)| server.enabled && !done.contains_key(*name))
        .count();
    if pending == 0 || done.keys().any(|name| !registrations.contains_key(name)) {
        return Ok(());
    }
    let width = columns.unwrap_or(usize::MAX);
    wrap(
        out,
        width,
        "",
        &format!("Checking MCP servers ({pending} pending)"),
    )?;
    // Keep slow-start diagnostics bounded independently from the full
    // inventory. Large installations get the count and one final list.
    if registrations.len() > 16 {
        return Ok(());
    }
    let rows = registrations
        .iter()
        .map(|(name, server)| {
            let status = if server.enabled {
                done.get(name).copied()
            } else {
                Some(Settled::Disabled)
            };
            let (icon, text) = status.map_or(("…", "pending"), Settled::status);
            (icon, public_label(name), text)
        })
        .collect::<Vec<_>>();
    write_rows(out, &rows, width)
}

#[cfg(test)]
mod tests {
    use super::super::cells;
    use super::*;

    #[test]
    fn mixed_progress_is_bounded_and_hides_private_labels_at_narrow_widths() {
        let mut registrations = Registrations::new();
        let mut done = BTreeMap::new();
        for (key, state) in [
            ("active", Some(Settled::Connected)),
            ("bad", Some(Settled::Failed)),
            ("off", None),
            ("auth", Some(Settled::NeedsAuth)),
            ("slow", None),
            ("https://private", None),
        ] {
            let mut server = McpServerConfig::stdio(key, "private-command");
            server.enabled = key != "off";
            registrations.insert(key.into(), server);
            if let Some(state) = state {
                done.insert(key.into(), state);
            }
        }
        for width in [14, 20, 24, 60] {
            let mut bytes = Vec::new();
            render(&mut bytes, &registrations, &done, Some(width)).unwrap();
            let frame = String::from_utf8(bytes).unwrap();
            assert!(frame.lines().all(|row| cells(row) <= width), "{frame}");
            assert!(!frame.contains("private"));
            let text = frame.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(text, "Checking MCP servers (2 pending) ✓ active connected ⚠ auth needs authentication ✗ bad failed … [hidden] pending ○ off disabled … slow pending");
        }
        done.insert("other".into(), Settled::Failed);
        let mut frame = Vec::new();
        render(&mut frame, &registrations, &done, None).unwrap();
        assert!(frame.is_empty());
        done.clear();
        for i in 0..12 {
            let name = format!("worker{i}");
            registrations.insert(name.clone(), McpServerConfig::stdio(name, "private"));
        }
        render(&mut frame, &registrations, &done, None).unwrap();
        assert_eq!(frame, b"Checking MCP servers (17 pending)\n");
    }

    #[test]
    fn progress_is_silent_if_every_server_finished_or_settings_changed() {
        let root = tempfile::TempDir::new().unwrap();
        let paths = ConfigPaths::from_roots(root.path(), root.path(), root.path().join("project"));
        std::fs::create_dir_all(&paths.global_config_dir).unwrap();
        let source = "[mcp.servers.demo]\ntransport='stdio'\ncommand='private-1'\n";
        std::fs::write(&paths.global_config, source).unwrap();
        let registrations = load_config(&paths).unwrap().mcp_servers;
        let mut frame = Vec::new();
        preview(
            &mut frame,
            &paths,
            &registrations,
            &BTreeMap::from([("demo".into(), Settled::Connected)]),
            None,
        )
        .unwrap();
        assert!(frame.is_empty());
        preview(&mut frame, &paths, &registrations, &BTreeMap::new(), None).unwrap();
        assert_eq!(
            String::from_utf8(frame).unwrap(),
            "Checking MCP servers (1 pending)\n… demo  pending\n"
        );
        for changed in [
            source.replace("private-1", "private-2"),
            "partial = [".into(),
        ] {
            std::fs::write(&paths.global_config, changed).unwrap();
            let mut frame = Vec::new();
            preview(&mut frame, &paths, &registrations, &BTreeMap::new(), None).unwrap();
            assert!(frame.is_empty());
        }
    }
}
