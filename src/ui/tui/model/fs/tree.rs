use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::disktree::size::path_size;
use crate::ui::tui::scanner_bg::{AppFootprint, FsNode};

use super::super::{DisplayRow, SizeMode, SortField, SortOrder, TuiState, ViewTab};

impl TuiState {
    pub(in crate::ui::tui::model) fn node_size(&self, node: &FsNode) -> u64 {
        match self.size_mode {
            SizeMode::DiskUsage => node.disk_usage,
            SizeMode::Apparent => node.apparent_size,
        }
    }

    pub(in crate::ui::tui::model) fn lookup_fs_node<'a>(
        node: &'a FsNode,
        target: &Path,
    ) -> Option<&'a FsNode> {
        if node.path == target {
            return Some(node);
        }
        if target.starts_with(&node.path) {
            for child in &node.children {
                if let Some(found) = Self::lookup_fs_node(child, target) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn lookup_fs_chain<'a>(node: &'a FsNode, target: &Path, chain: &mut Vec<&'a FsNode>) -> bool {
        if node.path == target {
            return true;
        }
        if target.starts_with(&node.path) {
            for child in &node.children {
                if target == child.path || target.starts_with(&child.path) {
                    chain.push(child);
                    if Self::lookup_fs_chain(child, target, chain) {
                        return true;
                    }
                    chain.pop();
                }
            }
        }
        false
    }

    fn resolve_target_in_tree(&self, target: &Path) -> Option<PathBuf> {
        let tree = self.fs_tree.as_ref()?;
        if Self::lookup_fs_node(tree, target).is_some() {
            return Some(target.to_path_buf());
        }
        if let Ok(canon) = std::fs::canonicalize(target)
            && Self::lookup_fs_node(tree, &canon).is_some()
        {
            return Some(canon);
        }
        None
    }

    /// Navigates `fs_trail` and `fs_cursor_history` to `target` inside the already-loaded `fs_tree`.
    pub fn navigate_to_fs_path(&mut self, target: &Path) -> bool {
        let Some(resolved) = self.resolve_target_in_tree(target) else {
            return false;
        };
        let Some(tree) = self.fs_tree.as_ref() else {
            return false;
        };
        if tree.path == resolved {
            self.fs_trail.clear();
            self.fs_cursor_history.clear();
            if self.active_tab == ViewTab::Files {
                self.cursor = 0;
            } else {
                self.files_cursor_saved = 0;
            }
            return true;
        }
        let mut chain = Vec::new();
        if !Self::lookup_fs_chain(tree, &resolved, &mut chain) {
            return false;
        }
        if !self.show_hidden && chain.iter().any(|n| n.is_hidden) {
            self.show_hidden = true;
        }
        let mut new_trail = Vec::with_capacity(chain.len());
        let mut new_history = Vec::with_capacity(chain.len());
        let mut parent = tree;
        for (depth, node) in chain.iter().enumerate() {
            let child_idx = self
                .sorted_fs_children_for(parent)
                .iter()
                .position(|c| c.path == node.path)
                .unwrap_or(0);
            let row_offset = usize::from(depth > 0);
            new_history.push(child_idx + row_offset);
            new_trail.push(node.path.clone());
            parent = node;
        }
        self.fs_trail = new_trail;
        self.fs_cursor_history = new_history;
        if self.active_tab == ViewTab::Files {
            self.cursor = 0;
            self.clamp_cursor();
        } else {
            self.files_cursor_saved = 0;
        }
        true
    }

    /// Navigates to `target` or its nearest surviving ancestor inside `fs_tree`.
    pub fn navigate_to_closest_fs_path(&mut self, target: &Path) -> bool {
        let mut cur = Some(target);
        while let Some(p) = cur {
            if self.navigate_to_fs_path(p) {
                return true;
            }
            cur = p.parent();
        }
        false
    }

    /// Trims `fs_trail` back to the deepest surviving node in `fs_tree` (e.g. after `r` rescan).
    pub fn prune_missing_fs_trail(&mut self) {
        while !self.fs_trail.is_empty() && self.current_fs_node().is_none() {
            self.fs_trail.pop();
            self.fs_cursor_history.pop();
        }
        if self.active_tab == ViewTab::Files {
            self.clamp_cursor();
        }
    }

    pub(in crate::ui::tui::model) fn select_fs_item(&mut self, target: &Path) {
        let rows = self.visible_rows();
        if let Some(pos) = rows
            .iter()
            .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == target))
        {
            self.cursor = pos;
        }
    }

    pub fn refresh_path_mtimes(&mut self) {
        for app in &self.apps {
            for art in &app.artifacts {
                let mtime = if let Some(tree) = self.fs_tree.as_ref()
                    && let Some(node) = Self::lookup_fs_node(tree, &art.path)
                {
                    node.mtime_secs
                } else {
                    std::fs::symlink_metadata(&art.path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                };
                self.path_mtimes.insert(art.path.clone(), mtime);
            }
        }
    }

    pub(in crate::ui::tui::model) fn mtime_for_path(&self, path: &Path) -> u64 {
        if let Some(&m) = self.path_mtimes.get(path)
            && m > 0
        {
            return m;
        }
        if let Some(tree) = self.fs_tree.as_ref()
            && let Some(node) = Self::lookup_fs_node(tree, path)
        {
            return node.mtime_secs;
        }
        0
    }

    pub(in crate::ui::tui::model) fn app_mtime_secs(&self, app: &AppFootprint) -> u64 {
        app.artifacts
            .iter()
            .map(|a| self.mtime_for_path(&a.path))
            .max()
            .unwrap_or(0)
    }

    fn sorted_fs_children_for<'a>(&self, node: &'a FsNode) -> Vec<&'a FsNode> {
        let mut children: Vec<&FsNode> = node
            .children
            .iter()
            .filter(|c| self.show_hidden || !c.is_hidden)
            .collect();
        children.sort_by(|a, b| {
            if self.dirs_first && a.is_dir != b.is_dir {
                return b.is_dir.cmp(&a.is_dir);
            }
            let primary = match self.sort_field {
                SortField::Size => self.node_size(a).cmp(&self.node_size(b)),
                SortField::Name => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase()),
                SortField::Items => a.item_count.cmp(&b.item_count),
                SortField::Mtime => a.mtime_secs.cmp(&b.mtime_secs),
            };
            let ordered = match self.sort_order {
                SortOrder::Asc => primary,
                SortOrder::Desc => primary.reverse(),
            };
            ordered.then_with(|| a.name.cmp(&b.name))
        });
        children
    }

    pub(in crate::ui::tui::model) fn size_for_path(&self, path: &PathBuf) -> u64 {
        if let Some(ref tree) = self.fs_tree
            && let Some(node) = Self::lookup_fs_node(tree, path)
        {
            return self.node_size(node);
        }
        for app in &self.apps {
            if let Some(art) = app.artifacts.iter().find(|a| &a.path == path) {
                return art.size_bytes;
            }
        }
        path_size(path)
    }

    pub fn current_fs_node(&self) -> Option<&FsNode> {
        let mut cur = self.fs_tree.as_ref()?;
        for p in &self.fs_trail {
            cur = cur.children.iter().find(|c| &c.path == p)?;
        }
        Some(cur)
    }

    pub fn current_dir_path(&self) -> PathBuf {
        self.current_fs_node()
            .map(|n| n.path.clone())
            .unwrap_or_else(|| self.scan_root.clone())
    }

    pub fn set_fs_tree(&mut self, tree: FsNode) {
        self.fs_tree_rev = self.fs_tree_rev.wrapping_add(1);
        *self.fs_search_cache.borrow_mut() = None;
        self.fs_tree = Some(tree);
    }
}

pub(in crate::ui::tui::model) fn prune_fs_node(node: &mut FsNode, deleted: &[PathBuf]) {
    if !node.is_dir || node.children.is_empty() {
        return;
    }
    node.children.retain(|c| !deleted.contains(&c.path));
    let mut app_sum = 0u64;
    let mut disk_sum = 0u64;
    let mut item_sum = 1u64;
    let mut max_mtime = 0u64;
    for child in &mut node.children {
        prune_fs_node(child, deleted);
        app_sum = app_sum.saturating_add(child.apparent_size);
        disk_sum = disk_sum.saturating_add(child.disk_usage);
        item_sum = item_sum.saturating_add(child.item_count);
        max_mtime = max_mtime.max(child.mtime_secs);
    }
    node.apparent_size = app_sum;
    node.disk_usage = disk_sum;
    node.item_count = item_sum;
    if max_mtime > 0 {
        node.mtime_secs = max_mtime;
    }
}
