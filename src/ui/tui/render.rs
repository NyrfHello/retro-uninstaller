use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::config::ThemeName;
use crate::disktree::size::format_bytes;
use crate::scanner::health::HealthTarget;
use crate::scanner::reverse::format_owners_summary;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{
    DisplayRow, GraphMode, Popup, SETTING_ITEMS, SizeMode, TuiState, ViewTab,
};

struct TuiTheme {
    fg: Color,
    accent: Color,
    dim: Color,
    warn: Color,
    danger: Color,
    sel_bg: Color,
    sel_fg: Color,
}

impl TuiTheme {
    fn from_palette(palette: &Palette) -> Self {
        match palette.theme {
            ThemeName::RetroGreen => Self {
                fg: Color::Green,
                accent: Color::LightGreen,
                dim: Color::DarkGray,
                warn: Color::Yellow,
                danger: Color::LightRed,
                sel_bg: Color::Green,
                sel_fg: Color::Black,
            },
            ThemeName::Amber => Self {
                fg: Color::Yellow,
                accent: Color::LightYellow,
                dim: Color::DarkGray,
                warn: Color::LightRed,
                danger: Color::Red,
                sel_bg: Color::Yellow,
                sel_fg: Color::Black,
            },
            ThemeName::Cyber => Self {
                fg: Color::Cyan,
                accent: Color::LightMagenta,
                dim: Color::DarkGray,
                warn: Color::Yellow,
                danger: Color::LightRed,
                sel_bg: Color::Cyan,
                sel_fg: Color::Black,
            },
            ThemeName::Plain => Self {
                fg: Color::Reset,
                accent: Color::Reset,
                dim: Color::Reset,
                warn: Color::Reset,
                danger: Color::Reset,
                sel_bg: Color::Reset,
                sel_fg: Color::Reset,
            },
        }
    }

    fn selected_style(&self, is_plain: bool) -> Style {
        if is_plain {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .bg(self.sel_bg)
                .fg(self.sel_fg)
                .add_modifier(Modifier::BOLD)
        }
    }
}

pub fn draw(
    frame: &mut Frame<'_>,
    state: &TuiState,
    list_state: &mut ListState,
    palette: &Palette,
) {
    let theme = TuiTheme::from_palette(palette);
    let is_plain = palette.theme == ThemeName::Plain;
    let area = frame.area();

    let footer_height = if area.width < 58 {
        4
    } else if area.width < 116 {
        3
    } else {
        2
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(footer_height),
        ])
        .split(area);

    draw_header(frame, chunks[0], state, &theme, is_plain);
    draw_breadcrumb(frame, chunks[1], state, &theme);

    if state.fs_scanning && state.active_tab == ViewTab::Files {
        draw_main_placeholder(frame, chunks[2], "Scanning filesystem...", &theme);
        draw_fs_scanning_modal(frame, area, state, &theme);
    } else if state.apps_scanning && state.active_tab == ViewTab::Apps {
        draw_main_placeholder(
            frame,
            chunks[2],
            "Scanning installed apps & residuals...",
            &theme,
        );
        draw_apps_scanning_modal(frame, area, state, &theme);
    } else if state.health_scanning && state.active_tab == ViewTab::Health {
        draw_main_placeholder(
            frame,
            chunks[2],
            "Scanning system health, launchers & caches...",
            &theme,
        );
        draw_health_scanning_modal(frame, area, state, &theme);
    } else {
        draw_rows_list(frame, chunks[2], state, list_state, &theme, is_plain);
    }

    draw_footer(frame, chunks[3], state, &theme);
    draw_popup(frame, area, state, &theme, is_plain);
}

