use super::super::*;
use crate::config::ThemeName;
use crate::paths::SystemPaths;
use crate::ui::tui::model::ViewTab;
use crate::ui::tui::scanner_bg::FsNode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tempfile::TempDir;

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
    let pal = Palette::new(ThemeName::Retro);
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
    st.filter_query = "super-long-search-query-that-exceeds-eighty-columns-easily-end-tail".into();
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
