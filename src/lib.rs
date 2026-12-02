pub mod backup;
pub mod cli;
pub mod commands;
pub mod config;
pub mod disktree;
pub mod error;
pub mod paths;
pub mod pkgmanager;
pub mod safety;
pub mod scanner;
pub mod ui;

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
        paths.custom_config_file = Some(cfg_path.clone());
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
        Command::Purge { pkg, skip_native } => {
            commands::purge::execute(&pkg, skip_native, &mut ctx)
        }
        Command::Tree { target } => commands::tree::execute(&target, &mut ctx),
        Command::Scan { orphans } => commands::scan::execute(orphans, &mut ctx),
        Command::Clean { target } => commands::clean::execute(target.as_deref(), &mut ctx),
        Command::Restore { file } => commands::restore::execute(&file, &mut ctx),
        Command::Version => commands::version::execute(&mut ctx),
    }
}
