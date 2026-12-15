use super::super::*;
use super::helpers::*;
use crate::config::Config;
use crate::safety::SafetyGuard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tempfile::TempDir;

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

    // Navigating into a hidden path while show_hidden=false enables show_hidden and records cursor history
    let mut hid_st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
    hid_st.fs_scanning = false;
    hid_st.show_hidden = false;
    let hidden_cfg = paths.home.join(".config");
    let hidden_leaf = hidden_cfg.join("demo");
    hid_st.fs_tree = Some(FsNode {
        name: "home".into(),
        path: paths.home.clone(),
        apparent_size: 200,
        disk_usage: 200,
        item_count: 4,
        mtime_secs: 0,
        is_dir: true,
        is_symlink: false,
        is_hidden: false,
        is_cache: false,
        read_error: false,
        children: vec![
            FsNode {
                name: "visible".into(),
                path: paths.home.join("visible"),
                apparent_size: 150,
                disk_usage: 150,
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
                name: ".config".into(),
                path: hidden_cfg.clone(),
                apparent_size: 50,
                disk_usage: 50,
                item_count: 2,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: true,
                is_cache: false,
                read_error: false,
                children: vec![FsNode {
                    name: "demo".into(),
                    path: hidden_leaf.clone(),
                    apparent_size: 50,
                    disk_usage: 50,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                }],
            },
        ],
    });
    assert!(hid_st.navigate_to_fs_path(&hidden_leaf));
    assert!(hid_st.show_hidden);
    assert_eq!(hid_st.fs_cursor_history, vec![1, 1]);
}
