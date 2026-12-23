//! Standalone release maintenance. No workspace, provider, or configuration
//! is loaded when checking for an update or uninstalling the CLI.

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use clap::Args;
use serde::Serialize;

use super::{display, CliError, CLI_VERSION, EXIT_SUCCESS};

mod archive;
mod feed;
mod install;
pub(crate) mod interactive;

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UpgradeArgs {
    /// Signed version to install, with or without the leading v. Defaults to latest.
    #[arg(value_name = "VERSION", value_parser = feed::parse_version)]
    pub target: Option<String>,
    /// Verify the update without replacing the executable.
    #[arg(long, visible_alias = "dry-run")]
    pub check: bool,
    /// Permit an explicitly requested older signed release.
    #[arg(long, requires = "target")]
    pub allow_downgrade: bool,
    /// Print a machine-readable result.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UninstallArgs {
    /// Show the exact executable that would be removed.
    #[arg(long, conflicts_with = "force")]
    pub dry_run: bool,
    /// Skip the interactive confirmation.
    #[arg(long, short = 'f')]
    pub force: bool,
    /// Print a machine-readable result. Requires --dry-run or --force.
    #[arg(long)]
    pub json: bool,
}

#[derive(Serialize)]
struct Report<'a> {
    status: &'static str,
    current: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    executable: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    cleanup: Option<PathBuf>,
}

impl Report<'_> {
    fn print(&self, json: bool) -> Result<i32, CliError> {
        let mut out = io::stdout().lock();
        if json {
            writeln!(out, "{}", serde_json::to_string(self)?)?;
        } else {
            let path = self.executable.to_string_lossy();
            let path = display::label(&path);
            let target = self.target.unwrap_or(self.current);
            match self.status {
                "available" => writeln!(out, "Verified TruongCode CLI {target} for {path}. Run without --check to install.")?,
                "updated" => writeln!(out, "Updated {path} from {} to {target}.", self.current)?,
                "would_remove" => writeln!(out, "Would remove only {path}. Sessions, settings and the desktop app will stay in place.")?,
                "removed" => writeln!(out, "Removed {path}. Sessions, settings and the desktop app are unchanged.")?,
                "cancelled" => writeln!(out, "Cancelled. No files were removed.")?,
                _ => writeln!(out, "TruongCode CLI {} is already up to date.", self.current)?,
            }
            if let Some(old) = &self.cleanup {
                writeln!(
                    out,
                    "After this process exits, remove the previous binary at {}.",
                    display::label(&old.to_string_lossy())
                )?;
            }
        }
        Ok(EXIT_SUCCESS)
    }
}

pub(super) async fn upgrade(args: UpgradeArgs) -> Result<i32, CliError> {
    let platform = archive::Platform::current()?;
    let mut report = Report {
        status: "current",
        current: CLI_VERSION,
        target: None,
        executable: std::env::current_exe()?,
        cleanup: None,
    };
    let current = feed::version_numbers(CLI_VERSION)?;
    if let Some(requested) = &args.target {
        let target = feed::version_numbers(requested)?;
        if target == current {
            report.target = Some(requested);
            return report.print(args.json);
        }
        if target < current && !args.allow_downgrade {
            return Err(CliError::Message(
                "An older release requires an explicit version and --allow-downgrade.".into(),
            ));
        }
    }
    let installed = if args.check {
        None
    } else {
        install::require_release()?;
        Some(install::Installed::lock(&report.executable)?)
    };
    let release = feed::fetch(args.target.as_deref(), platform).await?;
    let target = feed::version_numbers(&release.version)?;
    report.target = Some(&release.version);
    if target == current || (target < current && !args.allow_downgrade) {
        return report.print(args.json);
    }

    // The server's URL and version are assertions, never authority to install.
    // Verify the signed bytes and exact member even for a read-only check.
    let archive = release.download().await?;
    let binary = archive::extract(platform, &archive)?;
    if let Some(installed) = installed {
        report.cleanup = installed.replace(&binary)?;
        report.status = "updated";
    } else {
        report.status = "available";
    }
    report.print(args.json)
}

pub(super) fn uninstall(args: UninstallArgs) -> Result<i32, CliError> {
    let mut report = Report {
        status: "would_remove",
        current: CLI_VERSION,
        target: None,
        executable: std::env::current_exe()?,
        cleanup: None,
    };
    if args.dry_run {
        return report.print(args.json);
    }
    install::require_release()?;
    if !args.force {
        if args.json || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CliError::Message(
                "Use --dry-run to see the path or --force to uninstall the standalone CLI.".into(),
            ));
        }
        eprint!(
            "Remove only {}? [y/N] ",
            display::label(&report.executable.to_string_lossy())
        );
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            report.status = "cancelled";
            return report.print(false);
        }
    }
    report.cleanup = install::Installed::lock(&report.executable)?.remove()?;
    report.status = "removed";
    report.print(args.json)
}
