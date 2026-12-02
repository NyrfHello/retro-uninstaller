use std::io::{BufRead, Write};

use crate::commands::{AppContext, print_artifact_table};
use crate::error::Result;
use crate::scanner::{ArtifactCategory, scan_system_health};

pub fn execute<R: BufRead, W: Write>(
    orphans_only: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    ctx.printer.banner("RETRO-UNINSTALLER SYSTEM SCAN")?;
    ctx.printer.info(if orphans_only {
        "Scanning for orphaned residuals and unused package dependencies..."
    } else {
        "Scanning for orphaned residuals, broken .desktop files, and dead symlinks..."
    })?;

    let report = scan_system_health(ctx.paths, ctx.config, ctx.guard, ctx.runner, orphans_only)?;

    let mut combined = Vec::new();
    combined.extend(report.orphan_residuals);
    combined.extend(report.broken_desktops.clone());
    combined.extend(report.dead_symlinks);

    if combined.is_empty() && report.manager_orphans.is_empty() {
        ctx.printer
            .success("No orphaned residuals, broken launchers, or dead links found.")?;
        return Ok(());
    }

    if !combined.is_empty() {
        ctx.printer.warn(&format!(
            "Found {} filesystem residual/broken item(s):",
            combined.len()
        ))?;
        let _ = print_artifact_table(&combined, ctx)?;
        if !ctx.opts.verbose && !report.broken_desktops.is_empty() {
            for item in &report.broken_desktops {
                if item.category == ArtifactCategory::Desktop {
                    ctx.printer.substep(&format!(
                        "{}: {}",
                        ctx.paths.display_path(&item.path),
                        item.reason
                    ))?;
                }
            }
        }
    }

    if !report.manager_orphans.is_empty() {
        ctx.printer.warn(&format!(
            "Found {} orphaned dependency package(s):",
            report.manager_orphans.len()
        ))?;
        for (mgr, pkg) in &report.manager_orphans {
            ctx.printer.substep(&format!("[{mgr}] {pkg}"))?;
        }
    }

    ctx.printer.info(
        "Tip: Run 'retro-uninstaller purge <name>' or 'retro-uninstaller tree <path>' to inspect and clean specific entries.",
    )?;
    Ok(())
}
