use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use super::TuiTheme;
use crate::backup::backup_storage_summary;
use crate::disktree::size::{format_bytes, format_unix_timestamp};
use crate::paths::SystemPaths;
use crate::pkgmanager::{format_sudo_rm_preview, is_effective_root};
use crate::process::RunningProcess;
use crate::scanner::references::ConfigReference;
use crate::scanner::reverse::format_owners_summary;
use crate::ui::tui::model::{HealthKind, Popup, SETTING_ITEMS, TuiState};
use crate::ui::tui::scanner_bg::AppFootprint;

fn wrapped_popup_rect(width: u16, lines: &[Line<'_>], min_h: u16, area: Rect) -> Rect {
    let inner_w = usize::from(
        width
            .min(area.width.saturating_sub(2).max(1))
            .saturating_sub(2)
            .max(1),
    );
    let wrapped_rows: usize = lines
        .iter()
        .map(|l| estimate_word_wrapped_rows(l, inner_w))
        .sum();
    let max_h = area.height.saturating_sub(2).max(1);
    let popup_h = (wrapped_rows as u16 + 2).clamp(min_h.min(max_h), max_h);
    centered_rect(width, popup_h, area)
}

fn apps_need_sudo(apps: &[&AppFootprint], purge_native: bool, paths: &SystemPaths) -> bool {
    if is_effective_root() {
        return false;
    }
    if purge_native
        && apps.iter().any(|a| {
            a.packages
                .iter()
                .any(|p| matches!(p.manager, "pacman" | "apt" | "dnf" | "zypper" | "snap"))
        })
    {
        return true;
    }
    apps.iter().any(|a| {
        a.artifacts.iter().any(|art| {
            art.path.starts_with(&paths.system_etc)
                || art.path.starts_with(&paths.system_opt)
                || art.path.starts_with(&paths.system_var)
        })
    })
}

const SUDO_NOTICE: &str = "Uses sudo: smfl never reads passwords; pauses TUI for native sudo.";

fn sudo_commands_preview(apps: &[&AppFootprint], purge_native: bool) -> Option<String> {
    if !purge_native || is_effective_root() {
        return None;
    }
    let cmds: Vec<String> = apps
        .iter()
        .flat_map(|a| a.packages.iter())
        .filter(|p| {
            p.manager != "standalone"
                && !p.uninstall_cmd.is_empty()
                && (p.uninstall_cmd.first().map(String::as_str) == Some("sudo")
                    || matches!(p.manager, "pacman" | "apt" | "dnf" | "zypper" | "snap"))
        })
        .map(|p| p.uninstall_cmd.join(" "))
        .collect();
    if cmds.is_empty() {
        return None;
    }
    if cmds.len() == 1 {
        Some(cmds[0].clone())
    } else {
        Some(format!("{} (+{} more)", cmds[0], cmds.len() - 1))
    }
}

#[allow(clippy::too_many_arguments)]
fn push_purge_safety_lines(
    lines: &mut Vec<Line<'_>>,
    theme: &TuiTheme,
    purge_native: bool,
    needs_sudo: bool,
    sudo_cmd_preview: Option<&str>,
    required_by: &[String],
    removal_preview: &[String],
    backup_str: &str,
    running_procs: &[RunningProcess],
    stop_running: bool,
    references: &[ConfigReference],
    clean_mimeapps: bool,
) {
    if purge_native && !required_by.is_empty() {
        lines.push(Line::styled(
            format!("WARNING Required By: {}", required_by.join(", ")),
            Style::default()
                .fg(theme.danger)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if purge_native && !removal_preview.is_empty() {
        let preview = removal_preview.iter().take(4).cloned().collect::<Vec<_>>();
        let more = if removal_preview.len() > 4 {
            format!(" (+{} more)", removal_preview.len() - 4)
        } else {
            String::new()
        };
        lines.push(Line::styled(
            format!("Pkg removal preview: {}{}", preview.join(", "), more),
            Style::default().fg(theme.warn),
        ));
    }
    lines.push(Line::from(format!(
        "Rollback .tar.gz backup: {backup_str} (press 'b' to toggle)"
    )));
    if !running_procs.is_empty() {
        let stop_str = if stop_running {
            "ON (SIGTERM after backup)"
        } else {
            "OFF (leave running)"
        };
        lines.push(Line::from(Span::styled(
            format!(
                "Running processes ({}): stop = {stop_str} (press 'k' to toggle)",
                running_procs.len()
            ),
            Style::default().fg(theme.warn),
        )));
        for proc_info in running_procs.iter().take(2) {
            lines.push(Line::from(Span::styled(
                format!(
                    "  PID {} ({}) {}",
                    proc_info.pid, proc_info.comm, proc_info.cmdline
                ),
                Style::default().fg(theme.dim),
            )));
        }
        if running_procs.len() > 2 {
            lines.push(Line::from(Span::styled(
                format!("  ... +{} more process(es)", running_procs.len() - 2),
                Style::default().fg(theme.dim),
            )));
        }
    }
    let mime_count = references.iter().filter(|r| r.is_mimeapps).count();
    if mime_count > 0 {
        let mime_str = if clean_mimeapps { "ON" } else { "OFF" };
        lines.push(Line::from(format!(
            "Clean mimeapps.list handlers ({mime_count}): {mime_str} (press 'r' to toggle)"
        )));
    }
    let manual_count = references.len().saturating_sub(mime_count);
    if manual_count > 0 {
        lines.push(Line::from(format!(
            "User config refs: {manual_count} found (listed after purge)"
        )));
    }
    if needs_sudo {
        lines.push(Line::styled(SUDO_NOTICE, Style::default().fg(theme.warn)));
        if let Some(cmd) = sudo_cmd_preview {
            lines.push(Line::styled(
                format!("Command: {cmd}"),
                Style::default().fg(theme.dim),
            ));
        }
    }
}

pub(super) fn draw_popup(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    match &state.popup {
        Popup::None => {}
        Popup::Help => {
            let rect = centered_rect(78, 18, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" smfl keybinds ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent));
            let key_style = Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD);
            let desc_style = Style::default().fg(theme.fg);
            let lines = vec![
                help_section("Navigation", theme),
                help_pair(
                    "↑/k, ↓/j",
                    "Move cursor",
                    "PgUp/Dn,^/G",
                    "Page / Top / End",
                    theme,
                ),
                help_pair(
                    "Enter, →, l",
                    "Open app or dir",
                    "Esc,←,h,Bksp",
                    "Back / parent dir",
                    theme,
                ),
                help_pair(
                    "Tab / u",
                    "Switch Apps / Files",
                    "~",
                    "Jump to $HOME",
                    theme,
                ),
                help_pair(
                    "f / /",
                    "Find / Search list",
                    "Enter / Esc",
                    "Lock / clear Find",
                    theme,
                ),
                help_pair(
                    "Ctrl+f",
                    "Deep / flat Find",
                    "Ctrl+w / u",
                    "Del word / clear",
                    theme,
                ),
                help_section("Sorting & Display", theme),
                help_pair(
                    "s / n",
                    "Sort Size / Name",
                    "C / M",
                    "Sort Items / Mtime",
                    theme,
                ),
                help_pair(
                    "a / t",
                    "Disk/App, Dirs 1st",
                    "c/m, g/e",
                    "Count/Mtime/Graph/Dot",
                    theme,
                ),
                help_section("Actions & Safety", theme),
                help_pair(
                    "p / Space",
                    "Purge app / Mark",
                    "d / T",
                    "Delete / Trim cache",
                    theme,
                ),
                help_pair(
                    "x / ^t",
                    "Move to Trash / Bin",
                    "i",
                    "Info / owner & refs",
                    theme,
                ),
                help_pair(
                    "^h / ^r",
                    "Health / Restore",
                    "B / b",
                    "Auto-backup / Shell",
                    theme,
                ),
                help_pair("r / z / ?", "Rescan / Set / Help", "", "", theme),
                Line::from(vec![
                    Span::styled(" In Confirm: ", key_style),
                    Span::styled("b", key_style),
                    Span::styled(" Backup, ", desc_style),
                    Span::styled("m", key_style),
                    Span::styled(" Package manager, ", desc_style),
                    Span::styled("k", key_style),
                    Span::styled(" Stop processes, ", desc_style),
                    Span::styled("r", key_style),
                    Span::styled(" Mime", desc_style),
                ]),
                Line::styled(
                    " Press Esc, Enter, q, or ? to close",
                    Style::default().fg(theme.dim),
                ),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::Info(info) => {
            const MAX_REFS_SHOWN: usize = 5;
            let mut lines = vec![
                Line::from(format!("Path:          {}", info.path)),
                Line::from(format!("Type:          {}", info.kind)),
                Line::from(format!("Disk usage:    {}", format_bytes(info.disk_usage))),
                Line::from(format!(
                    "Apparent size: {}",
                    format_bytes(info.apparent_size)
                )),
                Line::from(format!("Items:         {}", info.item_count)),
                Line::from(format!(
                    "Modified:      {}",
                    format_unix_timestamp(info.mtime_secs)
                )),
                Line::from(format!("Safety:        {}", info.safelist_status)),
            ];
            if let Some(ref relations) = info.relations {
                if relations.owners.is_empty() {
                    lines.push(Line::styled(
                        "Package owner: none (outside system package manager)",
                        Style::default().fg(theme.dim),
                    ));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled(
                            "Package owner: ",
                            Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format_owners_summary(&relations.owners, &state.paths),
                            Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
                if relations.references.is_empty() {
                    lines.push(Line::styled(
                        "Referenced by: none (.desktop / systemd / dotfiles)",
                        Style::default().fg(theme.dim),
                    ));
                } else {
                    lines.push(Line::styled(
                        "Referenced by:",
                        Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
                    ));
                    for r in relations.references.iter().take(MAX_REFS_SHOWN) {
                        lines.push(Line::styled(
                            format!("  {}", r.format_concise(&state.paths)),
                            Style::default().fg(theme.accent),
                        ));
                    }
                    if relations.references.len() > MAX_REFS_SHOWN {
                        lines.push(Line::styled(
                            format!(
                                "  ... and {} more",
                                relations.references.len() - MAX_REFS_SHOWN
                            ),
                            Style::default().fg(theme.dim),
                        ));
                    }
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::styled(
                "Press Esc or i to close",
                Style::default().fg(theme.dim),
            ));

            let popup_w = 78u16;
            let inner_w = usize::from(
                popup_w
                    .min(area.width.saturating_sub(2).max(1))
                    .saturating_sub(2)
                    .max(1),
            );
            let wrapped_rows: usize = lines
                .iter()
                .map(|l| estimate_word_wrapped_rows(l, inner_w))
                .sum();
            let max_h = area.height.saturating_sub(2).max(1);
            let popup_h = (wrapped_rows as u16 + 2).clamp(13.min(max_h), max_h);

            let rect = centered_rect(popup_w, popup_h, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(format!(" Info: {} ", info.title))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmDelete {
            title,
            targets,
            total_bytes,
            confirm_yes,
            scroll,
        } => {
            let block = Block::default()
                .title(" Confirm Safe Deletion ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.warn));
            let backup_str = if state.auto_backup { "ON" } else { "OFF" };
            let no_style = if !*confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.fg)
            };
            let yes_style = if *confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.danger)
            };
            let mut lines = vec![Line::from(format!(
                "Delete {title} ({})?",
                format_bytes(*total_bytes)
            ))];
            const MAX_SHOWN: usize = 5;
            let start = (*scroll).min(targets.len().saturating_sub(MAX_SHOWN));
            let end = (start + MAX_SHOWN).min(targets.len());
            if targets.len() > 1 {
                lines.push(Line::styled(
                    format!("Targets ({}..{} of {}):", start + 1, end, targets.len()),
                    Style::default().fg(theme.dim),
                ));
            }
            for p in &targets[start..end] {
                lines.push(Line::styled(
                    format!("  - {}", state.paths.display_path(p)),
                    Style::default().fg(theme.dim),
                ));
            }
            if targets.len() > MAX_SHOWN {
                lines.push(Line::styled(
                    "  ↑↓/jk: scroll targets",
                    Style::default().fg(theme.dim),
                ));
            }
            lines.push(Line::from(format!(
                "Rollback .tar.gz backup: {backup_str} (press 'b' to toggle)"
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(" [ No (cancel) ] ", no_style),
                Span::raw("   "),
                Span::styled(" [ Yes (delete) ] ", yes_style),
            ]));
            let rect = wrapped_popup_rect(76, &lines, 11, area);
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmTrash {
            title,
            targets,
            total_bytes,
            confirm_yes,
            scroll,
        } => {
            let mut lines = vec![Line::from(format!(
                "Move {title} ({}) to FreeDesktop Trash?",
                format_bytes(*total_bytes)
            ))];
            let labels: Vec<String> = targets
                .iter()
                .map(|p| state.paths.display_path(p))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Confirm Move to Trash ",
                theme.warn,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (trash) ] ",
            );
        }
        Popup::ConfirmRestoreTrash {
            items,
            confirm_yes,
            scroll,
        } => {
            let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();
            let mut lines = vec![Line::from(format!(
                "Restore {} item(s) ({}) to original location?",
                items.len(),
                format_bytes(total_bytes)
            ))];
            let labels: Vec<String> = items
                .iter()
                .map(|i| state.paths.display_path(&i.original_path))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Restore from Trash ",
                theme.accent,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (restore) ] ",
            );
        }
        Popup::ConfirmDeleteTrash {
            items,
            total_bytes,
            confirm_yes,
            scroll,
        } => {
            let mut lines = vec![Line::from(format!(
                "Permanently delete {} trashed item(s) ({})?",
                items.len(),
                format_bytes(*total_bytes)
            ))];
            let labels: Vec<String> = items
                .iter()
                .map(|i| state.paths.display_path(&i.original_path))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Delete from Trash ",
                theme.danger,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (delete permanently) ] ",
            );
        }
        Popup::ConfirmEmptyTrash {
            count,
            total_bytes,
            confirm_yes,
        } => {
            let mut lines = vec![Line::from(format!(
                "Empty entire Trash ({count} item(s), {})? This cannot be undone.",
                format_bytes(*total_bytes)
            ))];
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Empty Trash ",
                theme.danger,
                &mut lines,
                &[],
                0,
                *confirm_yes,
                " [ Yes (empty trash) ] ",
            );
        }
        Popup::ConfirmRestore {
            summary,
            collisions,
            confirm_yes,
        } => {
            let mut lines = vec![
                Line::from(format!(
                    "Restore '{}' ({} path(s), {})?",
                    summary.target,
                    summary.entry_count,
                    format_bytes(summary.archive_size_bytes)
                )),
                Line::styled(
                    format!("Archive: {}", summary.file_name),
                    Style::default().fg(theme.dim),
                ),
                Line::styled(
                    "Removes this archive from Restore after restore succeeds.",
                    Style::default().fg(theme.dim),
                ),
            ];
            if !collisions.is_empty() {
                lines.push(Line::styled(
                    format!(
                        "WARNING Overwriting {} existing destination(s):",
                        collisions.len()
                    ),
                    Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
                ));
                for c in collisions.iter().take(4) {
                    lines.push(Line::styled(
                        format!("  EXISTS: {}", state.paths.display_path(c)),
                        Style::default().fg(theme.dim),
                    ));
                }
                if collisions.len() > 4 {
                    lines.push(Line::styled(
                        format!("  ... +{} more collision(s)", collisions.len() - 4),
                        Style::default().fg(theme.dim),
                    ));
                }
            }
            let title = if collisions.is_empty() {
                " [ Yes (restore) ] "
            } else {
                " [ Yes, Overwrite & Restore ] "
            };
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Restore Rollback Archive ",
                if collisions.is_empty() {
                    theme.accent
                } else {
                    theme.warn
                },
                &mut lines,
                &[],
                0,
                *confirm_yes,
                title,
            );
        }
        Popup::ConfirmDeleteBackups {
            targets,
            total_bytes,
            confirm_yes,
            scroll,
        } => {
            let mut lines = vec![Line::from(format!(
                "Delete {} rollback archive(s) ({})?",
                targets.len(),
                format_bytes(*total_bytes)
            ))];
            let labels: Vec<String> = targets.iter().map(|b| b.file_name.clone()).collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Delete Rollback Backups ",
                theme.danger,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (delete archives) ] ",
            );
        }
        Popup::ConfirmPruneBackups {
            doomed,
            keep_count,
            confirm_yes,
            scroll,
        } => {
            let total_bytes: u64 = doomed.iter().map(|b| b.archive_size_bytes).sum();
            let mut lines = vec![Line::from(format!(
                "Prune {} older archive(s) ({}) while keeping {keep_count} newest?",
                doomed.len(),
                format_bytes(total_bytes)
            ))];
            let labels: Vec<String> = doomed
                .iter()
                .map(|b| format!("{} ({})", b.file_name, format_bytes(b.archive_size_bytes)))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Prune Old Backups ",
                theme.warn,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (prune old backups) ] ",
            );
        }
        Popup::BackupManifest {
            summary,
            entries,
            scroll,
        } => {
            let mut lines = vec![
                Line::from(format!(
                    "Target: {}  |  Date: {}  |  Size: {}",
                    summary.target,
                    format_unix_timestamp(summary.created_unix_secs),
                    format_bytes(summary.archive_size_bytes)
                )),
                Line::styled(
                    format!("Archive: {}", summary.file_name),
                    Style::default().fg(theme.dim),
                ),
                Line::from(""),
            ];
            const MAX_MANIFEST: usize = 8;
            let start = (*scroll).min(entries.len().saturating_sub(MAX_MANIFEST));
            let end = (start + MAX_MANIFEST).min(entries.len());
            if entries.is_empty() {
                lines.push(Line::styled(
                    "  (empty manifest)",
                    Style::default().fg(theme.dim),
                ));
            } else {
                lines.push(Line::styled(
                    format!(
                        "Manifest paths ({}..{} of {}):",
                        start + 1,
                        end,
                        entries.len()
                    ),
                    Style::default().fg(theme.accent),
                ));
                for p in &entries[start..end] {
                    lines.push(Line::from(format!("  - {}", state.paths.display_path(p))));
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::styled(
                " ↑↓/jk: scroll   Esc / Enter / i: close",
                Style::default().fg(theme.dim),
            ));
            let rect = wrapped_popup_rect(78, &lines, 11, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" Rollback Archive Manifest ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmPurgeApp {
            app,
            confirm_yes,
            purge_native,
            running_procs,
            stop_running,
            references,
            required_by,
            removal_preview,
            clean_mimeapps,
            scroll,
        } => {
            let has_non_standalone = app.packages.iter().any(|p| p.manager != "standalone");
            let title = if has_non_standalone && !*purge_native {
                format!(" Clean App Files: {} ", app.name)
            } else {
                format!(" Purge Application: {} ", app.name)
            };
            let block = Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.warn));
            let backup_str = if state.auto_backup { "ON" } else { "OFF" };
            let no_style = if !*confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.fg)
            };
            let yes_style = if *confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.danger)
            };
            let pkg_note = if !has_non_standalone {
                if app.packages.is_empty() {
                    "Orphaned residual entries only".to_string()
                } else {
                    "Standalone binary / AppImage + residuals".to_string()
                }
            } else {
                let desc = app
                    .packages
                    .iter()
                    .filter(|p| p.manager != "standalone")
                    .map(|p| format!("{}:{}", p.manager, p.canonical_id))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mode = if *purge_native {
                    "WILL ALSO UNINSTALL via pkg manager (press 'm' for files-only)"
                } else {
                    "files-only rm (press 'm' to also run pkg manager)"
                };
                format!("Packages ({desc}): {mode}")
            };
            let mut lines = vec![
                Line::from(pkg_note),
                Line::from(if app.pkg_bytes > 0 {
                    format!(
                        "Matched user/app paths: {} ({}) | System pkg: {}",
                        app.artifacts.len(),
                        format_bytes(app.residual_bytes),
                        format_bytes(app.pkg_bytes)
                    )
                } else {
                    format!(
                        "Matched user/app paths: {} ({})",
                        app.artifacts.len(),
                        format_bytes(app.total_bytes)
                    )
                }),
            ];
            if !app.artifacts.is_empty() {
                const MAX_ARTS: usize = 4;
                let start = (*scroll).min(app.artifacts.len().saturating_sub(MAX_ARTS));
                let end = (start + MAX_ARTS).min(app.artifacts.len());
                for art in &app.artifacts[start..end] {
                    lines.push(Line::styled(
                        format!(
                            "  [{:<7}] {} ({})",
                            art.category.label(),
                            state.paths.display_path(&art.path),
                            format_bytes(art.size_bytes)
                        ),
                        Style::default().fg(theme.dim),
                    ));
                }
                if app.artifacts.len() > MAX_ARTS {
                    lines.push(Line::styled(
                        format!(
                            "  ... showing {}..{} of {} (↑↓/PgUpDn scroll)",
                            start + 1,
                            end,
                            app.artifacts.len()
                        ),
                        Style::default().fg(theme.dim),
                    ));
                }
            }
            let needs_sudo = apps_need_sudo(&[app], *purge_native, &state.paths);
            let sudo_cmd = sudo_commands_preview(&[app], *purge_native);
            push_purge_safety_lines(
                &mut lines,
                theme,
                *purge_native,
                needs_sudo,
                sudo_cmd.as_deref(),
                required_by,
                removal_preview,
                backup_str,
                running_procs,
                *stop_running,
                references,
                *clean_mimeapps,
            );
            let confirm_label = if has_non_standalone && !*purge_native {
                " [ Yes, Clean Files ] "
            } else if has_non_standalone {
                " [ Yes, Uninstall & Purge ] "
            } else {
                " [ Yes, Purge ] "
            };
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(" [ No ] ", no_style),
                Span::raw("   "),
                Span::styled(confirm_label, yes_style),
            ]));
            let rect = wrapped_popup_rect(78, &lines, 13, area);
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmPurgeBatch {
            apps,
            confirm_yes,
            purge_native,
            running_procs,
            stop_running,
            references,
            required_by,
            removal_preview,
            clean_mimeapps,
            scroll,
        } => {
            let has_non_standalone = apps
                .iter()
                .any(|a| a.packages.iter().any(|p| p.manager != "standalone"));
            let block = Block::default()
                .title(format!(" Batch Purge {} Applications ", apps.len()))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.warn));
            let total_res: u64 = apps.iter().map(|a| a.residual_bytes).sum();
            let total_pkg: u64 = apps.iter().map(|a| a.pkg_bytes).sum();
            let backup_str = if state.auto_backup { "ON" } else { "OFF" };
            let no_style = if !*confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.fg)
            };
            let yes_style = if *confirm_yes {
                theme.selected_style(is_plain)
            } else {
                Style::default().fg(theme.danger)
            };
            let mut lines = vec![Line::from(format!(
                "Selected {} app(s): residuals {} | system pkgs {}",
                apps.len(),
                format_bytes(total_res),
                format_bytes(total_pkg)
            ))];
            const MAX_APPS: usize = 5;
            let start = (*scroll).min(apps.len().saturating_sub(MAX_APPS));
            let end = (start + MAX_APPS).min(apps.len());
            for a in &apps[start..end] {
                lines.push(Line::styled(
                    format!(
                        "  - {} [{}] ({})",
                        a.name,
                        a.manager,
                        format_bytes(a.total_bytes)
                    ),
                    Style::default().fg(theme.dim),
                ));
            }
            if apps.len() > MAX_APPS {
                lines.push(Line::styled(
                    format!(
                        "  ... showing {}..{} of {} (↑↓/PgUpDn scroll)",
                        start + 1,
                        end,
                        apps.len()
                    ),
                    Style::default().fg(theme.dim),
                ));
            }
            if has_non_standalone {
                let mode = if *purge_native {
                    "ON (uninstall via pkg manager)"
                } else {
                    "OFF (files-only rm)"
                };
                lines.push(Line::from(format!(
                    "Uninstall native/sandbox packages: {mode} (press 'm' to toggle)"
                )));
            }
            let app_refs: Vec<&AppFootprint> = apps.iter().collect();
            let needs_sudo = apps_need_sudo(&app_refs, *purge_native, &state.paths);
            let sudo_cmd = sudo_commands_preview(&app_refs, *purge_native);
            push_purge_safety_lines(
                &mut lines,
                theme,
                *purge_native,
                needs_sudo,
                sudo_cmd.as_deref(),
                required_by,
                removal_preview,
                backup_str,
                running_procs,
                *stop_running,
                references,
                *clean_mimeapps,
            );
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(" [ No ] ", no_style),
                Span::raw("   "),
                Span::styled(" [ Yes, Purge Selected ] ", yes_style),
            ]));
            let rect = wrapped_popup_rect(78, &lines, 12, area);
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmSudoRemove {
            targets,
            confirm_yes,
            scroll,
        } => {
            let cmd_preview = format_sudo_rm_preview(targets);
            let mut lines = vec![
                Line::from(format!(
                    "Remove {} root-owned path(s) with sudo?",
                    targets.len()
                )),
                Line::styled(SUDO_NOTICE, Style::default().fg(theme.warn)),
                Line::styled(
                    format!("Command: {cmd_preview}"),
                    Style::default().fg(theme.dim),
                ),
                Line::styled(
                    "Pressing No skips these paths safely (other cleanup is saved).",
                    Style::default().fg(theme.dim),
                ),
            ];
            let labels: Vec<String> = targets
                .iter()
                .map(|p| state.paths.display_path(p))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Admin Permission Needed ",
                theme.danger,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes, Remove with sudo ] ",
            );
        }
        Popup::Notice {
            title,
            message,
            is_error,
        } => {
            let border = if *is_error {
                theme.danger
            } else {
                theme.accent
            };
            let block = Block::default()
                .title(format!(" {title} "))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border));
            let mut lines: Vec<Line<'_>> = message.lines().map(Line::from).collect();
            if lines.is_empty() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(""));
            lines.push(Line::styled(
                "Press Enter or Esc to continue",
                Style::default().fg(theme.dim),
            ));
            let rect = wrapped_popup_rect(76, &lines, 9, area);
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmHealthClean {
            entries,
            total_bytes,
            confirm_yes,
            scroll,
        } => {
            let pkg_count = entries
                .iter()
                .filter(|e| matches!(e.kind, HealthKind::ManagerOrphan { .. }))
                .count();
            let mime_count = entries
                .iter()
                .filter(|e| matches!(e.kind, HealthKind::BrokenMimeapp { .. }))
                .count();
            let file_count = entries.len().saturating_sub(pkg_count + mime_count);
            let backup_str = if state.auto_backup { "ON" } else { "OFF" };
            let mut lines = vec![
                Line::from(format!(
                    "Clean {} health item(s) ({file_count} file(s), {mime_count} mime line(s), {pkg_count} pkg(s), {})?",
                    entries.len(),
                    format_bytes(*total_bytes)
                )),
                Line::from(format!(
                    "Rollback .tar.gz backup for files: {backup_str} (press 'b' to toggle)"
                )),
            ];
            let labels: Vec<String> = entries
                .iter()
                .map(|e| format!("[{}] {}", e.kind.badge(), e.label))
                .collect();
            render_confirm_popup(
                frame,
                area,
                theme,
                is_plain,
                " Confirm Health Cleanup ",
                theme.warn,
                &mut lines,
                &labels,
                *scroll,
                *confirm_yes,
                " [ Yes (clean) ] ",
            );
        }
        Popup::Settings { cursor } => {
            let rect = centered_rect(76, (SETTING_ITEMS.len() as u16 + 9).min(area.height), area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" Settings (z) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent));
            let mut lines = Vec::with_capacity(SETTING_ITEMS.len() + 5);
            for (idx, item) in SETTING_ITEMS.iter().enumerate() {
                let (label, value, is_saved) = state.setting_display(*item);
                let scope = if is_saved { "[saved]" } else { "[view] " };
                let marker = if idx == *cursor { "> " } else { "  " };
                let row_text = format!("{marker}{label:<28} [{value:<11}]  {scope}");
                let style = if idx == *cursor {
                    theme.selected_style(is_plain)
                } else {
                    Style::default().fg(theme.fg)
                };
                lines.push(Line::styled(row_text, style));
            }
            let (b_cnt, b_bytes) = backup_storage_summary(&state.paths);
            lines.push(Line::from(""));
            lines.push(Line::styled(
                format!(
                    "  Rollback backups: {} archive(s) ({}); manage via 'backups prune'",
                    b_cnt,
                    format_bytes(b_bytes)
                ),
                Style::default().fg(theme.dim),
            ));
            lines.push(Line::styled(
                "  [saved] options persist automatically to config.toml",
                Style::default().fg(theme.dim),
            ));
            lines.push(Line::styled(
                "  ↑↓/jk: Move  Enter/←→: Toggle  w: Save config  Esc/z: Close",
                Style::default().fg(theme.dim),
            ));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
    }
}

