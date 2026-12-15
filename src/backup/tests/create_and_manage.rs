use super::super::manage::inspect_backup_for_listing;
use super::super::*;
use crate::config::Config;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use flate2::read::GzDecoder;
use std::fs::File;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use tar::Archive;
use tempfile::TempDir;

#[test]
fn create_backup_of_data_dir_skips_backup_dir_and_archive_self() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(paths.data_dir.join("demo")).unwrap();
    std::fs::write(paths.data_dir.join("demo/item.bin"), b"payload").unwrap();
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(paths.backup_dir().join("older.tar.gz"), b"existing-backup").unwrap();

    let archive = create_backup("data", std::slice::from_ref(&paths.data_dir), &paths).unwrap();
    let manifest = inspect_backup(&archive).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    let file = File::open(&archive).unwrap();
    let mut tar = Archive::new(GzDecoder::new(file));
    let entry_names: Vec<String> = tar
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(!entry_names.iter().any(|n| n.contains(".tar.gz")));

    guard.safe_remove(&paths.data_dir.join("demo")).unwrap();
    restore_backup(&archive, &guard, false).unwrap();
    assert_eq!(
        std::fs::read(paths.data_dir.join("demo/item.bin")).unwrap(),
        b"payload"
    );
}

#[test]
fn create_backup_via_noncanonical_data_path_still_skips_backup_dir() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.data_dir.join("demo")).unwrap();
    std::fs::write(paths.data_dir.join("demo/item.bin"), b"payload").unwrap();
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(paths.backup_dir().join("older.tar.gz"), b"existing").unwrap();

    let alias_root = dir.path().join("alias_home");
    symlink(&paths.home, &alias_root).unwrap();
    let noncanonical_data = alias_root.join(".local/share");

    let archive = create_backup(
        "data-alias",
        std::slice::from_ref(&noncanonical_data),
        &paths,
    )
    .unwrap();
    let file = File::open(&archive).unwrap();
    let mut tar = Archive::new(GzDecoder::new(file));
    let entry_names: Vec<String> = tar
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(!entry_names.iter().any(|n| n.contains(".tar.gz")));
    assert!(entry_names.iter().any(|n| n.ends_with("demo/item.bin")));
}

#[test]
fn targets_overlap_backup_dir_detects_data_and_allows_cache_or_symlink() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();

    assert!(targets_overlap_backup_dir(
        std::slice::from_ref(&paths.data_dir),
        &paths
    ));
    assert!(targets_overlap_backup_dir(
        std::slice::from_ref(&paths.home),
        &paths
    ));
    assert!(targets_overlap_backup_dir(
        std::slice::from_ref(&paths.backup_dir()),
        &paths
    ));
    // Deleting ~/.cache is safe and does not overlap ~/.local/share/smfl/backups
    assert!(!targets_overlap_backup_dir(
        std::slice::from_ref(&paths.cache_dir),
        &paths
    ));
    assert!(!targets_overlap_backup_dir(
        std::slice::from_ref(&paths.cache_dir.join("mesa")),
        &paths
    ));

    let data_link = paths.home.join("data_link");
    symlink(&paths.data_dir, &data_link).unwrap();
    assert!(!targets_overlap_backup_dir(&[data_link], &paths));
}

#[test]
fn list_backups_and_plan_backup_prune_preserve_newest_and_recent_archives() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let src = paths.config_dir.join("demo");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"hello").unwrap();

    let created = create_backup("demo", std::slice::from_ref(&src), &paths).unwrap();
    let listed = list_backups(&paths).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].archive_path, created);
    assert_eq!(listed[0].target, "demo");
    assert_eq!(listed[0].entry_count, 1);

    let (cnt, bytes) = backup_storage_summary(&paths);
    assert_eq!(cnt, 1);
    assert!(bytes > 0);

    let synthetic: Vec<BackupSummary> = [1000u64, 900, 800, 100, 50]
        .into_iter()
        .enumerate()
        .map(|(i, ts)| BackupSummary {
            archive_path: PathBuf::from(format!("/tmp/b-{i}.tar.gz")),
            file_name: format!("b-{i}.tar.gz"),
            target: format!("app-{i}"),
            created_unix_secs: ts,
            entry_count: 1,
            archive_size_bytes: 100,
            inspect_error: None,
        })
        .collect();

    let now = 1000 + 40 * 86_400;
    let keep2: Vec<_> = plan_backup_prune(&synthetic, Some(2), None, now)
        .into_iter()
        .map(|b| b.file_name.as_str())
        .collect();
    assert_eq!(keep2, vec!["b-2.tar.gz", "b-3.tar.gz", "b-4.tar.gz"]);

    // Recent archive at ts=1000 is within 30 days of `now_recent`, older ones are not
    let now_recent = 1000 + 5 * 86_400;
    let age_only = plan_backup_prune(&synthetic, None, Some(1), now_recent);
    assert_eq!(age_only.len(), 5);
    assert_eq!(plan_backup_prune(&synthetic, Some(0), None, now).len(), 5);
}

