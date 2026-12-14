mod cache;
mod render;
pub mod size;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::disktree::size::{path_size_with_seen, record_file_size};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;

pub(crate) use cache::{is_cache_dir, is_preserved_toolchain_cache, is_user_cache_dir};

const TREE_BUILD_MAX_DEPTH: usize = 16;

#[derive(Debug, Clone)]
pub struct DiskNode {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub is_cache: bool,
    pub children: Vec<DiskNode>,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub max_depth: usize,
    pub max_children: usize,
    pub numbered_top_level: bool,
    pub show_percentages: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_children: 25,
            numbered_top_level: false,
            show_percentages: true,
        }
    }
}

impl DiskNode {
    pub fn from_path(
        path: &Path,
        custom_name: Option<String>,
        paths: &SystemPaths,
    ) -> Result<Self> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SmflError::NotFound(format!("path does not exist: {}", path.display()))
            } else {
                SmflError::Io(e)
            }
        })?;
        let name = custom_name.unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        });
        let mut seen = HashSet::new();
        if meta.file_type().is_symlink() || !meta.is_dir() {
            let size_bytes = record_file_size(&meta, &mut seen);
            return Ok(Self {
                name,
                path: path.to_path_buf(),
                size_bytes,
                is_dir: false,
                is_cache: false,
                children: Vec::new(),
            });
        }
        Ok(build_dir_node(path, name, paths, &mut seen, 0))
    }

    pub fn from_roots(
        root_label: &str,
        roots: &[(PathBuf, bool)],
        paths: &SystemPaths,
    ) -> Result<Self> {
        let mut seen = HashSet::new();
        let mut children = Vec::new();
        let mut total = 0u64;

        for (root_path, force_cache) in roots {
            if std::fs::symlink_metadata(root_path).is_err() {
                continue;
            }
            let display = paths.display_path(root_path);
            let mut node = build_node_with_seen(root_path, display, paths, &mut seen, 0);
            if *force_cache {
                node.is_cache = true;
            }
            total = total.saturating_add(node.size_bytes);
            children.push(node);
        }

        sort_children(&mut children);

        Ok(Self {
            name: root_label.to_string(),
            path: PathBuf::new(),
            size_bytes: total,
            is_dir: true,
            is_cache: false,
            children,
        })
    }

    pub fn node_at(&self, trail: &[usize]) -> Option<&DiskNode> {
        let mut cur = self;
        for &idx in trail {
            cur = cur.children.get(idx)?;
        }
        Some(cur)
    }

    pub fn node_at_paths(&self, trail: &[PathBuf]) -> Option<&DiskNode> {
        let mut cur = self;
        for target_path in trail {
            cur = cur.children.iter().find(|c| &c.path == target_path)?;
        }
        Some(cur)
    }

    pub fn collect_cache_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        self.collect_cache_inner(&mut out);
        out
    }

    fn collect_cache_inner(&self, out: &mut Vec<PathBuf>) {
        if self.is_cache && !self.path.as_os_str().is_empty() {
            out.push(self.path.clone());
            return;
        }
        for child in &self.children {
            child.collect_cache_inner(out);
        }
    }
}

fn sort_children(children: &mut [DiskNode]) {
    children.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn build_node_with_seen(
    path: &Path,
    name: String,
    paths: &SystemPaths,
    seen: &mut HashSet<(u64, u64)>,
    depth: usize,
) -> DiskNode {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return DiskNode {
            name,
            path: path.to_path_buf(),
            size_bytes: 0,
            is_dir: false,
            is_cache: false,
            children: Vec::new(),
        };
    };

    if meta.file_type().is_symlink() || !meta.is_dir() {
        return DiskNode {
            name,
            path: path.to_path_buf(),
            size_bytes: record_file_size(&meta, seen),
            is_dir: false,
            is_cache: false,
            children: Vec::new(),
        };
    }

    build_dir_node(path, name, paths, seen, depth)
}

fn build_dir_node(
    path: &Path,
    name: String,
    paths: &SystemPaths,
    seen: &mut HashSet<(u64, u64)>,
    depth: usize,
) -> DiskNode {
    if depth >= TREE_BUILD_MAX_DEPTH {
        return DiskNode {
            name,
            path: path.to_path_buf(),
            size_bytes: path_size_with_seen(path, seen),
            is_dir: true,
            is_cache: is_cache_dir(path, true, paths),
            children: Vec::new(),
        };
    }

    let mut children = Vec::new();
    let mut total = 0u64;

    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let child_path = entry.path();
            let child_name = entry.file_name().to_string_lossy().into_owned();
            let child = build_node_with_seen(&child_path, child_name, paths, seen, depth + 1);
            total = total.saturating_add(child.size_bytes);
            children.push(child);
        }
    }

    sort_children(&mut children);

    DiskNode {
        name,
        path: path.to_path_buf(),
        size_bytes: total,
        is_dir: true,
        is_cache: is_cache_dir(path, true, paths),
        children,
    }
}
