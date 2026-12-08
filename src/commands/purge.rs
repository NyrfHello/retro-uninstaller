use std::io::{BufRead, Write};
use std::time::Duration;

use crate::backup::{self, BackupOutcome};
use crate::commands::{
    AppContext, perform_backup_if_enabled, remove_selected_paths, render_artifacts_and_tree,
    select_artifacts,
};
use crate::disktree::size::format_bytes;
use crate::error::Result;
use crate::pkgmanager::pacman;
use crate::pkgmanager::standalone::find_path_executables;
use crate::pkgmanager::{
    InstalledPackage, find_matching_packages, preview_removal_targets, uninstall_via_manager,
};
use crate::process::{
    RunningProcess, find_running_processes, is_direct_process_match, stop_processes,
};
use crate::safety::SafetyGuard;
use crate::scanner::references::{
    ConfigReference, clean_mimeapps_references, scan_config_references,
};
use crate::scanner::{Artifact, ScanQuery, scan_package_residuals};
use std::path::PathBuf;

pub fn execute<R: BufRead, W: Write>(
    pkg: &str,
    skip_native: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    let query_str = SafetyGuard::validate_package_query(pkg)?;

    ctx.printer
        .banner(&format!("RETRO-UNINSTALLER v{}", env!("CARGO_PKG_VERSION")))?;

    // Layer 1: Identify every installation source
    let installed = if skip_native {
        Vec::new()
    } else {
        find_matching_packages(query_str, ctx.runner, ctx.paths)
    };
    let scan_query = ScanQuery::from_packages(query_str, &installed);
    let which_hits = find_path_executables(query_str, ctx.paths);

    let target_desc = if installed.is_empty() {
        format!("{query_str} (Residual scan mode)")
    } else {
        let mgrs: Vec<&str> = installed.iter().map(|p| p.manager).collect();
        format!("{query_str} (Detected via {})", mgrs.join(", "))
    };
    ctx.printer.line(&format!("Target: {target_desc}"))?;
    if !which_hits.is_empty() {
        let joined = which_hits
            .iter()
            .map(|p| ctx.paths.display_path(p))
            .collect::<Vec<_>>()
            .join(", ");
        ctx.printer
            .substep(&format!("$PATH executables: {joined}"))?;
    }
    if !skip_native && installed.is_empty() {
        let fuzzy_pkgs = pacman::search_packages(query_str, ctx.runner);
        if !fuzzy_pkgs.is_empty() {
            ctx.printer.substep(&format!(
                "Related pacman -Qs matches: {}",
                fuzzy_pkgs.join(", ")
            ))?;
        }
    }
    ctx.printer.separator()?;

    // Layer 2: Detect running processes up front (deferred SIGTERM until confirmed & backed up)
    let direct_procs = detect_and_report_running_processes(&scan_query.terms, ctx)?;
    let mut stop_attempted = false;

    // Layer 3: Native package removal (backup standalone + residuals cleanly BEFORE stopping/uninstalling)
    let pre_residuals =
        if !ctx.opts.dry_run && !direct_procs.is_empty() && !skip_native && !installed.is_empty() {
            scan_package_residuals(&scan_query, ctx.paths, ctx.config, ctx.guard, ctx.opts.deep)?
                .artifacts
        } else {
            Vec::new()
        };
    let mut residuals_backed_up = run_native_uninstall_phase(
        query_str,
        skip_native,
        &installed,
        &pre_residuals,
        &direct_procs,
        &scan_query.terms,
        &mut stop_attempted,
        ctx,
    )?;

    // Layer 4 & Layer 5 (Part A): XDG, AUR caches, fish completions, desktop & autostart scan
    ctx.printer
        .phase(2, "Deep Scanning Residual Artifacts...")?;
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

    if scan_result.artifacts.is_empty() {
        ctx.printer.info(&format!(
            "No leftover residual files found for '{query_str}'."
        ))?;
    } else {
        ctx.printer.warn(&format!(
            "Found {} leftover path(s) related to '{query_str}':",
            scan_result.artifacts.len()
        ))?;
        let total_bytes = render_artifacts_and_tree(query_str, &scan_result.artifacts, ctx)?;
        if ctx.opts.dry_run {
            ctx.printer
                .info("[DRY RUN] Simulation complete. No files were deleted.")?;
        } else {
            let total_human = format_bytes(total_bytes);
            let selected = select_artifacts(&scan_result.artifacts, &total_human, ctx)?;
            if selected.is_empty() {
                ctx.printer.warn("Aborted. No files were modified.")?;
            } else {
                let need_backup = ctx.should_backup() && !residuals_backed_up;
                perform_backup_if_enabled(query_str, &selected, need_backup, ctx)?;
                if !stop_attempted && !direct_procs.is_empty() {
                    stop_running_processes_after_backup(
                        &direct_procs,
                        &scan_query.terms,
                        &mut stop_attempted,
                        ctx,
                    )?;
                }
                let reclaimed = remove_selected_paths(&selected, ctx)?;
                residuals_backed_up = true;
                ctx.printer.success(&format!(
                    "Complete! Reclaimed {} of disk space. System is clean.",
                    format_bytes(reclaimed)
                ))?;
            }
        }
    }
    let _ = residuals_backed_up;

    // Layer 5 (Part B): Audit mimeapps.list handlers and shell/WM dotfile references
    let initial_refs = scan_config_references(&scan_query, ctx.paths);
    handle_config_references(query_str, &scan_query, &initial_refs, ctx)?;

    // Layer 6: Verify nothing remains
    if !ctx.opts.dry_run {
        verify_clean_purge(query_str, &scan_query, skip_native, &installed, ctx)?;
    }

    Ok(())
}

