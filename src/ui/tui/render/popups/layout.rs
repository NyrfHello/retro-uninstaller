use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use super::super::TuiTheme;

pub(in crate::ui::tui::render) fn wrapped_popup_rect(
    width: u16,
    lines: &[Line<'_>],
    min_h: u16,
    area: Rect,
) -> Rect {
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
pub(in crate::ui::tui::render) fn render_confirm_popup(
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

pub(in crate::ui::tui::render) fn estimate_word_wrapped_rows(
    line: &Line<'_>,
    inner_w: usize,
) -> usize {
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

pub(in crate::ui::tui::render) fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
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
