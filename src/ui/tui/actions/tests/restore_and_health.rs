use super::super::ops::{
    apply_restore_done_outcome, execute_delete_backups_step, execute_health_clean_outcome,
    execute_health_clean_outcome_with_errors, execute_health_files_and_mimeapps_step,
    execute_restore_backup_step, execute_restore_with_prune_option,
};
use super::super::worker::{finish_with_perm_denied, remove_targets_step};
use super::super::*;
use crate::backup;
use crate::config::Config;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::tui::model::{Popup, SizeMode, TuiState, ViewTab};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use tempfile::TempDir;

#[test]
fn restore_action_steps_inspect_restore_and_delete_backups() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.config_dir).unwrap();

    let target = paths.config_dir.join("restorable.ini");
    std::fs::write(&target, b"key=value").unwrap();
    let archive =
        backup::create_backup("restorable", std::slice::from_ref(&target), &paths).unwrap();
    std::fs::remove_file(&target).unwrap();

    let listed = backup::list_backups(&paths).unwrap();
    assert_eq!(listed.len(), 1);
    let (report_opt, err_res) = execute_restore_backup_step(&archive, &guard);
    assert!(err_res.is_none());
    assert_eq!(report_opt.unwrap().restored_paths, vec![target.clone()]);
    assert_eq!(std::fs::read(&target).unwrap(), b"key=value");

    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let (deleted_cnt, err_del) =
        execute_delete_backups_step(&tx, &cancel, std::slice::from_ref(&archive), &paths, &guard);
    assert!(err_del.is_none());
    assert_eq!(deleted_cnt, 1);
    assert!(backup::list_backups(&paths).unwrap().is_empty());

    // Keeping archive after restore leaves archive intact and updates status
    std::fs::write(&target, b"key=v2").unwrap();
    let archive2 =
        backup::create_backup("restorable2", std::slice::from_ref(&target), &paths).unwrap();
    std::fs::remove_file(&target).unwrap();

    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
    st.backups = backup::list_backups(&paths).unwrap();
    let (restored_keep, rem_keep, list_keep, err_keep) =
        execute_restore_with_prune_option(&archive2, false, &paths, &guard);
    assert!(err_keep.is_none());
    assert_eq!(restored_keep, vec![target.clone()]);
    assert!(rem_keep.is_empty());
    assert!(list_keep.is_none());
    assert!(archive2.exists());
    let _ = apply_restore_done_outcome(
        &mut st,
        "restorable2".into(),
        restored_keep,
        rem_keep,
        list_keep,
        None,
    );
    assert_eq!(st.backups.len(), 1);
    assert!(st.status_msg.contains("archive kept"));

    // Removing archive after restore deletes the archive and updates state.backups
    std::fs::remove_file(&target).unwrap();
    st.marked_backups.insert(archive2.clone());
    let (restored2, removed_arc2, backups2, err2) =
        execute_restore_with_prune_option(&archive2, true, &paths, &guard);
    assert!(err2.is_none());
    assert_eq!(restored2, vec![target.clone()]);
    assert_eq!(removed_arc2, vec![archive2.clone()]);
    assert!(!archive2.exists());
    assert_eq!(std::fs::read(&target).unwrap(), b"key=v2");

    let _ = apply_restore_done_outcome(
        &mut st,
        "restorable2".into(),
        restored2,
        removed_arc2,
        backups2,
        None,
    );
    assert!(st.backups.is_empty());
    assert!(st.marked_backups.is_empty());
    assert!(st.status_msg.contains("removed archive"));

    // Failed restore leaves corrupt archive untouched even when remove_after_restore is true
    let corrupt = paths.backup_dir().join("corrupt.tar.gz");
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(&corrupt, b"not-a-valid-tar-gz").unwrap();
    let (_r_fail, rem_fail, list_fail, err_fail) =
        execute_restore_with_prune_option(&corrupt, true, &paths, &guard);
    assert!(err_fail.is_some());
    assert!(rem_fail.is_empty());
    assert!(list_fail.is_none());
    assert!(corrupt.exists());
}

