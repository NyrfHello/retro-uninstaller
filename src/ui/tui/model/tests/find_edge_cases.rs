use super::super::*;
use super::helpers::*;
use crate::config::Config;
use crate::safety::SafetyGuard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tempfile::TempDir;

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
