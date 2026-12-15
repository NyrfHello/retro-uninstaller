use super::super::*;
use super::helpers::*;
use crate::config::Config;
use crate::safety::SafetyGuard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tempfile::TempDir;

#[test]
fn files_trim_cache_ignores_project_system_and_nested_toolchain_caches() {
    use crate::ui::tui::scanner_bg::scan_fs_sync;
    use std::sync::atomic::AtomicBool;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let project_cache = paths.home.join("Projects/webapp/cache");
    let sys_cache = paths.system_var.join("cache/apt");
    let nested_pip_cache = paths.cache_dir.join("pip/http/cache");
    let share_uv_cache = paths.data_dir.join("uv/cache");
    let cfg_yarn_cache = paths.config_dir.join("yarn/cache");
    let user_cache = paths.cache_dir.join("chromium");
    let browser_gpu_cache = paths.config_dir.join("chromium/Default/GPUCache");

    for d in [
        &project_cache,
        &sys_cache,
        &nested_pip_cache,
        &share_uv_cache,
        &cfg_yarn_cache,
        &user_cache,
        &browser_gpu_cache,
    ] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("data.bin"), vec![1u8; 256]).unwrap();
    }

    let cancel = AtomicBool::new(false);
    let root_tree = scan_fs_sync(dir.path(), &paths, &cancel, &mut |_| {}).unwrap();
    let mut st = TuiState::new(
        dir.path().to_path_buf(),
        ViewTab::Files,
        true,
        paths.clone(),
    );
    st.fs_scanning = false;
    st.set_fs_tree(root_tree);

    st.handle_key(key(KeyCode::Char('T')), &guard);
    match &st.popup {
        Popup::ConfirmDelete { targets, .. } => {
            assert!(
                !targets.contains(&project_cache),
                "project cache folder must not be trimmed: {targets:?}"
            );
            assert!(
                !targets.contains(&sys_cache),
                "system /var/cache must not be trimmed: {targets:?}"
            );
            assert!(
                !targets.contains(&nested_pip_cache),
                "nested toolchain cache must not be trimmed: {targets:?}"
            );
            assert!(
                !targets.contains(&share_uv_cache),
                "~/.local/share toolchain cache must not be trimmed: {targets:?}"
            );
            assert!(
                !targets.contains(&cfg_yarn_cache),
                "~/.config toolchain cache must not be trimmed: {targets:?}"
            );
            assert!(targets.contains(&user_cache));
            assert!(targets.contains(&browser_gpu_cache));
        }
        other => panic!("expected ConfirmDelete, got {other:?}"),
    }

    // ViewTab::Apps Trim Cache also enforces is_preserved_toolchain_cache
    st.handle_key(key(KeyCode::Esc), &guard);
    let mut apps_st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
    apps_st.apps_scanning = false;
    apps_st.selected_app_name = Some("uv".into());
    apps_st.apps = vec![crate::ui::tui::scanner_bg::AppFootprint {
        name: "uv".into(),
        manager: "pacman".into(),
        is_orphan: false,
        packages: vec![],
        artifacts: vec![crate::scanner::Artifact {
            category: crate::scanner::ArtifactCategory::Cache,
            path: share_uv_cache.clone(),
            size_bytes: 256,
            reason: "uv cache".into(),
        }],
        pkg_bytes: 0,
        residual_bytes: 256,
        total_bytes: 256,
    }];
    apps_st.handle_key(key(KeyCode::Char('T')), &guard);
    assert!(
        !matches!(apps_st.popup, Popup::ConfirmDelete { .. }),
        "Apps Trim Cache must preserve toolchain cache, got {:?}",
        apps_st.popup
    );

    // Also ensure triggering T directly inside ~/.cache/pip does NOT trim nested caches!
    st.handle_key(key(KeyCode::Esc), &guard);
    let pip_tree =
        scan_fs_sync(&paths.cache_dir.join("pip"), &paths, &cancel, &mut |_| {}).unwrap();
    let mut st_pip = TuiState::new(
        paths.cache_dir.join("pip"),
        ViewTab::Files,
        true,
        paths.clone(),
    );
    st_pip.fs_scanning = false;
    st_pip.set_fs_tree(pip_tree);
    st_pip.handle_key(key(KeyCode::Char('T')), &guard);
    assert!(
        !matches!(st_pip.popup, Popup::ConfirmDelete { .. }),
        "expected no ConfirmDelete inside pip toolchain cache, got {:?}",
        st_pip.popup
    );
}