#[test]
fn health_clean_files_and_mimeapps_step_backs_up_deletes_and_edits_atomically() {
    use crate::ui::tui::model::{HealthEntry, HealthKind};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();

    let valid_desktop = paths.data_dir.join("applications/valid.desktop");
    std::fs::write(&valid_desktop, "[Desktop Entry]\nName=Valid\nExec=sh\n").unwrap();
    let dead_desktop = paths.data_dir.join("applications/dead.desktop");
    std::fs::write(&dead_desktop, "[Desktop Entry]\nName=Dead\nExec=missing\n").unwrap();
    let mimeapps = paths.config_dir.join("mimeapps.list");
    std::fs::write(
        &mimeapps,
        "[Default Applications]\ntext/plain=valid.desktop;dead.desktop;\n",
    )
    .unwrap();

    let entries = vec![
        HealthEntry {
            id: "desktop:dead".into(),
            kind: HealthKind::BrokenDesktop,
            label: "dead.desktop".into(),
            path: Some(dead_desktop.clone()),
            size_bytes: 50,
            reason: "missing".into(),
        },
        HealthEntry {
            id: "mime:2".into(),
            kind: HealthKind::BrokenMimeapp { line_number: 2 },
            label: "mimeapps.list:2".into(),
            path: Some(mimeapps.clone()),
            size_bytes: 0,
            reason: "broken mime".into(),
        },
    ];

    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let (done_ids, deleted_paths, backup_note, err) =
        execute_health_files_and_mimeapps_step(&tx, &cancel, &entries, true, &paths, &guard);
    assert!(err.is_none());
    assert_eq!(done_ids.len(), 2);
    assert_eq!(deleted_paths, vec![dead_desktop.clone()]);
    assert!(backup_note.contains("(backup:"));
    assert!(!dead_desktop.exists());
    let updated_mime = std::fs::read_to_string(&mimeapps).unwrap();
    assert!(updated_mime.contains("valid.desktop"));
    assert!(!updated_mime.contains("dead.desktop"));
}

#[test]
fn final_review_partial_mime_cleanup_refreshes_lines_and_bg_loaders() {
    use crate::ui::tui::model::{HealthEntry, HealthKind};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let mimeapps = paths.config_dir.join("mimeapps.list");
    std::fs::write(
        &mimeapps,
        "[Default Applications]\ntext/plain=gone1.desktop;\ntext/html=gone2.desktop;\n",
    )
    .unwrap();

    let only_first = vec![HealthEntry {
        id: "mime:2".into(),
        kind: HealthKind::BrokenMimeapp { line_number: 2 },
        label: "mimeapps.list:2".into(),
        path: Some(mimeapps.clone()),
        size_bytes: 0,
        reason: "broken".into(),
    }];
    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let outcome = execute_health_clean_outcome(
        &tx,
        &cancel,
        Vec::new(),
        0,
        &only_first,
        false,
        &paths,
        &guard,
    );
    match outcome {
        ActionOutcome::HealthCleanDone {
            updated_mimeapps: Some(refreshed),
            ..
        } => {
            assert_eq!(refreshed.len(), 1);
            assert_eq!(refreshed[0].line_number, 2);
            assert!(refreshed[0].line_preview.contains("gone2.desktop"));
        }
        _ => panic!("expected HealthCleanDone with updated_mimeapps"),
    }

    // Background loader helpers return trash, backups, and backup manifest without blocking caller thread
    let src = paths.home.join("file.txt");
    std::fs::create_dir_all(&paths.home).unwrap();
    std::fs::write(&src, b"hello").unwrap();
    let arc = backup::create_backup("file", std::slice::from_ref(&src), &paths).unwrap();
    crate::trash::move_to_trash(&src, &paths, &guard).unwrap();

    let trash_rx = spawn_bg_trash_load(paths.clone());
    let back_rx = spawn_bg_backups_load(paths.clone());
    let sum = backup::list_backups(&paths).unwrap().remove(0);
    let insp_rx = spawn_bg_backup_inspect(sum);

    assert!(matches!(
        trash_rx.recv().unwrap(),
        BgLoadMessage::TrashLoaded(Ok(items)) if items.len() == 1
    ));
    assert!(matches!(
        back_rx.recv().unwrap(),
        BgLoadMessage::BackupsLoaded(Ok(list)) if list.len() == 1 && list[0].archive_path == arc
    ));
    assert!(matches!(
        insp_rx.recv().unwrap(),
        BgLoadMessage::BackupInspected { entries: Ok(e), .. } if e.len() == 1
    ));
}

#[test]
fn partial_health_manager_error_still_cleans_valid_file_targets() {
    use crate::ui::tui::model::{HealthEntry, HealthKind};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    let dead = paths.data_dir.join("applications/dead.desktop");
    std::fs::write(&dead, "[Desktop Entry]\nName=Dead\nExec=missing\n").unwrap();

    let entries = vec![
        HealthEntry {
            id: "mgr:badpkg".into(),
            kind: HealthKind::ManagerOrphan {
                manager: "nonexistent-mgr".into(),
                package: "badpkg".into(),
            },
            label: "badpkg".into(),
            path: None,
            size_bytes: 0,
            reason: "orphan pkg".into(),
        },
        HealthEntry {
            id: "desktop:dead".into(),
            kind: HealthKind::BrokenDesktop,
            label: "dead.desktop".into(),
            path: Some(dead.clone()),
            size_bytes: 40,
            reason: "missing".into(),
        },
    ];

    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let outcome = execute_health_clean_outcome_with_errors(
        &tx,
        &cancel,
        Vec::new(),
        0,
        vec!["[nonexistent-mgr] badpkg: unknown package manager".into()],
        &entries,
        false,
        SizeMode::DiskUsage,
        &paths,
        &guard,
    );
    match outcome {
        ActionOutcome::HealthCleanDone {
            completed_ids,
            deleted_paths,
            error: Some((_, msg)),
            ..
        } => {
            assert!(completed_ids.contains(&"desktop:dead".to_string()));
            assert_eq!(deleted_paths, vec![dead.clone()]);
            assert!(!dead.exists());
            assert!(msg.contains("badpkg"));
        }
        _ => panic!("expected HealthCleanDone with partial error"),
    }
}

