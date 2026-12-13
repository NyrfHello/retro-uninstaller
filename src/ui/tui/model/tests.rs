use super::*;
use crate::config::Config;
use crate::safety::SafetyGuard;
use crossterm::event::{KeyEvent, KeyModifiers};
use tempfile::TempDir;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn sample_tree(root: &std::path::Path) -> FsNode {
    FsNode {
        name: "root".into(),
        path: root.to_path_buf(),
        apparent_size: 4000,
        disk_usage: 4096,
        item_count: 5,
        mtime_secs: 200,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![
            FsNode {
                name: "small.txt".into(),
                path: root.join("small.txt"),
                apparent_size: 500,
                disk_usage: 512,
                item_count: 1,
                mtime_secs: 100,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![],
            },
            FsNode {
                name: "sub".into(),
                path: root.join("sub"),
                apparent_size: 3000,
                disk_usage: 3072,
                item_count: 3,
                mtime_secs: 300,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![FsNode {
                    name: "inner.bin".into(),
                    path: root.join("sub/inner.bin"),
                    apparent_size: 3000,
                    disk_usage: 3072,
                    item_count: 1,
                    mtime_secs: 300,
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                }],
            },
            FsNode {
                name: ".cache".into(),
                path: root.join(".cache"),
                apparent_size: 500,
                disk_usage: 512,
                item_count: 1,
                mtime_secs: 150,
                is_dir: true,
                is_symlink: false,
                is_hidden: true,
                is_cache: true,
                read_error: false,
                children: vec![],
            },
        ],
    }
}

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
fn esc_in_browser_goes_up_to_parent_while_popups_still_close() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    // Enter 'sub'
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![root.join("sub")]);

    // Open Help popup, Esc closes popup without leaving 'sub'
    st.handle_key(key(KeyCode::Char('?')), &guard);
    assert!(matches!(st.popup, Popup::Help));
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(matches!(st.popup, Popup::None));
    assert_eq!(st.fs_trail, vec![root.join("sub")]);

    // Esc in normal browser acts like Left/h -> goes up to parent
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.fs_tree.as_ref().is_some() && st.fs_trail.is_empty());
}

#[test]
fn confirm_purge_app_defaults_to_full_purge_and_toggles_native_and_stop_running() {
    use crate::pkgmanager::InstalledPackage;
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.home.join(".bashrc"), "alias dc='discord'\n").unwrap();

    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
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
            uninstall_cmd: vec![
                "sudo".into(),
                "pacman".into(),
                "-Rns".into(),
                "discord".into(),
            ],
            standalone_paths: vec![],
            installed_size_bytes: 0,
        }],
        artifacts: vec![],
        pkg_bytes: 0,
        residual_bytes: 0,
        total_bytes: 0,
    }];

    // Pressing 'p' emits PreparePurgeApp so caller can query live processes cleanly
    let eff = st.handle_key(key(KeyCode::Char('p')), &guard);
    assert!(matches!(eff, TuiEffect::PreparePurgeApp { ref app_name } if app_name == "discord"));

    st.open_confirm_purge_app(
        "discord",
        vec![RunningProcess {
            pid: 4242,
            comm: "Discord".into(),
            cmdline: "/opt/discord/Discord".into(),
        }],
    );
    match st.popup {
        Popup::ConfirmPurgeApp {
            purge_native,
            stop_running,
            ref references,
            ..
        } => {
            assert!(purge_native);
            assert!(stop_running);
            assert_eq!(references.len(), 1);
        }
        ref other => panic!("expected ConfirmPurgeApp, got {other:?}"),
    }

    // Toggle 'm' (files-only) and 'k' (leave running), then toggle back on
    st.handle_key(key(KeyCode::Char('m')), &guard);
    st.handle_key(key(KeyCode::Char('k')), &guard);
    match st.popup {
        Popup::ConfirmPurgeApp {
            purge_native,
            stop_running,
            ..
        } => {
            assert!(!purge_native);
            assert!(!stop_running);
        }
        ref other => panic!("expected ConfirmPurgeApp, got {other:?}"),
    }
    st.handle_key(key(KeyCode::Char('m')), &guard);
    st.handle_key(key(KeyCode::Char('k')), &guard);
    let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    match eff {
        TuiEffect::ExecutePurgeApp {
            purge_native,
            stop_procs,
            ..
        } => {
            assert!(purge_native);
            assert_eq!(stop_procs.len(), 1);
            assert_eq!(stop_procs[0].pid, 4242);
        }
        other => panic!("expected ExecutePurgeApp, got {other:?}"),
    }
}

#[test]
fn tui_trim_cache_never_targets_smfl_backups() {
    use crate::ui::tui::scanner_bg::scan_fs_sync;
    use std::sync::atomic::AtomicBool;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();
    std::fs::write(paths.cache_dir.join("mesa/shader.bin"), vec![1u8; 512]).unwrap();
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(paths.backup_dir().join("keep.tar.gz"), vec![2u8; 2048]).unwrap();

    let cancel = AtomicBool::new(false);
    let tree = scan_fs_sync(&paths.cache_dir, &paths, &cancel, &mut |_| {}).unwrap();
    let mut st = TuiState::new(paths.cache_dir.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(tree);

    st.handle_key(key(KeyCode::Char('T')), &guard);
    match st.popup {
        Popup::ConfirmDelete { ref targets, .. } => {
            assert_eq!(targets, &vec![paths.cache_dir.join("mesa")]);
        }
        ref other => panic!("expected ConfirmDelete for mesa cache only, got {other:?}"),
    }
}

#[test]
fn settings_menu_opens_on_z_toggles_persisted_and_view_options_and_emits_save() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;

    // 'z' opens Settings modal at item 0 (AutoBackup)
    let eff = st.handle_key(key(KeyCode::Char('z')), &guard);
    assert!(matches!(eff, TuiEffect::None));
    assert!(matches!(st.popup, Popup::Settings { cursor: 0 }));

    // Toggle AutoBackup (item 0) -> emits SaveConfigSettings
    let eff = st.handle_key(key(KeyCode::Enter), &guard);
    assert!(!st.auto_backup);
    assert!(matches!(
        eff,
        TuiEffect::SaveConfigSettings {
            auto_backup: false,
            ..
        }
    ));

    // Move down to Theme (item 1) and cycle theme: Plain -> Retro
    st.handle_key(key(KeyCode::Down), &guard);
    assert!(matches!(st.popup, Popup::Settings { cursor: 1 }));
    let eff = st.handle_key(key(KeyCode::Right), &guard);
    assert_eq!(st.theme, ThemeName::Retro);
    assert!(matches!(
        eff,
        TuiEffect::SaveConfigSettings {
            theme: ThemeName::Retro,
            ..
        }
    ));

    // Move down to SizeMode (item 3, non-persisted view option) -> no disk write
    st.handle_key(key(KeyCode::Char('j')), &guard);
    st.handle_key(key(KeyCode::Char('j')), &guard);
    assert!(matches!(st.popup, Popup::Settings { cursor: 3 }));
    let eff = st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.size_mode, SizeMode::Apparent);
    assert!(matches!(eff, TuiEffect::None));

    // Explicit 'w' triggers SaveConfigSettings even while on a view item
    let eff = st.handle_key(key(KeyCode::Char('w')), &guard);
    assert!(matches!(eff, TuiEffect::SaveConfigSettings { .. }));

    // Esc closes Settings modal without changing fs_trail
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(matches!(st.popup, Popup::None));
}