fn detect_and_report_running_processes<R: BufRead, W: Write>(
    terms: &[String],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<Vec<RunningProcess>> {
    let running = find_running_processes(terms, ctx.runner);
    if running.is_empty() {
        return Ok(Vec::new());
    }

    let direct: Vec<_> = running
        .iter()
        .filter(|p| is_direct_process_match(p, terms))
        .cloned()
        .collect();
    let related: Vec<_> = running
        .iter()
        .filter(|p| !is_direct_process_match(p, terms))
        .cloned()
        .collect();

    if !direct.is_empty() {
        ctx.printer.warn(&format!(
            "Detected {} running process(es) matching '{}':",
            direct.len(),
            terms.first().map(String::as_str).unwrap_or("")
        ))?;
        for p in &direct {
            ctx.printer
                .substep(&format!("PID {} ({}) -> {}", p.pid, p.comm, p.cmdline))?;
        }
    }
    for p in &related {
        ctx.printer.warn(&format!(
            "Related cmdline match PID {} ({}) -> {} (left running; stop manually if needed)",
            p.pid, p.comm, p.cmdline
        ))?;
    }

    if !direct.is_empty() && ctx.opts.dry_run {
        ctx.printer.info(&format!(
            "[DRY RUN] Would offer to terminate {} running process(es) before removing files.",
            direct.len()
        ))?;
    }

    Ok(direct)
}

fn stop_running_processes_after_backup<R: BufRead, W: Write>(
    direct: &[RunningProcess],
    terms: &[String],
    stop_attempted: &mut bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if direct.is_empty() || ctx.opts.dry_run || *stop_attempted {
        return Ok(());
    }
    *stop_attempted = true;

    let confirm_stop = if ctx.should_confirm() {
        let palette = *ctx.printer.palette();
        crate::ui::prompt::ask_yes_no(
            ctx.reader,
            ctx.printer.writer_mut(),
            &format!(
                "Stop {} running process(es) with SIGTERM before uninstalling?",
                direct.len()
            ),
            false,
            &palette,
        )?
    } else {
        true
    };

    if confirm_stop {
        let stopped = stop_processes(direct, terms, ctx.runner)?;
        if !stopped.is_empty() {
            std::thread::sleep(Duration::from_millis(150));
            ctx.printer.substep(&format!(
                "Sent SIGTERM to PID(s): {}",
                stopped
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_native_uninstall_phase<R: BufRead, W: Write>(
    query_str: &str,
    skip_native: bool,
    installed: &[InstalledPackage],
    pre_residuals: &[Artifact],
    direct_procs: &[RunningProcess],
    proc_terms: &[String],
    stop_attempted: &mut bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<bool> {
    let mut residuals_backed_up = false;
    ctx.printer.phase(1, "Native Uninstallation")?;
    if skip_native {
        ctx.printer
            .substep("Skipped native package manager uninstall (--skip-native)")?;
        return Ok(false);
    }
    if installed.is_empty() {
        ctx.printer
            .substep("No active native package found; scanning for leftover residuals.")?;
        return Ok(false);
    }

    for pkg_entry in installed {
        if pkg_entry.manager == "pacman" {
            let req_by = pacman::query_required_by(&pkg_entry.canonical_id, ctx.runner);
            if !req_by.is_empty() {
                ctx.printer.warn(&format!(
                    "Package '{}' is Required By: {}",
                    pkg_entry.canonical_id,
                    req_by.join(", ")
                ))?;
            }
            let preview = preview_removal_targets(pkg_entry, ctx.runner);
            if !preview.is_empty() {
                ctx.printer.substep(&format!(
                    "Removal preview (pacman -Rs -p): {}",
                    preview.join(", ")
                ))?;
            }
        }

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
            if !ctx.opts.dry_run && ctx.should_backup() {
                if !pkg_entry.standalone_paths.is_empty()
                    && let BackupOutcome::Created(archive) = backup::create_backup_checked(
                        &format!("{query_str}-standalone"),
                        &pkg_entry.standalone_paths,
                        ctx.paths,
                    )?
                {
                    ctx.printer.plus(&format!(
                        "Creating safety rollback point in {}",
                        ctx.paths.display_path(&archive)
                    ))?;
                }
                if !residuals_backed_up && !pre_residuals.is_empty() {
                    let pre_paths: Vec<PathBuf> =
                        pre_residuals.iter().map(|a| a.path.clone()).collect();
                    if let BackupOutcome::Created(archive) =
                        backup::create_backup_checked(query_str, &pre_paths, ctx.paths)?
                    {
                        ctx.printer.plus(&format!(
                            "Creating safety rollback point in {}",
                            ctx.paths.display_path(&archive)
                        ))?;
                    }
                    residuals_backed_up = true;
                }
            }
            if !ctx.opts.dry_run && !direct_procs.is_empty() {
                stop_running_processes_after_backup(direct_procs, proc_terms, stop_attempted, ctx)?;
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
    Ok(residuals_backed_up)
}

fn handle_config_references<R: BufRead, W: Write>(
    query_str: &str,
    scan_query: &ScanQuery,
    refs: &[ConfigReference],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if refs.is_empty() {
        return Ok(());
    }

    let mime_refs: Vec<_> = refs.iter().filter(|r| r.is_mimeapps).collect();
    let manual_refs: Vec<_> = refs.iter().filter(|r| !r.is_mimeapps).collect();

    if !mime_refs.is_empty() {
        ctx.printer.warn(&format!(
            "Found {} handler entry/entries in {}:",
            mime_refs.len(),
            ctx.paths
                .display_path(&ctx.paths.config_dir.join("mimeapps.list"))
        ))?;
        for r in &mime_refs {
            ctx.printer.substep(&format!(
                "{}:{} -> {}",
                ctx.paths.display_path(&r.path),
                r.line_number,
                r.line_preview
            ))?;
        }
        let mimeapps_path = ctx.paths.config_dir.join("mimeapps.list");
        if ctx.opts.dry_run {
            ctx.printer.info(&format!(
                "[DRY RUN] Would clean {} handler entry/entries from {}",
                mime_refs.len(),
                ctx.paths.display_path(&mimeapps_path)
            ))?;
        } else {
            let clean = if ctx.should_confirm() {
                let palette = *ctx.printer.palette();
                crate::ui::prompt::ask_yes_no(
                    ctx.reader,
                    ctx.printer.writer_mut(),
                    &format!(
                        "Remove matching '{}' handler entries from {}?",
                        query_str,
                        ctx.paths.display_path(&mimeapps_path)
                    ),
                    false,
                    &palette,
                )?
            } else {
                true
            };
            if clean {
                if ctx.should_backup()
                    && let BackupOutcome::Created(arc) = backup::create_backup_checked(
                        &format!("{query_str}-mimeapps"),
                        std::slice::from_ref(&mimeapps_path),
                        ctx.paths,
                    )?
                {
                    ctx.printer.plus(&format!(
                        "Backed up mimeapps.list to {}",
                        ctx.paths.display_path(&arc)
                    ))?;
                }
                match clean_mimeapps_references(&mimeapps_path, scan_query, ctx.guard) {
                    Ok(removed) if removed > 0 => {
                        ctx.printer.plus(&format!(
                            "Removed {removed} handler entry/entries from {}",
                            ctx.paths.display_path(&mimeapps_path)
                        ))?;
                    }
                    Ok(_) => {}
                    Err(err) => ctx.printer.warn(&err.to_string())?,
                }
            }
        }
    }

    if !manual_refs.is_empty() {
        ctx.printer
            .warn("Found references in shell/WM configs (review manually; never auto-deleted):")?;
        for r in manual_refs {
            ctx.printer.substep(&format!(
                "{}:{} -> {}",
                ctx.paths.display_path(&r.path),
                r.line_number,
                r.line_preview
            ))?;
        }
    }

    Ok(())
}

fn verify_clean_purge<R: BufRead, W: Write>(
    query_str: &str,
    scan_query: &ScanQuery,
    skip_native: bool,
    _initially_installed: &[InstalledPackage],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    ctx.printer.phase(3, "Verification")?;

    let rem_pkgs = if skip_native {
        Vec::new()
    } else {
        find_matching_packages(query_str, ctx.runner, ctx.paths)
    };
    let rem_which = find_path_executables(query_str, ctx.paths);
    let rem_scan =
        scan_package_residuals(scan_query, ctx.paths, ctx.config, ctx.guard, ctx.opts.deep)?;
    let rem_refs = scan_config_references(scan_query, ctx.paths);

    if rem_pkgs.is_empty()
        && rem_which.is_empty()
        && rem_scan.artifacts.is_empty()
        && rem_refs.is_empty()
    {
        ctx.printer.success(&format!(
            "Verification clean: no packages, $PATH executables, residuals, or config references remain for '{query_str}'."
        ))?;
        return Ok(());
    }

    for p in &rem_pkgs {
        ctx.printer.warn(&format!(
            "Remaining package: {}:{}",
            p.manager, p.canonical_id
        ))?;
    }
    for bin in &rem_which {
        ctx.printer.warn(&format!(
            "Remaining $PATH binary: {}",
            ctx.paths.display_path(bin)
        ))?;
    }
    for art in &rem_scan.artifacts {
        ctx.printer.warn(&format!(
            "Remaining {} path: {}",
            art.category.label(),
            ctx.paths.display_path(&art.path)
        ))?;
    }
    for r in &rem_refs {
        ctx.printer.substep(&format!(
            "Remaining config ref: {}:{} -> {}",
            ctx.paths.display_path(&r.path),
            r.line_number,
            r.line_preview
        ))?;
    }

    Ok(())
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
    use std::collections::HashMap;
    use std::io::Cursor;
    use std::sync::Mutex;
    use tempfile::TempDir;

    struct FakePurgeRunner {
        bins: Vec<&'static str>,
        responses: HashMap<String, CommandOutput>,
        kill_calls: Mutex<Vec<Vec<String>>>,
        interactive_calls: Mutex<Vec<String>>,
    }

    impl FakePurgeRunner {
        fn new(bins: Vec<&'static str>) -> Self {
            Self {
                bins,
                responses: HashMap::new(),
                kill_calls: Mutex::new(Vec::new()),
                interactive_calls: Mutex::new(Vec::new()),
            }
        }

        fn with_cmd(mut self, program: &str, args: &[&str], code: i32, stdout: &str) -> Self {
            self.responses.insert(
                format!("{program} {}", args.join(" ")),
                CommandOutput {
                    status_code: code,
                    stdout: stdout.into(),
                    stderr: String::new(),
                },
            );
            self
        }
    }

    impl CommandRunner for FakePurgeRunner {
        fn is_available(&self, program: &str) -> bool {
            self.bins.contains(&program)
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            if program == "kill" {
                self.kill_calls
                    .lock()
                    .unwrap()
                    .push(args.iter().map(|s| (*s).to_string()).collect());
                return Ok(CommandOutput {
                    status_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            let key = format!("{program} {}", args.join(" "));
            Ok(self.responses.get(&key).cloned().unwrap_or(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            }))
        }

        fn run_interactive(&self, program: &str, args: &[&str]) -> Result<i32> {
            self.interactive_calls
                .lock()
                .unwrap()
                .push(format!("{program} {}", args.join(" ")));
            Ok(0)
        }
    }

    #[test]
    fn purge_reports_processes_required_by_rsp_preview_and_dry_run_mimeapps() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.config_dir.join("mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/lutris=lutris.desktop\n",
        )
        .unwrap();

        let runner = FakePurgeRunner::new(vec!["pacman", "pgrep"])
            .with_cmd(
                "pacman",
                &["-Qi", "lutris"],
                0,
                "Name            : lutris\nRequired By     : gaming-meta\n                  retro-collection\nOptional For    : None\n",
            )
            .with_cmd("pacman", &["-Qlq", "lutris"], 0, "/usr/bin/lutris\n")
            .with_cmd(
                "pacman",
                &["-Rsp", "lutris"],
                0,
                "lutris-0.5.17-1\npython-evdev-1.7-1\n",
            )
            .with_cmd(
                "pgrep",
                &["-fa", "-i", "--", "lutris"],
                0,
                "8123 /usr/bin/lutris\n8124 vim lutris-notes.md\n",
            );

        let opts = GlobalOpts {
            dry_run: true,
            ..GlobalOpts::default()
        };
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        let mut ctx = AppContext {
            paths: &paths,
            config: &cfg,
            opts: &opts,
            guard: &guard,
            runner: &runner,
            printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
            reader: &mut input,
        };

        execute("lutris", false, &mut ctx).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("PID 8123 (lutris)"));
        assert!(text.contains("Related cmdline match PID 8124 (vim)"));
        assert!(text.contains("Required By: gaming-meta, retro-collection"));
        assert!(
            text.contains("Removal preview (pacman -Rs -p): lutris-0.5.17-1, python-evdev-1.7-1")
        );
        assert!(text.contains("Would clean 1 handler entry/entries"));
        assert!(runner.kill_calls.lock().unwrap().is_empty());
        assert!(runner.interactive_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn purge_does_not_kill_processes_when_user_declines_purge() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        std::fs::create_dir_all(paths.config_dir.join("lutris")).unwrap();
        std::fs::write(paths.config_dir.join("lutris/cfg.ini"), b"keep").unwrap();

        let runner = FakePurgeRunner::new(vec!["pacman", "pgrep", "kill"])
            .with_cmd(
                "pacman",
                &["-Qi", "lutris"],
                0,
                "Name : lutris\nInstalled Size : 10 MiB\n",
            )
            .with_cmd("pacman", &["-Qlq", "lutris"], 0, "/usr/bin/lutris\n")
            .with_cmd(
                "pgrep",
                &["-fa", "-i", "--", "lutris"],
                0,
                "8123 /usr/bin/lutris\n",
            );

        let opts = GlobalOpts {
            yes: false,
            backup: true,
            ..GlobalOpts::default()
        };
        // Block backup creation by placing a regular file where backup_dir lives!
        let mut opts_yes = opts.clone();
        opts_yes.yes = true;
        // Block backup creation by placing a regular file where backup_dir lives!
        std::fs::create_dir_all(paths.cache_dir.join("retro-uninstaller")).unwrap();
        std::fs::write(
            paths.cache_dir.join("retro-uninstaller/backups"),
            b"not-a-dir",
        )
        .unwrap();
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        let mut ctx = AppContext {
            paths: &paths,
            config: &cfg,
            opts: &opts_yes,
            guard: &guard,
            runner: &runner,
            printer: Printer::new(&mut output, Palette::new(ThemeName::Plain)),
            reader: &mut input,
        };

        let _ = execute("lutris", true, &mut ctx);
        assert!(
            runner.kill_calls.lock().unwrap().is_empty(),
            "SIGTERM must not fire when backup fails: {:?}",
            runner.kill_calls.lock().unwrap()
        );
    }
}