#[test]
fn apps_trash_honors_marked_apps_and_standalone_binary_sizes() {
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let appimage = paths.home.join("Applications/Obsidian.AppImage");
    let obs_cfg = paths.config_dir.join("obsidian");
    let foo_cfg = paths.config_dir.join("foo");
    std::fs::create_dir_all(appimage.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&obs_cfg).unwrap();
    std::fs::create_dir_all(&foo_cfg).unwrap();
    std::fs::write(&appimage, vec![7u8; 2000]).unwrap();
    std::fs::write(obs_cfg.join("cfg.json"), vec![1u8; 500]).unwrap();
    std::fs::write(foo_cfg.join("foo.conf"), vec![2u8; 300]).unwrap();

    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
    st.apps_scanning = false;
    st.apps = vec![
        AppFootprint {
            name: "obsidian".into(),
            manager: "standalone".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "standalone",
                canonical_id: "obsidian".into(),
                display_name: "Obsidian".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![appimage.clone()],
                installed_size_bytes: 0,
            }],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: obs_cfg.clone(),
                size_bytes: 500,
                reason: "config".into(),
            }],
            pkg_bytes: 0,
            residual_bytes: 500,
            total_bytes: 2500,
        },
        AppFootprint {
            name: "foo".into(),
            manager: "orphan".into(),
            is_orphan: true,
            packages: vec![],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: foo_cfg.clone(),
                size_bytes: 300,
                reason: "orphan".into(),
            }],
            pkg_bytes: 0,
            residual_bytes: 300,
            total_bytes: 300,
        },
    ];

    // Mark both apps with Space
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.marked_apps.len(), 2);

    st.handle_key(key(KeyCode::Char('x')), &guard);
    match st.popup {
        Popup::ConfirmTrash {
            ref targets,
            total_bytes,
            ..
        } => {
            assert!(targets.contains(&obs_cfg));
            assert!(targets.contains(&appimage));
            assert!(targets.contains(&foo_cfg));
            assert_eq!(total_bytes, 2800);
        }
        ref other => panic!("expected ConfirmTrash for marked apps, got {other:?}"),
    }
}

#[test]
fn apps_top_level_ctrl_f_skips_deep_and_non_files_find_supports_unicode_and_enter_nav() {
    use crate::backup::BackupSummary;
    use crate::scanner::Artifact;
    use crate::trash::TrashItem;
    use crate::ui::tui::scanner_bg::{AppFootprint, FsNode};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    // 1. Ctrl+f on top-level Apps must NOT enable filter_deep
    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
    st.apps_scanning = false;
    st.apps = vec![AppFootprint {
        name: "ÜberBrowser".into(),
        manager: "flatpak".into(),
        is_orphan: false,
        packages: vec![],
        artifacts: vec![Artifact {
            category: crate::scanner::ArtifactCategory::Config,
            path: paths.config_dir.join("ÜberCfg"),
            size_bytes: 100,
            reason: "Über config".into(),
        }],
        pkg_bytes: 0,
        residual_bytes: 100,
        total_bytes: 100,
    }];
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_active);
    assert!(
        !st.filter_deep,
        "top-level Apps must not enable no-op filter_deep"
    );

    // 2. Unicode case-insensitive search outside Files (Apps, App artifacts, Trash, Restore, Health)
    st.filter_query = "überbrowser".into();
    assert_eq!(st.visible_row_count(), 1);
    st.filter_query = "ÜBERBROWSER".into();
    assert_eq!(st.visible_row_count(), 1);

    st.selected_app_name = Some("ÜberBrowser".into());
    st.filter_query = "übercfg".into();
    // `..` parent row + 1 matched artifact
    assert_eq!(st.visible_row_count(), 2);
    st.selected_app_name = None;

    st.trash_items = vec![TrashItem {
        id: "ÜmlautItem".into(),
        info_path: paths.data_dir.join("Trash/info/u.trashinfo"),
        data_path: paths.data_dir.join("Trash/files/u"),
        original_path: paths.home.join("ÜberFile"),
        deletion_date: "2026-01-01".into(),
        deleted_unix_secs: 1,
        size_bytes: 64,
        is_dir: false,
        is_symlink: false,
    }];
    st.active_screen = Some(ToolScreen::Trash);
    st.filter_query = "überfile".into();
    assert_eq!(st.visible_row_count(), 1);

    st.backups = vec![BackupSummary {
        file_name: "ÜberApp.tar.gz".into(),
        archive_path: paths.backup_dir().join("ÜberApp.tar.gz"),
        created_unix_secs: 1,
        target: "ÜberApp".into(),
        entry_count: 1,
        archive_size_bytes: 128,
        inspect_error: None,
    }];
    st.active_screen = Some(ToolScreen::Restore);
    st.filter_query = "überapp".into();
    assert_eq!(st.visible_row_count(), 1);

    st.health_items = vec![HealthEntry {
        id: "h1".into(),
        kind: HealthKind::BrokenDesktop,
        label: "ÜberDesktop.desktop".into(),
        path: None,
        size_bytes: 10,
        reason: "Über missing".into(),
    }];
    st.active_screen = Some(ToolScreen::Health);
    st.filter_query = "überdesktop".into();
    assert_eq!(st.visible_row_count(), 1);

    // 3. enter_selected clears filter BEFORE navigating from deep hit into target directory
    st.active_screen = None;
    st.active_tab = ViewTab::Files;
    st.fs_scanning = false;
    let sub_dir = paths.home.join("alpha/nested");
    let deep_file = sub_dir.join("needle.txt");
    let root_node = FsNode {
        name: "home".into(),
        path: paths.home.clone(),
        apparent_size: 10,
        disk_usage: 10,
        item_count: 3,
        mtime_secs: 0,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![FsNode {
            name: "alpha".into(),
            path: paths.home.join("alpha"),
            apparent_size: 10,
            disk_usage: 10,
            item_count: 2,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "nested".into(),
                path: sub_dir.clone(),
                apparent_size: 10,
                disk_usage: 10,
                item_count: 1,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![FsNode {
                    name: "needle.txt".into(),
                    path: deep_file.clone(),
                    apparent_size: 10,
                    disk_usage: 10,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                }],
            }],
        }],
    };
    st.set_fs_tree(root_node);
    st.filter_active = false;
    st.cursor = 0;
    st.filter_deep = true;
    st.filter_query = "needle".into();
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.current_dir_path(), sub_dir);
    assert!(st.filter_query.is_empty());
    assert!(!st.filter_deep);
}
