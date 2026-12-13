pub mod size;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::disktree::size::{format_bytes, path_size_with_seen, record_file_size};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::ui::theme::Palette;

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

    pub fn render(&self, palette: &Palette, opts: &RenderOptions) -> String {
        let mut out = String::new();
        let header = format!("{} ({})", self.name, format_bytes(self.size_bytes));
        let _ = writeln!(out, "{}", palette.accent(&header));
        render_children(
            &self.children,
            self.size_bytes,
            "",
            1,
            palette,
            opts,
            &mut out,
        );
        out
    }
}

fn render_children(
    children: &[DiskNode],
    root_total: u64,
    prefix: &str,
    depth: usize,
    palette: &Palette,
    opts: &RenderOptions,
    out: &mut String,
) {
    if depth > opts.max_depth || children.is_empty() {
        return;
    }

    let visible_count = children.len().min(opts.max_children);
    let has_more = children.len() > visible_count;

    for (idx, child) in children.iter().take(visible_count).enumerate() {
        let is_last = idx + 1 == visible_count && !has_more;
        let branch = if is_last { "└── " } else { "├── " };
        let icon = if child.is_dir { "📁" } else { "📄" };
        let index_tag = if depth == 1 && opts.numbered_top_level {
            format!("[{}] ", idx + 1)
        } else {
            String::new()
        };
        let pct = if depth == 1 && opts.show_percentages && root_total > 0 {
            let ratio = (child.size_bytes as f64 / root_total as f64) * 100.0;
            format!(" [{ratio:.1}%]")
        } else {
            String::new()
        };
        let cache_tag = if child.is_cache && depth == 1 {
            " (cache)"
        } else {
            ""
        };

        let size_str = format_bytes(child.size_bytes);
        let name_colored = if child.is_dir {
            palette.primary(&child.name)
        } else {
            child.name.clone()
        };
        let _ = writeln!(
            out,
            "{prefix}{branch}{index_tag}{icon} {name_colored} ({size_str}){pct}{cache_tag}"
        );

        let next_prefix = if is_last {
            format!("{prefix}    ")
        } else {
            format!("{prefix}│   ")
        };
        render_children(
            &child.children,
            root_total,
            &next_prefix,
            depth + 1,
            palette,
            opts,
            out,
        );
    }

    if has_more {
        let omitted = &children[visible_count..];
        let omitted_bytes: u64 = omitted.iter().map(|c| c.size_bytes).sum();
        let _ = writeln!(
            out,
            "{prefix}└── {}",
            palette.dim(&format!(
                "... ({} more items, {})",
                omitted.len(),
                format_bytes(omitted_bytes)
            ))
        );
    }
}

fn is_protected_smfl_cache_dir(path: &Path, paths: &SystemPaths) -> bool {
    let protected = [paths.cache_dir.join("smfl"), paths.backup_dir()];
    for app_dir in &protected {
        if path.starts_with(app_dir) {
            return true;
        }
        if path.components().any(|c| c.as_os_str() == "smfl")
            && let (Ok(p_canon), Ok(app_canon)) =
                (std::fs::canonicalize(path), std::fs::canonicalize(app_dir))
            && p_canon.starts_with(app_canon)
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_preserved_toolchain_cache(path: &Path, paths: &SystemPaths) -> bool {
    const TOOLCHAINS: &[&str] = &[
        "huggingface",
        "torch",
        "yay",
        "paru",
        "cargo",
        "rustup",
        "uv",
        "go-build",
        "pip",
        "npm",
        "pnpm",
        "yarn",
        "ccache",
        "bazel",
    ];
    if let Ok(rel) = path.strip_prefix(&paths.cache_dir)
        && let Some(first) = rel.components().next().and_then(|c| c.as_os_str().to_str())
    {
        return TOOLCHAINS.iter().any(|tc| tc.eq_ignore_ascii_case(first));
    }
    false
}

pub(crate) fn is_cache_dir(path: &Path, is_dir: bool, paths: &SystemPaths) -> bool {
    if !is_dir || is_protected_smfl_cache_dir(path, paths) {
        return false;
    }
    if path.starts_with(&paths.cache_dir) && path != paths.cache_dir {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cache" | "caches" | "gpucache" | "code cache" | "shadercache"
    )
}

/// Scopes `Files` tab cache badges and `T` Trim Cache to `$XDG_CACHE_HOME` (excluding
/// toolchain caches at any nesting depth) and known app/browser/sandbox cache directories.
pub(crate) fn is_user_cache_dir(path: &Path, is_dir: bool, paths: &SystemPaths) -> bool {
    if !is_dir || is_protected_smfl_cache_dir(path, paths) {
        return false;
    }
    if is_preserved_toolchain_cache(path, paths) {
        return false;
    }
    if path.starts_with(paths.data_dir.join("Trash")) {
        return false;
    }
    if path.starts_with(&paths.cache_dir) && path != paths.cache_dir {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !matches!(
        name.to_ascii_lowercase().as_str(),
        "cache" | "caches" | "gpucache" | "code cache" | "shadercache" | ".cache"
    ) {
        return false;
    }
    if path.starts_with(&paths.config_dir)
        || path.starts_with(&paths.data_dir)
        || path.starts_with(&paths.state_dir)
        || path.starts_with(paths.home.join(".var/app"))
        || path.starts_with(paths.home.join("snap"))
    {
        return true;
    }
    if let Ok(rel) = path.strip_prefix(&paths.home)
        && let Some(first) = rel.components().next().and_then(|c| c.as_os_str().to_str())
        && first.starts_with('.')
        && first.len() >= 2
        && !matches!(
            first.to_ascii_lowercase().as_str(),
            ".cargo"
                | ".rustup"
                | ".npm"
                | ".pyenv"
                | ".nvm"
                | ".git"
                | ".hg"
                | ".svn"
                | ".ssh"
                | ".gnupg"
                | ".local"
                | ".config"
                | ".cache"
                | ".trash"
        )
    {
        return true;
    }
    false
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeName;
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
}
