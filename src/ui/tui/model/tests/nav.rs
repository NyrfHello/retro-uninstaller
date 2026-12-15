use super::super::*;
use super::helpers::*;
use crate::config::Config;
use crate::safety::SafetyGuard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tempfile::TempDir;

#[test]
fn sorts_biggest_to_lowest_and_supports_ncdu_navigation_and_sorting_keys() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    let rows = st.visible_rows();
    assert!(matches!(&rows[0], DisplayRow::FsChild { name, .. } if name == "sub"));

    st.handle_key(key(KeyCode::Char('l')), &guard);
    assert_eq!(st.fs_trail, vec![root.join("sub")]);
    let sub_rows = st.visible_rows();
    assert!(matches!(sub_rows[0], DisplayRow::Parent));
    assert!(matches!(&sub_rows[1], DisplayRow::FsChild { name, .. } if name == "inner.bin"));

    st.handle_key(key(KeyCode::Char('h')), &guard);
    assert!(st.fs_trail.is_empty());

    st.handle_key(key(KeyCode::Char('n')), &guard);
    let by_name = st.visible_rows();
    assert!(matches!(&by_name[0], DisplayRow::FsChild { name, .. } if name == ".cache"));

    st.handle_key(key(KeyCode::Char('e')), &guard);
    let no_hidden = st.visible_rows();
    assert_eq!(no_hidden.len(), 2);
}

#[test]
fn delete_key_enforces_safety_guard_and_requires_confirmation() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let mut cfg = Config::default();
    cfg.safelist.protected.push("~/.ssh".into());
    let guard = SafetyGuard::new(&paths, &cfg);

    let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(FsNode {
        name: "home".into(),
        path: paths.home.clone(),
        apparent_size: 4000,
        disk_usage: 4096,
        item_count: 3,
        mtime_secs: 100,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![
            FsNode {
                name: ".ssh".into(),
                path: paths.home.join(".ssh"),
                apparent_size: 2000,
                disk_usage: 2048,
                item_count: 1,
                mtime_secs: 100,
                is_dir: true,
                is_symlink: false,
                is_hidden: true,
                is_cache: false,
                read_error: false,
                children: vec![],
            },
            FsNode {
                name: ".config".into(),
                path: paths.config_dir.clone(),
                apparent_size: 2000,
                disk_usage: 2048,
                item_count: 1,
                mtime_secs: 100,
                is_dir: true,
                is_symlink: false,
                is_hidden: true,
                is_cache: false,
                read_error: false,
                children: vec![],
            },
        ],
    });

    // First item (.config) is unprotected by default and opens confirmation
    let eff = st.handle_key(key(KeyCode::Char('d')), &guard);
    assert!(matches!(eff, TuiEffect::None));
    assert!(matches!(st.popup, Popup::ConfirmDelete { .. }));
    st.handle_key(key(KeyCode::Esc), &guard);

    // Second item (.ssh) is blocked via custom [safelist].protected
    st.handle_key(key(KeyCode::Down), &guard);
    let eff = st.handle_key(key(KeyCode::Char('d')), &guard);
    assert!(matches!(eff, TuiEffect::None));
    assert!(matches!(st.popup, Popup::Notice { is_error: true, .. }));
}

#[test]
fn delete_confirmed_and_remove_deleted_paths_recalculates_sizes() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.config_dir.join("demo");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    st.handle_key(key(KeyCode::Char('d')), &guard);
    assert!(matches!(
        st.popup,
        Popup::ConfirmDelete {
            confirm_yes: false,
            ..
        }
    ));
    let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(eff, TuiEffect::ExecuteDelete { .. }));

    st.remove_deleted_paths(&[root.join("sub")]);
    let tree = st.fs_tree.as_ref().unwrap();
    assert_eq!(tree.apparent_size, 1000);
    assert_eq!(tree.disk_usage, 1024);
}

#[test]
fn supports_marking_tab_switch_filter_and_spawn_shell_keys() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.config_dir.join("demo");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert!(st.marked.contains(&root.join("sub")));
    assert_eq!(st.cursor, 1);

    st.handle_key(key(KeyCode::Char('a')), &guard);
    assert_eq!(st.size_mode, SizeMode::Apparent);

    let eff = st.handle_key(key(KeyCode::Char('b')), &guard);
    assert!(matches!(eff, TuiEffect::SpawnShell(p) if p == root));

    let eff = st.handle_key(key(KeyCode::Tab), &guard);
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert!(matches!(eff, TuiEffect::StartAppsScan));
}