fn help_section<'a>(title: &'a str, theme: &TuiTheme) -> Line<'a> {
    Line::styled(
        format!(" {title}"),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_confirm_popup(
    frame: &mut Frame<'_>,
    area: Rect,
    theme: &TuiTheme,
    is_plain: bool,
    title: &str,
    border_color: Color,
    lines: &mut Vec<Line<'_>>,
    items: &[String],
    scroll: usize,
    confirm_yes: bool,
    yes_label: &str,
) {
    const MAX_SHOWN: usize = 5;
    if !items.is_empty() {
        let start = scroll.min(items.len().saturating_sub(MAX_SHOWN));
        let end = (start + MAX_SHOWN).min(items.len());
        if items.len() > 1 {
            lines.push(Line::styled(
                format!("Items ({}..{} of {}):", start + 1, end, items.len()),
                Style::default().fg(theme.dim),
            ));
        }
        for label in &items[start..end] {
            lines.push(Line::styled(
                format!("  - {label}"),
                Style::default().fg(theme.dim),
            ));
        }
        if items.len() > MAX_SHOWN {
            lines.push(Line::styled(
                "  ↑↓/jk: scroll items",
                Style::default().fg(theme.dim),
            ));
        }
    }
    let no_style = if !confirm_yes {
        theme.selected_style(is_plain)
    } else {
        Style::default().fg(theme.fg)
    };
    let yes_style = if confirm_yes {
        theme.selected_style(is_plain)
    } else {
        Style::default().fg(theme.danger)
    };
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::raw("   "),
        Span::styled(" [ No (cancel) ] ", no_style),
        Span::raw("   "),
        Span::styled(yes_label.to_string(), yes_style),
    ]));
    let rect = wrapped_popup_rect(76, lines, 9, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(title.to_string())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    frame.render_widget(
        Paragraph::new(lines.clone())
            .wrap(Wrap { trim: true })
            .block(block)
            .style(Style::default().fg(theme.fg)),
        rect,
    );
}

