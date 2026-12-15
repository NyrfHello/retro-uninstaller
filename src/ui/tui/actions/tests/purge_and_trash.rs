use super::super::super::{initial_fs_scan_root, should_break_drain, should_process_key};
use super::super::ops::{
    execute_empty_trash_step, execute_trash_delete_items, execute_trash_restore_items,
    execute_trash_targets_items,
};
use super::super::purge::collect_purge_paths;
use super::super::worker::{
    measure_paths_unique, measure_reclaimed_bytes, remove_targets_step, run_backup_step,
};
use super::super::*;
use crate::config::Config;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::tui::model::SizeMode;
use crate::ui::tui::model::{Popup, TuiState, ViewTab};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use tempfile::TempDir;

#[test]
fn key_filter_accepts_press_and_repeat_and_skips_release_without_redraw() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
    st.apps_scanning = false;

    let mut release = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    assert!(!should_process_key(release.kind));

    let mut repeat = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    assert!(should_process_key(repeat.kind));

    let mut press = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
    press.kind = KeyEventKind::Press;
    assert!(should_process_key(press.kind));

    // Opening a popup must stop draining further queued keys so stale repeats cannot confirm it
    let had_popup = !matches!(st.popup, Popup::None);
    let eff = st.handle_key(press, &guard);
    assert!(should_break_drain(&eff, had_popup, &st));
}

#[test]
fn collect_purge_paths_preserves_standalone_when_keeping_native_packages() {
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let bin = PathBuf::from("/home/u/.local/bin/mytool");
    let opt_dir = PathBuf::from("/opt/mytool");
    let cfg = PathBuf::from("/home/u/.config/mytool");

    let mixed = AppFootprint {
        name: "mytool".into(),
        manager: "pacman,standalone".into(),
        is_orphan: false,
        packages: vec![
            InstalledPackage {
                manager: "pacman",
                canonical_id: "mytool".into(),
                display_name: "mytool".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 5_000,
            },
            InstalledPackage {
                manager: "standalone",
                canonical_id: "mytool".into(),
                display_name: "mytool".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![bin.clone(), opt_dir.clone()],
                installed_size_bytes: 0,
            },
        ],
        artifacts: vec![
            Artifact {
                category: ArtifactCategory::Binary,
                path: bin.clone(),
                size_bytes: 200,
                reason: "bin".into(),
            },
            Artifact {
                category: ArtifactCategory::System,
                path: opt_dir.clone(),
                size_bytes: 400,
                reason: "opt".into(),
            },
            Artifact {
                category: ArtifactCategory::Config,
                path: cfg.clone(),
                size_bytes: 100,
                reason: "cfg".into(),
            },
        ],
        pkg_bytes: 5_000,
        residual_bytes: 700,
        total_bytes: 5_700,
    };

    assert_eq!(collect_purge_paths(&mixed, false), vec![cfg.clone()]);
    assert_eq!(
        collect_purge_paths(&mixed, true),
        vec![bin.clone(), opt_dir.clone(), cfg.clone()]
    );

    // Pure standalone apps always include standalone_paths even with purge_native = false
    let mut pure_standalone = mixed;
    pure_standalone.packages.remove(0);
    pure_standalone.manager = "standalone".into();
    assert_eq!(
        collect_purge_paths(&pure_standalone, false),
        vec![bin, opt_dir, cfg]
    );
}

#[test]
fn initial_fs_scan_root_and_action_steps_handle_backup_remove_and_cancel() {
    use std::path::Path;
    assert_eq!(
        initial_fs_scan_root(Path::new("/home/alice/projects")),
        PathBuf::from("/")
    );
    assert_eq!(
        initial_fs_scan_root(Path::new("/mnt/usb/data")),
        PathBuf::from("/mnt/usb/data")
    );
    assert_eq!(
        initial_fs_scan_root(Path::new("/media/cdrom")),
        PathBuf::from("/media/cdrom")
    );
    assert_eq!(
        initial_fs_scan_root(Path::new("/run/media/alice/drive")),
        PathBuf::from("/run/media/alice/drive")
    );

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let doomed_a = paths.cache_dir.join("temp-a");
    let doomed_b = paths.cache_dir.join("temp-b");
    std::fs::create_dir_all(&doomed_a).unwrap();
    std::fs::create_dir_all(&doomed_b).unwrap();
    std::fs::write(doomed_a.join("f.bin"), b"abc").unwrap();

    let backup_note = run_backup_step("temp", std::slice::from_ref(&doomed_a), &paths).unwrap();
    assert!(backup_note.contains("(backup:"));

    // Cancellation stops remove_targets_step before removing targets
    let (tx, rx) = mpsc::channel();
    let cancel_on = AtomicBool::new(true);
    let res_cancel = remove_targets_step(
        &tx,
        &cancel_on,
        "Delete",
        std::slice::from_ref(&doomed_b),
        &paths,
        &guard,
    );
    assert!(res_cancel.removed.is_empty());
    assert!(res_cancel.perm_denied.is_empty());
    assert_eq!(
        res_cancel.error.as_deref(),
        Some("Operation cancelled by user.")
    );
    assert!(doomed_b.exists());

    // Normal removal deletes all targets and emits ActionMessage::Progress
    let cancel_off = AtomicBool::new(false);
    let res_ok = remove_targets_step(
        &tx,
        &cancel_off,
        "Delete",
        &[doomed_a.clone(), doomed_b.clone()],
        &paths,
        &guard,
    );
    assert!(res_ok.error.is_none());
    assert!(res_ok.perm_denied.is_empty());
    assert_eq!(res_ok.removed, vec![doomed_a.clone(), doomed_b.clone()]);
    assert!(!doomed_a.exists() && !doomed_b.exists());
    assert!(
        rx.try_iter()
            .any(|m| matches!(m, ActionMessage::Progress { .. }))
    );
}

