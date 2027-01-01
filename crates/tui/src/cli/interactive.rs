//! Interactive startup uses the same session validation as headless turns.
//! Never create a temporary conversation when opening or forking an existing one.

mod piped;
pub(super) use piped::with_backup_input;

use std::future::Future;
use std::io::{self, IsTerminal};
use std::path::PathBuf;

use super::LaunchSession;
use clap::Args;

use super::{
    display, latest_continuation, launch_repository, logging, model, normalize_path,
    resolve_continued_session, review_launch_agent, runtime, select_session, tui, CliError,
    CliMode, ConfigError, ConfigLoader, Continuation, LaunchDisplay, LaunchNotice, LogLevel,
    Runtime, TuiOptions,
};

/// Options accepted by both the root command and the explicit TUI subcommand.
#[derive(Debug, Default, Clone, PartialEq, Eq, Args)]
#[command(group(clap::ArgGroup::new("resume_source").args(["session", "resume"])))]
pub struct InteractiveArgs {
    /// Monochrome for this launch. Keep focus, selection and warning cues.
    #[arg(
        long,
        visible_alias = "no-color",
        alias = "monochrome",
        conflicts_with = "color"
    )]
    pub mono: bool,
    /// Use Kitty graphics for staged still images in a private Kitty terminal.
    /// Follows Image previews for prompt thumbnails. Falls back to text cells
    /// in monochrome, scrollback mode and terminal multiplexers.
    #[arg(long)]
    pub kitty_graphics: bool,
    /// Use a wider prompt cursor for terminals that draw emoji components
    /// separately, such as a hand and its skin tone. Applies to this launch.
    #[arg(long)]
    pub wide_emoji: bool,
    /// Measure emoji width on the private terminal for this launch.
    /// Waits up to two seconds for the cursor. Skips pipes and scrollback.
    #[arg(long, conflicts_with = "wide_emoji")]
    pub detect_emoji_width: bool,
    /// Compare each chat's tracked cost with a local USD target in the sidebar
    /// and /usage. Advisory only. Supports up to six decimal places.
    #[arg(long, value_name = "USD")]
    pub cost_target: Option<super::stats::CostTarget>,
    /// Compare tracked tokens with a positive advisory target per chat.
    /// Mini shows usage in the displayed history only. Neither target stops a turn.
    #[arg(long, value_name="TOKENS", value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
    pub token_target: Option<u64>,
    /// Override saved terminal colors. Auto follows NO_COLOR and COLORFGBG. Bare --color forces dark Copper Tide.
    #[arg(long, value_enum, num_args=0..=1, require_equals=true, default_missing_value="always", value_name="WHEN")]
    pub color: Option<tui::theme::ColorMode>,
    /// Existing project directory. Defaults to the current working directory.
    #[arg(value_parser = directory)]
    pub directory: Option<PathBuf>,
    /// Open the latest unarchived top-level session, or an unsent draft if none exists.
    ///
    /// If there is no active chat, the draft skips default_agent and waits for your input.
    #[arg(short = 'c', long = "continue")]
    pub resume: bool,
    /// Show a command to reopen the starting chat after confirming quit.
    ///
    /// The title and session ID may remain in terminal history. Applies
    /// to a saved chat or your first new conversation after a reply.
    /// Prompt-derived names are replaced with "New session" for new chats.
    /// Run the command from the same project directory.
    #[arg(long)]
    pub resume_hint: bool,
    /// Include a reviewed chat name in this terminal's window title.
    ///
    /// Requires Terminal title in Settings. Other apps can see window titles.
    /// Only the starting chat on a private screen is eligible for this launch.
    #[arg(long)]
    pub show_chat_title: bool,
    /// Open a session by UUID or local name in this workspace.
    ///
    /// Include --prompt to start a chat with an unused name such as ses_review.
    #[arg(short = 's', long, value_name = "UUID|ses_NAME")]
    pub session: Option<LaunchSession>,
    /// Copy the selected conversation before opening it.
    /// With --continue and --prompt, a missing source leaves the prompt
    /// unsent for review before starting a fresh chat.
    #[arg(long, requires = "resume_source")]
    pub fork: bool,
    /// Send a prompt once when the terminal is ready, then stay interactive.
    #[arg(short = 'p', long, value_name = "TEXT", value_parser = prompt)]
    pub prompt: Option<String>,
    /// Catalog ID or provider/model, optionally with a #reasoning variant.
    ///
    /// A new interactive chat can review a missing ID before starting.
    /// A custom agent's configured model takes priority for its turns when available.
    #[arg(short = 'm', long, value_name = "ID")]
    pub model: Option<String>,
    /// Select build, read-only plan or a custom primary.
    #[arg(long, value_name = "NAME", long_help = super::PRIMARY_HELP)]
    pub agent: Option<String>,
    /// Choose build or read-only plan for this chat.
    #[arg(long, value_enum, long_help = super::LAUNCH_MODE_HELP)]
    pub mode: Option<CliMode>,
}

