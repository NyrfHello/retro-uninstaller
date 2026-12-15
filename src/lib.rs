pub mod backup;
pub mod cli;
pub mod commands;
pub mod config;
pub mod disktree;
pub mod error;
pub mod paths;
pub mod pkgmanager;
pub mod process;
pub mod safety;
pub mod scanner;
pub mod trash;
pub mod ui;
pub mod update;

use std::io::{BufRead, IsTerminal, Write};

use crate::cli::{Cli, Command};
use crate::commands::AppContext;
use crate::config::Config;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, RealCommandRunner};
use crate::safety::SafetyGuard;
use crate::ui::output::Printer;
use crate::ui::theme::Palette;

pub fn run(cli: Cli) -> Result<()> {
    let mut paths = SystemPaths::from_env()?;
    if let Some(ref cfg_path) = cli.opts.config {
        let raw_lossy = cfg_path.to_string_lossy();
        if raw_lossy.trim().is_empty() || raw_lossy.contains('\0') {
            return Err(crate::error::SmflError::InvalidTarget(
                "config path cannot be empty or contain NUL".into(),
            ));
        }
        let expanded = if let Some(s) = cfg_path.to_str() {
            paths.expand_tilde(s)
        } else {
            cfg_path.clone()
        };
        let abs = if expanded.is_absolute() {
            expanded
        } else {
            std::env::current_dir()?.join(expanded)
        };
        let norm = crate::safety::normalize_lexical(&abs).ok_or_else(|| {
            crate::error::SmflError::InvalidTarget(format!(
                "invalid config path: {}",
                cfg_path.display()
            ))
        })?;
        paths.custom_config_file = Some(norm);
    }
    let config = Config::load(&paths)?;
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
        || !std::io::stdout().is_terminal();
    let palette = Palette::resolve(
        cli.opts.color.map(Into::into),
        config.general.theme,
        no_color,
    );
    let guard = SafetyGuard::new(&paths, &config);
    let runner = RealCommandRunner::from_paths(&paths);

    // Avoid holding stdin/stdout locks across full-screen TUI mode
    let launches_tui = match &cli.command {
        None | Some(Command::Tui { .. }) => true,
        Some(Command::Tree { ascii, .. }) => {
            !*ascii
                && !cli.opts.dry_run
                && !cli.opts.yes
                && std::io::stdin().is_terminal()
                && std::io::stdout().is_terminal()
        }
        _ => false,
    };
    if launches_tui {
        let mut empty_in = std::io::empty();
        let mut sink_out = std::io::sink();
        return run_with_io(
            cli,
            &paths,
            &config,
            &guard,
            &runner,
            palette,
            &mut empty_in,
            &mut sink_out,
        );
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let writer = stdout.lock();

    run_with_io(
        cli,
        &paths,
        &config,
        &guard,
        &runner,
        palette,
        &mut reader,
        writer,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_with_io<R: BufRead, W: Write>(
    cli: Cli,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    palette: Palette,
    reader: &mut R,
    writer: W,
) -> Result<()> {
    let mut ctx = AppContext {
        paths,
        config,
        opts: &cli.opts,
        guard,
        runner,
        printer: Printer::new(writer, palette),
        reader,
    };

    match cli.command {
        None => commands::tui::execute(None, &mut ctx),
        Some(Command::Tui { target }) => commands::tui::execute(target.as_deref(), &mut ctx),
        Some(Command::Purge { pkg, skip_native }) => {
            commands::purge::execute(&pkg, skip_native, &mut ctx)
        }
        Some(Command::Tree { target, ascii }) => commands::tree::execute(&target, ascii, &mut ctx),
        Some(Command::Scan { orphans }) => commands::scan::execute(orphans, &mut ctx),
        Some(Command::Clean { target }) => commands::clean::execute(target.as_deref(), &mut ctx),
        Some(Command::Restore { file, list }) => {
            commands::restore::execute(file.as_deref(), list, &mut ctx)
        }
        Some(Command::Backups { action }) => backup::execute_backups_cmd(action, &mut ctx),
        Some(Command::Version) => commands::version::execute(&mut ctx),
    }
}