#[test]
fn esc_during_scan_cancels_instead_of_quitting_and_ctrl_u_respects_popups() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.config_dir.join("demo");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);

    assert!(matches!(
        st.handle_key(key(KeyCode::Esc), &guard),
        TuiEffect::CancelScan
    ));
    assert!(matches!(
        st.handle_key(key(KeyCode::Char('q')), &guard),
        TuiEffect::Quit
    ));

    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));
    st.cursor = 2;
    st.popup = Popup::Help;
    st.handle_key(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.cursor, 2);
}

#[test]
fn tab_switch_clears_marked_and_root_delete_clears_fs_tree() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.config_dir.join("demo");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));
    st.marked.insert(root.join("sub"));

    st.handle_key(key(KeyCode::Tab), &guard);
    assert!(st.marked.is_empty());

    st.remove_deleted_paths(&[root]);
    assert!(st.fs_tree.is_none());

    // Deleting a parent directory clears any marked descendants underneath it
    let discord_cache = st.paths.cache_dir.join("discord");
    let other_keep = st.paths.cache_dir.join("other/keep.bin");
    st.marked.insert(discord_cache.join("Cache/a.bin"));
    st.marked.insert(other_keep.clone());
    st.remove_deleted_paths(&[discord_cache]);
    assert_eq!(st.marked.len(), 1);
    assert!(st.marked.contains(&other_keep));

    // Marking native package uninstalled zeroes pkg_bytes so remove_deleted_paths drops empty orphan
    st.apps.push(crate::ui::tui::scanner_bg::AppFootprint {
        name: "pkg-only".into(),
        manager: "pacman".into(),
        is_orphan: false,
        packages: vec![],
        artifacts: vec![],
        pkg_bytes: 50_000,
        residual_bytes: 0,
        total_bytes: 50_000,
    });
    st.mark_app_packages_uninstalled("pkg-only");
    st.remove_deleted_paths(&[]);
    assert!(!st.apps.iter().any(|a| a.name == "pkg-only"));

    // Partial multi-manager uninstall preserves remaining packages and updates manager/pkg_bytes
    st.apps.push(crate::ui::tui::scanner_bg::AppFootprint {
        name: "multi".into(),
        manager: "pacman,flatpak".into(),
        is_orphan: false,
        packages: vec![
            crate::pkgmanager::InstalledPackage {
                manager: "pacman",
                canonical_id: "multi".into(),
                display_name: "multi".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 30_000,
            },
            crate::pkgmanager::InstalledPackage {
                manager: "flatpak",
                canonical_id: "org.example.Multi".into(),
                display_name: "Multi".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 70_000,
            },
        ],
        artifacts: vec![],
        pkg_bytes: 100_000,
        residual_bytes: 5_000,
        total_bytes: 105_000,
    });
    st.mark_package_uninstalled("multi", "pacman", "multi");
    let rem = st.apps.iter().find(|a| a.name == "multi").unwrap();
    assert_eq!(rem.manager, "flatpak");
    assert!(!rem.is_orphan);
    assert_eq!(rem.pkg_bytes, 70_000);
    assert_eq!(rem.total_bytes, 75_000);
    st.mark_package_uninstalled("multi", "flatpak", "org.example.Multi");
    let orphan = st.apps.iter().find(|a| a.name == "multi").unwrap();
    assert_eq!(orphan.manager, "orphan");
    assert!(orphan.is_orphan);
    assert_eq!(orphan.pkg_bytes, 0);
    assert_eq!(orphan.total_bytes, 5_000);
}

#[test]
fn tui_allows_deleting_files_inside_downloads_and_music() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    for folder in ["Downloads", "Music"] {
        let folder_path = paths.home.join(folder);
        let file_path = folder_path.join("big.iso");
        let mut st = TuiState::new(folder_path.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(FsNode {
            name: folder.into(),
            path: folder_path,
            apparent_size: 4096,
            disk_usage: 4096,
            item_count: 2,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "big.iso".into(),
                path: file_path.clone(),
                apparent_size: 4096,
                disk_usage: 4096,
                item_count: 1,
                mtime_secs: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![],
            }],
        });

        st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(
            matches!(st.popup, Popup::ConfirmDelete { ref targets, .. } if targets == &vec![file_path]),
            "expected ConfirmDelete for {folder}"
        );
    }
}

