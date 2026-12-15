use super::super::*;
use crate::config::ThemeName;
use crate::paths::SystemPaths;
use crate::ui::tui::model::{Popup, ViewTab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tempfile::TempDir;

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
    let pal = Palette::new(ThemeName::Retro);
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
        inspect_error: None,
    };
    st.backups = vec![summary.clone()];

    let pal = Palette::new(ThemeName::Retro);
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
        remove_after_restore: false,
        confirm_yes: false,
    };
    term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    let restore_out = format!("{:?}", term.backend().buffer());
    assert!(restore_out.contains("Restore Rollback Archive"));
    assert!(restore_out.contains("Overwriting 1 existing destination(s)"));
    assert!(restore_out.contains("[ ] remove after restoration"));

    st.popup = Popup::ConfirmRestore {
        summary: summary.clone(),
        collisions: vec![],
        remove_after_restore: true,
        confirm_yes: true,
    };
    term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    assert!(format!("{:?}", term.backend().buffer()).contains("[x] remove after restoration"));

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

    let pal = Palette::new(ThemeName::Retro);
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
    let pal = Palette::new(ThemeName::Retro);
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
