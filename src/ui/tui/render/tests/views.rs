use super::super::*;
use crate::config::ThemeName;
use crate::paths::SystemPaths;
use crate::process::RunningProcess;
use crate::ui::tui::model::{Popup, ViewTab};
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
    let pal = Palette::new(ThemeName::Retro);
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
    let native_modal_str = format!("{:?}", term.backend().buffer());
    assert!(native_modal_str.contains("PID 4242 (discord)"));
    assert!(native_modal_str.contains("Purge Application: discord"));
    assert!(native_modal_str.contains("[ Yes, Uninstall & Purge ]"));
    assert!(native_modal_str.contains("Uses sudo"));
    assert!(native_modal_str.contains("Command: pacman -Rns discord"));

    if let Popup::ConfirmPurgeApp {
        ref mut purge_native,
        ..
    } = st.popup
    {
        *purge_native = false;
    }
    term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    let modal_str = format!("{:?}", term.backend().buffer());
    assert!(modal_str.contains("files-only rm"));
    assert!(modal_str.contains("Clean App Files: discord"));
    assert!(modal_str.contains("[ Yes, Clean Files ]"));

    st.popup = Popup::ConfirmSudoRemove {
        targets: vec![st.paths.system_opt.join("manual-app")],
        confirm_yes: false,
        scroll: 0,
    };
    term.draw(|f| draw(f, &st, &mut ls, &pal)).unwrap();
    let sudo_modal_str = format!("{:?}", term.backend().buffer());
    assert!(sudo_modal_str.contains("Admin Permission Needed"));
    assert!(sudo_modal_str.contains("[ Yes, Remove with sudo ]"));
    assert!(sudo_modal_str.contains("/opt/manual-app"));
    assert!(sudo_modal_str.contains("Command: sudo rm -rf --"));
    assert!(sudo_modal_str.contains("Pressing No skips these paths safely"));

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
    let dark_pal = Palette::new(ThemeName::Retro);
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
    assert!(help_str.contains("smfl keybinds"));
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
    assert!(narrow_help.contains("smfl keybinds"));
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
    st.filter_query = "super-long-search-query-that-exceeds-eighty-columns-easily-end-tail".into();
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