#[test]
fn trash_action_steps_move_restore_delete_and_empty_safely() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.home).unwrap();

    let target_a = paths.home.join("doc-a.txt");
    let target_b = paths.home.join("doc-b.txt");
    std::fs::write(&target_a, b"alpha").unwrap();
    std::fs::write(&target_b, b"beta").unwrap();

    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let (moved, err) = execute_trash_targets_items(
        &tx,
        &cancel,
        &[target_a.clone(), target_b.clone()],
        &paths,
        &guard,
    );
    assert!(err.is_none());
    assert_eq!(moved.len(), 2);
    assert!(!target_a.exists() && !target_b.exists());

    let trash_list = crate::trash::list_trash(&paths).unwrap();
    assert_eq!(trash_list.len(), 2);

    let item_a = trash_list
        .iter()
        .find(|i| i.original_path == target_a)
        .unwrap()
        .clone();
    let (restored, restored_ids, err_r) =
        execute_trash_restore_items(&tx, &cancel, std::slice::from_ref(&item_a), &paths, &guard);
    assert!(err_r.is_none());
    assert_eq!(restored, vec![target_a.clone()]);
    assert_eq!(restored_ids, vec![item_a.id.clone()]);
    assert!(target_a.exists());

    // Move target_a again so we have 2 items for delete + empty verification
    let item_a2 = crate::trash::move_to_trash(&target_a, &paths, &guard).unwrap();
    let (del_ids, err_d) = execute_trash_delete_items(&tx, &cancel, &[item_a2], &guard);
    assert!(err_d.is_none());
    assert_eq!(del_ids.len(), 1);
    assert_eq!(crate::trash::list_trash(&paths).unwrap().len(), 1);

    let (empty_cnt, _, err_e) = execute_empty_trash_step(&paths, &guard);
    assert!(err_e.is_none());
    assert_eq!(empty_cnt, 1);
    assert!(crate::trash::list_trash(&paths).unwrap().is_empty());
}

#[test]
fn measure_reclaimed_bytes_excludes_failed_and_cancelled_targets_only() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.cache_dir).unwrap();

    let kept = paths.cache_dir.join("kept.bin");
    let gone = paths.cache_dir.join("gone.bin");
    std::fs::write(&kept, vec![1u8; 400]).unwrap();
    std::fs::write(&gone, vec![2u8; 1000]).unwrap();

    let targets = vec![kept.clone(), gone.clone()];
    let pre = measure_paths_unique(&targets, SizeMode::Apparent);
    assert_eq!(pre, 1400);

    // Nothing removed -> 0 bytes reclaimed regardless of pre size
    assert_eq!(
        measure_reclaimed_bytes(pre, &targets, &[], SizeMode::Apparent),
        0
    );

    // Simulated partial removal (protected fails, gone succeeds, kept untouched) counts only gone bytes
    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let protected = PathBuf::from("/usr/bin/nonexistent-smfl-reclaim-test");
    let mixed = vec![protected, gone.clone(), kept.clone()];
    let pre_mixed = measure_paths_unique(&mixed, SizeMode::Apparent);
    let step = remove_targets_step(
        &tx,
        &cancel,
        "Cleanup",
        &[mixed[0].clone(), gone.clone()],
        &paths,
        &guard,
    );
    assert_eq!(step.removed, vec![gone]);
    assert_eq!(
        measure_reclaimed_bytes(pre_mixed, &mixed, &step.removed, SizeMode::Apparent),
        1000
    );
    assert!(kept.exists());

    // Mixed native+standalone failed native uninstall keeps only standalone_paths
    use super::super::purge::retain_only_standalone_paths;
    use crate::pkgmanager::InstalledPackage;
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let standalone_bin = paths.home.join(".local/bin/mytool");
    let native_cfg = paths.config_dir.join("mytool");
    let mixed_app = AppFootprint {
        name: "mytool".into(),
        manager: "pacman,standalone".into(),
        is_orphan: false,
        packages: vec![
            InstalledPackage {
                manager: "pacman",
                canonical_id: "mytool".into(),
                display_name: "mytool".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 1000,
            },
            InstalledPackage {
                manager: "standalone",
                canonical_id: "mytool".into(),
                display_name: "mytool".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![standalone_bin.clone()],
                installed_size_bytes: 0,
            },
        ],
        artifacts: vec![
            Artifact {
                category: ArtifactCategory::Config,
                path: native_cfg.clone(),
                size_bytes: 50,
                reason: "cfg".into(),
            },
            Artifact {
                category: ArtifactCategory::Binary,
                path: standalone_bin.clone(),
                size_bytes: 100,
                reason: "bin".into(),
            },
        ],
        pkg_bytes: 1000,
        residual_bytes: 150,
        total_bytes: 1150,
    };
    let mut paths_to_remove = vec![native_cfg, standalone_bin.clone()];
    retain_only_standalone_paths(&mut paths_to_remove, &mixed_app);
    assert_eq!(paths_to_remove, vec![standalone_bin]);
}
