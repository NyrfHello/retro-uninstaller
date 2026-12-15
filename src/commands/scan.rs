use std::io::{BufRead, Write};

use crate::commands::{AppContext, print_artifact_table};
use crate::error::Result;
use crate::scanner::{ArtifactCategory, scan_system_health};

pub fn execute<R: BufRead, W: Write>(
    orphans_only: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    ctx.printer.banner("SMFL SYSTEM SCAN")?;
    ctx.printer.info(if orphans_only {
        "Scanning for orphaned residuals and unused package dependencies..."
    } else {
        "Scanning for orphaned residuals, broken .desktop files, and dead symlinks..."
    })?;

    let report = scan_system_health(ctx.paths, ctx.config, ctx.guard, ctx.runner, orphans_only)?;

    if !report.failed_managers.is_empty() {
        ctx.printer.warn(&format!(
            "Package manager query failed for: {} (orphan/Flatpak checks skipped for safety).",
            report.failed_managers.join(", ")
        ))?;
    }

    let mut combined = Vec::new();
    combined.extend(report.orphan_residuals);
    combined.extend(report.broken_desktops.clone());
    combined.extend(report.broken_systemd.clone());
    combined.extend(report.dead_symlinks);

    if combined.is_empty() && report.broken_mimeapps.is_empty() && report.manager_orphans.is_empty()
    {
        if report.failed_managers.is_empty() {
            ctx.printer
                .success("No orphaned residuals, broken launchers, or dead links found.")?;
        } else {
            ctx.printer.info(
                "No remaining broken launchers or dead links found (some orphan checks were skipped).",
            )?;
        }
        return Ok(());
    }

    if !combined.is_empty() {
        ctx.printer.warn(&format!(
            "Found {} filesystem residual/broken item(s):",
            combined.len()
        ))?;
        let _ = print_artifact_table(&combined, ctx)?;
        if !ctx.opts.verbose {
            for item in report
                .broken_desktops
                .iter()
                .chain(report.broken_systemd.iter())
            {
                if matches!(
                    item.category,
                    ArtifactCategory::Desktop | ArtifactCategory::Systemd
                ) {
                    ctx.printer.substep(&format!(
                        "{}: {}",
                        ctx.paths.display_path(&item.path),
                        item.reason
                    ))?;
                }
            }
        }
    }

    if !report.broken_mimeapps.is_empty() {
        ctx.printer.warn(&format!(
            "Found {} broken mimeapps.list handler line(s):",
            report.broken_mimeapps.len()
        ))?;
        for r in &report.broken_mimeapps {
            ctx.printer.substep(&format!(
                "{}:{} -> {}",
                ctx.paths.display_path(&r.path),
                r.line_number,
                r.line_preview
            ))?;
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
        "Tip: Run 'smfl purge <name>' or 'smfl tree <path>' to inspect and clean specific entries.",
    )?;
    Ok(())
}
