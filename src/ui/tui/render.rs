use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::backup::backup_storage_summary;
use crate::config::ThemeName;
use crate::disktree::size::{format_bytes, format_unix_timestamp};
use crate::process::RunningProcess;
use crate::scanner::references::ConfigReference;
use crate::scanner::reverse::format_owners_summary;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{
    DeepFindStatus, DisplayRow, GraphMode, HealthKind, Popup, SETTING_ITEMS, SizeMode, ToolScreen,
    TuiState, ViewTab,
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

fn footer_height_for_width(area_width: u16) -> u16 {
    if area_width < 56 {
        7
    } else if area_width < 77 {
        6
    } else if area_width < 88 {
        5
    } else {
        3
    }
}

pub fn visible_list_height(area_width: u16, area_height: u16) -> usize {
    let footer_height = footer_height_for_width(area_width);
    usize::from(area_height.saturating_sub(2 + footer_height + 2).max(1))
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

    let footer_height = footer_height_for_width(area.width);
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
    draw_breadcrumb(frame, chunks[1], state, &theme, is_plain);

    if state.active_screen.is_none() && state.fs_scanning && state.active_tab == ViewTab::Files {
        draw_main_placeholder(frame, chunks[2], "Scanning filesystem...", &theme);
        draw_fs_scanning_modal(frame, area, state, &theme);
    } else if state.active_screen.is_none()
        && state.apps_scanning
        && state.active_tab == ViewTab::Apps
    {
        draw_main_placeholder(
            frame,
            chunks[2],
            "Scanning installed apps & residuals...",
            &theme,
        );
        draw_apps_scanning_modal(frame, area, state, &theme);
    } else if state.active_screen == Some(ToolScreen::Health) && state.health_scanning {
        draw_health_scanning_modal(frame, chunks[2], state, &theme);
    } else {
        draw_rows_list(frame, chunks[2], state, list_state, &theme, is_plain);
    }

    draw_footer(frame, chunks[3], state, &theme);
    draw_popup(frame, area, state, &theme, is_plain);
    if state.action_running {
        draw_action_modal(frame, area, state, &theme);
    }
}

fn draw_header(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    let in_browser = state.active_screen.is_none();
    let tab_files = if in_browser && state.active_tab == ViewTab::Files {
        "[Files]"
    } else {
        " Files "
    };
    let tab_apps = if in_browser && state.active_tab == ViewTab::Apps {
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
    let bg_fs_note = if state.active_screen.is_none()
        && state.fs_scanning
        && state.active_tab == ViewTab::Apps
    {
        " | Indexing /..."
    } else {
        ""
    };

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
                " | Sort: {} {} | {} | Backup: {backup_flag}{bg_fs_note}",
                state.sort_field.label(),
                state.sort_order.arrow(),
                state.size_mode.label()
            ),
            Style::default().fg(theme.dim),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn truncate_left(text: &str, max_chars: usize) -> String {
    let len = text.chars().count();
    if len <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return ".".repeat(max_chars);
    }
    let tail: String = text.chars().skip(len - (max_chars - 3)).collect();
    format!("...{tail}")
}

fn draw_breadcrumb(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
    is_plain: bool,
) {
    let loc = match state.active_screen {
        Some(ToolScreen::Health) => "System Health (^h)".to_string(),
        Some(ToolScreen::Restore) => "Rollback Restore (^r)".to_string(),
        Some(ToolScreen::Trash) => "FreeDesktop Trash (^t)".to_string(),
        None => match state.active_tab {
            ViewTab::Files => state.current_dir_path().display().to_string(),
            ViewTab::Apps => match &state.selected_app_name {
                Some(name) => format!("Apps / {name}"),
                None => "Installed Apps".to_string(),
            },
        },
    };
    let show_deep = state.active_screen.is_none()
        && (state.active_tab == ViewTab::Files || state.selected_app_name.is_some())
        && state.filter_deep;
    let cursor_extra = usize::from(state.filter_active);
    let deep_extra = if show_deep { 7 } else { 0 };
    let max_query_chars = (area.width as usize).saturating_sub(18 + cursor_extra + deep_extra);
    let shown_query = truncate_left(&state.filter_query, max_query_chars);
    // "[Find: " (7) + shown_query + cursor + "] [f]" (5) + optional " [deep]" (7)
    let find_len = 12 + cursor_extra + deep_extra + shown_query.chars().count();
    let max_loc_chars = (area.width as usize).saturating_sub(find_len + 6);
    let prefix = if max_loc_chars >= 4 {
        format!(" --- {} ", truncate_left(&loc, max_loc_chars))
    } else {
        " --- ".to_string()
    };

    let mut spans = vec![Span::styled(
        prefix,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];

    let find_style = if state.filter_active || !state.filter_query.is_empty() {
        Style::default().fg(theme.warn)
    } else {
        Style::default().fg(theme.dim)
    };
    let cue_style = if is_plain {
        Style::default()
    } else {
        Style::default().fg(Color::White)
    };
    if state.filter_active {
        let cursor = if state.search_cursor_on { "|" } else { " " };
        spans.push(Span::styled(format!("[Find: {shown_query}"), find_style));
        spans.push(Span::styled(
            cursor,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled("] ", find_style));
    } else {
        spans.push(Span::styled(format!("[Find: {shown_query}] "), find_style));
    }
    spans.push(Span::styled("[f]", cue_style));
    if show_deep {
        spans.push(Span::styled(
            " [deep]",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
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
            | DisplayRow::AppArtifact { size_bytes, .. }
            | DisplayRow::TrashEntry { size_bytes, .. } => *size_bytes,
            DisplayRow::BackupEntry { summary, .. } => summary.archive_size_bytes,
            DisplayRow::HealthItem { entry, .. } => entry.size_bytes,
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
            _ => None,
        })
        .max()
        .unwrap_or(14)
        .clamp(14, 28);

    let items: Vec<ListItem<'_>> = if rows.is_empty() {
        vec![ListItem::new(Line::styled(
            "  (empty)",
            Style::default().fg(theme.dim),
        ))]
    } else {
        rows.iter()
            .map(|row| format_row(row, max_size, parent_total, app_tag_width, state, theme))
            .collect()
    };

    let list_title = match state.active_screen {
        Some(ToolScreen::Health) => " Category / Size / Target / Issue ".to_string(),
        Some(ToolScreen::Restore) => " Date / Size / Entries / Target / Archive ".to_string(),
        Some(ToolScreen::Trash) => " Size / Usage / Deleted (UTC) / Original Path ".to_string(),
        None => match state.active_tab {
            ViewTab::Files => match state.deep_find_status() {
                Some(DeepFindStatus::Threshold) => {
                    " Size / Usage / Items / Name (deep: type 2+ chars or >size/type:) ".to_string()
                }
                Some(DeepFindStatus::Hits { shown, total }) => {
                    if total > shown {
                        format!(" Size / Usage / Relative Path (top {shown} of {total} hits) ")
                    } else {
                        format!(" Size / Usage / Relative Path ({total} hit(s)) ")
                    }
                }
                None => " Size / Usage / Items / Name ".to_string(),
            },
            ViewTab::Apps => {
                if state.selected_app_name.is_some() {
                    " Size / Usage / Type / Path ".to_string()
                } else {
                    " Size / Usage / Source / Application ".to_string()
                }
            }
        },
    };

    let list = List::new(items)
        .block(
            Block::default()
                .title(Span::styled(list_title, Style::default().fg(theme.dim)))
                .borders(Borders::TOP | Borders::BOTTOM),
        )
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
                format!("{} ", format_unix_timestamp(*mtime_secs))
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
            pkg_bytes,
            total_bytes,
            artifact_count,
            marked,
        } => {
            let mark = if *marked { "*" } else { " " };
            let size_col = format!("{:>9}", format_bytes(*total_bytes));
            let graph_col =
                format_bar_and_pct(*total_bytes, max_size, parent_total, state.graph_mode);
            let tag = app_manager_tag(manager, *is_orphan);
            let tag_color = if *is_orphan { theme.warn } else { theme.fg };
            let detail_label = if *pkg_bytes > 0 && *artifact_count > 0 {
                format!(
                    " ({artifact_count} path(s), pkg {})",
                    format_bytes(*pkg_bytes)
                )
            } else if *pkg_bytes > 0 {
                format!(" (pkg {})", format_bytes(*pkg_bytes))
            } else {
                format!(" ({artifact_count} path(s))")
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{size_col} "), Style::default().fg(theme.fg)),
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
                Span::styled(detail_label, Style::default().fg(theme.dim)),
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
        DisplayRow::TrashEntry {
            original_path,
            deletion_date,
            size_bytes,
            is_dir,
            is_symlink,
            marked,
            ..
        } => {
            let mark = if *marked { "*" } else { " " };
            let size_col = format!("{:>9}", format_bytes(*size_bytes));
            let graph_col =
                format_bar_and_pct(*size_bytes, max_size, parent_total, state.graph_mode);
            let date_short = deletion_date
                .chars()
                .take(16)
                .collect::<String>()
                .replace('T', " ");
            let suffix = if *is_symlink {
                "@"
            } else if *is_dir {
                "/"
            } else {
                ""
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{size_col} "), Style::default().fg(theme.fg)),
                Span::styled(graph_col, Style::default().fg(theme.fg)),
                Span::styled(
                    format!(" {date_short:<16}  "),
                    Style::default().fg(theme.dim),
                ),
                Span::styled(
                    format!("{}{suffix}", state.paths.display_path(original_path)),
                    Style::default().fg(theme.fg),
                ),
            ]))
        }
        DisplayRow::BackupEntry { summary, marked } => {
            let mark = if *marked { "*" } else { " " };
            let date_col = format_unix_timestamp(summary.created_unix_secs);
            let size_col = format!("{:>9}", format_bytes(summary.archive_size_bytes));
            let entries_col = format!("{:>4} path(s)", summary.entry_count);
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{date_col}  "), Style::default().fg(theme.dim)),
                Span::styled(format!("{size_col}  "), Style::default().fg(theme.fg)),
                Span::styled(format!("{entries_col}  "), Style::default().fg(theme.warn)),
                Span::styled(
                    summary.target.clone(),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" ({})", summary.file_name),
                    Style::default().fg(theme.dim),
                ),
            ]))
        }
        DisplayRow::HealthItem { entry, marked } => {
            let mark = if *marked { "*" } else { " " };
            let badge = format!("{:<8}", entry.kind.badge());
            let size_col = if entry.size_bytes > 0 {
                format!("{:>9}", format_bytes(entry.size_bytes))
            } else {
                format!("{:>9}", "-")
            };
            let badge_color = match entry.kind {
                HealthKind::BrokenDesktop
                | HealthKind::BrokenSystemd
                | HealthKind::DeadSymlink
                | HealthKind::BrokenMimeapp { .. } => theme.warn,
                HealthKind::ManagerOrphan { .. } | HealthKind::OrphanResidual => theme.accent,
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{mark} "),
                    Style::default().fg(if *marked { theme.warn } else { theme.dim }),
                ),
                Span::styled(format!("{badge}  "), Style::default().fg(badge_color)),
                Span::styled(format!("{size_col}  "), Style::default().fg(theme.fg)),
                Span::styled(entry.label.clone(), Style::default().fg(theme.fg)),
                Span::styled(
                    format!("  ({})", entry.reason),
                    Style::default().fg(theme.dim),
                ),
            ]))
        }
    }
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let total_label = match state.size_mode {
        SizeMode::DiskUsage => "Disk usage",
        SizeMode::Apparent => "Apparent",
    };
    let marked_count = match state.active_screen {
        Some(ToolScreen::Trash) => state.marked_trash.len(),
        Some(ToolScreen::Restore) => state.marked_backups.len(),
        Some(ToolScreen::Health) => state.marked_health.len(),
        _ if state.active_tab == ViewTab::Apps && state.selected_app_name.is_none() => {
            state.marked_apps.len()
        }
        _ => state.marked.len(),
    };
    let mut lines = Vec::new();
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if area.width < 77 {
        lines.push(Line::styled(
            format!(
                " {total_label}: {}  Apparent: {}",
                format_bytes(state.current_total_bytes()),
                format_bytes(state.current_apparent_bytes()),
            ),
            accent_bold,
        ));
        lines.push(Line::styled(
            format!(
                " Items: {}  Marked: {}",
                state.current_item_count(),
                marked_count
            ),
            accent_bold,
        ));
    } else {
        lines.push(Line::from(vec![Span::styled(
            format!(
                " {total_label}: {}  Apparent: {}  Items: {}  Marked: {}",
                format_bytes(state.current_total_bytes()),
                format_bytes(state.current_apparent_bytes()),
                state.current_item_count(),
                marked_count
            ),
            accent_bold,
        )]));
    }
    let tab_hint = if state.active_screen.is_some() {
        match state.active_tab {
            ViewTab::Apps => "[Tab] Apps",
            ViewTab::Files => "[Tab] Files",
        }
    } else if state.active_tab == ViewTab::Apps {
        "[Tab] Files"
    } else {
        "[Tab] Apps"
    };
    let action_line_1 = match state.active_screen {
        Some(ToolScreen::Health) => {
            " [↑↓] Move [Space] Mark [i] Info [f] Search [d] Clean/Fix [r] Rescan"
        }
        Some(ToolScreen::Restore) => {
            " [↑↓] Move [Space] Mark [i] Manifest [Enter] Restore [d] Del [P] Prune"
        }
        Some(ToolScreen::Trash) => {
            " [↑↓] Move [Space] Mark [i] Info [Enter] Restore [d] Del [E] Empty"
        }
        None => {
            " [↑↓] Move [Enter] Open [Esc] Up [i] Info [f] Search [d] Delete [x] Trash [p] Purge"
        }
    };
    let tools_line =
        format!(" {tab_hint} [^h] Health [^r] Restore [^t] Trash [z] Settings [?] Help [q] Quit");
    if area.width < 88 {
        if let Some((part1, part2)) = action_line_1
            .split_once(" [d] ")
            .or_else(|| action_line_1.split_once(" [Enter] "))
        {
            let sep = if action_line_1.contains(" [d] ") {
                " [d] "
            } else {
                " [Enter] "
            };
            lines.push(Line::styled(part1, Style::default().fg(theme.dim)));
            lines.push(Line::styled(
                format!(" {sep}{part2}"),
                Style::default().fg(theme.dim),
            ));
        } else {
            lines.push(Line::styled(action_line_1, Style::default().fg(theme.dim)));
        }
        lines.push(Line::styled(
            format!(" {tab_hint} [^h] Health [^r] Restore [^t] Trash"),
            Style::default().fg(theme.dim),
        ));
        lines.push(Line::styled(
            " [z] Settings [?] Help [q] Quit",
            Style::default().fg(theme.dim),
        ));
    } else {
        lines.push(Line::styled(action_line_1, Style::default().fg(theme.dim)));
        lines.push(Line::styled(tools_line, Style::default().fg(theme.dim)));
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
    let rect = centered_rect(66, 8, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" Scanning System Health [{spinner}] "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));
    let text = vec![
        Line::from("Scanning system health..."),
        Line::from("Desktops, systemd units, mimeapps, symlinks & orphans"),
        Line::from(""),
        Line::styled("Esc: abort scan   q: quit", Style::default().fg(theme.dim)),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

fn draw_action_modal(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: &TuiTheme) {
    let spinner = ["|", "/", "-", "\\"][state.spinner_tick % 4];
    let rect = centered_rect(72, 8, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" {} [{spinner}] ", state.action_title))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.warn));
    let (done, total) = state.action_progress;
    let progress_line = if total > 0 {
        format!("Progress: {done}/{total}")
    } else {
        "Working...".to_string()
    };
    let text = vec![
        Line::from(state.action_detail.clone()),
        Line::from(progress_line),
        Line::from(""),
        Line::styled(
            "Esc: cancel pending work   q: quit",
            Style::default().fg(theme.dim),
        ),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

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

#[allow(clippy::too_many_arguments)]
fn push_purge_safety_lines(
    lines: &mut Vec<Line<'_>>,
    theme: &TuiTheme,
    purge_native: bool,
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
            let rect = centered_rect(78, 18, area);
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
            push_purge_safety_lines(
                &mut lines,
                theme,
                *purge_native,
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
            push_purge_safety_lines(
                &mut lines,
                theme,
                *purge_native,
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
                installed_size_bytes: 0,
            }],
            artifacts: vec![],
            pkg_bytes: 0,
            residual_bytes: 0,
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
        assert!(modal_str.contains("Clean App Files: discord"));
        assert!(modal_str.contains("[ Yes, Clean Files ]"));

        if let Popup::ConfirmPurgeApp {
            ref mut purge_native,
            ..
        } = st.popup
        {
            *purge_native = true;
        }
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let native_modal_str = format!("{:?}", term.backend().buffer());
        assert!(native_modal_str.contains("Purge Application: discord"));
        assert!(native_modal_str.contains("[ Yes, Uninstall & Purge ]"));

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
        assert!(apps_str.contains("[f] Search"));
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
        let info_x = footer_top.find("[i] Info").expect("[i] Info in footer") as u16;
        let search_x = footer_top.find("[f] Search").expect("[f] Search in footer") as u16;
        assert!(info_x < search_x);
        let footer_tab_x = footer_row
            .find("[Tab] Files")
            .expect("[Tab] Files in footer") as u16;
        let settings_x = footer_row
            .find("[z] Settings")
            .expect("[z] Settings in footer") as u16;
        let help_x = footer_row.find("[?] Help").expect("[?] Help in footer") as u16;
        let quit_x = footer_row.find("[q] Quit").expect("[q] Quit in footer") as u16;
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
        assert!(help_str.contains("Find / Search list"));
        assert!(help_str.contains("Lock / clear Find"));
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

        // Verify idle '[Find: ] [f]' renders, blinking '|' toggles without '_', and locked omits cursor
        st.popup = Popup::None;
        st.filter_active = false;
        st.filter_query.clear();
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let idle_str = format!("{:?}", narrow_term.backend().buffer());
        assert!(idle_str.contains("[Find: ] [f]"));

        st.filter_active = true;
        st.filter_query = "disc".into();
        st.search_cursor_on = true;
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let blink_on_row: String = (0..80)
            .map(|x| narrow_term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(blink_on_row.contains("[Find: disc|] [f]"));
        assert!(!blink_on_row.contains('_'));

        st.search_cursor_on = false;
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let blink_off_row: String = (0..80)
            .map(|x| narrow_term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(blink_off_row.contains("[Find: disc ] [f]"));
        assert!(!blink_off_row.contains("disc|"));

        st.filter_active = false;
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let narrow_str = format!("{:?}", narrow_term.backend().buffer());
        assert!(narrow_str.contains("[Find: disc] [f]"));
        assert!(narrow_str.contains("[i] Info"));
        assert!(narrow_str.contains("[f] Search"));
        assert!(narrow_str.contains("[Tab] Files"));
        assert!(narrow_str.contains("[z] Settings"));
        assert!(narrow_str.contains("[?] Help"));
        assert!(narrow_str.contains("[q] Quit"));

        // Long paths truncate cleanly so '[Find: ] [f]' stays visible, and giant queries preserve tail + '|' + '[f]'
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        st.scan_root = st
            .paths
            .home
            .join("very/deeply/nested/workspace/project/subdirectory/that/keeps/going");
        st.fs_tree = Some(FsNode {
            name: "going".into(),
            path: st.scan_root.clone(),
            apparent_size: 0,
            disk_usage: 0,
            item_count: 1,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![],
        });
        st.filter_query.clear();
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let long_path_row: String = (0..80)
            .map(|x| narrow_term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(long_path_row.contains("..."));
        assert!(long_path_row.contains("[Find: ] [f]"));

        st.filter_active = true;
        st.search_cursor_on = true;
        st.filter_query =
            "super-long-search-query-that-exceeds-eighty-columns-easily-end-tail".into();
        narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let long_query_row: String = (0..80)
            .map(|x| narrow_term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(long_query_row.contains("end-tail|] [f]"));

        // Medium-narrow width (64 cols, between 58 and 73) gets 4 footer rows so bottom actions are not clipped
        st.filter_active = false;
        st.filter_query.clear();
        let mid_backend = TestBackend::new(64, 16);
        let mut mid_term = Terminal::new(mid_backend).unwrap();
        mid_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let mid_str = format!("{:?}", mid_term.backend().buffer());
        assert!(mid_str.contains("[Tab] Apps"));
        assert!(mid_str.contains("[z] Settings"));
        assert!(mid_str.contains("[?] Help"));
        assert!(mid_str.contains("[q] Quit"));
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
                pkg_bytes: 0,
                residual_bytes: 4096,
                total_bytes: 4096,
            },
            AppFootprint {
                name: "waydroid".into(),
                manager: "pacman,standalone".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![wd_data, wd_cfg],
                pkg_bytes: 0,
                residual_bytes: 2048,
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
    fn renders_indexing_hint_flat_badge_batch_purge_deps_mimeapps_and_wrapped_notice() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::references::ConfigReference;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;
        use std::path::PathBuf;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(PathBuf::from("/"), ViewTab::Apps, true, paths.clone());
        st.fs_scanning = true;
        st.apps_scanning = false;
        st.apps_loaded = true;
        let alpha = AppFootprint {
            name: "alpha".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "alpha".into(),
                display_name: "Alpha".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 1024,
            }],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: paths.config_dir.join("alpha"),
                size_bytes: 512,
                reason: "cfg".into(),
            }],
            pkg_bytes: 1024,
            residual_bytes: 512,
            total_bytes: 1536,
        };
        st.apps = vec![alpha.clone()];
        st.marked_apps.insert("alpha".into());

        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        let backend = TestBackend::new(100, 28);
        let mut term = Terminal::new(backend).unwrap();

        // Apps tab shows `| Indexing /...` while FS root scan runs in background and '*' mark at row start
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("| Indexing /..."));
        assert!(out.contains("*    1.5 KB"));
        assert!(out.contains("alpha"));

        // ConfirmPurgeApp renders Required By, removal_preview, and mimeapps toggle
        st.popup = Popup::ConfirmPurgeApp {
            app: alpha.clone(),
            confirm_yes: false,
            purge_native: true,
            running_procs: vec![],
            stop_running: false,
            references: vec![ConfigReference {
                path: paths.config_dir.join("mimeapps.list"),
                line_number: 2,
                line_preview: "text/plain=alpha.desktop".into(),
                is_mimeapps: true,
            }],
            required_by: vec!["desktop-meta".into()],
            removal_preview: vec!["alpha (1.0 KiB)".into()],
            clean_mimeapps: true,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("Required By: desktop-meta"));
        assert!(out.contains("Pkg removal preview: alpha"));
        assert!(out.contains("Clean mimeapps.list handlers (1): ON"));

        // ConfirmPurgeBatch + 10-item Settings ('Deep scan') + wrapped long single-line Notice
        st.popup = Popup::ConfirmPurgeBatch {
            apps: vec![alpha],
            confirm_yes: false,
            purge_native: true,
            running_procs: vec![],
            stop_running: false,
            references: vec![],
            required_by: vec!["batch-meta".into()],
            removal_preview: vec![],
            clean_mimeapps: false,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("Batch Purge 1 Applications"));
        assert!(out.contains("Required By: batch-meta"));

        st.popup = Popup::Settings { cursor: 9 };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("Deep home dotfile scan"));

        st.popup = Popup::Notice {
            title: "Notice".into(),
            message: "First sentence of long notice continues well past eighty columns so wrapped_popup_rect must expand height cleanly TAIL_MARKER".into(),
            is_error: false,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("TAIL_MARKER"));

        // Files tab with deep find badge [deep] when active, and clean [f] when flat
        st.popup = Popup::None;
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        st.filter_active = true;
        st.filter_deep = false;
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let flat_out = format!("{:?}", term.backend().buffer());
        assert!(!flat_out.contains("[flat]") && !flat_out.contains("[deep]"));
        st.filter_deep = true;
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let deep_out = format!("{:?}", term.backend().buffer());
        assert!(deep_out.contains("[deep]"));
    }

    #[test]
    fn header_excludes_tool_screens_footer_shows_ctrl_shortcuts_and_help_fits_80x24() {
        use crate::ui::tui::model::ToolScreen;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();

        // Check header vs footer isolation at 100x28
        let backend = TestBackend::new(100, 28);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let buf = term.backend().buffer();
        let row0: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        let footer: String = (24..28)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol())
            .collect();
        assert!(row0.contains("Apps") && row0.contains("[Files]"));
        assert!(
            !row0.contains("Health") && !row0.contains("Restore") && !row0.contains("Trash"),
            "header must stay limited to Apps/Files: {row0}"
        );
        assert!(
            footer.contains("[^h] Health")
                && footer.contains("[^r] Restore")
                && footer.contains("[^t] Trash")
                && footer.contains("[x] Trash"),
            "footer missing shortcuts: {footer}"
        );

        // When inside a ToolScreen on 80x24, header dims both tabs (no brackets) and omits tool names
        st.active_screen = Some(ToolScreen::Health);
        let small = TestBackend::new(80, 24);
        let mut small_term = Terminal::new(small).unwrap();
        small_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let sbuf = small_term.backend().buffer();
        let srow0: String = (0..80).map(|x| sbuf[(x, 0)].symbol()).collect();
        assert!(!srow0.contains("[Apps]") && !srow0.contains("[Files]"));
        assert!(!srow0.contains("Health") && !srow0.contains("Restore"));

        // Help modal renders new keybinds AND fits cleanly at 80x24
        st.active_screen = None;
        st.popup = Popup::Help;
        small_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let help_out = format!("{:?}", small_term.backend().buffer());
        assert!(help_out.contains("Find / Search list"));
        assert!(help_out.contains("Move to Trash"));
        assert!(help_out.contains("^h"));
        assert!(help_out.contains("^r"));
        assert!(help_out.contains("^t"));
        assert!(help_out.contains("Press Esc, Enter, q, or ? to close"));
    }

    #[test]
    fn renders_trash_screen_and_trash_confirmation_popups() {
        use crate::trash::TrashItem;
        use crate::ui::tui::model::ToolScreen;
        use std::path::PathBuf;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.active_screen = Some(ToolScreen::Trash);
        st.trash_items = vec![TrashItem {
            id: "stale.log".into(),
            data_path: PathBuf::from("/tmp/files/stale.log"),
            info_path: PathBuf::from("/tmp/info/stale.log.trashinfo"),
            original_path: paths.home.join("Downloads/stale.log"),
            deletion_date: "2026-12-08T01:02:03".into(),
            deleted_unix_secs: 100,
            size_bytes: 4096,
            is_dir: false,
            is_symlink: false,
        }];
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        let backend = TestBackend::new(100, 24);
        let mut term = Terminal::new(backend).unwrap();

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("FreeDesktop Trash (^t)"));
        assert!(out.contains("Downloads/stale.log"));

        st.popup = Popup::ConfirmTrash {
            title: "1 item".into(),
            targets: vec![paths.home.join("Downloads/stale.log")],
            total_bytes: 4096,
            confirm_yes: false,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains("Confirm Move to Trash"));

        st.popup = Popup::ConfirmRestoreTrash {
            items: st.trash_items.clone(),
            confirm_yes: true,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains("Restore from Trash"));

        st.popup = Popup::ConfirmEmptyTrash {
            count: 1,
            total_bytes: 4096,
            confirm_yes: false,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains("Empty Trash"));
    }

    #[test]
    fn renders_restore_screen_and_restore_prune_manifest_popups() {
        use crate::backup::BackupSummary;
        use crate::ui::tui::model::ToolScreen;
        use std::path::PathBuf;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.active_screen = Some(ToolScreen::Restore);
        let summary = BackupSummary {
            archive_path: PathBuf::from("/tmp/retro/discord.tar.gz"),
            file_name: "discord.tar.gz".into(),
            target: "discord".into(),
            created_unix_secs: 1_700_000_000,
            entry_count: 3,
            archive_size_bytes: 8192,
        };
        st.backups = vec![summary.clone()];

        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        let backend = TestBackend::new(100, 24);
        let mut term = Terminal::new(backend).unwrap();

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("Rollback Restore (^r)"));
        assert!(out.contains("discord.tar.gz"));

        st.popup = Popup::ConfirmRestore {
            summary: summary.clone(),
            collisions: vec![st.paths.config_dir.join("mimeapps.list")],
            confirm_yes: false,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let restore_out = format!("{:?}", term.backend().buffer());
        assert!(restore_out.contains("Restore Rollback Archive"));
        assert!(restore_out.contains("Overwriting 1 existing destination(s)"));

        st.popup = Popup::BackupManifest {
            summary: summary.clone(),
            entries: vec![PathBuf::from("/home/user/.config/discord")],
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains(".config/discord"));

        st.popup = Popup::ConfirmPruneBackups {
            doomed: vec![summary],
            keep_count: 5,
            confirm_yes: true,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains("Prune Old Backups"));
    }

    #[test]
    fn renders_health_screen_scanning_state_and_confirm_health_clean() {
        use crate::ui::tui::model::{HealthEntry, HealthKind, ToolScreen};
        use std::path::PathBuf;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.active_screen = Some(ToolScreen::Health);
        st.health_scanning = true;

        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        let backend = TestBackend::new(100, 24);
        let mut term = Terminal::new(backend).unwrap();

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        assert!(format!("{:?}", term.backend().buffer()).contains("Scanning system health..."));

        st.health_scanning = false;
        st.health_loaded = true;
        let entry = HealthEntry {
            id: "desktop:dead.desktop".into(),
            kind: HealthKind::BrokenDesktop,
            label: paths
                .data_dir
                .join("applications/dead.desktop")
                .display()
                .to_string(),
            path: Some(paths.data_dir.join("applications/dead.desktop")),
            size_bytes: 256,
            reason: "Broken .desktop launcher (missing 'dead-bin')".into(),
        };
        let mime_entry = HealthEntry {
            id: "mime:4".into(),
            kind: HealthKind::BrokenMimeapp { line_number: 4 },
            label: format!(
                "{}:4 (text/plain=dead.desktop)",
                paths.display_path(&paths.config_dir.join("mimeapps.list"))
            ),
            path: Some(paths.config_dir.join("mimeapps.list")),
            size_bytes: 0,
            reason: "Broken mimeapps.list handler".into(),
        };
        let orphan_entry = HealthEntry {
            id: "pkg:pacman:unused-lib".into(),
            kind: HealthKind::ManagerOrphan {
                manager: "pacman".into(),
                package: "unused-lib".into(),
            },
            label: "[pacman] unused-lib".into(),
            path: None,
            size_bytes: 0,
            reason: "Unused package manager orphan".into(),
        };
        st.health_items = vec![entry.clone(), mime_entry.clone(), orphan_entry.clone()];

        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let out = format!("{:?}", term.backend().buffer());
        assert!(out.contains("System Health (^h)"));
        assert!(out.contains("dead.desktop"));
        assert!(out.contains("unused-lib"));

        st.popup = Popup::ConfirmHealthClean {
            entries: vec![entry, mime_entry, orphan_entry],
            total_bytes: 256,
            confirm_yes: false,
            scroll: 0,
        };
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let popup_out = format!("{:?}", term.backend().buffer());
        assert!(popup_out.contains("Confirm Health Cleanup"));
        assert!(popup_out.contains("press 'b' to toggle"));
        let _ = PathBuf::new();
    }

    #[test]
    fn final_review_help_fits_72x20_health_modal_and_utf8_trash_date() {
        use crate::trash::TrashItem;
        use crate::ui::tui::model::ToolScreen;
        use std::path::PathBuf;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();

        // 1. Help modal at 72x20 shows all actions including footer keybinds + close line
        st.popup = Popup::Help;
        let mut tiny_term = Terminal::new(TestBackend::new(72, 20)).unwrap();
        tiny_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let help_72 = format!("{:?}", tiny_term.backend().buffer());
        assert!(help_72.contains("Actions & Safety"));
        assert!(help_72.contains("^h"));
        assert!(help_72.contains("^r"));
        assert!(help_72.contains("^t"));
        assert!(help_72.contains("Press Esc, Enter, q, or ? to close"));

        // 2. Health scanning modal renders spinner & abort hint
        st.popup = Popup::None;
        st.active_screen = Some(ToolScreen::Health);
        st.health_scanning = true;
        tiny_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let health_modal = format!("{:?}", tiny_term.backend().buffer());
        assert!(health_modal.contains("Scanning System Health"));
        assert!(health_modal.contains("Esc: abort scan"));

        // 3. Trash item with multi-byte UTF-8 inside DeletionDate around byte 16 must never panic
        st.health_scanning = false;
        st.active_screen = Some(ToolScreen::Trash);
        st.trash_items = vec![TrashItem {
            id: "utf.txt".into(),
            data_path: PathBuf::from("/tmp/files/utf.txt"),
            info_path: PathBuf::from("/tmp/info/utf.txt.trashinfo"),
            original_path: paths.home.join("utf.txt"),
            deletion_date: "2026-12-08T01:02日本語".into(),
            deleted_unix_secs: 100,
            size_bytes: 128,
            is_dir: false,
            is_symlink: false,
        }];
        let mut wide_term = Terminal::new(TestBackend::new(140, 30)).unwrap();
        wide_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    }

    #[test]
    fn find_renders_deep_badge_narrow_tail_threshold_and_truncated_counts() {
        use crate::ui::tui::model::ToolScreen;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = paths.home.join("disk");
        let deep_files: Vec<FsNode> = (0..520)
            .map(|i| FsNode {
                name: format!("foo_{i:03}.txt"),
                path: root.join(format!("sub/foo_{i:03}.txt")),
                apparent_size: 1024,
                disk_usage: 1024,
                item_count: 1,
                mtime_secs: 100,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: Vec::new(),
            })
            .collect();
        let tree = FsNode {
            name: "disk".into(),
            path: root.clone(),
            apparent_size: 520 * 1024,
            disk_usage: 520 * 1024,
            item_count: 522,
            mtime_secs: 100,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "sub".into(),
                path: root.join("sub"),
                apparent_size: 520 * 1024,
                disk_usage: 520 * 1024,
                item_count: 521,
                mtime_secs: 100,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: deep_files,
            }],
        };

        let mut st = TuiState::new(root, ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(tree);
        let pal = Palette::new(ThemeName::RetroGreen);
        let mut ls = ListState::default();
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();

        // 1. Flat default shows [Find: ] [f] with no [flat] or [deep]
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let flat_row: String = (0..80)
            .map(|x| term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(flat_row.contains("[Find: ] [f]"));
        assert!(!flat_row.contains("[flat]") && !flat_row.contains("[deep]"));

        // 2. Long query with [deep] at 80x24 preserves tail + cursor + [f] [deep]
        st.filter_active = true;
        st.filter_deep = true;
        st.search_cursor_on = true;
        st.filter_query =
            "super-long-search-query-that-exceeds-eighty-columns-easily-end-tail".into();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let deep_row: String = (0..80)
            .map(|x| term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(deep_row.contains("end-tail|] [f] [deep]"));

        // 3. 1-char query in deep mode shows threshold guidance in list title
        st.filter_query = "d".into();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let thresh_out = format!("{:?}", term.backend().buffer());
        assert!(thresh_out.contains("deep: type 2+ chars or >size/type:"));

        // 4. Truncated >500 deep hits shows top 500 of N hits in list title
        st.filter_query = "foo".into();
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let hits_out = format!("{:?}", term.backend().buffer());
        assert!(hits_out.contains("top 500 of 520 hits"));

        // 5. Footer tool screen never shows [deep] even after Ctrl+f
        let guard = crate::safety::SafetyGuard::new(&st.paths, &crate::config::Config::default());
        st.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &guard);
        st.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Trash));
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let trash_hdr: String = (0..80)
            .map(|x| term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(!trash_hdr.contains("[deep]"));
    }

    #[test]
    fn narrow_60col_footer_keeps_all_lines_and_tool_screen_hides_indexing() {
        use crate::ui::tui::scanner_bg::FsNode;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        // Multi-width visible_list_height verification
        let h56 = visible_list_height(56, 24);
        let h65 = visible_list_height(65, 24);
        let h80 = visible_list_height(80, 24);
        let h130 = visible_list_height(130, 24);
        assert!(h56 <= h80 && h65 <= h80 && h80 < h130);

        let dir = tempfile::TempDir::new().unwrap();
        let paths = crate::paths::SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.apps_scanning = false;
        st.fs_scanning = true;
        st.active_screen = Some(ToolScreen::Health);
        st.health_scanning = false;

        let pal = Palette::new(ThemeName::Plain);
        let mut ls = ListState::default();

        // ToolScreen header must not show Apps-tab `| Indexing /...` cue
        let mut term80 = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term80.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let tool_hdr: String = (0..80)
            .map(|x| term80.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert!(
            !tool_hdr.contains("Indexing"),
            "ToolScreen header must suppress Indexing cue: {tool_hdr}"
        );

        // Top-level Apps tab must not render `[deep]` badge even if filter_deep toggled somehow
        st.active_screen = None;
        st.filter_deep = true;
        term80.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
        let apps_bc: String = (0..80)
            .map(|x| term80.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(
            !apps_bc.contains("[deep]"),
            "top-level Apps breadcrumb must not render [deep]: {apps_bc}"
        );

        // Extreme narrow 60x24 width with multi-hundred-GiB totals must render entire footer including [q] Quit
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        st.filter_deep = false;
        st.set_fs_tree(FsNode {
            name: "home".into(),
            path: paths.home.clone(),
            apparent_size: 915 * 1024 * 1024 * 1024,
            disk_usage: 842 * 1024 * 1024 * 1024,
            item_count: 1_234_567,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![],
        });
        for w in [56u16, 60, 66] {
            let mut narrow_term = Terminal::new(TestBackend::new(w, 24)).unwrap();
            narrow_term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
            let buf_text = format!("{:?}", narrow_term.backend().buffer());
            assert!(
                buf_text.contains("[q] Quit"),
                "width {w} clipped footer `[q] Quit`: {buf_text}"
            );
            assert!(buf_text.contains("Items:"));
        }
    }
}
