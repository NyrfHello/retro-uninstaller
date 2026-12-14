use std::fmt::Write as _;

use crate::disktree::size::format_bytes;
use crate::ui::theme::Palette;

use super::{DiskNode, RenderOptions};

impl DiskNode {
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