/// Use the compact terminal layout and limit visible history on open.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(
    after_help = "With terminal output, Mini reads redirected UTF-8 text (up to 1 MiB) as the first prompt, followed by --prompt on a new line. Further input comes from the terminal."
)]
pub struct MiniArgs {
    #[command(flatten)]
    pub interactive: InteractiveArgs,
    /// Replay recent messages even if the saved Mini history is hidden.
    #[arg(long, conflicts_with = "no_replay")]
    pub replay: bool,
    /// Hide prior messages without changing the model's conversation.
    #[arg(long)]
    pub no_replay: bool,
    /// Keep assistant replies from this chat in the terminal's scrollback.
    ///
    /// Terminal history can outlive the app and replies can contain sensitive
    /// information. Only the starting chat uses this
    /// view. Prompts and tool contents stay in the compact full-screen view.
    /// Type to edit there, or press F12 to switch views. Small terminals
    /// use full screen automatically. Combine with --no-replay for new replies only.
    #[arg(long, conflicts_with = "resume_hint")]
    pub scrollback: bool,
    /// Print a Mini header and, on confirmed quit, a resume command.
    ///
    /// Requires --scrollback. A reviewed chat title and ID can remain in
    /// terminal history. Hidden or incomplete history gets a plain header.
    #[arg(long, requires = "scrollback")]
    pub splash: bool,
    /// Wait for final answers and hide tool steps. F12 reviews the transcript.
    ///
    /// This view keeps approvals, failures and explicit usage settings visible.
    /// It does not enable terminal scrollback or change saved display settings.
    #[arg(long)]
    pub quiet: bool,
    /// Restore normal Mini replies for this launch if Quiet is saved.
    #[arg(long, conflicts_with = "quiet")]
    pub show_steps: bool,
    /// Display N recent messages, overriding the saved Mini limit (default 200).
    #[arg(long, value_name = "N")]
    pub replay_limit: Option<std::num::NonZeroUsize>,
}

pub(super) fn directory(raw: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw);
    if !path.is_dir() {
        return Err("expected a subcommand or an existing directory".into());
    }
    runtime::canonicalize_workspace(&path).map_err(|error| error.to_string())
}

fn prompt(raw: &str) -> Result<String, String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() || display::prose(&normalized) != normalized {
        return Err("expected nonempty prompt text without terminal control codes".into());
    }
    Ok(normalized)
}

pub(super) async fn launch(
    args: InteractiveArgs,
    auto: bool,
    log_level: Option<LogLevel>,
) -> Result<i32, CliError> {
    launch_with_layout(args, None, auto, log_level).await
}

#[derive(Clone, Copy)]
struct MiniLayout {
    replay: Option<usize>,
    enable_replay: bool,
    scrollback: bool,
    splash: bool,
    quiet: Option<bool>,
}

