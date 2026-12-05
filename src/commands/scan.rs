use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::commands::AppContext;
use crate::disktree::size::format_bytes;
use crate::error::{Result, RetroError};
use crate::pkgmanager::uninstall_orphan_package;
use crate::scanner::health::{
    HealthItem, HealthKind, HealthTarget, collect_health_items, sweep_filesystem_items,
    sweep_orphan_packages,
};
use crate::ui::prompt::{ConfirmSelection, ask_purge_confirmation};

const ALL_SECTIONS: [HealthKind; 5] = [
    HealthKind::OrphanResidual,
    HealthKind::BrokenDesktop,
    HealthKind::DeadSymlink,
    HealthKind::JunkCache,
    HealthKind::PackageOrphan,
];

const ORPHAN_SECTIONS: [HealthKind; 2] = [HealthKind::OrphanResidual, HealthKind::PackageOrphan];

fn section_title(kind: HealthKind) -> &'static str {
    match kind {
        HealthKind::OrphanResidual => "Orphaned XDG/systemd residuals",
        HealthKind::BrokenDesktop => "Broken .desktop launchers",
        HealthKind::DeadSymlink => "Dead symlinks",
        HealthKind::JunkCache => "Cleanable user caches",
        HealthKind::PackageOrphan => "Package manager orphans",
    }
}

fn section_rank(kind: HealthKind) -> usize {
    match kind {
        HealthKind::OrphanResidual => 0,
        HealthKind::BrokenDesktop => 1,
        HealthKind::DeadSymlink => 2,
        HealthKind::JunkCache => 3,
        HealthKind::PackageOrphan => 4,
    }
}

fn format_item_target<R: BufRead, W: Write>(
    item: &HealthItem,
    ctx: &AppContext<'_, R, W>,
) -> String {
    match &item.target {
        HealthTarget::Path(path) => {
            let size_note = if item.size_bytes > 0 {
                format!(" ({})", format_bytes(item.size_bytes))
            } else {
                String::new()
            };
            format!(
                "{}{size_note} — {}",
                ctx.paths.display_path(path),
                item.reason
            )
        }
        HealthTarget::Package { manager, name } => {
            format!("{name} ({manager}) — {}", item.reason)
        }
    }
}

fn format_item_label<R: BufRead, W: Write>(
    item: &HealthItem,
    ctx: &AppContext<'_, R, W>,
) -> String {
    format!("[{}] {}", item.kind.label(), format_item_target(item, ctx))
}

fn select_health_items<'a, R: BufRead, W: Write>(
    items: &'a [HealthItem],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<Vec<&'a HealthItem>> {
    if ctx.opts.dry_run || !ctx.should_confirm() {
        return Ok(items.iter().collect());
    }

    let fs_bytes: u64 = items
        .iter()
        .filter(|i| matches!(i.target, HealthTarget::Path(_)))
        .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
    let pkg_count = items
        .iter()
        .filter(|i| matches!(i.target, HealthTarget::Package { .. }))
        .count();

    let summary_label = if pkg_count > 0 {
        format!("{} (+ {pkg_count} orphan pkg)", format_bytes(fs_bytes))
    } else {
        format_bytes(fs_bytes)
    };
    let labels: Vec<String> = items.iter().map(|i| format_item_label(i, ctx)).collect();
    let palette = *ctx.printer.palette();

    match ask_purge_confirmation(
        ctx.reader,
        ctx.printer.writer_mut(),
        &summary_label,
        &labels,
        &palette,
    )? {
        ConfirmSelection::All => Ok(items.iter().collect()),
        ConfirmSelection::None => Ok(Vec::new()),
        ConfirmSelection::Indices(idxs) => {
            Ok(idxs.into_iter().filter_map(|i| items.get(i)).collect())
        }
    }
}