#[test]
fn esc_and_h_from_apps_and_inspected_artifact_stay_or_return_to_apps() {
    use crate::scanner::Artifact;
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let art_dir = paths.config_dir.join("discord");
    let sub_cache = art_dir.join("Cache");
    std::fs::create_dir_all(&sub_cache).unwrap();

    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
    st.apps_scanning = false;
    st.apps_loaded = true;
    st.apps = vec![AppFootprint {
        name: "discord".into(),
        manager: "orphan".into(),
        is_orphan: true,
        packages: vec![],
        artifacts: vec![Artifact {
            category: ArtifactCategory::Config,
            path: art_dir.clone(),
            size_bytes: 2048,
            reason: "XDG config".into(),
        }],
        pkg_bytes: 0,
        residual_bytes: 2048,
        total_bytes: 2048,
    }];

    // Open app -> inside Apps / discord
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert_eq!(st.selected_app_name.as_deref(), Some("discord"));

    // Press 'h' at Apps / discord -> returns to Apps list
    st.handle_key(key(KeyCode::Char('h')), &guard);
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert!(st.selected_app_name.is_none());

    // Enter app -> move to artifact dir -> press Enter to inspect in DiskTree
    st.handle_key(key(KeyCode::Enter), &guard);
    st.handle_key(key(KeyCode::Down), &guard);
    let eff = st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.active_tab, ViewTab::Files);
    assert_eq!(st.scan_root, art_dir);
    assert!(matches!(eff, TuiEffect::StartFsScan(p) if p == art_dir));

    // Simulate scan finished with subdir 'Cache' and enter it
    st.fs_scanning = false;
    st.fs_tree = Some(FsNode {
        name: "discord".into(),
        path: art_dir.clone(),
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
            name: "Cache".into(),
            path: sub_cache.clone(),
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
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![sub_cache]);

    // Press 'h' inside Cache subdir -> returns to art_dir inside Files
    st.handle_key(key(KeyCode::Char('h')), &guard);
    assert_eq!(st.active_tab, ViewTab::Files);
    assert!(st.fs_trail.is_empty());

    // Press Esc at art_dir root -> returns back to Apps / discord (NOT ~/.config in Files!)
    let eff = st.handle_key(key(KeyCode::Esc), &guard);
    assert!(matches!(eff, TuiEffect::None));
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert_eq!(st.selected_app_name.as_deref(), Some("discord"));

    // Press Esc again -> returns to Apps list and never walks Files scan_root
    st.handle_key(key(KeyCode::Esc), &guard);
    assert_eq!(st.active_tab, ViewTab::Apps);
    assert!(st.selected_app_name.is_none());
}

#[test]
fn visible_row_count_matches_visible_rows_across_views_and_filters() {
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    assert_eq!(st.visible_row_count(), st.visible_rows().len());

    st.fs_tree = Some(sample_tree(&root));
    for show_hidden in [false, true] {
        st.show_hidden = show_hidden;
        for filter in ["", "small", "nonexistent"] {
            st.filter_query = filter.into();
            assert_eq!(st.visible_row_count(), st.visible_rows().len());
        }
    }
    st.filter_query.clear();
    st.fs_trail.push(root.join("sub"));
    assert_eq!(st.visible_row_count(), st.visible_rows().len());

    st.active_tab = ViewTab::Apps;
    st.apps_scanning = false;
    st.apps = vec![
        AppFootprint {
            name: "discord".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![
                Artifact {
                    category: ArtifactCategory::Config,
                    path: paths.config_dir.join("discord"),
                    size_bytes: 100,
                    reason: "cfg".into(),
                },
                Artifact {
                    category: ArtifactCategory::Cache,
                    path: paths.cache_dir.join("discord"),
                    size_bytes: 200,
                    reason: "cache".into(),
                },
            ],
            pkg_bytes: 0,
            residual_bytes: 300,
            total_bytes: 300,
        },
        AppFootprint {
            name: "steam".into(),
            manager: "native".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![],
            pkg_bytes: 0,
            residual_bytes: 0,
            total_bytes: 0,
        },
    ];
    assert_eq!(st.visible_row_count(), st.visible_rows().len());
    st.filter_query = "disc".into();
    assert_eq!(st.visible_row_count(), st.visible_rows().len());

    st.selected_app_name = Some("discord".into());
    assert_eq!(st.visible_row_count(), st.visible_rows().len());
    st.filter_query = "cache".into();
    assert_eq!(st.visible_row_count(), st.visible_rows().len());
}

#[test]
fn info_popup_collects_reverse_references_and_requests_owner_for_symlinks() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let demo_dir = paths.data_dir.join("demo");
    let apps_dir = paths.data_dir.join("applications");
    std::fs::create_dir_all(&demo_dir).unwrap();
    std::fs::create_dir_all(&apps_dir).unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        apps_dir.join("demo.desktop"),
        format!(
            "[Desktop Entry]\nName=Demo\nExec={}/run.sh\n",
            demo_dir.display()
        ),
    )
    .unwrap();

    let sys_bin = dir.path().join("usr/bin/demo");
    std::fs::create_dir_all(sys_bin.parent().unwrap()).unwrap();
    std::fs::write(&sys_bin, b"bin").unwrap();
    let link_bin = paths.data_dir.join("demo-link");
    std::os::unix::fs::symlink(&sys_bin, &link_bin).unwrap();

    let mut st = TuiState::new(paths.data_dir.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(FsNode {
        name: "share".into(),
        path: paths.data_dir.clone(),
        apparent_size: 20,
        disk_usage: 20,
        item_count: 2,
        mtime_secs: 0,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![
            FsNode {
                name: "demo".into(),
                path: demo_dir.clone(),
                apparent_size: 10,
                disk_usage: 10,
                item_count: 1,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![],
            },
            FsNode {
                name: "demo-link".into(),
                path: link_bin.clone(),
                apparent_size: 10,
                disk_usage: 10,
                item_count: 1,
                mtime_secs: 0,
                is_dir: false,
                is_symlink: true,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![],
            },
        ],
    });

    // Row 0 is demo (sorted by size tie -> name asc 'demo' before 'demo-link'? Let's find exact row!)
    let rows = st.visible_rows();
    st.cursor = rows
        .iter()
        .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == &demo_dir))
        .unwrap();
    let eff = st.handle_key(key(KeyCode::Char('i')), &guard);
    assert!(matches!(eff, TuiEffect::None));
    match &st.popup {
        Popup::Info(info) => {
            let relations = info.relations.as_ref().expect("path relations");
            assert_eq!(relations.references.len(), 1);
            assert!(relations.references[0].origin.ends_with("demo.desktop"));
        }
        other => panic!("expected Popup::Info, got {other:?}"),
    }

    st.handle_key(key(KeyCode::Esc), &guard);
    st.cursor = rows
        .iter()
        .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == &link_bin))
        .unwrap();
    let link_eff = st.handle_key(key(KeyCode::Char('i')), &guard);
    assert!(matches!(link_eff, TuiEffect::InspectPathOwner(p) if p == link_bin));
}

