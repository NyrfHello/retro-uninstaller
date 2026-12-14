use super::*;
use crate::config::ThemeName;
use crate::ui::theme::Palette;
use tempfile::TempDir;

#[test]
fn builds_sorted_tree_and_renders_ascii_hierarchy() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let data = paths.data_dir.join("lutris");
    let cache = paths.cache_dir.join("lutris");
    std::fs::create_dir_all(data.join("runners/wine")).unwrap();
    std::fs::create_dir_all(&cache).unwrap();

    std::fs::write(data.join("runners/wine/bin"), vec![1u8; 3000]).unwrap();
    std::fs::write(data.join("pga.db"), vec![1u8; 200]).unwrap();
    std::fs::write(cache.join("installer.iso"), vec![1u8; 1000]).unwrap();

    let tree = DiskNode::from_roots(
        "lutris",
        &[(data.clone(), false), (cache.clone(), true)],
        &paths,
    )
    .unwrap();

    assert_eq!(tree.size_bytes, 4200);
    assert_eq!(tree.children.len(), 2);
    assert_eq!(tree.children[0].path, data);
    assert_eq!(tree.children[1].path, cache);
    assert_eq!(tree.collect_cache_paths(), vec![cache]);

    let rendered = tree.render(&Palette::new(ThemeName::Plain), &RenderOptions::default());
    assert!(rendered.contains("lutris"));
    assert!(rendered.contains("├──"));
    assert!(rendered.contains("└──"));
    assert!(rendered.contains("runners"));
    assert!(rendered.contains("pga.db"));
}

#[test]
fn node_at_navigates_child_indices() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let root_dir = dir.path().join("app");
    std::fs::create_dir_all(root_dir.join("big/inner")).unwrap();
    std::fs::create_dir_all(root_dir.join("small")).unwrap();
    std::fs::write(root_dir.join("big/inner/file.dat"), vec![0u8; 500]).unwrap();
    std::fs::write(root_dir.join("small/tiny.dat"), vec![0u8; 50]).unwrap();

    let tree = DiskNode::from_path(&root_dir, None, &paths).unwrap();
    let sub = tree.node_at(&[0]).unwrap();
    assert_eq!(sub.name, "big");
    assert!(tree.node_at(&[99]).is_none());
}

#[test]
fn collect_cache_paths_excludes_smfl_dir_and_regular_files() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();
    std::fs::write(paths.cache_dir.join("mesa/a.bin"), b"123").unwrap();
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(paths.backup_dir().join("keep.tar.gz"), b"keep").unwrap();
    std::fs::write(paths.cache_dir.join("cache"), b"regular-file").unwrap();

    let tree = DiskNode::from_path(&paths.cache_dir, None, &paths).unwrap();
    let caches = tree.collect_cache_paths();
    assert_eq!(caches, vec![paths.cache_dir.join("mesa")]);
}