fn draw_header(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    let tab_files = if state.active_tab == ViewTab::Files {
        "[Files]"
    } else {
        " Files "
    };
    let tab_apps = if state.active_tab == ViewTab::Apps {
        "[Apps]"
    } else {
        " Apps "
    };
    let tab_cue_style = if is_plain {
        Style::default()
    } else {
        Style::default().fg(Color::White)
    };
    let backup_flag = if state.auto_backup { "ON" } else { "OFF" };

    let line = Line::from(vec![
        Span::styled(
            format!(" retro-uninstaller v{} ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{tab_apps} {tab_files} : "),
            Style::default().fg(theme.dim),
        ),
        Span::styled("[Tab]", tab_cue_style),
        Span::styled(
            format!(
                " | Sort: {} {} | {} | Backup: {backup_flag}",
                state.sort_field.label(),
                state.sort_order.arrow(),
                state.size_mode.label()
            ),
            Style::default().fg(theme.dim),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_breadcrumb(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let loc = match state.active_tab {
        ViewTab::Files => state.current_dir_path().display().to_string(),
        ViewTab::Apps => match &state.selected_app_name {
            Some(name) => format!("Apps / {name}"),
            None => "Installed Apps".to_string(),
        },
        ViewTab::Health => {
            let pkg_count = state
                .health_items
                .iter()
                .filter(|i| matches!(i.target, HealthTarget::Package { .. }))
                .count();
            format!(
                "System Health & Junk ({} findings, {} pkg orphans, {} checked)",
                state.health_items.len(),
                pkg_count,
                state.marked_health.len()
            )
        }
    };
    let mut spans = vec![Span::styled(
        format!(" --- {loc} "),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    if state.filter_active || !state.filter_query.is_empty() {
        spans.push(Span::styled(
            format!(" [/{}]", state.filter_query),
            Style::default().fg(theme.warn),
        ));
    }
    if !state.status_msg.is_empty() {
        spans.push(Span::styled(
            format!("  {}", state.status_msg),
            Style::default().fg(theme.fg),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_main_placeholder(frame: &mut Frame<'_>, area: Rect, msg: &str, theme: &TuiTheme) {
    let block = Block::default().borders(Borders::TOP | Borders::BOTTOM);
    let p = Paragraph::new(msg)
        .style(Style::default().fg(theme.dim))
        .block(block);
    frame.render_widget(p, area);
}

fn draw_rows_list(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    list_state: &mut ListState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    let rows = state.visible_rows();
    let max_size = rows
        .iter()
        .map(|r| match r {
            DisplayRow::Parent => 0,
            DisplayRow::FsChild { size_bytes, .. }
            | DisplayRow::App {
                total_bytes: size_bytes,
                ..
            }
            | DisplayRow::AppArtifact { size_bytes, .. } => *size_bytes,
            DisplayRow::Health { item, .. } => item.size_bytes,
        })
        .max()
        .unwrap_or(0);
    let parent_total = state.current_total_bytes();
    let app_tag_width = rows
        .iter()
        .filter_map(|r| match r {
            DisplayRow::App {
                manager, is_orphan, ..
            } => Some(app_manager_tag(manager, *is_orphan).len()),
            DisplayRow::Health { item, .. } => Some(item.kind.label().len() + 2),
            _ => None,
        })
        .max()
        .unwrap_or(14)
        .clamp(14, 28);

    let items: Vec<ListItem<'_>> = if rows.is_empty() {
        let empty_msg = if state.active_tab == ViewTab::Health
            && state.health_loaded
            && state.filter_query.trim().is_empty()
        {
            "  System is clean! No junk caches, broken launchers, or orphans found."
        } else {
            "  (empty)"
        };
        vec![ListItem::new(Line::styled(
            empty_msg,
            Style::default().fg(theme.dim),
        ))]
    } else {
        rows.iter()
            .map(|row| format_row(row, max_size, parent_total, app_tag_width, state, theme))
            .collect()
    };

    let list = List::new(items)
        .block(Block::default().borders(Borders::TOP | Borders::BOTTOM))
        .highlight_style(theme.selected_style(is_plain));

    if rows.is_empty() {
        list_state.select(None);
    } else {
        list_state.select(Some(state.cursor.min(rows.len() - 1)));
    }
    frame.render_stateful_widget(list, area, list_state);
}

fn format_bar_and_pct(size: u64, max_sibling: u64, total: u64, mode: GraphMode) -> String {
    let ratio_bar = if max_sibling > 0 {
        (size as f64 / max_sibling as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = (ratio_bar * 10.0).round() as usize;
    let empty = 10usize.saturating_sub(filled);
    let bar = format!("[{}{}]", "#".repeat(filled), " ".repeat(empty));
    let pct = if total > 0 {
        format!("{:5.1}%", (size as f64 / total as f64) * 100.0)
    } else {
        "  0.0%".to_string()
    };
    match mode {
        GraphMode::Both => format!("{bar} {pct} "),
        GraphMode::Bar => format!("{bar} "),
        GraphMode::Percent => format!("{pct} "),
        GraphMode::None => String::new(),
    }
}

fn format_mtime(secs: u64) -> String {
    if secs == 0 {
        return "---- -- --".to_string();
    }
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

fn app_manager_tag(manager: &str, is_orphan: bool) -> String {
    if is_orphan {
        "[ORPHAN]".to_string()
    } else {
        format!("[{manager}]")
    }
}

fn format_row<'a>(
    row: &DisplayRow,
    max_size: u64,
    parent_total: u64,
    app_tag_width: usize,
    state: &TuiState,
    theme: &TuiTheme,
) -> ListItem<'a> {
    match row {
        DisplayRow::Parent => ListItem::new(Line::from(vec![Span::styled(
            "   .. (parent directory)",
            Style::default().fg(theme.accent),
        )])),
        DisplayRow::FsChild {
            name,
            size_bytes,
            item_count,
            mtime_secs,
            is_dir,
            is_symlink,
            is_cache,
            read_error,
            marked,
            ..
        } => {
            let mark = if *marked { "*" } else { " " };
            let flag = if *read_error {
                "!"
            } else if *is_symlink {
                "@"
            } else if *is_dir {
                "/"
            } else {
                " "
            };
            let size_col = format!("{:>9}", format_bytes(*size_bytes));
            let graph_col =
                format_bar_and_pct(*size_bytes, max_size, parent_total, state.graph_mode);
            let count_col = if state.show_counts {
                format!("{:>7} ", item_count)
            } else {
                String::new()
            };
            let mtime_col = if state.show_mtime {
                format!("{} ", format_mtime(*mtime_secs))
            } else {
                String::new()
            };
            let cache_badge = if *is_cache { " [cache]" } else { "" };
            let name_style = if *read_error {
                Style::default().fg(theme.danger)
            } else if *is_dir {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg)
            };

            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark}{flag} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{size_col} "), Style::default().fg(theme.fg)),
                Span::styled(graph_col, Style::default().fg(theme.fg)),
                Span::styled(count_col, Style::default().fg(theme.dim)),
                Span::styled(mtime_col, Style::default().fg(theme.dim)),
                Span::styled(format!("{name}{cache_badge}"), name_style),
            ]))
        }
        DisplayRow::App {
            name,
            manager,
            is_orphan,
            total_bytes,
            artifact_count,
            ..
        } => {
            let size_col = format!("{:>9}", format_bytes(*total_bytes));
            let graph_col =
                format_bar_and_pct(*total_bytes, max_size, parent_total, state.graph_mode);
            let tag = app_manager_tag(manager, *is_orphan);
            let tag_color = if *is_orphan { theme.warn } else { theme.fg };
            ListItem::new(Line::from(vec![
                Span::styled(format!("  {size_col} "), Style::default().fg(theme.fg)),
                Span::styled(graph_col, Style::default().fg(theme.fg)),
                Span::styled(
                    format!(" {tag:<app_tag_width$}  "),
                    Style::default().fg(tag_color),
                ),
                Span::styled(
                    name.clone(),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" ({artifact_count} path(s))"),
                    Style::default().fg(theme.dim),
                ),
            ]))
        }
        DisplayRow::AppArtifact {
            category,
            path,
            size_bytes,
            marked,
        } => {
            let mark = if *marked { "*" } else { " " };
            let size_col = format!("{:>9}", format_bytes(*size_bytes));
            let graph_col =
                format_bar_and_pct(*size_bytes, max_size, parent_total, state.graph_mode);
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{size_col} "), Style::default().fg(theme.fg)),
                Span::styled(graph_col, Style::default().fg(theme.fg)),
                Span::styled(
                    format!("{:<8} ", category.label()),
                    Style::default().fg(theme.warn),
                ),
                Span::styled(
                    state.paths.display_path(path),
                    Style::default().fg(theme.fg),
                ),
            ]))
        }
        DisplayRow::Health { item, marked } => {
            let checkbox = if *marked { "[x]" } else { "[ ]" };
            let checkbox_style = if *marked {
                Style::default().fg(theme.warn).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dim)
            };
            let size_col = match &item.target {
                HealthTarget::Package { .. } if item.size_bytes == 0 => format!("{:>9}", "-"),
                _ => format!("{:>9}", format_bytes(item.size_bytes)),
            };
            let tag = format!("[{}]", item.kind.label());
            let tag_color = if item.kind.is_safe_default() {
                theme.accent
            } else {
                theme.warn
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {checkbox} "), checkbox_style),
                Span::styled(format!("{size_col} "), Style::default().fg(theme.fg)),
                Span::styled(
                    format!("{tag:<app_tag_width$}  "),
                    Style::default().fg(tag_color),
                ),
                Span::styled(
                    item.display_name.clone(),
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" — {}", item.reason),
                    Style::default().fg(theme.dim),
                ),
            ]))
        }
    }
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let line1 = if state.active_tab == ViewTab::Health {
        let checked_bytes: u64 = state
            .health_items
            .iter()
            .filter(|i| state.marked_health.contains(&i.id))
            .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
        Line::from(vec![Span::styled(
            format!(
                " Reclaimable: {}  Findings: {}  Checked: {} ({})",
                format_bytes(state.current_total_bytes()),
                state.health_items.len(),
                state.marked_health.len(),
                format_bytes(checked_bytes)
            ),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )])
    } else {
        let total_label = match state.size_mode {
            SizeMode::DiskUsage => "Disk usage",
            SizeMode::Apparent => "Apparent",
        };
        Line::from(vec![Span::styled(
            format!(
                " {total_label}: {}  Apparent: {}  Items: {}  Marked: {}",
                format_bytes(state.current_total_bytes()),
                format_bytes(state.current_apparent_bytes()),
                state.current_item_count(),
                state.marked.len()
            ),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )])
    };
    let tab_hint = match state.active_tab {
        ViewTab::Apps => "[Tab] Files",
        ViewTab::Files => "[Tab] Apps",
        ViewTab::Health => match state.health_prev_tab {
            ViewTab::Apps => "[Tab] Files",
            _ => "[Tab] Apps",
        },
    };
    let mut lines = vec![line1];
    if state.active_tab == ViewTab::Health {
        if area.width < 116 {
            lines.push(Line::styled(
                " [↑↓] Move [Space] Check [S] Safe [A] All [i] Info [d] Clean",
                Style::default().fg(theme.dim),
            ));
            lines.push(Line::styled(
                format!(" [Enter] Open [h/Esc] Back {tab_hint} [z] Settings [?] Help [q] Quit"),
                Style::default().fg(theme.dim),
            ));
        } else {
            lines.push(Line::styled(
                " [↑↓] Move [Space] Check [S] Safe [A] All [Enter] Open [i] Info [d] Clean [h/Esc] Back [?] Help [q] Quit",
                Style::default().fg(theme.dim),
            ));
        }
    } else if area.width < 116 {
        lines.push(Line::styled(
            " [↑↓] Move [Enter] Open [Esc] Up [i] Info [d] Delete [p] Purge",
            Style::default().fg(theme.dim),
        ));
        lines.push(Line::styled(
            format!(" [h] Health {tab_hint} [z] Settings [?] Help [q] Quit"),
            Style::default().fg(theme.dim),
        ));
    } else {
        lines.push(Line::styled(
            format!(
                " [↑↓] Move [Enter] Open [Esc] Up [i] Info [d] Delete [p] Purge [h] Health {tab_hint} [z] Settings [?] Help [q] Quit"
            ),
            Style::default().fg(theme.dim),
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn draw_fs_scanning_modal(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let spinner = ["|", "/", "-", "\\"][state.spinner_tick % 4];
    let rect = centered_rect(72, 9, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" Scanning... [{spinner}] "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));
    let cur = state.paths.display_path(&state.fs_progress.current_path);
    let text = vec![
        Line::from(format!("Current: {cur}")),
        Line::from(format!(
            "Items: {}   Dirs: {}   Errors: {}",
            state.fs_progress.items_scanned,
            state.fs_progress.dirs_scanned,
            state.fs_progress.errors
        )),
        Line::from(format!(
            "Disk usage: {}   Apparent size: {}",
            format_bytes(state.fs_progress.disk_bytes),
            format_bytes(state.fs_progress.apparent_bytes)
        )),
        Line::from(""),
        Line::styled("Esc: abort scan   q: quit", Style::default().fg(theme.dim)),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

fn draw_apps_scanning_modal(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let spinner = ["|", "/", "-", "\\"][state.spinner_tick % 4];
    let rect = centered_rect(66, 8, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" Scanning Installed Apps & Residuals [{spinner}] "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));
    let text = vec![
        Line::from(format!("Inspecting: {}", state.apps_progress.current_label)),
        Line::from(format!(
            "Progress: {}/{}",
            state.apps_progress.scanned, state.apps_progress.total
        )),
        Line::from(""),
        Line::styled("Esc: abort scan   q: quit", Style::default().fg(theme.dim)),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

fn draw_health_scanning_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
) {
    let spinner = ["|", "/", "-", "\\"][state.spinner_tick % 4];
    let rect = centered_rect(68, 7, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" Scanning System Health & Junk [{spinner}] "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));
    let stage = state
        .health_progress
        .as_ref()
        .map(|p| p.stage_label.as_str())
        .unwrap_or("Scanning orphans, broken launchers, dead links & caches...");
    let text = vec![
        Line::from(stage),
        Line::from(""),
        Line::styled("Esc: abort scan   q: quit", Style::default().fg(theme.dim)),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

fn draw_popup(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    match &state.popup {
        Popup::None => {}
        Popup::Help => {
            let rect = centered_rect(78, 23, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" retro-uninstaller keybinds ")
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
                    "PgUp/PgDn, ^/G",
                    "Page / Top / End",
                    theme,
                ),
                help_pair(
                    "Enter, →, l",
                    "Open app or dir",
                    "Esc, ←, Bksp",
                    "Back / parent dir",
                    theme,
                ),
                help_pair(
                    "Tab / u",
                    "Switch Apps / Files",
                    "~ / /",
                    "Home dir / Filter",
                    theme,
                ),
                Line::from(""),
                help_section("Sorting & Display", theme),
                help_pair(
                    "s / n",
                    "Sort Size / Name",
                    "C / M",
                    "Sort Items / Mtime",
                    theme,
                ),
                help_pair("a", "Disk vs Apparent", "t", "Dirs before files", theme),
                help_pair(
                    "c / m",
                    "Counts / Mtime",
                    "g / e",
                    "Bar graph / Hidden",
                    theme,
                ),
                Line::from(""),
                help_section("Actions & Safety", theme),
                help_pair(
                    "p / h",
                    "Purge app / Health",
                    "Space",
                    "Mark / check item",
                    theme,
                ),
                help_pair("d", "Delete / clean marked", "T", "Trim cache dirs", theme),
                help_pair(
                    "S / A",
                    "Safe / all (Health)",
                    "i",
                    "Info / owner & refs",
                    theme,
                ),
                help_pair(
                    "B / b",
                    "Auto-backup / Shell",
                    "z / ?",
                    "Settings / Help",
                    theme,
                ),
                help_pair("r", "Rescan current view", "q", "Quit", theme),
                Line::from(""),
                Line::from(vec![
                    Span::styled("   In Confirm:    ", key_style),
                    Span::styled("b", key_style),
                    Span::styled(" Backup  ·  ", desc_style),
                    Span::styled("m", key_style),
                    Span::styled(" Package manager  ·  ", desc_style),
                    Span::styled("k", key_style),
                    Span::styled(" Stop processes", desc_style),
                ]),
                Line::from(""),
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
                Line::from(format!("Modified:      {}", format_mtime(info.mtime_secs))),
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
        } => {
            let rect = centered_rect(76, 13, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" Confirm Safe Deletion ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.warn));
            let backup_str = if state.auto_backup { "ON" } else { "OFF" };
            let preview = targets
                .iter()
                .take(3)
                .map(|p| state.paths.display_path(p))
                .collect::<Vec<_>>()
                .join(", ");
            let more = if targets.len() > 3 {
                format!(" (+{} more)", targets.len() - 3)
            } else {
                String::new()
            };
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
            let lines = vec![
                Line::from(format!("Delete {title} ({})?", format_bytes(*total_bytes))),
                Line::styled(
                    format!("Targets: {preview}{more}"),
                    Style::default().fg(theme.dim),
                ),
                Line::from(format!(
                    "Rollback .tar.gz backup: {backup_str} (press 'b' to toggle)"
                )),
                Line::from(""),
                Line::from(vec![
                    Span::raw("   "),
                    Span::styled(" [ No (cancel) ] ", no_style),
                    Span::raw("   "),
                    Span::styled(" [ Yes (delete) ] ", yes_style),
                ]),
            ];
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
        } => {
            let block = Block::default()
                .title(format!(" Purge Application: {} ", app.name))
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
            let has_non_standalone = app.packages.iter().any(|p| p.manager != "standalone");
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
                Line::from(format!(
                    "Matched user/app paths: {} ({})",
                    app.artifacts.len(),
                    format_bytes(app.total_bytes)
                )),
                Line::from(format!(
                    "Rollback .tar.gz backup: {backup_str} (press 'b' to toggle)"
                )),
            ];
            if !running_procs.is_empty() {
                let stop_str = if *stop_running {
                    "ON (SIGTERM before purge)"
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
            if !references.is_empty() {
                lines.push(Line::from(format!(
                    "User config / mimeapps refs: {} found (listed after purge)",
                    references.len()
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(" [ No ] ", no_style),
                Span::raw("   "),
                Span::styled(" [ Yes, Purge ] ", yes_style),
            ]));
            let lines_rect = &lines;
            let rect = centered_rect(78, (lines_rect.len() as u16 + 4).clamp(13, 19), area);
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::Notice {
            title,
            message,
            is_error,
        } => {
            let line_count = message.lines().count().clamp(3, 10) as u16;
            let rect = centered_rect(76, (line_count + 6).min(18), area);
            frame.render_widget(Clear, rect);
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
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::ConfirmHealthSweep {
            items,
            fs_total_bytes,
            pkg_count,
            confirm_yes,
        } => {
            let fs_count = items.len().saturating_sub(*pkg_count);
            let shown = items.len().min(4);
            let has_more = usize::from(items.len() > 4);
            let pkg_note_rows = usize::from(*pkg_count > 0);
            let rect_h = (9 + shown + has_more + pkg_note_rows).clamp(11, 20) as u16;
            let rect = centered_rect(80, rect_h, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" Confirm System Health & Junk Sweep ")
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
                "Sweep {} selected item(s): {fs_count} disk path(s) ({}) + {pkg_count} orphan pkg(s)",
                items.len(),
                format_bytes(*fs_total_bytes),
            ))];
            for item in items.iter().take(4) {
                lines.push(Line::styled(
                    format!(
                        "  [{}] {} — {}",
                        item.kind.label(),
                        item.display_name,
                        item.reason
                    ),
                    Style::default().fg(theme.dim),
                ));
            }
            if items.len() > 4 {
                lines.push(Line::styled(
                    format!("  ... (+{} more item(s))", items.len() - 4),
                    Style::default().fg(theme.dim),
                ));
            }
            lines.push(Line::from(format!(
                "Rollback .tar.gz backup (disk paths): {backup_str} (press 'b' to toggle)"
            )));
            if *pkg_count > 0 {
                lines.push(Line::styled(
                    "Orphan packages will uninstall via their native package manager.",
                    Style::default().fg(theme.warn),
                ));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(" [ No (cancel) ] ", no_style),
                Span::raw("   "),
                Span::styled(" [ Yes (clean) ] ", yes_style),
            ]));

            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: true })
                    .block(block)
                    .style(Style::default().fg(theme.fg)),
                rect,
            );
        }
        Popup::Settings { cursor } => {
            let rect = centered_rect(76, 17, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(" Settings (z) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent));
            let mut lines = Vec::with_capacity(SETTING_ITEMS.len() + 4);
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
            lines.push(Line::from(""));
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
        Span::styled(format!("   {l_key:<14} "), key_style),
        Span::styled(format!("{l_desc:<20}  "), desc_style),
        Span::styled(format!("{r_key:<15} "), key_style),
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

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeName;
    use crate::paths::SystemPaths;
    use crate::ui::tui::model::ViewTab;
    use crate::ui::tui::scanner_bg::FsNode;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tempfile::TempDir;

    #[test]
    fn renders_scanning_screen_and_file_browser_in_test_backend() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_progress.items_scanned = 42;
        st.fs_progress.current_path = paths.home.join(".config");

        let backend = TestBackend::new(100, 24);
        let mut term = Terminal::new(backend).unwrap();
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let buf_str = format!("{:?}", term.backend().buffer());
        assert!(buf_str.contains("Scanning"));
        assert!(buf_str.contains("42"));

        st.fs_scanning = false;
        st.fs_tree = Some(FsNode {
            name: "home".into(),
            path: paths.home.clone(),
            apparent_size: 2048,
            disk_usage: 4096,
            item_count: 2,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "big-cache".into(),
                path: paths.home.join("big-cache"),
                apparent_size: 2048,
                disk_usage: 4096,
                item_count: 1,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: true,
                read_error: false,
                children: vec![],
            }],
        });

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let browser_str = format!("{:?}", term.backend().buffer());
        assert!(browser_str.contains(&format!("--- {}", paths.home.display())));
        assert!(!browser_str.contains("--- ~ "));
        assert!(browser_str.contains("big-cache"));
        assert!(browser_str.contains("4.0 KB"));
    }

    #[test]
    fn renders_confirm_purge_app_with_processes_and_multiline_notice() {
        use crate::pkgmanager::InstalledPackage;
        use crate::process::RunningProcess;
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.home.join(".bashrc"), "alias dc='discord'\n").unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
        st.apps_scanning = false;
        st.apps = vec![AppFootprint {
            name: "discord".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "discord".into(),
                display_name: "discord".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec!["pacman".into(), "-Rns".into(), "discord".into()],
                standalone_paths: vec![],
            }],
            artifacts: vec![],
            total_bytes: 0,
        }];
        st.open_confirm_purge_app(
            "discord",
            vec![RunningProcess {
                pid: 4242,
                comm: "discord".into(),
                cmdline: "/opt/discord/discord --tray".into(),
            }],
        );

        let backend = TestBackend::new(110, 30);
        let mut term = Terminal::new(backend).unwrap();
        let pal = Palette::new(ThemeName::Plain);
        let mut ls = ListState::default();

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let modal_str = format!("{:?}", term.backend().buffer());
        assert!(modal_str.contains("PID 4242 (discord)"));
        assert!(modal_str.contains("files-only rm"));

        st.popup = Popup::Notice {
            title: "Purge Complete".into(),
            message: "~/.bashrc:1 -> alias dc='discord'\n~/.zshrc:4 -> eval discord".into(),
            is_error: false,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let notice_str = format!("{:?}", term.backend().buffer());
        assert!(notice_str.contains("~/.bashrc:1"));
        assert!(notice_str.contains("~/.zshrc:4"));

        st.popup = Popup::Settings { cursor: 0 };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let settings_str = format!("{:?}", term.backend().buffer());
        assert!(settings_str.contains("Settings"));
        assert!(settings_str.contains("Rollback backup"));
        assert!(settings_str.contains("Color theme"));

        st.popup = Popup::None;
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let buf = term.backend().buffer();
        let apps_str = format!("{buf:?}");
        let apps_pos = apps_str.find("[Apps]").expect("expected [Apps] tab");
        let files_pos = apps_str
            .find(" Files ")
            .expect("expected inactive Files tab");
        assert!(apps_pos < files_pos);
        assert!(apps_str.contains("--- Installed Apps "));
        assert!(!apps_str.contains("Orphan Residuals"));
        assert!(apps_str.contains("[i] Info"));
        assert!(apps_str.contains("[Tab] Files"));
        assert!(apps_str.contains("[d] Delete"));
        assert!(apps_str.contains("[z] Settings"));
        assert!(apps_str.contains("[?] Help"));
        assert!(apps_str.contains("[q] Quit"));

        let header_row: String = (0..110).map(|x| buf[(x, 0)].symbol()).collect();
        let tab_x = header_row.find("[Apps]").expect("[Apps] in header row") as u16;
        let header_tab_x = header_row
            .find(": [Tab]")
            .map(|i| i + 2)
            .expect(": [Tab] in header row") as u16;
        assert!(!buf[(tab_x, 0)].modifier.contains(Modifier::REVERSED));

        let footer_top: String = (0..110).map(|x| buf[(x, 28)].symbol()).collect();
        let footer_row: String = (0..110).map(|x| buf[(x, 29)].symbol()).collect();
        assert!(footer_top.contains("[i] Info"));
        let health_x = footer_row
            .find("[h] Health")
            .expect("[h] Health in footer") as u16;
        let footer_tab_x = footer_row
            .find("[Tab] Files")
            .expect("[Tab] Files in footer") as u16;
        let settings_x = footer_row
            .find("[z] Settings")
            .expect("[z] Settings in footer") as u16;
        let help_x = footer_row.find("[?] Help").expect("[?] Help in footer") as u16;
        let quit_x = footer_row.find("[q] Quit").expect("[q] Quit in footer") as u16;
        assert!(health_x < footer_tab_x);
        assert!(footer_tab_x < settings_x);
        assert!(settings_x < help_x);
        assert!(help_x < quit_x);

        // RetroGreen palette: gray header tabs, white [Tab] cue in header, gray footer bar including [i], [Tab] & [?] Help
        let dark_pal = Palette::new(ThemeName::RetroGreen);
        let dark_theme = TuiTheme::from_palette(&dark_pal);
        term.draw(|f| draw(f, &st, &mut ls, &dark_pal)).unwrap();
        let dark_buf = term.backend().buffer();
        assert_eq!(dark_buf[(tab_x, 0)].fg, dark_theme.dim);
        assert_eq!(dark_buf[(tab_x, 0)].bg, Color::Reset);
        assert!(!dark_buf[(tab_x, 0)].modifier.contains(Modifier::REVERSED));

        assert_eq!(dark_buf[(header_tab_x, 0)].fg, Color::White);
        assert_eq!(dark_buf[(header_tab_x, 0)].bg, Color::Reset);
        assert!(
            !dark_buf[(header_tab_x, 0)]
                .modifier
                .contains(Modifier::REVERSED)
        );

        assert_eq!(dark_buf[(footer_tab_x, 29)].fg, dark_theme.dim);
        assert_eq!(dark_buf[(footer_tab_x, 29)].bg, Color::Reset);
        assert!(
            !dark_buf[(footer_tab_x, 29)]
                .modifier
                .contains(Modifier::REVERSED)
        );

        assert_eq!(dark_buf[(help_x, 29)].fg, dark_theme.dim);
        assert_ne!(dark_buf[(help_x, 29)].fg, Color::White);

        // Help popup renders cleanly without ncdu clutter or clipping
        st.popup = Popup::Help;
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let help_str = format!("{:?}", term.backend().buffer());
        assert!(help_str.contains("retro-uninstaller keybinds"));
        assert!(help_str.contains("Info / owner & refs"));
        assert!(!help_str.contains("ncdu"));
        assert!(help_str.contains("In Confirm:"));
        assert!(help_str.contains("Package manager"));
        assert!(help_str.contains("Stop processes"));
        assert!(help_str.contains("Press Esc, Enter, q, or ? to close"));

        let narrow_backend = TestBackend::new(80, 24);
        let mut narrow_term = Terminal::new(narrow_backend).unwrap();
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let narrow_help = format!("{:?}", narrow_term.backend().buffer());
        assert!(narrow_help.contains("retro-uninstaller keybinds"));
        assert!(narrow_help.contains("Press Esc, Enter, q, or ? to close"));

        // Narrow 80-column terminal keeps [i] Info, [Tab], [z] Settings, [?] Help, and [q] Quit visible
        st.popup = Popup::None;
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let narrow_str = format!("{:?}", narrow_term.backend().buffer());
        assert!(narrow_str.contains("[i] Info"));
        assert!(narrow_str.contains("[Tab] Files"));
        assert!(narrow_str.contains("[z] Settings"));
        assert!(narrow_str.contains("[?] Help"));
        assert!(narrow_str.contains("[q] Quit"));
    }

    #[test]
    fn apps_list_aligns_long_install_tags_and_unbolds_path_count() {
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.apps_scanning = false;
        let steam_art = Artifact {
            category: ArtifactCategory::Data,
            path: paths.home.join(".steam"),
            size_bytes: 4096,
            reason: "data".into(),
        };
        let wd_data = Artifact {
            category: ArtifactCategory::Data,
            path: paths.home.join(".local/share/waydroid"),
            size_bytes: 1024,
            reason: "data".into(),
        };
        let wd_cfg = Artifact {
            category: ArtifactCategory::Config,
            path: paths.home.join(".config/waydroid"),
            size_bytes: 1024,
            reason: "cfg".into(),
        };
        st.apps = vec![
            AppFootprint {
                name: "Steam".into(),
                manager: "native".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![steam_art],
                total_bytes: 4096,
            },
            AppFootprint {
                name: "waydroid".into(),
                manager: "pacman,standalone".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![wd_data, wd_cfg],
                total_bytes: 2048,
            },
        ];

        let backend = TestBackend::new(100, 12);
        let mut term = Terminal::new(backend).unwrap();
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let buf = term.backend().buffer();

        // Main list starts at row 3 (rows: 0=header, 1=breadcrumb, 2=top border)
        let row0: String = (0..100).map(|x| buf[(x, 3)].symbol()).collect();
        let row1: String = (0..100).map(|x| buf[(x, 4)].symbol()).collect();

        assert!(row0.contains("  [native]"));
        assert!(row1.contains("  [pacman,standalone]  waydroid (2 path(s))"));
        let steam_x = row0.find("Steam").expect("Steam column") as u16;
        let waydroid_x = row1.find("waydroid").expect("waydroid column") as u16;
        assert_eq!(steam_x, waydroid_x);

        let count_x = row1.find("(2 path(s))").expect("path count on row1") as u16;
        assert!(buf[(waydroid_x, 4)].modifier.contains(Modifier::BOLD));
        assert!(!buf[(count_x, 4)].modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn renders_info_popup_with_owners_and_references() {
        use crate::pkgmanager::PathOwner;
        use crate::scanner::reverse::{PathReference, PathRelations, ReferenceSource};
        use crate::ui::tui::model::ItemInfo;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.popup = Popup::Info(ItemInfo {
            title: "mytool".into(),
            path: "~/.local/bin/mytool".into(),
            apparent_size: 4096,
            disk_usage: 4096,
            item_count: 1,
            mtime_secs: 0,
            kind: "Regular File".into(),
            safelist_status: "Deletable (with confirmation)".into(),
            relations: Some(PathRelations {
                owners: vec![PathOwner {
                    manager: "pacman",
                    package: "mytool-bin".into(),
                    via_path: Some("/usr/bin/mytool".into()),
                }],
                references: vec![
                    PathReference {
                        source: ReferenceSource::Desktop,
                        origin: paths.data_dir.join("applications/mytool.desktop"),
                        detail: "Exec=".into(),
                    },
                    PathReference {
                        source: ReferenceSource::SystemdUser,
                        origin: paths.config_dir.join("systemd/user/mytool.service"),
                        detail: "ExecStart=".into(),
                    },
                    PathReference {
                        source: ReferenceSource::Dotfile,
                        origin: paths.config_dir.join("fish/config.fish"),
                        detail: "line 12: fish_add_path ~/.local/bin".into(),
                    },
                ],
            }),
        });

        let backend = TestBackend::new(100, 26);
        let mut term = Terminal::new(backend).unwrap();
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("Package owner:"));
        assert!(out.contains("pacman: mytool-bin"));
        assert!(out.contains("Referenced by:"));
        assert!(out.contains("[.desktop]"));
        assert!(out.contains("mytool.desktop"));
        assert!(out.contains("[systemd]"));
        assert!(out.contains("mytool.service"));
        assert!(out.contains("[dotfile]"));
        assert!(out.contains("Press Esc or i to close"));

        // Verify small terminal (height <= 14) never panics in clamp
        let tiny_backend = TestBackend::new(40, 12);
        let mut tiny_term = Terminal::new(tiny_backend).unwrap();
        tiny_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    }

    #[test]
    fn renders_health_tab_checkboxes_reasons_and_confirm_modal() {
        use crate::scanner::health::{HealthItem, HealthKind, HealthTarget};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Health, true, paths.clone());
        let cache_dir = paths.cache_dir.join("stale-cache");
        let desktop = paths.data_dir.join("applications/ghost.desktop");
        let symlink_path = paths.home.join(".local/bin/dead-tool");

        st.apply_health_scan(vec![
            HealthItem {
                id: "cache:stale-cache".into(),
                kind: HealthKind::JunkCache,
                target: HealthTarget::Path(cache_dir),
                display_name: "stale-cache".into(),
                reason: "Cleanable user cache".into(),
                size_bytes: 8192,
            },
            HealthItem {
                id: format!("desktop:{}", desktop.display()),
                kind: HealthKind::BrokenDesktop,
                target: HealthTarget::Path(desktop),
                display_name: "ghost.desktop".into(),
                reason: "Exec target 'ghost-bin' not found".into(),
                size_bytes: 120,
            },
            HealthItem {
                id: format!("link:{}", symlink_path.display()),
                kind: HealthKind::DeadSymlink,
                target: HealthTarget::Path(symlink_path),
                display_name: "dead-tool".into(),
                reason: "Dead symlink -> /opt/missing/tool".into(),
                size_bytes: 0,
            },
            HealthItem {
                id: "pkg:pacman:unused-dep".into(),
                kind: HealthKind::PackageOrphan,
                target: HealthTarget::Package {
                    manager: "pacman".into(),
                    name: "unused-dep".into(),
                },
                display_name: "unused-dep".into(),
                reason: "Orphaned dependency package (pacman)".into(),
                size_bytes: 0,
            },
        ]);
        st.marked_health.insert("cache:stale-cache".into());

        let backend = TestBackend::new(112, 16);
        let mut term = Terminal::new(backend).unwrap();
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let header_line: String = (0..112)
            .map(|x| term.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert!(!header_line.contains("Health"));
        let out = format!("{:?}", term.backend().buffer());

        assert!(out.contains("[x]"));
        assert!(out.contains("[ ]"));
        assert!(out.contains("[BROKEN .desktop]"));
        assert!(out.contains("Exec target 'ghost-bin' not found"));
        assert!(out.contains("Dead symlink -> /opt/missing/tool"));
        assert!(out.contains("[PKG ORPHAN]"));
        assert!(out.contains("[Space] Check"));
        assert!(out.contains("[S] Safe"));
        assert!(out.contains("[A] All"));
        assert!(out.contains("[d] Clean"));
        assert!(out.contains("[h/Esc] Back"));

        // Switching back to Files shows '[h] Health' in the footer and no Health tab in the header
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let files_out = format!("{:?}", term.backend().buffer());
        assert!(files_out.contains("[h] Health"));
        assert!(files_out.contains("[Tab] Apps"));
        st.active_tab = ViewTab::Health;

        st.popup = Popup::ConfirmHealthSweep {
            items: st.health_items.clone(),
            fs_total_bytes: 8312,
            pkg_count: 1,
            confirm_yes: true,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let modal_out = format!("{:?}", term.backend().buffer());
        assert!(modal_out.contains("Confirm System Health & Junk Sweep"));
        assert!(modal_out.contains("3 disk path(s)"));
        assert!(modal_out.contains("1 orphan pkg(s)"));
        assert!(modal_out.contains("[ Yes (clean) ]"));
    }
}
