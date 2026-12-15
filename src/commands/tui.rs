use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::commands::AppContext;
use crate::commands::tree::{looks_like_path, resolve_fs_path};
use crate::error::{Result, SmflError};
use crate::pkgmanager::find_matching_packages;
use crate::safety::SafetyGuard;
use crate::scanner::{ScanQuery, scan_package_residuals};
use crate::ui::tui;
use crate::ui::tui::model::ViewTab;

pub fn execute<R: BufRead, W: Write>(
    target: Option<&str>,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    execute_with_hint(target, false, ctx)
}

pub fn execute_with_hint<R: BufRead, W: Write>(
    target: Option<&str>,
    prefer_package: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if ctx.opts.dry_run {
        return Err(SmflError::InvalidTarget(
            "--dry-run is not supported in interactive TUI mode; use `tree <target> --dry-run` or `purge <pkg> --dry-run`".into(),
        ));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(SmflError::Environment(
            "TUI mode requires an interactive terminal (TTY); use `smfl tree <target> --ascii` or `smfl --help`".into(),
        ));
    }

    let palette = *ctx.printer.palette();
    let (scan_root, initial_tab, initial_app) = resolve_launch_target(target, prefer_package, ctx)?;

    tui::run_tui(
        scan_root,
        initial_tab,
        initial_app,
        ctx.should_backup(),
        ctx.opts.deep,
        ctx.paths,
        ctx.config,
        ctx.guard,
        palette,
    )
}

fn resolve_launch_target<R: BufRead, W: Write>(
    target: Option<&str>,
    prefer_package: bool,
    ctx: &AppContext<'_, R, W>,
) -> Result<(PathBuf, ViewTab, Option<String>)> {
    Ok(match target {
        None => (
            std::env::current_dir().unwrap_or_else(|_| ctx.paths.home.clone()),
            ViewTab::Apps,
            None,
        ),
        Some(raw) if looks_like_path(raw) => {
            (resolve_fs_path(raw, ctx.paths)?, ViewTab::Files, None)
        }
        Some(raw) if prefer_package => {
            let query_str = SafetyGuard::validate_package_query(raw)?;
            let installed = find_matching_packages(query_str, ctx.runner, ctx.paths);
            let scan_query = ScanQuery::from_packages(query_str, &installed);
            let scan = scan_package_residuals(
                &scan_query,
                ctx.paths,
                ctx.config,
                ctx.guard,
                ctx.opts.deep,
            )?;
            if !installed.is_empty() || !scan.artifacts.is_empty() || !Path::new(raw).exists() {
                (
                    ctx.paths.home.clone(),
                    ViewTab::Apps,
                    Some(query_str.to_string()),
                )
            } else {
                (resolve_fs_path(raw, ctx.paths)?, ViewTab::Files, None)
            }
        }
        Some(raw) if std::fs::symlink_metadata(raw).is_ok() => {
            (resolve_fs_path(raw, ctx.paths)?, ViewTab::Files, None)
        }
        Some(pkg_name) => {
            let query_str = SafetyGuard::validate_package_query(pkg_name)?;
            (
                ctx.paths.home.clone(),
                ViewTab::Apps,
                Some(query_str.to_string()),
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::GlobalOpts;
    use crate::config::{Config, ThemeName};
    use crate::paths::SystemPaths;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use crate::ui::output::Printer;
    use crate::ui::theme::Palette;
    use std::io::Cursor;
    use tempfile::TempDir;

    struct DummyRunner;
    impl CommandRunner for DummyRunner {
        fn is_available(&self, _p: &str) -> bool {
            false
        }
        fn run(&self, _p: &str, _a: &[&str]) -> Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn default_launch_opens_apps_tab_while_explicit_path_opens_files_tab() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        let opts = GlobalOpts::default();
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        let ctx = AppContext {
            paths: &paths,
            config: &cfg,
            opts: &opts,
            guard: &guard,
            runner: &DummyRunner,
            printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
            reader: &mut input,
        };

        let (_, tab, app) = resolve_launch_target(None, false, &ctx).unwrap();
        assert_eq!(tab, ViewTab::Apps);
        assert!(app.is_none());

        let (root, tab, app) = resolve_launch_target(Some("~"), false, &ctx).unwrap();
        assert_eq!(tab, ViewTab::Files);
        assert_eq!(root, paths.home);
        assert!(app.is_none());

        assert!(resolve_launch_target(Some("-rf"), false, &ctx).is_err());
        assert!(resolve_launch_target(Some("foo*"), false, &ctx).is_err());
    }
}
