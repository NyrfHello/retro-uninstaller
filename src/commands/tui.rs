use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

use crate::commands::AppContext;
use crate::commands::tree::{looks_like_path, resolve_fs_path};
use crate::error::{Result, RetroError};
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
        return Err(RetroError::InvalidTarget(
            "--dry-run is not supported in interactive TUI mode; use `tree <target> --dry-run` or `purge <pkg> --dry-run`".into(),
        ));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(RetroError::Environment(
            "TUI mode requires an interactive terminal (TTY); use `retro-uninstaller tree <target> --ascii` or `retro-uninstaller --help`".into(),
        ));
    }

    let palette = *ctx.printer.palette();
    let (scan_root, initial_tab, initial_app) = match target {
        None => (std::env::current_dir()?, ViewTab::Files, None),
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
        Some(raw) if Path::new(raw).exists() => {
            (resolve_fs_path(raw, ctx.paths)?, ViewTab::Files, None)
        }
        Some(pkg_name) => (
            ctx.paths.home.clone(),
            ViewTab::Apps,
            Some(pkg_name.to_string()),
        ),
    };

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