#[test]
fn f_activates_search_filters_files_and_apps_and_esc_clears_before_going_up() {
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    // Enter subdir 'sub' then trigger search via 'f'
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![root.join("sub")]);

    st.search_cursor_on = false;
    st.handle_key(key(KeyCode::Char('f')), &guard);
    assert!(st.filter_active);
    assert!(st.search_cursor_on);

    st.handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_query.is_empty());

    st.search_cursor_on = false;
    for ch in "inny".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert!(st.search_cursor_on);
    assert_eq!(st.filter_query, "inny");
    assert_eq!(st.visible_row_count(), 1); // only Parent row

    st.handle_key(key(KeyCode::Backspace), &guard);
    st.handle_key(key(KeyCode::Char('e')), &guard);
    st.handle_key(key(KeyCode::Char('r')), &guard);
    assert_eq!(st.filter_query, "inner");
    assert_eq!(st.visible_row_count(), 2); // Parent + inner.bin

    // Enter commits search while staying filtered; first Esc clears search without leaving subdir
    st.handle_key(key(KeyCode::Enter), &guard);
    assert!(!st.filter_active);
    assert_eq!(st.filter_query, "inner");
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.filter_query.is_empty());
    assert_eq!(st.fs_trail, vec![root.join("sub")]);

    // Second Esc goes up to parent now that search query is clear
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.fs_trail.is_empty());

    // Switching to Apps: 'f' / '/' searches by app name, manager, or is_orphan flag and filters artifacts inside app
    st.active_tab = ViewTab::Apps;
    st.apps_scanning = false;
    st.apps_loaded = true;
    st.apps = vec![
        AppFootprint {
            name: "discord".into(),
            manager: "flatpak".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![
                Artifact {
                    category: ArtifactCategory::Config,
                    path: paths.config_dir.join("discord"),
                    size_bytes: 50,
                    reason: "cfg".into(),
                },
                Artifact {
                    category: ArtifactCategory::Cache,
                    path: paths.cache_dir.join("discord"),
                    size_bytes: 50,
                    reason: "cache".into(),
                },
            ],
            pkg_bytes: 0,
            residual_bytes: 100,
            total_bytes: 100,
        },
        AppFootprint {
            name: "ghost-app".into(),
            manager: "apt".into(),
            is_orphan: true,
            packages: vec![],
            artifacts: vec![],
            pkg_bytes: 0,
            residual_bytes: 50,
            total_bytes: 50,
        },
    ];

    st.handle_key(key(KeyCode::Char('f')), &guard);
    for ch in "flat".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    assert!(matches!(
        &st.visible_rows()[0],
        DisplayRow::App { name, .. } if name == "discord"
    ));

    // '/' alias activates search and 'orphan' matches is_orphan=true regardless of manager label,
    // while single-letter queries like 'n' do not accidentally match unrelated orphans
    st.handle_key(key(KeyCode::Esc), &guard);
    st.handle_key(key(KeyCode::Char('/')), &guard);
    assert!(st.filter_active);
    st.handle_key(key(KeyCode::Char('n')), &guard);
    assert_eq!(st.visible_row_count(), 0);
    st.handle_key(key(KeyCode::Backspace), &guard);
    for ch in "orphan".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    assert!(matches!(
        &st.visible_rows()[0],
        DisplayRow::App { name, .. } if name == "ghost-app"
    ));

    // Inside Apps / discord, 'f' filters AppArtifact paths
    st.handle_key(key(KeyCode::Esc), &guard);
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.selected_app_name.as_deref(), Some("discord"));
    st.handle_key(key(KeyCode::Char('f')), &guard);
    for ch in "cache".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 2); // Parent + cache artifact
    assert!(matches!(
        &st.visible_rows()[1],
        DisplayRow::AppArtifact {
            category: ArtifactCategory::Cache,
            ..
        }
    ));
}

#[test]
fn deep_find_searches_nested_subdirs_supports_filters_live_nav_and_dives_in() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");

    let mut tree = sample_tree(&root);
    // Inject a deeper directory inside `sub` plus a hidden nested dir `.secret/hidden-target.txt`
    tree.children[1].children.push(FsNode {
        name: "deep".into(),
        path: root.join("sub/deep"),
        apparent_size: 2048,
        disk_usage: 2048,
        item_count: 2,
        mtime_secs: 450,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![FsNode {
            name: "target.txt".into(),
            path: root.join("sub/deep/target.txt"),
            apparent_size: 2048,
            disk_usage: 2048,
            item_count: 1,
            mtime_secs: 450,
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![],
        }],
    });
    tree.children[2].children.push(FsNode {
        name: "hidden-target.txt".into(),
        path: root.join(".cache/hidden-target.txt"),
        apparent_size: 4096,
        disk_usage: 4096,
        item_count: 1,
        mtime_secs: 450,
        is_dir: false,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![],
    });

    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.show_hidden = false;
    st.fs_tree = Some(tree);
    assert!(!st.filter_deep);

    // From root, 'f' defaults to flat; Ctrl+f enables deep find to locate sub/deep/target.txt
    st.handle_key(key(KeyCode::Char('f')), &guard);
    assert!(!st.filter_deep);
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    for ch in "target".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert!(st.filter_deep);
    let rows = st.visible_rows();
    assert_eq!(rows.len(), 1);
    assert!(matches!(
        &rows[0],
        DisplayRow::FsChild { name, path, .. }
            if name == "sub/deep/target.txt" && path == &root.join("sub/deep/target.txt")
    ));

    // Info ('i') works on nested search results by committing query or pressing Esc? Test 'i' after Enter commits query!
    st.handle_key(key(KeyCode::Enter), &guard); // commits search bar while staying filtered
    assert!(!st.filter_active);
    st.handle_key(key(KeyCode::Char('i')), &guard);
    match st.popup {
        Popup::Info(ref info) => {
            assert_eq!(info.apparent_size, 2048);
            assert_eq!(info.kind, "Regular File");
        }
        ref other => panic!("expected Popup::Info for nested file, got {other:?}"),
    }
    st.handle_key(key(KeyCode::Esc), &guard);

    // Enter on nested file jumps into its parent directory (sub/deep), clears filter, and selects target.txt
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![root.join("sub"), root.join("sub/deep")]);
    assert!(st.filter_query.is_empty());
    assert!(!st.filter_deep);
    let rows_after_jump = st.visible_rows();
    assert!(matches!(
        rows_after_jump.get(st.cursor),
        Some(DisplayRow::FsChild { path, .. }) if path == &root.join("sub/deep/target.txt")
    ));

    // Go back to root, open deep search via Ctrl+f, test Ctrl+f toggles flat mode and Ctrl+w / Ctrl+u + Up/Down work live
    st.handle_key(key(KeyCode::Esc), &guard);
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.fs_trail.is_empty());

    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_active && st.filter_deep);
    for ch in "*.txt >1k".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1); // target.txt (2048 > 1k), excludes small.txt (512 <= 1k)
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(!st.filter_deep);
    assert_eq!(st.visible_row_count(), 0); // flat mode only checks immediate children (small.txt is <= 1k)
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_deep);

    // Ctrl+w pops ">1k", exposing both target.txt (2048) and small.txt (500); Down moves cursor live while typing
    st.handle_key(
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.filter_query, "*.txt ");
    assert_eq!(st.visible_row_count(), 2);
    assert_eq!(st.cursor, 0);
    st.handle_key(key(KeyCode::Down), &guard);
    assert_eq!(st.cursor, 1);
    st.handle_key(key(KeyCode::Up), &guard);
    assert_eq!(st.cursor, 0);

    // Ctrl+u clears query cleanly while keeping filter active, and type:dir filters directories
    st.handle_key(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_query.is_empty());
    assert!(st.filter_active);
    for ch in "type:dir deep".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    st.handle_key(key(KeyCode::Enter), &guard); // commit search
    st.handle_key(key(KeyCode::Enter), &guard); // dive directly into nested `sub/deep` dir
    assert_eq!(st.fs_trail, vec![root.join("sub"), root.join("sub/deep")]);
}

