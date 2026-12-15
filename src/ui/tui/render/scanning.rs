use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::disktree::size::format_bytes;
use crate::ui::tui::model::TuiState;

use super::TuiTheme;
use super::popups::centered_rect;

pub(super) fn draw_fs_scanning_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
) {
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
        Line::styled(
            "Esc: abort scan   Tab: Apps   ?: help   q: quit",
            Style::default().fg(theme.dim),
        ),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

pub(super) fn draw_apps_scanning_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
) {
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
        Line::styled(
            "Esc: abort scan   Tab: Files   ?: help   q: quit",
            Style::default().fg(theme.dim),
        ),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

pub(super) fn draw_health_scanning_modal(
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
        Line::styled(
            "Esc: abort scan   ?: help   q: quit",
            Style::default().fg(theme.dim),
        ),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}

pub(super) fn draw_action_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    theme: &TuiTheme,
) {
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
            "Esc / q: cancel pending work (press q again to force quit)",
            Style::default().fg(theme.dim),
        ),
    ];
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .block(block)
        .style(Style::default().fg(theme.fg));
    frame.render_widget(para, rect);
}