impl From<&MiniArgs> for MiniLayout {
    fn from(args: &MiniArgs) -> Self {
        Self {
            replay: if args.no_replay {
                Some(0)
            } else {
                args.replay_limit.map(std::num::NonZeroUsize::get)
            },
            enable_replay: args.replay,
            scrollback: args.scrollback,
            splash: args.splash,
            quiet: (args.quiet || args.show_steps).then_some(args.quiet),
        }
    }
}

impl MiniLayout {
    fn replay_limit(self, saved: usize) -> usize {
        self.replay.unwrap_or(if self.enable_replay && saved == 0 {
            tui::DEFAULT_MINI_REPLAY
        } else {
            saved
        })
    }
}

impl InteractiveArgs {
    pub(super) fn defer_logging(&self, level: Option<LogLevel>) -> bool {
        self.agent.is_some() || level.is_none()
    }
}

impl MiniArgs {
    /// Visible history count after applying this launch's overrides.
    pub fn effective_replay_limit(&self, saved: Option<usize>) -> usize {
        MiniLayout::from(self).replay_limit(saved.unwrap_or(tui::DEFAULT_MINI_REPLAY))
    }
}

pub(super) async fn launch_mini(
    args: MiniArgs,
    log_level: Option<LogLevel>,
) -> Result<i32, CliError> {
    let layout = MiniLayout::from(&args);
    launch_with_layout(args.interactive, Some(layout), false, log_level).await
}

enum Start<F> {
    Exit(i32),
    Ready(F),
}

// Construct the setup future outside the poll path. In a Windows debug
// build its poll frame alone can take around 400 KiB. Return from it before
// driving the UI, so key handling never shares the stack with setup.
fn launch_with_layout(
    args: InteractiveArgs,
    mini: Option<MiniLayout>,
    auto: bool,
    log_level: Option<LogLevel>,
) -> impl Future<Output = Result<i32, CliError>> {
    let preparing = Box::pin(prepare(args, mini, auto, log_level));
    async move {
        match preparing.await? {
            Start::Exit(code) => Ok(code),
            Start::Ready(session) => session.await,
        }
    }
}