#[test]
fn root_scan_esc_climbs_to_slash_without_rescan_and_tilde_or_artifact_reuses_tree() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    // Construct a mock `/` tree containing `/home/tester/work` and `/var/log/mytool`
    let fs_root = PathBuf::from("/");
    let home_dir = paths.home.clone();
    let work_dir = home_dir.join("work");
    let app_cfg = paths.config_dir.join("mytool");
    std::fs::create_dir_all(&app_cfg).unwrap();

    let tree = FsNode {
        name: "/".into(),
        path: fs_root.clone(),
        apparent_size: 9000,
        disk_usage: 9216,
        item_count: 5,
        mtime_secs: 100,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![FsNode {
            name: "sandbox".into(),
            path: dir.path().to_path_buf(),
            apparent_size: 9000,
            disk_usage: 9216,
            item_count: 4,
            mtime_secs: 100,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![
                FsNode {
                    name: "home".into(),
                    path: home_dir.clone(),
                    apparent_size: 5000,
                    disk_usage: 5120,
                    item_count: 2,
                    mtime_secs: 100,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![FsNode {
                        name: "work".into(),
                        path: work_dir.clone(),
                        apparent_size: 5000,
                        disk_usage: 5120,
                        item_count: 1,
                        mtime_secs: 100,
                        is_dir: true,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![],
                    }],
                },
                FsNode {
                    name: "config".into(),
                    path: paths.config_dir.clone(),
                    apparent_size: 4000,
                    disk_usage: 4096,
                    item_count: 2,
                    mtime_secs: 100,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![FsNode {
                        name: "mytool".into(),
                        path: app_cfg.clone(),
                        apparent_size: 4000,
                        disk_usage: 4096,
                        item_count: 1,
                        mtime_secs: 100,
                        is_dir: true,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![],
                    }],
                },
            ],
        }],
    };

    let mut st = TuiState::new(fs_root.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(tree);
    assert!(st.navigate_to_fs_path(&work_dir));
    assert_eq!(st.current_dir_path(), work_dir);

    // Esc climbs up step-by-step all the way to `/` with zero TuiEffect::StartFsScan
    while !st.fs_trail.is_empty() {
        let eff = st.handle_key(key(KeyCode::Esc), &guard);
        assert!(matches!(eff, TuiEffect::None));
    }
    assert_eq!(st.current_dir_path(), fs_root);
    assert!(matches!(
        st.handle_key(key(KeyCode::Esc), &guard),
        TuiEffect::None
    ));

    // '~' jumps directly to home in the loaded '/' tree without rescanning
    let tilde_eff = st.handle_key(key(KeyCode::Char('~')), &guard);
    assert!(matches!(tilde_eff, TuiEffect::None));
    assert_eq!(st.current_dir_path(), home_dir);

    // Enter on AppArtifact dir reuses `fs_tree` cleanly and Esc returns to Apps
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;
    st.apps_loaded = true;
    st.apps = vec![AppFootprint {
        name: "mytool".into(),
        manager: "pacman".into(),
        is_orphan: false,
        packages: vec![],
        artifacts: vec![Artifact {
            category: ArtifactCategory::Config,
            path: app_cfg.clone(),
            size_bytes: 4096,
            reason: "cfg".into(),
        }],
        pkg_bytes: 0,
        residual_bytes: 4096,
        total_bytes: 4096,
    }];
    st.handle_key(key(KeyCode::Tab), &guard);
    st.handle_key(key(KeyCode::Enter), &guard); // enter mytool
    let art_row = st
        .visible_rows()
        .iter()
        .position(|r| matches!(r, DisplayRow::AppArtifact { .. }))
        .unwrap();
    st.cursor = art_row;
    let dive_eff = st.handle_key(key(KeyCode::Enter), &guard);
    assert!(matches!(dive_eff, TuiEffect::None));
    assert_eq!(st.active_tab, ViewTab::Files);
    assert_eq!(st.current_dir_path(), app_cfg);
    assert_eq!(st.scan_root, fs_root);
    let back_eff = st.handle_key(key(KeyCode::Esc), &guard);
    assert!(matches!(back_eff, TuiEffect::None));
    assert_eq!(st.active_tab, ViewTab::Apps);
}

