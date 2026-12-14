mod chrome;
mod popups;
mod rows;
mod scanning;

use chrome::{draw_breadcrumb, draw_footer, draw_header};
use popups::draw_popup;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, ListState, Paragraph};
use rows::draw_rows_list;
use scanning::{
    draw_action_modal, draw_apps_scanning_modal, draw_fs_scanning_modal, draw_health_scanning_modal,
};

use crate::config::ThemeName;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{ToolScreen, TuiState, ViewTab};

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
            ThemeName::Retro => Self {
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

fn draw_main_placeholder(frame: &mut Frame<'_>, area: Rect, msg: &str, theme: &TuiTheme) {
    let block = Block::default().borders(Borders::TOP | Borders::BOTTOM);
    let p = Paragraph::new(msg)
        .style(Style::default().fg(theme.dim))
        .block(block);
    frame.render_widget(p, area);
}

#[cfg(test)]
mod tests;