async fn prepare(
    mut args: InteractiveArgs,
    mini: Option<MiniLayout>,
    auto: bool,
    log_level: Option<LogLevel>,
) -> Result<Start<impl Future<Output = Result<i32, CliError>>>, CliError> {
    args.mode = CliMode::requested(args.mode, args.agent.as_deref())?;
    // Reject conflicting flags before waiting for or consuming Mini input.
    // Read before setup and keep the keyboard guard through terminal restore.
    let (keys, piped_bytes) =
        if mini.is_some() && io::stdout().is_terminal() && !io::stdin().is_terminal() {
            let (keys, prompt, bytes) = piped::take(args.prompt.take())?;
            args.prompt = prompt;
            (Some(keys), bytes)
        } else {
            (None, 0)
        };
    let deferred_log = args.defer_logging(log_level);
    let root = match args.directory {
        Some(dir) => dir,
        None => runtime::current_workspace_root()?,
    };
    let paths = runtime::config_paths(&root)?;
    let repository = launch_repository(
        &paths,
        args.agent.is_some(),
        args.session.is_some() || args.resume,
    )?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let workspace = normalize_path(&root);
    // Mini can temporarily replace redirected stdin with a keyboard.
    // Only a real interactive --prompt can recover a missing fork source.
    let allow_draft = interactive
        && args.resume
        && args.session.is_none()
        && (!args.fork || keys.is_none() && args.prompt.is_some());
    let existing = if allow_draft {
        latest_continuation(repository.as_ref(), &workspace).map(|latest| match latest {
            Continuation::Found(row) => Some(row),
            Continuation::Archived | Continuation::Empty => None,
        })
    } else {
        resolve_continued_session(
            repository.as_ref(),
            &workspace,
            args.session.as_ref(),
            args.resume,
            args.fork,
            args.prompt.is_some(),
        )
    }?;
    let review_draft = allow_draft && existing.is_none();
    if !interactive {
        return Err(CliError::Message(
            "The interactive UI requires a terminal. Use opencode-rs run for scripts.".into(),
        ));
    }
    tui::terminal::install_panic_hook();
    // Agent, model, setup and runtime all use this same snapshot.
    let loaded = ConfigLoader::new(paths).load()?;
    let (mode, agent) = super::launch_primary(
        &loaded,
        existing.as_ref(),
        args.mode,
        args.agent.as_deref(),
        !args.resume,
    )?;
    let requested_agent = agent.as_deref();
    let mut options = TuiOptions::new(root)
        .with_paths(loaded.paths.clone())
        .with_mode(mode);
    options.colors.choice = if args.mono {
        Some(tui::theme::ColorMode::Never)
    } else {
        args.color
    };
    if let Some(layout) = mini {
        let (saved, quiet) = tui::mini_defaults(&loaded.paths.data_dir, layout.scrollback);
        options.mini_replay = Some(layout.replay_limit(saved));
        options.mini_quiet = layout.quiet.unwrap_or(quiet);
        // Saving a display choice can never opt into terminal retention.
        options.mini_scrollback = layout.scrollback;
        options.mini_splash = layout.scrollback && layout.splash;
    }
    options.wide_emoji = args.wide_emoji.then_some(true);
    options.show_chat_title =
        args.show_chat_title && interactive && keys.is_none() && !options.mini_scrollback;
    options.targets.cost = args.cost_target;
    options.targets.tokens = args.token_target;
    options.kitty_graphics =
        args.kitty_graphics && !options.mini_scrollback && tui::terminal::graphics::supported();
    options.resume_hint = args.resume_hint
        && interactive
        && !options.mini_scrollback
        && (existing.is_some() || !review_draft && keys.is_none())
        && !args.fork;
    options.auto_approve = auto;
    let mut runtime_options = options.runtime_options();
    if let Some(repository) = repository {
        runtime_options = runtime_options.with_repository(repository);
    }
    let mut missing_model = false;
    let mut review_model = false;
    let (id, variant) = if let Some(model) = &args.model {
        match model::resolve(&loaded.catalog, model) {
            Ok((id, variant)) => (Some(id), variant),
            // A fresh blank chat has no outstanding request or owner. Send
            // the user to the private picker *before* opening runtime services.
            // Preserve strict errors for scripted or session-bound launches.
            Err(CliError::Config(ConfigError::UnknownModel { .. }))
                if !auto
                    && existing.is_none()
                    && !args.resume
                    && args.session.is_none()
                    && !args.fork
                    && requested_agent.is_none()
                    && args.prompt.is_none()
                    && piped_bytes == 0
                    && !model.contains('#') =>
            {
                review_model = true;
                (None, None)
            }
            Err(error) => return Err(error),
        }
    } else {
        let mut id = None;
        if let Some(session) = existing.as_ref() {
            match loaded.resolve_model(&session.model_id) {
                Ok(found) => id = Some(found.model.id.clone()),
                Err(ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. }) => {
                    missing_model = true;
                }
                Err(error) => return Err(error.into()),
            }
        }
        if id.is_none() {
            id = match loaded.resolve_mode_model(mode) {
                Ok(found) => Some(found.model.id.clone()),
                Err(ConfigError::NoModelConfigured { .. }) if existing.is_none() => None,
                Err(error) => return Err(error.into()),
            };
        }
        (id, None)
    };
    if requested_agent.is_some() {
        if let Some(id) = id.as_deref() {
            loaded.resolve_model(id)?;
        }
    }
    let reviewed_agent = review_launch_agent(
        &loaded,
        runtime_options.repository.as_ref(),
        existing.as_ref(),
        requested_agent,
        args.session.is_some(),
    )?;
    if deferred_log && log_level.is_some() {
        logging::init(log_level);
    }
    if args.agent.is_some() && args.session.is_none() && !args.resume {
        // A fresh explicit agent skipped the earlier history check.
        // Refuse an unsafe store before offering setup or starting MCP.
        runtime_options.repository = super::session::existing_repository(&loaded.paths)?;
    }
    let launch = tui::onboarding::Launch {
        colors: options.colors,
        review_model,
        alternatives: existing.is_none()
            && (args.model.is_none() || review_model)
            && args.prompt.is_none()
            && requested_agent.is_none(),
        automatic: auto,
        prompt: args.prompt.is_some() && !review_draft,
    };
    let Some(mut ready) = Box::pin(tui::onboarding::prepare(&loaded, id, launch)).await? else {
        return Ok(Start::Exit(runtime::EXIT_CANCELLED));
    };
    if log_level.is_none() {
        logging::init(None);
    }
    // Offer an unsent editor only on an ordinary new chat. Never queue
    // keys for a saved chat, a setup form or an automatic launch prompt.
    let compose = ready.terminal.is_none()
        && args.prompt.is_none()
        && requested_agent.is_none()
        && !args.resume
        && args.session.is_none()
        && !args.fork
        && !options.mini_scrollback
        && loaded.config.enabled_mcp_servers().next().is_some();
    let measure =
        args.detect_emoji_width && interactive && keys.is_none() && !options.mini_scrollback;
    let mut review = (review_draft || ready.terminal.is_some() || measure)
        .then(|| tui::continue_draft::Review::listen(review_draft && args.fork, &mut ready))
        .transpose()?;
    // Ask once on the alternate screen before starting the foreground
    // input reader, including the optional editor during MCP startup.
    if measure {
        let pair = tui::terminal::ensure_terminal(&mut ready.terminal)?;
        let measured = tui::terminal::emoji::measure(&mut pair.1);
        // A hangup may coincide with a position reply or an I/O error.
        // Restore the screen while the same listener still owns it.
        if let Some(code) = review.as_ref().and_then(|guard| guard.interrupted()) {
            drop(ready.terminal);
            return Ok(Start::Exit(code));
        }
        options.wide_emoji = measured?;
    }
    let runtime_options = runtime_options.with_model(ready.model);
    let mut startup = None;
    let mut draft = None;
    let mut runtime = if let Some(review) = review.as_ref().filter(|_| !compose) {
        // Review the actual route and literal prompt before starting local
        // services or creating a history store for the new destination.
        let changed = || CliError::Message("The workspace changed. No message was sent.".into());
        let owner = crate::worktrees::WorkspaceDirectory::open(&options.workspace_root)
            .map_err(|_| changed())?;
        let commands =
            review_draft.then(|| tui::completions::collect_tui_commands(&loaded.commands));
        let prepared = runtime::PreparedRuntime::new(runtime_options, loaded)?;
        if let Some(commands) = commands {
            let pair = tui::terminal::ensure_terminal(&mut ready.terminal)?;
            let Some(approved) = Box::pin(review.read(
                &mut pair.1,
                &options,
                prepared.primary_models(),
                reviewed_agent.selected.as_deref(),
                commands,
                args.prompt.as_deref(),
            ))
            .await?
            else {
                drop(ready.terminal);
                return Ok(Start::Exit(review.interrupted().unwrap_or_default()));
            };
            draft = Some(approved);
        }
        if !owner.is_current() {
            return Err(changed());
        }
        let Some(runtime) = Box::pin(review.start(prepared)).await? else {
            drop(ready.terminal);
            return Ok(Start::Exit(review.interrupted().unwrap_or_default()));
        };
        if !owner.is_current() || review.interrupted().is_some() {
            drop(ready.terminal);
            runtime.shutdown().await;
            return review.interrupted().map(Start::Exit).ok_or_else(changed);
        }
        runtime
    } else {
        let building = Runtime::build_loaded(runtime_options, loaded);
        if compose {
            let mut draft = tui::connect_draft::Draft::new(&options, review.take())?;
            let pair = tui::terminal::ensure_terminal(&mut ready.terminal)?;
            let Some(runtime) = Box::pin(draft.wait(&mut pair.1, building)).await? else {
                drop(ready.terminal);
                return Ok(Start::Exit(draft.exit_code()));
            };
            startup = Some(draft);
            runtime
        } else {
            building.await?
        }
    };
    let mut notices = Vec::new();
    let mut display = LaunchDisplay::new(&runtime.loaded.paths, |notice| notices.push(notice));
    if let Some(session) = existing.as_ref().filter(|_| missing_model) {
        display.report(LaunchNotice::Warning(format!(
            "The saved model {} is no longer available. Using the configured mode model.",
            display.name(&session.model_id)
        )));
    }
    let selected = select_session(
        &runtime,
        existing,
        mode,
        requested_agent,
        &reviewed_agent,
        args.fork && draft.is_none(),
        &mut display,
    );
    let (session, agent) = match selected {
        Ok(row) => row,
        Err(error) => {
            runtime.shutdown().await;
            return Err(error);
        }
    };
    let variant_defaults = model::apply_launch_variant(
        &mut runtime,
        agent.as_deref(),
        args.model.as_deref(),
        variant,
        &mut display,
    );
    drop(display);
    let (guard, terminal) = match ready
        .terminal
        .map_or_else(tui::terminal::enter_terminal, Ok)
    {
        Ok(pair) => pair,
        Err(error) => {
            runtime.shutdown().await;
            return Err(error.into());
        }
    };
    if let Some(code) = review.as_ref().and_then(|guard| guard.interrupted()) {
        drop(guard);
        runtime.shutdown().await;
        return Ok(Start::Exit(code));
    }
    let mut host = tui::app::Host::open_launch(
        runtime,
        options,
        session,
        agent,
        args.session.as_ref().and_then(LaunchSession::name),
    )?;
    for notice in notices {
        use tui::state::NoticeKind;
        match notice {
            LaunchNotice::Warning(message) => host.launch_notice(NoticeKind::Warning, message),
            LaunchNotice::Forked { .. } => host.launch_notice(
                NoticeKind::Info,
                "Fork created. This chat has its own history.",
            ),
        }
    }
    if let Some((effort, config)) = variant_defaults {
        host.remember_launch_variant(effort, config);
    }
    // Host::open can perform local I/O. Recheck a terminal exit before
    // dispatch and keep the very same listener through host shutdown.
    if review
        .as_ref()
        .is_none_or(|guard| guard.interrupted().is_none())
    {
        if let Some(draft) = draft {
            if args.fork || piped_bytes > 0 {
                // A missing fork can only start a chat with literal text. An
                // edited pipe also loses its original launch argument offsets.
                let text = draft.text();
                let occupied = if !args.fork && args.prompt.as_deref() == Some(&text) {
                    piped_bytes
                } else {
                    text.len()
                };
                Box::pin(host.submit_piped(text, occupied)).await;
            } else {
                Box::pin(host.submit_reviewed(draft)).await;
            }
        } else if let Some(text) = args.prompt {
            if piped_bytes > 0 {
                Box::pin(host.submit_piped(text, piped_bytes)).await;
            } else {
                Box::pin(host.submit_initial(&text)).await;
            }
        }
    }
    let startup = review
        .map(tui::app::Startup::Reviewed)
        .or_else(|| startup.map(tui::app::Startup::Connecting));
    let session = Box::pin(host.run_after_connect(terminal, startup));
    // Keep the original console reader alive through terminal restoration,
    // including cancellation and early errors from the session.
    Ok(Start::Ready(async move {
        let result = session.await;
        drop(guard);
        let (code, hint) = result?;
        if let Some(hint) = hint {
            hint.print();
        }
        drop(keys);
        Ok(code)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_launch_keeps_setup_and_host_out_of_the_command_future() {
        let mini = MiniLayout {
            replay: None,
            enable_replay: false,
            scrollback: true,
            splash: false,
            quiet: None,
        };
        for layout in [None, Some(mini)] {
            let future = launch_with_layout(InteractiveArgs::default(), layout, false, None);
            let bytes = std::mem::size_of_val(&future);
            assert!(bytes < 4096, "terminal launch retains {bytes} bytes");
        }
    }
}