#[test]
fn remove_targets_step_continues_past_errors_and_perm_denied_opens_sudo_confirm() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // Provide mock `sudo` binary in paths.path_dirs[0]
    std::fs::create_dir_all(&paths.path_dirs[0]).unwrap();
    let sudo_bin = paths.path_dirs[0].join("sudo");
    std::fs::write(&sudo_bin, b"#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&sudo_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let valid = paths.cache_dir.join("removable-cache");
    std::fs::create_dir_all(&valid).unwrap();
    std::fs::write(valid.join("blob"), b"data").unwrap();

    // When first target fails guardrail, remove_targets_step still removes later valid target
    let (tx, _rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);
    let protected_target = PathBuf::from("/usr/bin/nonexistent-smfl-test");
    let step = remove_targets_step(
        &tx,
        &cancel,
        "Delete",
        &[protected_target, valid.clone()],
        &paths,
        &guard,
    );
    assert!(step.error.is_some());
    assert_eq!(step.removed, vec![valid.clone()]);
    assert!(!valid.exists());

    // When perm_denied paths remain without other errors, finish_with_perm_denied opens ConfirmSudoRemove
    let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
    let root_path = paths.system_opt.join("manual-app");
    let opened = finish_with_perm_denied(
        &mut st,
        vec![root_path.clone()],
        None,
        "Purge Error",
        &paths,
    );
    assert!(opened);
    assert!(st.status_msg.contains("No skips them safely"));
    assert!(matches!(
        st.popup,
        Popup::ConfirmSudoRemove { ref targets, confirm_yes: false, .. }
            if targets == &vec![root_path]
    ));
}

#[test]
fn bg_prepare_workers_offload_restore_collisions_path_owner_and_purge_preflight() {
    use crate::scanner::{Artifact, ArtifactCategory};
    use crate::ui::tui::scanner_bg::AppFootprint;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let target = paths.config_dir.join("collide.conf");
    std::fs::write(&target, b"existing").unwrap();
    let arc = backup::create_backup("collide", std::slice::from_ref(&target), &paths).unwrap();
    let summary = backup::list_backups(&paths).unwrap().remove(0);
    assert_eq!(summary.archive_path, arc);

    let prep_rx = spawn_bg_restore_prepare(1, summary.clone(), guard.clone());
    assert!(matches!(
        prep_rx.recv().unwrap(),
        BgLoadMessage::RestorePrepared { req_id: 1, collisions: Ok(cols), .. } if cols == vec![target.clone()]
    ));

    // Vanished archive must report Err instead of opening ConfirmRestore with empty collisions
    std::fs::remove_file(&arc).unwrap();
    let missing_rx = spawn_bg_restore_prepare(2, summary, guard);
    assert!(matches!(
        missing_rx.recv().unwrap(),
        BgLoadMessage::RestorePrepared {
            req_id: 2,
            collisions: Err(_),
            ..
        }
    ));

    let owner_rx = spawn_bg_path_owner(target.clone(), paths.clone());
    assert!(matches!(
        owner_rx.recv().unwrap(),
        BgLoadMessage::PathOwnerLoaded { target_path, .. } if target_path == target
    ));

    let demo = AppFootprint {
        name: "demo".into(),
        manager: "standalone".into(),
        is_orphan: false,
        packages: vec![],
        artifacts: vec![Artifact {
            category: ArtifactCategory::Config,
            path: target,
            size_bytes: 8,
            reason: "cfg".into(),
        }],
        pkg_bytes: 0,
        residual_bytes: 8,
        total_bytes: 8,
    };
    let apps = vec![demo];
    let single_rx = spawn_bg_purge_prepare(3, apps.clone(), "demo".into(), paths.clone());
    assert!(matches!(
        single_rx.recv().unwrap(),
        BgLoadMessage::PurgePrepared { req_id: 3, app_name, .. } if app_name == "demo"
    ));

    let batch_rx = spawn_bg_batch_purge_prepare(4, apps, vec!["demo".into()], paths);
    assert!(matches!(
        batch_rx.recv().unwrap(),
        BgLoadMessage::BatchPurgePrepared { req_id: 4, app_names, .. } if app_names == vec!["demo".to_string()]
    ));
}
