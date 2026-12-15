use super::fs_ops::copy_recursive_preserving_symlinks;
use super::*;
use crate::config::Config;
use tempfile::TempDir;

#[test]
fn move_list_and_restore_roundtrip_handles_special_chars_and_collisions() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let dir_a = paths.home.join("docs a");
    let dir_b = paths.home.join("docs b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let f1 = dir_a.join("My Report #1%20.txt");
    let f2 = dir_b.join("My Report #1%20.txt");
    std::fs::write(&f1, b"first report").unwrap();
    std::fs::write(&f2, b"second report").unwrap();

    let item1 = move_to_trash(&f1, &paths, &guard).unwrap();
    let item2 = move_to_trash(&f2, &paths, &guard).unwrap();
    assert!(!f1.exists() && !f2.exists());
    assert_ne!(item1.id, item2.id);
    assert!(item1.info_path.exists() && item2.info_path.exists());
    assert!(item1.data_path.exists() && item2.data_path.exists());

    let info_raw = std::fs::read_to_string(&item1.info_path).unwrap();
    assert!(info_raw.starts_with("[Trash Info]\n"));
    assert!(info_raw.contains("My%20Report%20%231%2520.txt"));
    assert!(info_raw.contains("DeletionDate="));

    let listed = list_trash(&paths).unwrap();
    assert_eq!(listed.len(), 2);
    let listed_1 = listed.iter().find(|i| i.id == item1.id).unwrap();
    assert_eq!(listed_1.original_path, f1);
    assert_eq!(listed_1.size_bytes, 12);

    let restored_path = restore_trash_item(listed_1, &paths, &guard).unwrap();
    assert_eq!(restored_path, f1);
    assert_eq!(std::fs::read(&f1).unwrap(), b"first report");
    assert!(!item1.info_path.exists() && !item1.data_path.exists());
    assert_eq!(list_trash(&paths).unwrap().len(), 1);
}

#[test]
fn move_symlink_and_rejects_self_or_protected_paths() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.home).unwrap();

    let link = paths.home.join("dangling-link");
    std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
    let item = move_to_trash(&link, &paths, &guard).unwrap();
    assert!(item.is_symlink);
    assert!(std::fs::symlink_metadata(&link).is_err());
    assert!(
        std::fs::symlink_metadata(&item.data_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    let trash_root = trash_dir(&paths);
    assert!(move_to_trash(&trash_root, &paths, &guard).is_err());
    assert!(move_to_trash(&item.data_path, &paths, &guard).is_err());
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    assert!(move_to_trash(&paths.backup_dir(), &paths, &guard).is_err());
    assert!(move_to_trash(Path::new("/etc"), &paths, &guard).is_err());
}

#[test]
fn restore_refuses_existing_destination_and_symlink_escape() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.home).unwrap();

    let src = paths.home.join("note.txt");
    std::fs::write(&src, b"trashed copy").unwrap();
    let item = move_to_trash(&src, &paths, &guard).unwrap();

    // Destination collision must fail without overwriting newer file
    std::fs::write(&src, b"newer file").unwrap();
    assert!(restore_trash_item(&item, &paths, &guard).is_err());
    assert_eq!(std::fs::read(&src).unwrap(), b"newer file");
    assert!(item.data_path.exists());

    // Escaping parent symlink to /etc must be blocked cleanly
    let escape_dir = paths.home.join("escape");
    std::fs::create_dir_all(&escape_dir).unwrap();
    let victim = escape_dir.join("evil.txt");
    std::fs::write(&victim, b"x").unwrap();
    let escaped_item = move_to_trash(&victim, &paths, &guard).unwrap();
    std::fs::remove_dir(&escape_dir).unwrap();
    std::os::unix::fs::symlink("/etc", &escape_dir).unwrap();
    assert!(restore_trash_item(&escaped_item, &paths, &guard).is_err());
    assert!(escaped_item.data_path.exists());
}

#[test]
fn delete_trash_item_and_empty_trash_remove_files_and_info() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.home).unwrap();

    let f1 = paths.home.join("a.bin");
    let d2 = paths.home.join("folder");
    std::fs::write(&f1, b"1234").unwrap();
    std::fs::create_dir_all(&d2).unwrap();
    std::fs::write(d2.join("b.bin"), b"56789").unwrap();

    let i1 = move_to_trash(&f1, &paths, &guard).unwrap();
    let i2 = move_to_trash(&d2, &paths, &guard).unwrap();
    assert_eq!(list_trash(&paths).unwrap().len(), 2);

    delete_trash_item(&i1, &guard).unwrap();
    assert!(!i1.data_path.exists() && !i1.info_path.exists());
    assert_eq!(list_trash(&paths).unwrap().len(), 1);

    let (count, bytes) = empty_trash(&paths, &guard).unwrap();
    assert_eq!(count, 1);
    assert!(bytes >= 5);
    assert!(list_trash(&paths).unwrap().is_empty());
    assert!(!i2.data_path.exists() && !i2.info_path.exists());
}

