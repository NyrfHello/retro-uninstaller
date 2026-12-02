use std::io::{BufRead, Write};

use crate::backup;
use crate::commands::{AppContext, execute_removal_plan};
use crate::error::Result;
use crate::pkgmanager::{find_matching_packages, uninstall_via_manager};
use crate::safety::SafetyGuard;
use crate::scanner::{ScanQuery, scan_package_residuals};

pub fn execute<R: BufRead, W: Write>(
    pkg: &str,
    skip_native: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    let query_str = SafetyGuard::validate_package_query(pkg)?;

    ctx.printer
        .banner(&format!("RETRO-UNINSTALLER v{}", env!("CARGO_PKG_VERSION")))?;

    let installed = if skip_native {
        Vec::new()
    } else {
        find_matching_packages(query_str, ctx.runner, ctx.paths)
    };

    let target_desc = if installed.is_empty() {
        format!("{query_str} (Residual scan mode)")
    } else {
        let mgrs: Vec<&str> = installed.iter().map(|p| p.manager).collect();
        format!("{query_str} (Detected via {})", mgrs.join(", "))
    };
    ctx.printer.line(&format!("Target: {target_desc}"))?;
    ctx.printer.separator()?;

    ctx.printer.phase(1, "Native Uninstallation")?;
    if skip_native {
        ctx.printer
            .substep("Skipped native package manager uninstall (--skip-native)")?;
    } else if installed.is_empty() {
        ctx.printer
            .substep("No active native package found; scanning for leftover residuals.")?;
    } else {
        for pkg_entry in &installed {
            let action_desc = if !pkg_entry.uninstall_cmd.is_empty() {
                pkg_entry.uninstall_cmd.join(" ")
            } else {
                pkg_entry
                    .standalone_paths
                    .iter()
                    .map(|p| ctx.paths.display_path(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            };

            let confirm_native = if ctx.opts.dry_run || !ctx.should_confirm() {
                true
            } else {
                let palette = *ctx.printer.palette();
                crate::ui::prompt::ask_yes_no(
                    ctx.reader,
                    ctx.printer.writer_mut(),
                    &format!(
                        "Uninstall '{}' via {} ({action_desc})?",
                        pkg_entry.display_name, pkg_entry.manager
                    ),
                    true,
                    &palette,
                )?
            };
            if confirm_native {
                if !ctx.opts.dry_run
                    && !pkg_entry.standalone_paths.is_empty()
                    && ctx.should_backup()
                {
                    let archive = backup::create_backup(
                        &format!("{query_str}-standalone"),
                        &pkg_entry.standalone_paths,
                        ctx.paths,
                    )?;
                    ctx.printer.plus(&format!(
                        "Creating safety rollback point in {}",
                        ctx.paths.display_path(&archive)
                    ))?;
                }
                let status_msg =
                    uninstall_via_manager(pkg_entry, ctx.runner, ctx.guard, ctx.opts.dry_run)?;
                ctx.printer.substep(&format!("{status_msg} ... [DONE]"))?;
            } else {
                ctx.printer.substep(&format!(
                    "Skipped native uninstall for {} ({})",
                    pkg_entry.canonical_id, pkg_entry.manager
                ))?;
            }
        }
    }

    ctx.printer
        .phase(2, "Deep Scanning Residual Artifacts...")?;
    let scan_query = ScanQuery::from_packages(query_str, &installed);
    let scan_result =
        scan_package_residuals(&scan_query, ctx.paths, ctx.config, ctx.guard, ctx.opts.deep)?;

    if ctx.opts.verbose {
        for (path, reason) in &scan_result.skipped_protected {
            ctx.printer.substep(&format!(
                "[safelist] Skipped {} ({reason})",
                ctx.paths.display_path(path)
            ))?;
        }
    }

    execute_removal_plan(
        query_str,
        &scan_result.artifacts,
        &format!("No leftover residual files found for '{query_str}'."),
        ctx.should_backup(),
        ctx,
    )
}
