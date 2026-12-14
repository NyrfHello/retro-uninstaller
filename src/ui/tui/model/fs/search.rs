use std::cmp::Ordering;
use std::path::PathBuf;

use crate::ui::tui::scanner_bg::FsNode;

use super::super::filter::ParsedFilter;
use super::super::{DeepFindStatus, SizeMode, SortField, SortOrder, TuiState, ViewTab};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FsSearchKey {
    fs_tree_rev: u64,
    node_ptr: usize,
    node_children_ptr: usize,
    node_items: u64,
    node_disk: u64,
    node_apparent: u64,
    node_children_len: usize,
    filter_query: String,
    filter_deep: bool,
    show_hidden: bool,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
    size_mode: SizeMode,
}

#[derive(Debug, Clone)]
pub(in crate::ui::tui::model) struct CachedFsItem {
    pub(in crate::ui::tui::model) name: String,
    pub(in crate::ui::tui::model) path: PathBuf,
    pub(in crate::ui::tui::model) size_bytes: u64,
    pub(in crate::ui::tui::model) item_count: u64,
    pub(in crate::ui::tui::model) mtime_secs: u64,
    pub(in crate::ui::tui::model) is_dir: bool,
    pub(in crate::ui::tui::model) is_symlink: bool,
    pub(in crate::ui::tui::model) is_hidden: bool,
    pub(in crate::ui::tui::model) is_cache: bool,
    pub(in crate::ui::tui::model) read_error: bool,
}

#[derive(Debug, Clone)]
pub(in crate::ui::tui::model) struct FsSearchSnapshot {
    pub(super) key: FsSearchKey,
    pub(in crate::ui::tui::model) items: Vec<CachedFsItem>,
    pub(super) deep_status: Option<DeepFindStatus>,
}

pub(super) fn cached_item_from_node(
    node: &FsNode,
    size_bytes: u64,
    display_name: String,
) -> CachedFsItem {
    CachedFsItem {
        name: display_name,
        path: node.path.clone(),
        size_bytes,
        item_count: node.item_count,
        mtime_secs: node.mtime_secs,
        is_dir: node.is_dir,
        is_symlink: node.is_symlink,
        is_hidden: node.is_hidden,
        is_cache: node.is_cache,
        read_error: node.read_error,
    }
}

pub(super) fn cmp_fs_user_fields(
    a: &FsNode,
    a_size: u64,
    b: &FsNode,
    b_size: u64,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
) -> Ordering {
    if dirs_first && a.is_dir != b.is_dir {
        return b.is_dir.cmp(&a.is_dir);
    }
    let primary = match sort_field {
        SortField::Size => a_size.cmp(&b_size),
        SortField::Name => a
            .name
            .bytes()
            .map(|x| x.to_ascii_lowercase())
            .cmp(b.name.bytes().map(|x| x.to_ascii_lowercase())),
        SortField::Items => a.item_count.cmp(&b.item_count),
        SortField::Mtime => a.mtime_secs.cmp(&b.mtime_secs),
    };
    let ordered = match sort_order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    };
    ordered
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.path.cmp(&b.path))
}

impl TuiState {
    pub fn deep_find_status(&self) -> Option<DeepFindStatus> {
        if !self.filter_deep
            || self.active_screen.is_some()
            || self.active_tab != ViewTab::Files
            || self.current_fs_node().is_none()
        {
            return None;
        }
        self.with_cached_fs_search(|snap| snap.deep_status)
    }

    fn fs_cache_key(&self, node: &FsNode) -> FsSearchKey {
        FsSearchKey {
            fs_tree_rev: self.fs_tree_rev,
            node_ptr: node as *const FsNode as usize,
            node_children_ptr: node.children.as_ptr() as usize,
            node_items: node.item_count,
            node_disk: node.disk_usage,
            node_apparent: node.apparent_size,
            node_children_len: node.children.len(),
            filter_query: self.filter_query.clone(),
            filter_deep: self.filter_deep,
            show_hidden: self.show_hidden,
            sort_field: self.sort_field,
            sort_order: self.sort_order,
            dirs_first: self.dirs_first,
            size_mode: self.size_mode,
        }
    }

    pub(in crate::ui::tui::model) fn with_cached_fs_search<R>(
        &self,
        f: impl FnOnce(&FsSearchSnapshot) -> R,
    ) -> R {
        let Some(node) = self.current_fs_node() else {
            let empty = FsSearchSnapshot {
                key: FsSearchKey {
                    fs_tree_rev: self.fs_tree_rev,
                    node_ptr: 0,
                    node_children_ptr: 0,
                    node_items: 0,
                    node_disk: 0,
                    node_apparent: 0,
                    node_children_len: 0,
                    filter_query: self.filter_query.clone(),
                    filter_deep: self.filter_deep,
                    show_hidden: self.show_hidden,
                    sort_field: self.sort_field,
                    sort_order: self.sort_order,
                    dirs_first: self.dirs_first,
                    size_mode: self.size_mode,
                },
                items: Vec::new(),
                deep_status: None,
            };
            return f(&empty);
        };
        let key = self.fs_cache_key(node);
        {
            let borrowed = self.fs_search_cache.borrow();
            if let Some(ref snap) = *borrowed
                && snap.key == key
            {
                return f(snap);
            }
        }
        let (items, deep_status) = self.compute_fs_search(node);
        let mut cell = self.fs_search_cache.borrow_mut();
        *cell = Some(FsSearchSnapshot {
            key,
            items,
            deep_status,
        });
        f(cell.as_ref().expect("snapshot just populated"))
    }

    fn compute_fs_search(&self, node: &FsNode) -> (Vec<CachedFsItem>, Option<DeepFindStatus>) {
        let filter = ParsedFilter::parse(&self.filter_query);
        if !self.filter_deep {
            let items = self.collect_flat_fs_items(node, &filter);
            return (items, None);
        }
        if !filter.should_run_deep() {
            let items = self.collect_flat_fs_items(node, &filter);
            return (items, Some(DeepFindStatus::Threshold));
        }
        let (items, total_matches) = self.collect_deep_fs_items(node, &filter);
        let status = Some(DeepFindStatus::Hits {
            shown: items.len(),
            total: total_matches,
        });
        (items, status)
    }

    fn collect_flat_fs_items(&self, node: &FsNode, filter: &ParsedFilter) -> Vec<CachedFsItem> {
        let mut list: Vec<(&FsNode, u64)> = node
            .children
            .iter()
            .filter(|c| self.show_hidden || !c.is_hidden)
            .filter_map(|c| {
                let sz = self.node_size(c);
                filter.matches_fs_flat(c, sz).then_some((c, sz))
            })
            .collect();
        list.sort_by(|(a, a_sz), (b, b_sz)| {
            cmp_fs_user_fields(
                a,
                *a_sz,
                b,
                *b_sz,
                self.sort_field,
                self.sort_order,
                self.dirs_first,
            )
        });
        list.into_iter()
            .map(|(c, sz)| cached_item_from_node(c, sz, c.name.clone()))
            .collect()
    }
}
