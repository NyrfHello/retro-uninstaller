use super::super::*;
use crate::config::ThemeName;
use crate::paths::SystemPaths;
use crate::scanner::references::ConfigReference;
use crate::ui::tui::model::{Popup, ViewTab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tempfile::TempDir;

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
    let pal = Palette::new(ThemeName::Retro);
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
    let pal = Palette::new(ThemeName::Retro);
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

    let pal = Palette::new(ThemeName::Retro);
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
    let pal = Palette::new(ThemeName::Retro);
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