#[test]
fn apps_multi_mark_batch_purge_mimeapps_toggle_deep_scan_and_toolchain_cache_trim() {
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::references::ConfigReference;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::{AppFootprint, scan_fs_sync};
    use std::sync::atomic::AtomicBool;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    // Background fs_scanning=true while on ViewTab::Apps must NOT block Apps navigation/keys
    let mut st = TuiState::new(PathBuf::from("/"), ViewTab::Apps, true, paths.clone());
    st.fs_scanning = true;
    st.apps_scanning = false;
    st.apps_loaded = true;
    st.apps = vec![
        AppFootprint {
            name: "alpha".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "alpha-bin".into(),
                display_name: "Alpha Player".into(),
                extra_identifiers: vec!["alpha-media".into()],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 100,
            }],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: paths.config_dir.join("alpha"),
                size_bytes: 50,
                reason: "cfg".into(),
            }],
            pkg_bytes: 100,
            residual_bytes: 50,
            total_bytes: 150,
        },
        AppFootprint {
            name: "beta".into(),
            manager: "flatpak".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![],
            pkg_bytes: 200,
            residual_bytes: 0,
            total_bytes: 200,
        },
    ];

    // Richer Apps search matches extra_identifiers + display_name + type:filter
    st.handle_key(key(KeyCode::Char('f')), &guard);
    for ch in "alpha-media".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    st.handle_key(key(KeyCode::Esc), &guard);

    // Space marks multiple apps and 'd' emits PrepareBatchPurge with full preflight deps/procs/refs
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.cursor, 1);
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.marked_apps.len(), 2);
    let batch_eff = st.handle_key(key(KeyCode::Char('d')), &guard);
    let batch_names = match batch_eff {
        TuiEffect::PrepareBatchPurge { app_names } => app_names,
        other => panic!("expected PrepareBatchPurge, got {other:?}"),
    };
    assert_eq!(batch_names.len(), 2);
    st.open_confirm_purge_batch_with_deps(
        &batch_names,
        vec![RunningProcess {
            pid: 4242,
            comm: "alpha".into(),
            cmdline: "/usr/bin/alpha".into(),
        }],
        vec!["desktop-meta".into()],
        vec!["alpha-bin (100 B)".into()],
    );
    match st.popup {
        Popup::ConfirmPurgeBatch {
            ref apps,
            ref running_procs,
            ref required_by,
            purge_native,
            stop_running,
            ..
        } => {
            assert_eq!(apps.len(), 2);
            assert_eq!(running_procs.len(), 1);
            assert_eq!(required_by, &vec!["desktop-meta".to_string()]);
            assert!(purge_native);
            assert!(stop_running);
        }
        ref other => panic!("expected ConfirmPurgeBatch, got {other:?}"),
    }
    st.handle_key(key(KeyCode::Char('k')), &guard);
    match st.popup {
        Popup::ConfirmPurgeBatch { stop_running, .. } => assert!(!stop_running),
        _ => unreachable!(),
    }
    st.handle_key(key(KeyCode::Esc), &guard);

    // ConfirmPurgeApp 'r' toggles clean_mimeapps when mimeapps reference is present (defaults ON via open_confirm_purge_app_with_deps)
    st.popup = Popup::ConfirmPurgeApp {
        app: st.apps[0].clone(),
        confirm_yes: false,
        purge_native: true,
        running_procs: vec![],
        stop_running: false,
        references: vec![ConfigReference {
            path: paths.config_dir.join("mimeapps.list"),
            line_number: 3,
            line_preview: "text/plain=alpha.desktop".into(),
            is_mimeapps: true,
        }],
        required_by: vec!["meta-pkg".into()],
        removal_preview: vec!["alpha-bin (100 B)".into()],
        clean_mimeapps: false,
        scroll: 0,
    };
    st.handle_key(key(KeyCode::Char('r')), &guard);
    match st.popup {
        Popup::ConfirmPurgeApp { clean_mimeapps, .. } => assert!(clean_mimeapps),
        _ => unreachable!(),
    }
    st.handle_key(key(KeyCode::Esc), &guard);

    // open_confirm_purge_app_with_deps enables clean_mimeapps automatically when mimeapps refs exist
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.config_dir.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=alpha.desktop\n",
    )
    .unwrap();
    st.open_confirm_purge_app_with_deps("alpha", vec![], vec![], vec![]);
    match st.popup {
        Popup::ConfirmPurgeApp { clean_mimeapps, .. } => assert!(clean_mimeapps),
        ref other => panic!("expected ConfirmPurgeApp, got {other:?}"),
    }
    st.handle_key(key(KeyCode::Esc), &guard);

    // ConfirmSudoRemove emits ExecuteSudoRemove on 'y' / Enter after selecting Yes
    st.popup = Popup::ConfirmSudoRemove {
        targets: vec![paths.system_opt.join("manual-app")],
        confirm_yes: false,
        scroll: 0,
    };
    st.handle_key(key(KeyCode::Tab), &guard);
    let sudo_eff = st.handle_key(key(KeyCode::Enter), &guard);
    assert!(matches!(
        sudo_eff,
        TuiEffect::ExecuteSudoRemove { ref targets } if targets == &[paths.system_opt.join("manual-app")]
    ));

    // SettingItem::DeepScan toggles deep_scan (defaults ON) and emits StartAppsScan when on Apps
    assert!(st.deep_scan);
    st.handle_key(key(KeyCode::Char('z')), &guard);
    let deep_idx = SETTING_ITEMS
        .iter()
        .position(|item| *item == SettingItem::DeepScan)
        .unwrap();
    st.popup = Popup::Settings { cursor: deep_idx };
    let eff = st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert!(!st.deep_scan);
    assert!(matches!(eff, TuiEffect::StartAppsScan));
    st.apps_scanning = false;
    let eff2 = st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert!(st.deep_scan);
    assert!(matches!(eff2, TuiEffect::StartAppsScan));
    st.popup = Popup::None;

    // T (Trim Cache) preserves huggingface/yay/torch caches while still targeting mesa cache
    std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();
    std::fs::write(paths.cache_dir.join("mesa/shader.bin"), b"123").unwrap();
    std::fs::create_dir_all(paths.cache_dir.join("huggingface/hub")).unwrap();
    std::fs::write(paths.cache_dir.join("huggingface/hub/weights.bin"), b"456").unwrap();
    std::fs::create_dir_all(paths.cache_dir.join("yay/pkg")).unwrap();
    std::fs::write(paths.cache_dir.join("yay/pkg/a.zst"), b"789").unwrap();

    let cancel = AtomicBool::new(false);
    let cache_tree = scan_fs_sync(&paths.home, &paths, &cancel, &mut |_| {}).unwrap();
    st.active_tab = ViewTab::Files;
    st.fs_scanning = false;
    st.fs_tree = Some(cache_tree);
    st.handle_key(key(KeyCode::Char('T')), &guard);
    match st.popup {
        Popup::ConfirmDelete { ref targets, .. } => {
            assert_eq!(targets, &vec![paths.cache_dir.join("mesa")]);
        }
        ref other => panic!("expected ConfirmDelete for mesa only, got {other:?}"),
    }
}

#[test]
fn ctrl_h_r_t_open_separate_tool_screens_and_tab_or_esc_returns() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    assert_eq!(st.active_screen, None);

    // Ctrl+h opens Health separately and emits StartHealthScan without changing ViewTab
    let eff_h = st.handle_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Health));
    assert_eq!(st.active_tab, ViewTab::Files);
    assert!(matches!(eff_h, TuiEffect::StartHealthScan));

    // Esc while Health scan is active cancels scan and returns to Browser; when loaded, returns TuiEffect::None
    let esc_eff = st.handle_key(key(KeyCode::Esc), &guard);
    assert_eq!(st.active_screen, None);
    assert!(matches!(esc_eff, TuiEffect::CancelScan));
    st.health_loaded = true;
    st.handle_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
        &guard,
    );
    let esc_done = st.handle_key(key(KeyCode::Esc), &guard);
    assert_eq!(st.active_screen, None);
    assert!(matches!(esc_done, TuiEffect::None));

    // Ctrl+r opens Restore and emits LoadBackups
    let eff_r = st.handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Restore));
    assert!(matches!(eff_r, TuiEffect::LoadBackups));

    // Ctrl+t jumps straight to Trash cleanly and Tab returns to Files/Apps browser
    let eff_t = st.handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Trash));
    assert!(matches!(eff_t, TuiEffect::LoadTrash));

    let tab_eff = st.handle_key(key(KeyCode::Tab), &guard);
    assert_eq!(st.active_screen, None);
    assert_eq!(st.active_tab, ViewTab::Files);
    assert!(matches!(tab_eff, TuiEffect::None));

    // Lowercase h/t/b keep their original ncdu bindings in Browser
    st.handle_key(key(KeyCode::Enter), &guard); // enter sub
    assert_eq!(st.fs_trail, vec![root.join("sub")]);
    st.handle_key(key(KeyCode::Char('h')), &guard);
    assert!(st.fs_trail.is_empty());
    assert!(!st.dirs_first);
    st.handle_key(key(KeyCode::Char('t')), &guard);
    assert!(st.dirs_first);
    let shell_eff = st.handle_key(key(KeyCode::Char('b')), &guard);
    assert!(matches!(shell_eff, TuiEffect::SpawnShell(_)));
}