#[test]
fn audit_batch3_key_responsiveness_dedup_filters_and_settings() {
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");

    // 1. Background fs_scanning on Files allows Tab, Ctrl+H, and ?; closing Help on Esc keeps scan alive
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
    assert!(st.fs_scanning);
    assert!(matches!(
        st.handle_key(key(KeyCode::Char('?')), &guard),
        TuiEffect::None
    ));
    assert!(matches!(st.popup, Popup::Help));
    // Notice 'i' must NOT close Help popup, only ?, Esc, Enter, q
    st.handle_key(key(KeyCode::Char('i')), &guard);
    assert!(matches!(st.popup, Popup::Help));
    assert!(matches!(
        st.handle_key(key(KeyCode::Esc), &guard),
        TuiEffect::None
    ));
    assert!(matches!(st.popup, Popup::None));

    let tab_eff = st.handle_key(key(KeyCode::Tab), &guard);
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert!(matches!(tab_eff, TuiEffect::StartAppsScan));
    assert!(st.fs_scanning);

    // 2. action_running blocks abrupt single 'q' with cancel+warning; second 'q' force quits
    st.action_running = true;
    let q1 = st.handle_key(key(KeyCode::Char('q')), &guard);
    assert!(matches!(q1, TuiEffect::CancelScan));
    assert!(st.action_quit_warned);
    let q2 = st.handle_key(key(KeyCode::Char('q')), &guard);
    assert!(matches!(q2, TuiEffect::Quit));
    st.action_running = false;
    st.action_quit_warned = false;

    // 3. SettingItem::DeepScan restarts active Apps scan and cancels active Apps scan when on Files
    let deep_idx = SETTING_ITEMS
        .iter()
        .position(|i| *i == SettingItem::DeepScan)
        .unwrap();
    st.active_screen = None;
    st.active_tab = ViewTab::Apps;
    st.apps_scanning = true;
    st.popup = Popup::Settings { cursor: deep_idx };
    assert!(matches!(
        st.handle_key(key(KeyCode::Enter), &guard),
        TuiEffect::StartAppsScan
    ));
    st.active_tab = ViewTab::Files;
    st.apps_scanning = true;
    assert!(matches!(
        st.handle_key(key(KeyCode::Enter), &guard),
        TuiEffect::CancelAppsScan
    ));
    assert!(!st.apps_scanning);
    st.popup = Popup::None;

    // 4. Nested marked items do not double-count sizes in prepare_delete or prepare_trash
    std::fs::create_dir_all(root.join("sub")).unwrap();
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));
    st.marked.insert(root.join("sub"));
    st.marked.insert(root.join("sub/inner.bin"));
    st.handle_key(key(KeyCode::Char('d')), &guard);
    match &st.popup {
        Popup::ConfirmDelete {
            targets,
            total_bytes,
            ..
        } => {
            assert_eq!(targets, &vec![root.join("sub")]);
            assert_eq!(*total_bytes, st.size_for_path(&root.join("sub")));
        }
        other => panic!("expected ConfirmDelete, got {other:?}"),
    }
    st.handle_key(key(KeyCode::Esc), &guard);
    st.handle_key(key(KeyCode::Char('x')), &guard);
    match &st.popup {
        Popup::ConfirmTrash {
            targets,
            total_bytes,
            ..
        } => {
            assert_eq!(targets, &vec![root.join("sub")]);
            assert_eq!(*total_bytes, st.size_for_path(&root.join("sub")));
        }
        other => panic!("expected ConfirmTrash, got {other:?}"),
    }
    st.popup = Popup::None;
    st.marked.clear();

    // 5. remove_deleted_paths preserves zero-pkg_bytes pacman app if package remains installed,
    // and type:aur / type:pip / type:appimage / type:symlink filter tokens match properly
    let link_target = root.join("sub/inner.bin");
    let link_path = paths.config_dir.join("sym-cfg");
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(&link_target, b"data").unwrap();
    std::os::unix::fs::symlink(&link_target, &link_path).unwrap();

    st.apps = vec![
        AppFootprint {
            name: "aur-tool".into(),
            manager: "aur".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "aur",
                canonical_id: "aur-tool".into(),
                display_name: "aur-tool".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 0,
            }],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: link_path.clone(),
                size_bytes: 100,
                reason: "symlink".into(),
            }],
            pkg_bytes: 0,
            residual_bytes: 100,
            total_bytes: 100,
        },
        AppFootprint {
            name: "pip-cli".into(),
            manager: "pip".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pip",
                canonical_id: "pip-cli".into(),
                display_name: "pip-cli".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 0,
            }],
            artifacts: vec![],
            pkg_bytes: 0,
            residual_bytes: 0,
            total_bytes: 0,
        },
    ];
    st.active_tab = ViewTab::Apps;
    st.apps_scanning = false;
    st.filter_query = "type:aur".into();
    assert_eq!(st.visible_row_count(), 1);
    st.filter_query = "type:pip".into();
    assert_eq!(st.visible_row_count(), 1);
    st.filter_query.clear();
    st.selected_app_name = Some("aur-tool".into());
    st.filter_query = "type:symlink".into();
    assert_eq!(st.visible_row_count(), 2); // Parent + symlink artifact

    st.selected_app_name = None;
    st.filter_query.clear();
    st.remove_deleted_paths(&[link_path]);
    assert!(st.apps.iter().any(|a| a.name == "aur-tool"));
}