fn help_pair<'a>(
    l_key: &'a str,
    l_desc: &'a str,
    r_key: &'a str,
    r_desc: &'a str,
    theme: &TuiTheme,
) -> Line<'a> {
    let key_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(theme.fg);
    Line::from(vec![
        Span::styled(format!(" {l_key:<11} "), key_style),
        Span::styled(format!("{l_desc:<19} "), desc_style),
        Span::styled(format!("{r_key:<12} "), key_style),
        Span::styled(r_desc, desc_style),
    ])
}

fn estimate_word_wrapped_rows(line: &Line<'_>, inner_w: usize) -> usize {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    if text.trim().is_empty() || inner_w == 0 {
        return 1;
    }
    let mut rows = 1usize;
    let mut col = 0usize;
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if col == 0 {
            let extra = wlen.saturating_sub(1) / inner_w;
            rows += extra;
            col = ((wlen - 1) % inner_w) + 1;
        } else if col + 1 + wlen <= inner_w {
            col += 1 + wlen;
        } else {
            rows += 1;
            let extra = wlen.saturating_sub(1) / inner_w;
            rows += extra;
            col = ((wlen - 1) % inner_w) + 1;
        }
    }
    rows
}

pub(super) fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width
        .min(area.width.saturating_sub(2).max(1))
        .min(area.width);
    let h = height
        .min(area.height.saturating_sub(2).max(1))
        .min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}
