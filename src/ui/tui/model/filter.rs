use crate::ui::tui::scanner_bg::FsNode;

mod tokens;
mod views;

use tokens::{
    SizeCmp, TextMatcher, TypeFilter, contains_ci, eq_ci, parse_size_filter, parse_type_filter,
    slash_segments_match_arena, starts_with_ci,
};

#[derive(Debug, Default)]
pub(super) struct ParsedFilter {
    terms: Vec<TextMatcher>,
    raw_terms: Vec<String>,
    size_filters: Vec<(SizeCmp, u64)>,
    type_filters: Vec<TypeFilter>,
}

impl ParsedFilter {
    pub(super) fn parse(raw: &str) -> Self {
        let mut parsed = Self::default();
        for tok in raw.split_whitespace() {
            let lower = if tok.is_ascii() {
                tok.to_ascii_lowercase()
            } else {
                tok.to_lowercase()
            };
            if lower.is_empty() {
                continue;
            }
            if let Some(kind) = lower.strip_prefix("type:")
                && let Some(tf) = parse_type_filter(kind)
            {
                parsed.type_filters.push(tf);
                continue;
            }
            if (lower.starts_with('>') || lower.starts_with('<'))
                && let Some(sf) = parse_size_filter(&lower)
            {
                parsed.size_filters.push(sf);
                continue;
            }
            parsed.raw_terms.push(lower.clone());
            parsed.terms.push(TextMatcher::from_lower(lower));
        }
        parsed
    }

    pub(super) fn should_run_deep(&self) -> bool {
        !self.size_filters.is_empty()
            || !self.type_filters.is_empty()
            || self
                .raw_terms
                .iter()
                .any(|t| t.chars().filter(|&c| c != '/').count() >= 2)
    }

    pub(super) fn has_text_terms(&self) -> bool {
        !self.terms.is_empty()
    }

    pub(super) fn has_slash_terms(&self) -> bool {
        self.raw_terms.iter().any(|t| t.contains('/'))
    }

    pub(super) fn needs_slash_rel_scratch(&self) -> bool {
        self.terms.iter().zip(&self.raw_terms).any(|(m, raw)| {
            raw.contains('/') && (!matches!(m, TextMatcher::Substring(_)) || raw.ends_with('/'))
        })
    }

    pub(super) fn matches_fs_meta(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Dir => node.is_dir,
                TypeFilter::File => !node.is_dir && !node.is_symlink,
                TypeFilter::Cache => node.is_cache,
                TypeFilter::Symlink => node.is_symlink,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        true
    }

    pub(super) fn matches_fs_flat(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self.matches_fs_meta(node, size_bytes) {
            return false;
        }
        self.terms.iter().all(|m| m.matches_ci(&node.name))
    }

    pub(super) fn matches_fs_plain(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self.matches_fs_meta(node, size_bytes) {
            return false;
        }
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(_, raw)| !raw.contains('/'))
            .all(|(m, _)| m.matches_ci(&node.name))
    }

    pub(super) fn matches_fs_slash_segments(
        &self,
        parent_arena: &[(&str, Option<usize>)],
        dir_slot: Option<usize>,
        leaf_name: &str,
    ) -> bool {
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(m, raw)| {
                raw.contains('/') && matches!(m, TextMatcher::Substring(_)) && !raw.ends_with('/')
            })
            .all(|(_, raw)| slash_segments_match_arena(raw, parent_arena, dir_slot, leaf_name))
    }

    pub(super) fn matches_fs_slash_rel(&self, rel_path: &str) -> bool {
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(m, raw)| {
                raw.contains('/') && (!matches!(m, TextMatcher::Substring(_)) || raw.ends_with('/'))
            })
            .all(|(m, raw)| {
                let pat_trimmed = raw.trim_start_matches('/');
                if matches!(m, TextMatcher::Substring(_)) {
                    contains_ci(rel_path, pat_trimmed)
                } else {
                    TextMatcher::from_lower(pat_trimmed.to_string()).matches_ci(rel_path)
                }
            })
    }

    pub(super) fn deep_match_tier(&self, node_name: &str) -> u8 {
        let mut best = 2u8;
        for (m, raw) in self.terms.iter().zip(&self.raw_terms) {
            if raw.contains('/') || !matches!(m, TextMatcher::Substring(_)) {
                continue;
            }
            if eq_ci(node_name, raw) {
                return 0;
            }
            if starts_with_ci(node_name, raw) {
                best = best.min(1);
            }
        }
        best
    }
}
