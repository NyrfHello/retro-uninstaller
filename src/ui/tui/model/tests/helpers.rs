use super::super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn sample_tree(root: &std::path::Path) -> FsNode {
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

pub(super) fn test_file_node(path: PathBuf, size: u64) -> FsNode {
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

pub(super) fn test_dir_node(path: PathBuf, children: Vec<FsNode>) -> FsNode {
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
