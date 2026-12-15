use super::ctx::should_skip_virtual_dir;
use super::*;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

#[test]
fn scan_fs_sync_collects_apparent_disk_usage_counts_and_respects_cancel() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root = dir.path().join("scan_root");
    std::fs::create_dir_all(root.join(".hidden_cache")).unwrap();
    std::fs::write(root.join("big.bin"), vec![b'a'; 4096]).unwrap();
    std::fs::write(root.join(".hidden_cache/small.bin"), vec![b'b'; 256]).unwrap();

    let outside = TempDir::new().unwrap();
    std::fs::write(outside.path().join("external.bin"), vec![b'c'; 99999]).unwrap();
    symlink(outside.path(), root.join("sym")).unwrap();

    let cancel = AtomicBool::new(false);
    let mut updates = 0usize;
    let tree = scan_fs_sync(&root, &paths, &cancel, &mut |_| updates += 1).unwrap();

    assert_eq!(tree.apparent_size, 4096 + 256);
    assert!(tree.item_count >= 4);
    assert!(
        tree.children
            .iter()
            .any(|c| c.name == ".hidden_cache" && c.is_hidden)
    );
    assert!(updates >= 1);

    let aborted = AtomicBool::new(true);
    assert!(scan_fs_sync(&root, &paths, &aborted, &mut |_| {}).is_err());
}

#[test]
fn scan_fs_sync_follows_symlinked_root_and_does_not_tag_regular_file_cache() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let real_dir = dir.path().join("real");
    std::fs::create_dir_all(&real_dir).unwrap();
    std::fs::write(real_dir.join("cache"), vec![1u8; 300]).unwrap();
    let link_root = dir.path().join("link_root");
    symlink(&real_dir, &link_root).unwrap();

    let cancel = AtomicBool::new(false);
    let tree = scan_fs_sync(&link_root, &paths, &cancel, &mut |_| {}).unwrap();
    assert!(tree.is_dir);
    assert_eq!(tree.apparent_size, 300);
    assert_eq!(tree.children.len(), 1);
    assert!(!tree.children[0].is_cache);
}

#[test]
fn scan_fs_sync_deduplicates_hardlinks_across_parallel_subdirs_and_skips_virtual_mounts() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root = paths.home.join("parallel");
    let a = root.join("dir_a");
    let b = root.join("dir_b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();

    // Hardlink across separate sibling subdirectories (depth 1 -> fanned out across worker threads)
    let f_a = a.join("shared.bin");
    let f_b = b.join("shared.bin");
    std::fs::write(&f_a, vec![7u8; 4096]).unwrap();
    std::fs::hard_link(&f_a, &f_b).unwrap();

    // Symlinked directory loop must not double-count or infinitely recurse
    std::os::unix::fs::symlink(&root, b.join("loop")).unwrap();

    let cancel = AtomicBool::new(false);
    let node = scan_fs_sync(&root, &paths, &cancel, &mut |_| {}).unwrap();
    assert_eq!(node.apparent_size, 4096);

    // Virtual/mount skip behavior: skipped when scanning '/', allowed when targeted explicitly
    let slash = Path::new("/");
    assert!(should_skip_virtual_dir(Path::new("/proc"), slash));
    assert!(should_skip_virtual_dir(Path::new("/sys"), slash));
    assert!(should_skip_virtual_dir(Path::new("/dev"), slash));
    assert!(should_skip_virtual_dir(Path::new("/mnt"), slash));
    assert!(should_skip_virtual_dir(Path::new("/media"), slash));
    assert!(should_skip_virtual_dir(Path::new("/run/media"), slash));
    assert!(should_skip_virtual_dir(
        Path::new("/run/user/1000/gvfs"),
        slash
    ));
    assert!(should_skip_virtual_dir(
        Path::new("/run/user/1000/doc"),
        slash
    ));

    let mnt_target = Path::new("/mnt/usb");
    assert!(!should_skip_virtual_dir(Path::new("/mnt"), mnt_target));
    let media_target = Path::new("/run/media/alice/drive");
    assert!(!should_skip_virtual_dir(
        Path::new("/run/media"),
        media_target
    ));
    assert!(!should_skip_virtual_dir(
        Path::new("/proc"),
        Path::new("/proc")
    ));
    assert!(!should_skip_virtual_dir(
        Path::new("/sys"),
        Path::new("/sys/class")
    ));
    assert!(!should_skip_virtual_dir(
        Path::new("/dev"),
        Path::new("/dev")
    ));
}
