use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use crate::error::Result;
use crate::ui::theme::Palette;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmSelection {
    All,
    None,
    Indices(Vec<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeAction {
    Navigate(Option<usize>),
    Info(Option<usize>),
    Up,
    PurgeAll,
    TrimCache,
    Delete(usize),
    Backup,
    Exit,
}

pub fn parse_selection_spec(spec: &str, max_len: usize) -> Option<Vec<usize>> {
    let trimmed = spec.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "all" || trimmed == "a" {
        return Some((0..max_len).collect());
    }
    if trimmed == "none" || trimmed == "q" || trimmed == "cancel" {
        return Some(Vec::new());
    }

    let mut chosen = BTreeSet::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return None;
        }
        if let Some((start_s, end_s)) = token.split_once('-') {
            let start = start_s.trim().parse::<usize>().ok()?;
            let end = end_s.trim().parse::<usize>().ok()?;
            if start == 0 || end == 0 || start > end || end > max_len {
                return None;
            }
            for idx in start..=end {
                chosen.insert(idx - 1);
            }
        } else {
            let idx = token.parse::<usize>().ok()?;
            if idx == 0 || idx > max_len {
                return None;
            }
            chosen.insert(idx - 1);
        }
    }

    Some(chosen.into_iter().collect())
}

pub fn ask_purge_confirmation<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    total_human: &str,
    items: &[String],
    palette: &Palette,
) -> Result<ConfirmSelection> {
    loop {
        write!(
            writer,
            "\n{} Reclaim {total_human} by safely purging these paths? [y/N/select]: ",
            palette.warn("[?]")
        )?;
        writer.flush()?;

        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(ConfirmSelection::None);
        }

        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(ConfirmSelection::All),
            "n" | "no" | "" => return Ok(ConfirmSelection::None),
            "s" | "select" => {
                for (i, item) in items.iter().enumerate() {
                    writeln!(writer, "    [{}] {item}", i + 1)?;
                }
                loop {
                    write!(
                        writer,
                        "{} Enter numbers (e.g. 1,3-4), 'all', or 'none': ",
                        palette.warn("[?]")
                    )?;
                    writer.flush()?;

                    let mut sel = String::new();
                    if reader.read_line(&mut sel)? == 0 {
                        return Ok(ConfirmSelection::None);
                    }
                    if let Some(indices) = parse_selection_spec(&sel, items.len()) {
                        return Ok(if indices.is_empty() {
                            ConfirmSelection::None
                        } else {
                            ConfirmSelection::Indices(indices)
                        });
                    }
                    writeln!(
                        writer,
                        "{} Invalid selection, try again.",
                        palette.warn("[!]")
                    )?;
                }
            }
            _ => writeln!(
                writer,
                "{} Enter 'y', 'n', or 'select'.",
                palette.warn("[!]")
            )?,
        }
    }
}

pub fn ask_yes_no<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    question: &str,
    default_yes: bool,
    palette: &Palette,
) -> Result<bool> {
    let hint = if default_yes { "[Y/n]" } else { "[y/N]" };
    loop {
        write!(writer, "{} {question} {hint}: ", palette.warn("[?]"))?;
        writer.flush()?;

        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(false);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            "" => return Ok(default_yes),
            _ => writeln!(writer, "{} Enter 'y' or 'n'.", palette.warn("[!]"))?,
        }
    }
}