#[test]
fn x_key_opens_confirm_trash_enforces_guard_and_trash_screen_supports_restore_delete_empty() {
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::trash::TrashItem;
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    // Pressing 'x' on small.txt opens ConfirmTrash without auto_backup prompt, 'y' -> ExecuteTrash
    st.handle_key(key(KeyCode::Char('j')), &guard); // move to small.txt or sub
    st.handle_key(key(KeyCode::Char('x')), &guard);
    match st.popup {
        Popup::ConfirmTrash { ref targets, .. } => assert_eq!(targets.len(), 1),
        ref other => panic!("expected ConfirmTrash, got {other:?}"),
    }
    let trash_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(trash_eff, TuiEffect::ExecuteTrash { .. }));

    // Pressing 'x' inside Trash dir itself is blocked by SafetyGuard/trash guardrail
    let trash_path = crate::trash::trash_dir(&paths);
    st.marked.clear();
    st.marked.insert(trash_path.clone());
    st.handle_key(key(KeyCode::Char('x')), &guard);
    assert!(matches!(st.popup, Popup::Notice { is_error: true, .. }));
    st.popup = Popup::None;
    st.marked.clear();

    // Switch to Apps via Tab: on top-level Apps with native package + no standalone/residuals -> Notice pointing to 'p' Purge
    st.handle_key(key(KeyCode::Tab), &guard);
    st.apps_scanning = false;
    st.apps_loaded = true;
    st.apps = vec![AppFootprint {
        name: "pure-pkg".into(),
        manager: "pacman".into(),
        is_orphan: false,
        packages: vec![InstalledPackage {
            manager: "pacman",
            canonical_id: "pure-pkg".into(),
            display_name: "PurePkg".into(),
            extra_identifiers: vec![],
            uninstall_cmd: vec![],
            standalone_paths: vec![],
            installed_size_bytes: 500,
        }],
        artifacts: vec![],
        pkg_bytes: 500,
        residual_bytes: 0,
        total_bytes: 500,
    }];
    st.handle_key(key(KeyCode::Char('x')), &guard);
    assert!(matches!(st.popup, Popup::Notice { .. }));
    st.popup = Popup::None;

    // Open Trash screen (^t): filter, mark, restore, permanently delete, empty
    st.trash_items = vec![
        TrashItem {
            id: "old.txt".into(),
            data_path: trash_path.join("files/old.txt"),
            info_path: trash_path.join("info/old.txt.trashinfo"),
            original_path: paths.home.join("old.txt"),
            deletion_date: "2026-12-08T01:00:00".into(),
            deleted_unix_secs: 100,
            size_bytes: 64,
            is_dir: false,
            is_symlink: false,
        },
        TrashItem {
            id: "keep.dir".into(),
            data_path: trash_path.join("files/keep.dir"),
            info_path: trash_path.join("info/keep.dir.trashinfo"),
            original_path: paths.home.join("keep.dir"),
            deletion_date: "2026-12-08T02:00:00".into(),
            deleted_unix_secs: 200,
            size_bytes: 256,
            is_dir: true,
            is_symlink: false,
        },
    ];
    st.handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Trash));
    assert_eq!(st.visible_row_count(), 2);

    // Space marks first row and advances cursor
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.marked_trash.len(), 1);
    assert_eq!(st.cursor, 1);

    // Enter / R opens ConfirmRestoreTrash; 'y' -> ExecuteTrashRestore
    st.handle_key(key(KeyCode::Enter), &guard);
    assert!(matches!(st.popup, Popup::ConfirmRestoreTrash { .. }));
    let res_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(res_eff, TuiEffect::ExecuteTrashRestore { .. }));

    // 'd' opens ConfirmDeleteTrash; 'y' -> ExecuteTrashDelete
    st.handle_key(key(KeyCode::Char('d')), &guard);
    assert!(matches!(st.popup, Popup::ConfirmDeleteTrash { .. }));
    let del_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(del_eff, TuiEffect::ExecuteTrashDelete { .. }));

    // 'E' opens ConfirmEmptyTrash; 'y' -> ExecuteEmptyTrash
    st.handle_key(key(KeyCode::Char('E')), &guard);
    assert!(matches!(st.popup, Popup::ConfirmEmptyTrash { .. }));
    let emp_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(emp_eff, TuiEffect::ExecuteEmptyTrash));

    // AppArtifact also supports 'x' -> ConfirmTrash
    st.handle_key(key(KeyCode::Esc), &guard);
    let cfg_art = paths.config_dir.join("someapp");
    st.apps[0].artifacts.push(Artifact {
        category: ArtifactCategory::Config,
        path: cfg_art.clone(),
        size_bytes: 120,
        reason: "cfg".into(),
    });
    st.handle_key(key(KeyCode::Enter), &guard);
    st.handle_key(key(KeyCode::Down), &guard);
    st.handle_key(key(KeyCode::Char('x')), &guard);
    match st.popup {
        Popup::ConfirmTrash { ref targets, .. } => assert_eq!(targets, &vec![cfg_art]),
        ref other => panic!("expected ConfirmTrash on artifact, got {other:?}"),
    }
}

#[test]
fn restore_screen_lists_backups_inspects_restores_deletes_and_prunes() {
    use crate::backup::BackupSummary;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root, ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;

    st.backups = (0..6u64)
        .map(|i| BackupSummary {
            archive_path: paths.backup_dir().join(format!("app-{i}.tar.gz")),
            file_name: format!("app-{i}.tar.gz"),
            target: format!("app-{i}"),
            created_unix_secs: 600 - i * 50,
            entry_count: (i as usize) + 1,
            archive_size_bytes: 1024 * (i + 1),
        })
        .collect();

    st.handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Restore));
    assert_eq!(st.visible_row_count(), 6);

    // 'i' emits InspectBackupArchive
    let eff_i = st.handle_key(key(KeyCode::Char('i')), &guard);
    assert!(matches!(eff_i, TuiEffect::InspectBackupArchive(_)));

    // Enter opens ConfirmRestore, 'y' emits ExecuteRestoreBackup
    st.handle_key(key(KeyCode::Enter), &guard);
    assert!(matches!(st.popup, Popup::ConfirmRestore { .. }));
    let eff_res = st.handle_key(key(KeyCode::Char('y')), &guard);
    assert!(matches!(eff_res, TuiEffect::ExecuteRestoreBackup(_)));

    // Space marks first archive, 'd' opens ConfirmDeleteBackups -> 'y' emits ExecuteDeleteBackups
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.marked_backups.len(), 1);
    st.handle_key(key(KeyCode::Char('d')), &guard);
    assert!(matches!(st.popup, Popup::ConfirmDeleteBackups { .. }));
    let eff_del = st.handle_key(key(KeyCode::Char('y')), &guard);
    match eff_del {
        TuiEffect::ExecuteDeleteBackups(paths_vec) => assert_eq!(paths_vec.len(), 1),
        other => panic!("expected ExecuteDeleteBackups, got {other:?}"),
    }

    // 'P' opens ConfirmPruneBackups targeting the 1 oldest archive (keep 5 newest)
    st.marked_backups.clear();
    st.handle_key(key(KeyCode::Char('P')), &guard);
    match st.popup {
        Popup::ConfirmPruneBackups {
            ref doomed,
            keep_count,
            ..
        } => {
            assert_eq!(keep_count, 5);
            assert_eq!(doomed.len(), 1);
            assert_eq!(doomed[0].file_name, "app-5.tar.gz");
        }
        ref other => panic!("expected ConfirmPruneBackups, got {other:?}"),
    }
    let eff_prune = st.handle_key(key(KeyCode::Char('y')), &guard);
    match eff_prune {
        TuiEffect::ExecuteDeleteBackups(paths_vec) => {
            assert_eq!(paths_vec, vec![paths.backup_dir().join("app-5.tar.gz")]);
        }
        other => panic!("expected ExecuteDeleteBackups from prune, got {other:?}"),
    }
}