#[test]
fn inspect_backup_for_listing_reads_manifest_and_errors_on_corrupt_archive() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let src = paths.config_dir.join("sample");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("x.txt"), b"payload").unwrap();

    let arc = create_backup("sample", std::slice::from_ref(&src), &paths).unwrap();
    let manifest = inspect_backup_for_listing(&arc).unwrap();
    assert_eq!(manifest.target, "sample");
    assert_eq!(manifest.entries.len(), 1);

    let corrupt = paths.backup_dir().join("corrupt.tar.gz");
    std::fs::write(&corrupt, b"not-a-valid-gzip-archive").unwrap();
    assert!(inspect_backup_for_listing(&corrupt).is_err());
    // list_backups flags a corrupt file with inspect_error while preserving fallback metadata
    let listed = list_backups(&paths).unwrap();
    assert_eq!(listed.len(), 2);
    let fallback = listed.iter().find(|b| b.archive_path == corrupt).unwrap();
    assert_eq!(fallback.target, "corrupt.tar.gz");
    assert_eq!(fallback.entry_count, 0);
    assert!(fallback.inspect_error.is_some());
    let valid = listed.iter().find(|b| b.archive_path == arc).unwrap();
    assert_eq!(valid.entry_count, 1);
    assert!(valid.inspect_error.is_none());
}

#[test]
fn restore_refuses_silent_overwrite_of_existing_file_by_default() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let cfg_file = paths.config_dir.join("settings.ini");
    std::fs::write(&cfg_file, b"original-v1").unwrap();

    let archive = create_backup("cfg", std::slice::from_ref(&cfg_file), &paths).unwrap();
    std::fs::write(&cfg_file, b"newer-user-edits").unwrap();

    let res = restore_backup(&archive, &guard, false);
    assert!(
        res.is_err(),
        "restore_backup must refuse silently clobbering existing file"
    );
    assert_eq!(std::fs::read(&cfg_file).unwrap(), b"newer-user-edits");

    let cols = detect_restore_collisions(&archive, &guard).unwrap();
    assert_eq!(cols, vec![cfg_file.clone()]);

    let report =
        restore_backup_with_policy(&archive, &guard, false, RestoreConflictPolicy::Overwrite)
            .unwrap();
    assert_eq!(report.restored_paths, vec![cfg_file.clone()]);
    assert_eq!(std::fs::read(&cfg_file).unwrap(), b"original-v1");

    // Directory entry restoring over existing regular file under Overwrite policy
    let dir_target = paths.config_dir.join("dir_slot");
    std::fs::create_dir_all(&dir_target).unwrap();
    std::fs::write(dir_target.join("nested.txt"), b"inside-dir").unwrap();
    let dir_arc = create_backup("dirslot", std::slice::from_ref(&dir_target), &paths).unwrap();
    guard.safe_remove(&dir_target).unwrap();
    std::fs::write(&dir_target, b"conflicting-regular-file").unwrap();
    assert_eq!(
        detect_restore_collisions(&dir_arc, &guard).unwrap(),
        vec![dir_target.clone()]
    );
    restore_backup_with_policy(&dir_arc, &guard, false, RestoreConflictPolicy::Overwrite).unwrap();
    assert_eq!(
        std::fs::read(dir_target.join("nested.txt")).unwrap(),
        b"inside-dir"
    );
}

#[test]
fn list_and_summary_include_legacy_cache_backups_while_writing_under_data_dir() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.legacy_backup_dir()).unwrap();
    let legacy_arc = paths.legacy_backup_dir().join("old-100-1.tar.gz");
    std::fs::write(&legacy_arc, b"legacy-placeholder").unwrap();

    let src = paths.cache_dir.join("appcache");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("blob.bin"), b"1234").unwrap();
    let created = create_backup("appcache", std::slice::from_ref(&src), &paths).unwrap();
    assert!(created.starts_with(paths.data_dir.join("smfl/backups")));

    let backups = list_backups(&paths).unwrap();
    assert_eq!(backups.len(), 2);
    assert!(backups.iter().any(|b| b.archive_path == created));
    assert!(backups.iter().any(|b| b.archive_path == legacy_arc));

    let (count, bytes) = backup_storage_summary(&paths);
    assert_eq!(count, 2);
    assert!(bytes >= b"legacy-placeholder".len() as u64);
}

#[test]
fn create_backup_atomic_reservation_skips_dangling_symlink_and_list_cmd_flags_corrupt() {
    use crate::cli::GlobalOpts;
    use crate::commands::AppContext;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use crate::ui::output::Printer;
    use crate::ui::theme::Palette;
    use std::io::Cursor;

    struct DummyRunner;
    impl CommandRunner for DummyRunner {
        fn is_available(&self, _p: &str) -> bool {
            false
        }
        fn run(&self, _p: &str, _a: &[&str]) -> crate::error::Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.backup_dir()).unwrap();

    // Even if a dangling symlink exists at a candidate archive name, atomic create_new skips it
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let src = paths.config_dir.join("atom");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("f.txt"), b"ok").unwrap();
    for ts in [now, now + 1] {
        let trap = paths.backup_dir().join(format!("atom-{ts}.tar.gz"));
        symlink(dir.path().join("outside-trap"), &trap).unwrap();
    }
    let arc = create_backup("atom", std::slice::from_ref(&src), &paths).unwrap();
    assert!(arc.exists());
    assert!(
        !std::fs::symlink_metadata(&arc)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Corrupt archive is flagged in list_backups_cmd rather than shown as "(0 path(s))"
    let corrupt = paths.backup_dir().join("bad-archive.tar.gz");
    std::fs::write(&corrupt, b"corrupt").unwrap();
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    let opts = GlobalOpts::default();
    let mut input = Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    let mut ctx = AppContext {
        paths: &paths,
        config: &cfg,
        opts: &opts,
        guard: &guard,
        runner: &DummyRunner,
        printer: Printer::new(&mut output, Palette::new(crate::config::ThemeName::Plain)),
        reader: &mut input,
    };
    list_backups_cmd(&mut ctx).unwrap();
    let printed = String::from_utf8(output).unwrap();
    assert!(printed.contains("[CORRUPT/UNREADABLE:"));
    assert!(printed.contains("could not be read"));
}