pub fn ask_tree_action<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    can_go_up: bool,
    child_count: usize,
    palette: &Palette,
) -> Result<TreeAction> {
    loop {
        let nav_part = if child_count > 0 {
            "[1..N/nav] Enter dir | "
        } else {
            ""
        };
        let up_part = if can_go_up { "[..] Up | " } else { "" };
        let del_part = if child_count > 0 {
            "[d N] Delete | "
        } else {
            ""
        };
        let info_part = if child_count > 0 {
            "[i [N]] Info | "
        } else {
            "[i] Info | "
        };
        write!(
            writer,
            "\n{} {nav_part}{up_part}{del_part}{info_part}[P]urge all | [T]rim Cache only | [B]ackup | [E]xit: ",
            palette.primary("Select action:")
        )?;
        writer.flush()?;

        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(TreeAction::Exit);
        }
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();

        if lower.is_empty() || matches!(lower.as_str(), "e" | "exit" | "q" | "quit") {
            return Ok(TreeAction::Exit);
        }
        if matches!(lower.as_str(), "p" | "purge") {
            return Ok(TreeAction::PurgeAll);
        }
        if matches!(lower.as_str(), "t" | "trim") {
            return Ok(TreeAction::TrimCache);
        }
        if matches!(lower.as_str(), "b" | "backup") {
            return Ok(TreeAction::Backup);
        }
        if matches!(lower.as_str(), "i" | "info") {
            return Ok(TreeAction::Info(None));
        }
        if let Some(arg) = lower
            .strip_prefix("i ")
            .or_else(|| lower.strip_prefix("info "))
        {
            if let Ok(idx) = arg.trim().parse::<usize>()
                && idx >= 1
                && idx <= child_count
            {
                return Ok(TreeAction::Info(Some(idx - 1)));
            }
            writeln!(writer, "{} Invalid info index.", palette.warn("[!]"))?;
            continue;
        }
        if matches!(lower.as_str(), ".." | "u" | "up") {
            if can_go_up {
                return Ok(TreeAction::Up);
            }
            writeln!(writer, "{} Already at top level.", palette.warn("[!]"))?;
            continue;
        }
        if matches!(lower.as_str(), "n" | "nav") {
            if child_count > 0 {
                return Ok(TreeAction::Navigate(None));
            }
            writeln!(writer, "{} No child entries to open.", palette.warn("[!]"))?;
            continue;
        }
        if let Some(arg) = lower
            .strip_prefix("n ")
            .or_else(|| lower.strip_prefix("cd "))
        {
            if let Ok(idx) = arg.trim().parse::<usize>()
                && idx >= 1
                && idx <= child_count
            {
                return Ok(TreeAction::Navigate(Some(idx - 1)));
            }
            writeln!(writer, "{} Invalid entry index.", palette.warn("[!]"))?;
            continue;
        }
        if let Some(arg) = lower.strip_prefix("d ") {
            if let Ok(idx) = arg.trim().parse::<usize>()
                && idx >= 1
                && idx <= child_count
            {
                return Ok(TreeAction::Delete(idx - 1));
            }
            writeln!(writer, "{} Invalid delete index.", palette.warn("[!]"))?;
            continue;
        }
        if let Ok(idx) = lower.parse::<usize>()
            && idx >= 1
            && idx <= child_count
        {
            return Ok(TreeAction::Navigate(Some(idx - 1)));
        }

        writeln!(writer, "{} Unrecognized action.", palette.warn("[!]"))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeName;
    use std::io::Cursor;

    #[test]
    fn parse_selection_spec_supports_indices_and_ranges() {
        assert_eq!(parse_selection_spec("1, 3-4", 5), Some(vec![0, 2, 3]));
        assert_eq!(parse_selection_spec("all", 3), Some(vec![0, 1, 2]));
        assert_eq!(parse_selection_spec("none", 3), Some(vec![]));
        assert_eq!(parse_selection_spec("0", 3), None);
        assert_eq!(parse_selection_spec("9", 3), None);
    }

    #[test]
    fn ask_purge_confirmation_handles_yes_no_eof_and_select() {
        let p = Palette::new(ThemeName::Plain);
        let items = vec!["a".into(), "b".into(), "c".into()];

        let mut r = Cursor::new(b"y\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_purge_confirmation(&mut r, &mut w, "10 MB", &items, &p).unwrap(),
            ConfirmSelection::All
        );
        assert!(String::from_utf8(w).unwrap().contains("[y/N/select]"));

        let mut r = Cursor::new(b"".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_purge_confirmation(&mut r, &mut w, "10 MB", &items, &p).unwrap(),
            ConfirmSelection::None
        );

        let mut r = Cursor::new(b"select\n1,3\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_purge_confirmation(&mut r, &mut w, "10 MB", &items, &p).unwrap(),
            ConfirmSelection::Indices(vec![0, 2])
        );
    }

    #[test]
    fn ask_tree_action_parses_navigation_and_actions() {
        let p = Palette::new(ThemeName::Plain);

        let mut r = Cursor::new(b"t\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, false, 3, &p).unwrap(),
            TreeAction::TrimCache
        );

        let mut r = Cursor::new(b"2\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, false, 3, &p).unwrap(),
            TreeAction::Navigate(Some(1))
        );

        let mut r = Cursor::new(b"d 2\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, true, 3, &p).unwrap(),
            TreeAction::Delete(1)
        );

        let mut r = Cursor::new(b"..\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, true, 3, &p).unwrap(),
            TreeAction::Up
        );

        let mut r = Cursor::new(b"i\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, false, 3, &p).unwrap(),
            TreeAction::Info(None)
        );

        let mut r = Cursor::new(b"i 2\n".to_vec());
        let mut w = Vec::new();
        assert_eq!(
            ask_tree_action(&mut r, &mut w, false, 3, &p).unwrap(),
            TreeAction::Info(Some(1))
        );
    }

    #[test]
    fn ask_yes_no_reprompts_on_invalid_input() {
        let p = Palette::new(ThemeName::Plain);
        let mut r = Cursor::new(b"maybe\ny\n".to_vec());
        let mut w = Vec::new();
        assert!(ask_yes_no(&mut r, &mut w, "Proceed?", false, &p).unwrap());
        let out = String::from_utf8(w).unwrap();
        assert!(out.contains("Enter 'y' or 'n'"));
    }
}