#[test]
fn final_review_trash_traversal_canonical_self_utf8_and_special_files() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.home).unwrap();

    // 1. Traversal .trashinfo names ('..trashinfo' -> '.', '...trashinfo' -> '..'), empty Path=, malformed %ZZ
    let t_root = trash_dir(&paths);
    let files_dir = t_root.join("files");
    let info_dir = t_root.join("info");
    std::fs::create_dir_all(&files_dir).unwrap();
    std::fs::create_dir_all(&info_dir).unwrap();
    std::fs::write(
        info_dir.join("..trashinfo"),
        "[Trash Info]\nPath=/tmp/x\nDeletionDate=2026-12-08T00:00:00\n",
    )
    .unwrap();
    std::fs::write(
        info_dir.join("...trashinfo"),
        "[Trash Info]\nPath=/tmp/y\nDeletionDate=2026-12-08T00:00:00\n",
    )
    .unwrap();
    std::fs::write(
        info_dir.join("bad-hex.trashinfo"),
        "[Trash Info]\nPath=/tmp/%ZZbad\nDeletionDate=2026-12-08T00:00:00\n",
    )
    .unwrap();
    std::fs::write(files_dir.join("bad-hex"), b"data").unwrap();
    assert!(list_trash(&paths).unwrap().is_empty());

    let forged = TrashItem {
        id: ".".into(),
        data_path: files_dir.join("."),
        info_path: info_dir.join("..trashinfo"),
        original_path: paths.home.join("x"),
        deletion_date: String::new(),
        deleted_unix_secs: 0,
        size_bytes: 0,
        is_dir: true,
        is_symlink: false,
    };
    assert!(delete_trash_item(&forged, &guard).is_err());
    assert!(files_dir.exists());

    // 2. Canonical / symlinked alias pointing into Trash or backup_dir must be blocked
    let sym_data = dir.path().join("data-alias");
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::os::unix::fs::symlink(&paths.data_dir, &sym_data).unwrap();
    let aliased_backup = sym_data.join("smfl/backups");
    assert!(check_trashable(&aliased_backup, &paths, &guard).is_err());

    // 3. Non-ASCII UTF-8 filename roundtrip
    let utf_file = paths.home.join("résumé 日本語.txt");
    std::fs::write(&utf_file, b"utf8 ok").unwrap();
    let item = move_to_trash(&utf_file, &paths, &guard).unwrap();
    assert_eq!(list_trash(&paths).unwrap()[0].original_path, utf_file);
    restore_trash_item(&item, &paths, &guard).unwrap();
    assert_eq!(std::fs::read(&utf_file).unwrap(), b"utf8 ok");

    // 4. Special socket file is rejected instead of copied/blocked in copy_recursive_preserving_symlinks
    let sock_path = paths.home.join("test.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
    let dst_sock = files_dir.join("test.sock");
    assert!(copy_recursive_preserving_symlinks(&sock_path, &dst_sock).is_err());

    // 5. parse_trashinfo rejects relative Path= instead of resolving against trash_root
    std::fs::write(
        info_dir.join("rel-path.trashinfo"),
        "[Trash Info]\nPath=relative/file.txt\nDeletionDate=2026-12-08T00:00:00\n",
    )
    .unwrap();
    std::fs::write(files_dir.join("rel-path"), b"data").unwrap();
    assert!(list_trash(&paths).unwrap().is_empty());

    // 6. Orphaned files/<id> without .trashinfo causes move_to_trash to pick a clean collision slot
    std::fs::write(files_dir.join("orphan_slot.txt"), b"external").unwrap();
    let clean_src = paths.home.join("./orphan_slot.txt");
    std::fs::write(&clean_src, b"ours").unwrap();
    let item_slot = move_to_trash(&clean_src, &paths, &guard).unwrap();
    assert_eq!(item_slot.id, "orphan_slot.1.txt");
    assert_eq!(item_slot.original_path, paths.home.join("orphan_slot.txt"));
    assert_eq!(
        std::fs::read(files_dir.join("orphan_slot.txt")).unwrap(),
        b"external"
    );
}
