use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::ui::tui::scanner_bg::FsNode;

use super::super::filter::ParsedFilter;
use super::super::{SortField, SortOrder, TuiState};
use super::search::{CachedFsItem, cached_item_from_node, cmp_fs_user_fields};

const MAX_DEEP_FIND_MATCHES: usize = 500;

impl TuiState {
    pub(super) fn collect_deep_fs_items(
        &self,
        root_node: &FsNode,
        filter: &ParsedFilter,
    ) -> (Vec<CachedFsItem>, usize) {
        struct DeepHit<'a> {
            node: &'a FsNode,
            dir_slot: Option<usize>,
            tier: u8,
            depth: usize,
            size_bytes: u64,
            use_text_rank: bool,
            sort_field: SortField,
            sort_order: SortOrder,
            dirs_first: bool,
        }

        impl<'a> DeepHit<'a> {
            fn cmp_rank(&self, other: &Self) -> Ordering {
                if self.use_text_rank {
                    let ord = self
                        .tier
                        .cmp(&other.tier)
                        .then_with(|| self.depth.cmp(&other.depth));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                cmp_fs_user_fields(
                    self.node,
                    self.size_bytes,
                    other.node,
                    other.size_bytes,
                    self.sort_field,
                    self.sort_order,
                    self.dirs_first,
                )
            }
        }

        impl Eq for DeepHit<'_> {}
        impl PartialEq for DeepHit<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Ord for DeepHit<'_> {
            fn cmp(&self, other: &Self) -> Ordering {
                self.cmp_rank(other)
            }
        }
        impl PartialOrd for DeepHit<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        struct WalkCtx<'a, 'b> {
            state: &'a TuiState,
            filter: &'b ParsedFilter,
            use_text_rank: bool,
            has_slash_terms: bool,
            needs_rel_scratch: bool,
            parent_arena: Vec<(&'a str, Option<usize>)>,
            scratch_chain: Vec<&'a str>,
            scratch_rel: String,
            total_matches: usize,
            heap: BinaryHeap<DeepHit<'a>>,
        }

        fn push_arena_rel<'a>(
            parent_arena: &[(&'a str, Option<usize>)],
            slot: Option<usize>,
            leaf: &str,
            chain: &mut Vec<&'a str>,
            out: &mut String,
        ) {
            out.clear();
            chain.clear();
            let mut cur = slot;
            while let Some(idx) = cur {
                let (seg, parent) = parent_arena[idx];
                chain.push(seg);
                cur = parent;
            }
            for seg in chain.iter().rev() {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(seg);
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(leaf);
        }

        fn walk<'a>(
            ctx: &mut WalkCtx<'a, '_>,
            node: &'a FsNode,
            dir_slot: Option<usize>,
            depth: usize,
        ) {
            for child in &node.children {
                if !ctx.state.show_hidden && child.is_hidden {
                    continue;
                }
                let sz = ctx.state.node_size(child);
                if ctx.filter.matches_fs_plain(child, sz) {
                    let slash_ok = if !ctx.has_slash_terms {
                        true
                    } else if !ctx.filter.matches_fs_slash_segments(
                        &ctx.parent_arena,
                        dir_slot,
                        &child.name,
                    ) {
                        false
                    } else if ctx.needs_rel_scratch {
                        push_arena_rel(
                            &ctx.parent_arena,
                            dir_slot,
                            &child.name,
                            &mut ctx.scratch_chain,
                            &mut ctx.scratch_rel,
                        );
                        ctx.filter.matches_fs_slash_rel(&ctx.scratch_rel)
                    } else {
                        true
                    };
                    if slash_ok {
                        ctx.total_matches += 1;
                        let tier = if ctx.use_text_rank {
                            ctx.filter.deep_match_tier(&child.name)
                        } else {
                            2
                        };
                        let cand = DeepHit {
                            node: child,
                            dir_slot,
                            tier,
                            depth,
                            size_bytes: sz,
                            use_text_rank: ctx.use_text_rank,
                            sort_field: ctx.state.sort_field,
                            sort_order: ctx.state.sort_order,
                            dirs_first: ctx.state.dirs_first,
                        };
                        if ctx.heap.len() < MAX_DEEP_FIND_MATCHES {
                            ctx.heap.push(cand);
                        } else if let Some(mut worst) = ctx.heap.peek_mut()
                            && cand < *worst
                        {
                            *worst = cand;
                        }
                    }
                }
                if child.is_dir && !child.children.is_empty() {
                    let child_slot = ctx.parent_arena.len();
                    ctx.parent_arena.push((&child.name, dir_slot));
                    walk(ctx, child, Some(child_slot), depth + 1);
                }
            }
        }

        let mut ctx = WalkCtx {
            state: self,
            filter,
            use_text_rank: filter.has_text_terms(),
            has_slash_terms: filter.has_slash_terms(),
            needs_rel_scratch: filter.needs_slash_rel_scratch(),
            parent_arena: Vec::new(),
            scratch_chain: Vec::new(),
            scratch_rel: String::new(),
            total_matches: 0,
            heap: BinaryHeap::with_capacity(MAX_DEEP_FIND_MATCHES),
        };
        walk(&mut ctx, root_node, None, 1);

        let winners = ctx.heap.into_sorted_vec();
        let mut rel_buf = String::new();
        let mut chain_buf = Vec::new();
        let items = winners
            .into_iter()
            .map(|h| {
                push_arena_rel(
                    &ctx.parent_arena,
                    h.dir_slot,
                    &h.node.name,
                    &mut chain_buf,
                    &mut rel_buf,
                );
                cached_item_from_node(h.node, h.size_bytes, rel_buf.clone())
            })
            .collect();
        (items, ctx.total_matches)
    }
}