#[test]
fn health_screen_displays_all_categories_filters_marks_and_confirms_with_backup_toggle() {
    use crate::scanner::references::ConfigReference;
    use crate::scanner::{Artifact, ArtifactCategory, SystemHealthScan};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
    st.fs_scanning = false;

    let report = SystemHealthScan {
        broken_desktops: vec![Artifact {
            category: ArtifactCategory::Desktop,
            path: paths.data_dir.join("applications/dead.desktop"),
            size_bytes: 120,
            reason: "Broken .desktop launcher".into(),
        }],
        broken_systemd: vec![Artifact {
            category: ArtifactCategory::Systemd,
            path: paths.config_dir.join("systemd/user/dead.service"),
            size_bytes: 140,
            reason: "Broken systemd unit".into(),
        }],
        dead_symlinks: vec![Artifact {
            category: ArtifactCategory::Symlink,
            path: paths.home.join(".local/bin/dead-link"),
            size_bytes: 0,
            reason: "Dead symbolic link".into(),
        }],
        broken_mimeapps: vec![ConfigReference {
            path: paths.config_dir.join("mimeapps.list"),
            line_number: 4,
            line_preview: "text/plain=dead.desktop;".into(),
            is_mimeapps: true,
        }],
        manager_orphans: vec![("pacman".into(), "unused-lib".into())],
        orphan_residuals: vec![Artifact {
            category: ArtifactCategory::Config,
            path: paths.config_dir.join("ghost"),
            size_bytes: 512,
            reason: "Orphan residual".into(),
        }],
    };

    st.apply_health_result(report);
    st.handle_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Health));
    assert_eq!(st.visible_row_count(), 6);

    // Filter by type:systemd
    st.handle_key(key(KeyCode::Char('f')), &guard);
    for ch in "type:systemd".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    st.handle_key(key(KeyCode::Esc), &guard); // clear search bar
    assert_eq!(st.visible_row_count(), 6);

    // Mark first 2 entries with Space and open ConfirmHealthClean via 'd'
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    st.handle_key(key(KeyCode::Char(' ')), &guard);
    assert_eq!(st.marked_health.len(), 2);
    st.handle_key(key(KeyCode::Char('d')), &guard);
    match st.popup {
        Popup::ConfirmHealthClean { ref entries, .. } => assert_eq!(entries.len(), 2),
        ref other => panic!("expected ConfirmHealthClean, got {other:?}"),
    }

    // 'b' toggles auto_backup before confirming 'y' -> ExecuteHealthClean
    assert!(st.auto_backup);
    st.handle_key(key(KeyCode::Char('b')), &guard);
    assert!(!st.auto_backup);
    let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
    match eff {
        TuiEffect::ExecuteHealthClean { entries, backup } => {
            assert_eq!(entries.len(), 2);
            assert!(!backup);
        }
        other => panic!("expected ExecuteHealthClean, got {other:?}"),
    }
}

#[test]
fn final_review_tool_screen_guards_left_h_bksp_b_and_stays_isolated() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    // Dive into 'sub'
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![root.join("sub")]);

    // Open Trash tool screen and press h / Left / Backspace / < / b
    st.handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Trash));
    for k in [
        key(KeyCode::Char('h')),
        key(KeyCode::Left),
        key(KeyCode::Backspace),
        key(KeyCode::Char('<')),
    ] {
        let eff = st.handle_key(k, &guard);
        assert!(matches!(eff, TuiEffect::None));
    }
    let b_eff = st.handle_key(key(KeyCode::Char('b')), &guard);
    assert!(matches!(b_eff, TuiEffect::None));

    // Return to Files browser -> trail inside 'sub' must be completely untouched
    st.handle_key(key(KeyCode::Esc), &guard);
    assert_eq!(st.active_screen, None);
    assert_eq!(st.fs_trail, vec![root.join("sub")]);
}

fn test_file_node(path: PathBuf, size: u64) -> FsNode {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let is_hidden = name.starts_with('.');
    FsNode {
        name,
        path,
        apparent_size: size,
        disk_usage: size,
        item_count: 1,
        mtime_secs: 100,
        is_dir: false,
        is_symlink: false,
        is_hidden,
        is_cache: false,
        read_error: false,
        children: Vec::new(),
    }
}

fn test_dir_node(path: PathBuf, children: Vec<FsNode>) -> FsNode {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let is_hidden = name.starts_with('.');
    let apparent_size: u64 = children.iter().map(|c| c.apparent_size).sum();
    let disk_usage: u64 = children.iter().map(|c| c.disk_usage).sum();
    let item_count: u64 = 1 + children.iter().map(|c| c.item_count).sum::<u64>();
    FsNode {
        name,
        path,
        apparent_size,
        disk_usage,
        item_count,
        mtime_secs: 100,
        is_dir: true,
        is_symlink: false,
        is_hidden,
        is_cache: false,
        read_error: false,
        children,
    }
}