pub fn execute<R: BufRead, W: Write>(
    orphans_only: bool,
    fix: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    ctx.printer.banner("SYSTEM HEALTH & JUNK SCAN")?;

    let mut items = collect_health_items(
        ctx.paths,
        ctx.config,
        ctx.guard,
        ctx.runner,
        !orphans_only,
        orphans_only,
    )?;
    items.sort_by_key(|item| section_rank(item.kind));

    let sections: &[HealthKind] = if orphans_only {
        &ORPHAN_SECTIONS
    } else {
        &ALL_SECTIONS
    };

    for &kind in sections {
        let matches: Vec<(usize, &HealthItem)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind == kind)
            .collect();
        if matches.is_empty() {
            ctx.printer
                .info(&format!("{}: clean (0)", section_title(kind)))?;
            continue;
        }
        ctx.printer
            .warn(&format!("{}: {} found", section_title(kind), matches.len()))?;
        for (idx, item) in matches {
            let summary = format_item_target(item, ctx);
            ctx.printer.substep(&format!("[{}] {summary}", idx + 1))?;
        }
    }

    if items.is_empty() {
        ctx.printer
            .success("System health scan completed cleanly.")?;
        return Ok(());
    }

    let total_fs_bytes: u64 = items
        .iter()
        .filter(|i| matches!(i.target, HealthTarget::Path(_)))
        .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
    let pkg_count = items
        .iter()
        .filter(|i| matches!(i.target, HealthTarget::Package { .. }))
        .count();

    if !fix {
        ctx.printer.info(&format!(
            "Summary: {} item(s) ({} reclaimable on disk, {} orphan package(s)). Run 'retro-uninstaller scan --fix' or open 'retro-uninstaller tui' (press 'h' for Health) to sweep.",
            items.len(),
            format_bytes(total_fs_bytes),
            pkg_count
        ))?;
        return Ok(());
    }

    let selected = select_health_items(&items, ctx)?;
    if selected.is_empty() {
        ctx.printer
            .warn("Aborted. No files or packages were modified.")?;
        return Ok(());
    }

    let selected_owned: Vec<HealthItem> = selected.iter().map(|i| (*i).clone()).collect();
    let fs_targets: Vec<PathBuf> = selected_owned
        .iter()
        .filter_map(|item| match &item.target {
            HealthTarget::Path(path) => Some(path.clone()),
            HealthTarget::Package { .. } => None,
        })
        .collect();

    let mut reclaimed_bytes = 0u64;
    let mut removed_fs_count = 0usize;
    let mut all_errors: Vec<(String, String)> = Vec::new();

    if !fs_targets.is_empty() {
        let outcome = sweep_filesystem_items(
            &fs_targets,
            "health-sweep",
            ctx.should_backup(),
            ctx.opts.dry_run,
            ctx.paths,
            ctx.guard,
        )?;
        reclaimed_bytes = outcome.reclaimed_bytes;
        removed_fs_count = outcome.removed_paths.len();
        if let Some(archive) = outcome.backup_archive {
            ctx.printer.plus(&format!(
                "Created rollback point in {}",
                ctx.paths.display_path(&archive)
            ))?;
        } else if outcome.backup_skipped_self {
            ctx.printer.info(&format!(
                "Skipped rollback backup because target includes {}",
                ctx.paths.display_path(&ctx.paths.backup_dir())
            ))?;
        }
        if !outcome.skipped_protected_symlinks.is_empty() {
            ctx.printer.info(&format!(
                "Skipped backing up {} symlink(s) whose target points into protected OS directories",
                outcome.skipped_protected_symlinks.len()
            ))?;
        }
        for path in &outcome.removed_paths {
            let display = ctx.paths.display_path(path);
            if ctx.opts.dry_run {
                ctx.printer
                    .info(&format!("[DRY RUN] Would remove {display}"))?;
            } else {
                ctx.printer.removed(&display)?;
            }
        }
        for (path, err) in outcome.failed_paths {
            let message = format!("Failed removing {}: {err}", ctx.paths.display_path(&path));
            ctx.printer.warn(&message)?;
            all_errors.push(("filesystem".into(), message));
        }
    }

    let pkg_out = sweep_orphan_packages(&selected_owned, |manager, name| {
        uninstall_orphan_package(
            manager,
            name,
            ctx.runner,
            ctx.paths,
            ctx.guard,
            ctx.opts.dry_run,
        )
    });
    for msg in &pkg_out.removed_messages {
        if ctx.opts.dry_run {
            ctx.printer.info(msg)?;
        } else {
            ctx.printer.plus(msg)?;
        }
    }
    for (mgr, name, err) in pkg_out.errors {
        let message = format!("Failed to remove orphan package {name} ({mgr}): {err}");
        ctx.printer.warn(&message)?;
        all_errors.push((mgr, message));
    }

    let removed_packages = pkg_out.removed_ids.len();
    if ctx.opts.dry_run {
        ctx.printer.info(&format!(
            "[DRY RUN] Would reclaim {} across {} path(s) and uninstall {} orphan package(s).",
            format_bytes(reclaimed_bytes),
            removed_fs_count,
            removed_packages
        ))?;
    } else if all_errors.is_empty() {
        ctx.printer.success(&format!(
            "Health sweep complete! Reclaimed {} across {} path(s) and removed {} orphan package(s).",
            format_bytes(reclaimed_bytes),
            removed_fs_count,
            removed_packages
        ))?;
    } else {
        ctx.printer.warn(&format!(
            "Health sweep finished with {} error(s); reclaimed {} across {} path(s) and removed {} orphan package(s).",
            all_errors.len(),
            format_bytes(reclaimed_bytes),
            removed_fs_count,
            removed_packages
        ))?;
    }

    if !all_errors.is_empty() {
        let managers = all_errors
            .iter()
            .map(|(m, _)| m.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let message = all_errors
            .into_iter()
            .map(|(_, msg)| msg)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(RetroError::PackageManager {
            manager: managers,
            message,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    use crate::cli::GlobalOpts;
    use crate::config::{Config, ThemeName};
    use crate::paths::SystemPaths;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use crate::safety::SafetyGuard;
    use crate::ui::output::Printer;
    use crate::ui::theme::Palette;

    struct StubRunner {
        fail_uninstall: bool,
    }

    impl CommandRunner for StubRunner {
        fn is_available(&self, cmd: &str) -> bool {
            cmd == "pacman"
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                ("pacman", &["-Qq"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "bash\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", &["-Qdtq"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "stale-lib\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", &["-Qi", "stale-lib"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name : stale-lib\n".into(),
                    stderr: String::new(),
                }),
                ("sudo", _) | ("pacman", &["-Rns", ..]) if self.fail_uninstall => {
                    Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: "pacman locked".into(),
                    })
                }
                _ => Ok(CommandOutput {
                    status_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }
    }

    struct CleanRunner;
    impl CommandRunner for CleanRunner {
        fn is_available(&self, _cmd: &str) -> bool {
            false
        }
        fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn scan_fix_selects_items_backs_up_and_reports_partial_pkg_failure() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cache = paths.cache_dir.join("junk-app");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("blob.bin"), vec![1u8; 64]).unwrap();

        let config = Config::default();
        let guard = SafetyGuard::new(&paths, &config);
        let opts = GlobalOpts::default();
        let runner = StubRunner {
            fail_uninstall: true,
        };

        let mut reader = Cursor::new(b"y\n".to_vec());
        let mut output = Vec::new();
        {
            let mut ctx = AppContext {
                paths: &paths,
                config: &config,
                opts: &opts,
                guard: &guard,
                runner: &runner,
                printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
                reader: &mut reader,
            };
            let err = execute(true, true, &mut ctx).unwrap_err();
            assert!(err.to_string().contains("stale-lib"));
        }

        let printed = String::from_utf8(output).unwrap();
        assert!(!printed.contains("Health sweep complete!"));
        assert!(printed.contains("Health sweep finished with 1 error(s)"));
        assert!(
            !cache.exists(),
            "selected cache directory should be removed"
        );
        assert!(
            std::fs::read_dir(paths.backup_dir())
                .unwrap()
                .next()
                .is_some(),
            "backup archive should be created before deletion"
        );
    }

    #[test]
    fn scan_fix_handles_clean_empty_abort_and_yes_flag() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let config = Config::default();
        let guard = SafetyGuard::new(&paths, &config);
        let opts = GlobalOpts::default();

        // Clean empty state with --fix exits cleanly
        let mut reader = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        {
            let mut ctx = AppContext {
                paths: &paths,
                config: &config,
                opts: &opts,
                guard: &guard,
                runner: &CleanRunner,
                printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
                reader: &mut reader,
            };
            execute(true, true, &mut ctx).unwrap();
        }
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("System health scan completed cleanly.")
        );

        // User abort leaves orphan file intact
        let orphan = paths.cache_dir.join("abort-app");
        std::fs::create_dir_all(&orphan).unwrap();
        let mut reader = Cursor::new(b"n\n".to_vec());
        let mut output = Vec::new();
        {
            let mut ctx = AppContext {
                paths: &paths,
                config: &config,
                opts: &opts,
                guard: &guard,
                runner: &CleanRunner,
                printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
                reader: &mut reader,
            };
            execute(true, true, &mut ctx).unwrap();
        }
        assert!(orphan.exists());
        assert!(String::from_utf8(output).unwrap().contains("Aborted."));

        // --yes removes orphan without reading stdin
        let yes_opts = GlobalOpts {
            yes: true,
            ..GlobalOpts::default()
        };
        let mut reader = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        {
            let mut ctx = AppContext {
                paths: &paths,
                config: &config,
                opts: &yes_opts,
                guard: &guard,
                runner: &CleanRunner,
                printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
                reader: &mut reader,
            };
            execute(true, true, &mut ctx).unwrap();
        }
        assert!(!orphan.exists());
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("Health sweep complete!")
        );
    }
}