#[test]
fn find_deep_basename_threshold_utf8_and_no_parent_flood() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root = paths.home.join("work");
    let tree = test_dir_node(
        root.clone(),
        vec![
            test_dir_node(
                root.join("discord"),
                vec![test_dir_node(
                    root.join("discord/Cache"),
                    vec![test_file_node(
                        root.join("discord/Cache/f_001.bin"),
                        2_000_000,
                    )],
                )],
            ),
            test_dir_node(
                root.join("usr"),
                vec![test_dir_node(
                    root.join("usr/bin"),
                    vec![test_file_node(root.join("usr/bin/discord"), 512_000)],
                )],
            ),
            test_dir_node(
                root.join("docs"),
                vec![test_file_node(root.join("docs/report.txt"), 1_000_000)],
            ),
            test_file_node(root.join("alpha.txt"), 128_000),
        ],
    );

    let mut st = TuiState::new(root, ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(tree);
    st.filter_deep = true;

    // 1 plain ASCII char -> falls back to flat immediate children + Threshold status
    st.filter_query = "d".into();
    assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));
    let names_one_char: Vec<String> = st
        .visible_rows()
        .into_iter()
        .filter_map(|r| match r {
            DisplayRow::FsChild { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(names_one_char, vec!["discord", "docs"]);

    // 1 multi-byte UTF-8 char ("日" is 3 bytes, 1 char) stays below 2-char threshold
    st.filter_query = "日".into();
    assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));

    // Basename search "discord" matches only *discord* basenames, NOT Cache/f_001.bin
    st.filter_query = "discord".into();
    assert_eq!(
        st.deep_find_status(),
        Some(DeepFindStatus::Hits { shown: 2, total: 2 })
    );
    let discord_hits: Vec<String> = st
        .visible_rows()
        .into_iter()
        .filter_map(|r| match r {
            DisplayRow::FsChild { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(discord_hits, vec!["discord", "usr/bin/discord"]);

    // Explicit '/' token matches relative path
    st.filter_query = "discord/f_001".into();
    assert_eq!(
        st.deep_find_status(),
        Some(DeepFindStatus::Hits { shown: 1, total: 1 })
    );
    let slash_hits: Vec<String> = st
        .visible_rows()
        .into_iter()
        .filter_map(|r| match r {
            DisplayRow::FsChild { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(slash_hits, vec!["discord/Cache/f_001.bin"]);
}

#[test]
fn find_deep_ranks_exact_and_shallow_across_subtree_caps_500_invalidates_cache() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root = paths.home.join("disk");
    let deep_files: Vec<FsNode> = (0..530)
        .map(|i| {
            test_file_node(
                root.join(format!("aaa/l2/l3/l4/sub_foo_{i:03}.txt")),
                1_048_576,
            )
        })
        .collect();
    let tree = test_dir_node(
        root.clone(),
        vec![
            test_dir_node(
                root.join("aaa"),
                vec![test_dir_node(
                    root.join("aaa/l2"),
                    vec![test_dir_node(
                        root.join("aaa/l2/l3"),
                        vec![test_dir_node(root.join("aaa/l2/l3/l4"), deep_files)],
                    )],
                )],
            ),
            test_dir_node(
                root.join("home"),
                vec![
                    test_file_node(root.join("home/foo"), 4_096),
                    test_dir_node(
                        root.join("home/foo_notes"),
                        vec![test_file_node(
                            root.join("home/foo_notes/foo_bar.txt"),
                            8_192,
                        )],
                    ),
                ],
            ),
        ],
    );

    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(tree);
    st.filter_deep = true;
    st.filter_query = "foo".into();

    let status = st.deep_find_status();
    assert!(matches!(
        status,
        Some(DeepFindStatus::Hits { shown: 500, total }) if total >= 533
    ));
    let rows = st.visible_rows();
    assert_eq!(rows.len(), 500);
    assert!(matches!(&rows[0], DisplayRow::FsChild { name, .. } if name == "home/foo"));
    assert!(matches!(&rows[1], DisplayRow::FsChild { name, .. } if name == "home/foo_notes"));

    // Size-only query (>2k) ignores depth and sorts largest first
    st.filter_query = ">2k".into();
    let sized_rows = st.visible_rows();
    assert!(matches!(&sized_rows[0], DisplayRow::FsChild { name, .. } if name == "aaa"));

    // Cache invalidation when removing a hit from deep results
    st.filter_query = "foo".into();
    assert_eq!(st.visible_row_count(), 500);
    st.remove_deleted_paths(&[root.join("home/foo")]);
    let refreshed_rows = st.visible_rows();
    assert!(refreshed_rows.iter().all(|r| match r {
        DisplayRow::FsChild { path, .. } => path != &root.join("home/foo"),
        _ => true,
    }));
}

#[test]
fn find_flat_default_ctrl_f_and_reset_lifecycle() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");
    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.fs_tree = Some(sample_tree(&root));

    // Default Find ('f') is flat
    assert!(!st.filter_deep);
    st.handle_key(key(KeyCode::Char('f')), &guard);
    for ch in "inner".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert!(!st.filter_deep);
    assert_eq!(st.visible_row_count(), 0); // flat root has no 'inner'
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(!st.filter_active && st.filter_query.is_empty() && !st.filter_deep);

    // Ctrl+f from browser activates deep search; Enter locks it while preserving filter_deep
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(st.filter_active && st.filter_deep);
    for ch in "inner".chars() {
        st.handle_key(key(KeyCode::Char(ch)), &guard);
    }
    assert_eq!(st.visible_row_count(), 1);
    st.handle_key(key(KeyCode::Enter), &guard);
    assert!(!st.filter_active && st.filter_deep);
    assert_eq!(st.filter_query, "inner");

    // Esc clears locked query AND resets filter_deep back to false
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.filter_query.is_empty());
    assert!(!st.filter_deep);

    // ToolScreen (^t Trash) keeps filter flat even when Ctrl+f is pressed
    st.handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &guard,
    );
    assert_eq!(st.active_screen, Some(ToolScreen::Trash));
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    assert!(!st.filter_deep);
}

#[test]
fn final_review_find_fix_pass_cache_slash_threshold_and_empty_deep_esc() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let root = paths.home.join("work");

    // 1. set_fs_tree invalidates cache even when replacement tree has identical root metrics
    let tree_a = test_dir_node(
        root.clone(),
        vec![test_dir_node(
            root.join("discord"),
            vec![test_dir_node(
                root.join("discord/Cache"),
                vec![test_file_node(root.join("discord/Cache/alpha.txt"), 1024)],
            )],
        )],
    );
    let tree_b = test_dir_node(
        root.clone(),
        vec![test_dir_node(
            root.join("discord"),
            vec![test_dir_node(
                root.join("discord/Cache"),
                vec![test_file_node(root.join("discord/Cache/bravo.txt"), 1024)],
            )],
        )],
    );

    let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
    st.fs_scanning = false;
    st.set_fs_tree(tree_a);
    st.filter_deep = true;
    st.filter_query = "alpha".into();
    assert_eq!(st.visible_row_count(), 1);

    st.set_fs_tree(tree_b);
    assert_eq!(st.visible_row_count(), 0);
    st.filter_query = "bravo".into();
    assert_eq!(st.visible_row_count(), 1);

    // 2. Bare "/" and "/d" stay below Threshold; "/discord/" works at depth >= 1
    st.filter_query = "/".into();
    assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));
    st.filter_query = "/d".into();
    assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));

    st.filter_query = "/discord/".into();
    let slash_dir_rows: Vec<String> = st
        .visible_rows()
        .into_iter()
        .filter_map(|r| match r {
            DisplayRow::FsChild { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert!(
        slash_dir_rows
            .iter()
            .any(|n| n == "discord/Cache/bravo.txt")
    );

    // 3. Locked empty [deep] resets on first Esc without leaving current directory
    st.filter_query.clear();
    st.filter_deep = false;
    st.handle_key(key(KeyCode::Enter), &guard);
    assert_eq!(st.fs_trail, vec![root.join("discord")]);
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        &guard,
    );
    st.handle_key(key(KeyCode::Enter), &guard);
    assert!(!st.filter_active && st.filter_query.is_empty() && st.filter_deep);

    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(!st.filter_deep);
    assert_eq!(st.fs_trail, vec![root.join("discord")]);
    st.handle_key(key(KeyCode::Esc), &guard);
    assert!(st.fs_trail.is_empty());
}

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
    let user_cache = paths.cache_dir.join("chromium");
    let browser_gpu_cache = paths.config_dir.join("chromium/Default/GPUCache");

    for d in [
        &project_cache,
        &sys_cache,
        &nested_pip_cache,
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
            assert!(targets.contains(&user_cache));
            assert!(targets.contains(&browser_gpu_cache));
        }
        other => panic!("expected ConfirmDelete, got {other:?}"),
    }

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
