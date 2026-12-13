use std::cmp::Ordering;
use std::path::PathBuf;

use super::*;
use crate::config::ThemeName;
use crate::disktree::{is_preserved_toolchain_cache, is_user_cache_dir};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::scanner::Artifact;
use crate::trash::TrashItem;
use crate::ui::tui::scanner_bg::{AppFootprint, FsNode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SizeCmp {
    Gt,
    Ge,
    Lt,
    Le,
}

impl SizeCmp {
    pub(super) fn check(self, value: u64, threshold: u64) -> bool {
        match self {
            Self::Gt => value > threshold,
            Self::Ge => value >= threshold,
            Self::Lt => value < threshold,
            Self::Le => value <= threshold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TypeFilter {
    Dir,
    File,
    Cache,
    Symlink,
    Orphan,
    Installed,
    Mime,
    Category(ArtifactCategory),
    Manager(String),
}

#[derive(Debug, Clone)]
pub(super) enum TextMatcher {
    Substring(String),
    Glob(String),
}

impl TextMatcher {
    pub(super) fn from_lower(token: String) -> Self {
        if token.contains('*') || token.contains('?') {
            Self::Glob(token)
        } else {
            Self::Substring(token)
        }
    }

    pub(super) fn matches_ci(&self, haystack: &str) -> bool {
        match self {
            Self::Substring(sub) => contains_ci(haystack, sub),
            Self::Glob(pat) => {
                if pat.is_ascii() && haystack.is_ascii() && haystack.len() <= 256 {
                    let mut buf = [0u8; 256];
                    for (dst, b) in buf.iter_mut().zip(haystack.as_bytes()) {
                        *dst = b.to_ascii_lowercase();
                    }
                    glob_matches_ascii(pat.as_bytes(), &buf[..haystack.len()])
                } else {
                    glob_matches(pat, &haystack.to_lowercase())
                }
            }
        }
    }
}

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

    pub(super) fn matches_app(&self, app: &AppFootprint) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(app.total_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Orphan => app.is_orphan,
                TypeFilter::Installed => !app.is_orphan,
                TypeFilter::Cache => app
                    .artifacts
                    .iter()
                    .any(|a| a.category == ArtifactCategory::Cache),
                TypeFilter::Manager(mgr) => app
                    .manager
                    .split(',')
                    .any(|m| m.trim().eq_ignore_ascii_case(mgr)),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .all(|(matcher, raw)| {
                matcher.matches_ci(&app.name)
                    || matcher.matches_ci(&app.manager)
                    || (app.is_orphan && raw.len() >= 3 && "orphan".starts_with(raw.as_str()))
                    || app.packages.iter().any(|p| {
                        matcher.matches_ci(&p.canonical_id)
                            || matcher.matches_ci(&p.display_name)
                            || p.extra_identifiers.iter().any(|id| matcher.matches_ci(id))
                    })
                    || app.artifacts.iter().any(|a| {
                        if raw.contains('/') {
                            matcher.matches_ci(&a.path.to_string_lossy())
                        } else {
                            a.path
                                .file_name()
                                .map(|f| f.to_string_lossy())
                                .is_some_and(|fname| matcher.matches_ci(&fname))
                        }
                    })
            })
    }

    pub(super) fn matches_artifact(
        &self,
        art: &Artifact,
        fs_tree: Option<&FsNode>,
        deep: bool,
    ) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(art.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Cache => art.category == ArtifactCategory::Cache,
                TypeFilter::Category(cat) => art.category == *cat,
                TypeFilter::Dir => art.path.is_dir(),
                TypeFilter::File => art.path.is_file(),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let path_str = art.path.to_string_lossy();
        let cat_str = art.category.label();
        if self
            .terms
            .iter()
            .all(|m| m.matches_ci(&path_str) || m.matches_ci(cat_str) || m.matches_ci(&art.reason))
        {
            return true;
        }
        if deep
            && let Some(tree) = fs_tree
            && let Some(node) = TuiState::lookup_fs_node(tree, &art.path)
        {
            return subtree_matches_all_terms(node, &self.terms);
        }
        false
    }

    pub(super) fn matches_trash(&self, item: &TrashItem) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(item.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Dir => item.is_dir,
                TypeFilter::File => !item.is_dir && !item.is_symlink,
                TypeFilter::Symlink => item.is_symlink,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let orig_str = item.original_path.to_string_lossy();
        self.terms
            .iter()
            .all(|m| m.matches_ci(&item.id) || m.matches_ci(&orig_str))
    }

    pub(super) fn matches_backup(&self, b: &BackupSummary) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(b.archive_size_bytes, *t))
        {
            return false;
        }
        if !self.type_filters.is_empty() {
            return false;
        }
        if self.terms.is_empty() {
            return true;
        }
        self.terms
            .iter()
            .all(|m| m.matches_ci(&b.target) || m.matches_ci(&b.file_name))
    }

    pub(super) fn matches_health(&self, h: &HealthEntry) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(h.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Symlink => h.kind == HealthKind::DeadSymlink,
                TypeFilter::Orphan => matches!(
                    h.kind,
                    HealthKind::ManagerOrphan { .. } | HealthKind::OrphanResidual
                ),
                TypeFilter::Mime => matches!(h.kind, HealthKind::BrokenMimeapp { .. }),
                TypeFilter::Category(ArtifactCategory::Desktop) => {
                    h.kind == HealthKind::BrokenDesktop
                }
                TypeFilter::Category(ArtifactCategory::Systemd) => {
                    h.kind == HealthKind::BrokenSystemd
                }
                TypeFilter::Manager(mgr) => matches!(
                    &h.kind,
                    HealthKind::ManagerOrphan { manager, .. } if manager.eq_ignore_ascii_case(mgr)
                ),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let badge = h.kind.badge();
        self.terms
            .iter()
            .all(|m| m.matches_ci(&h.label) || m.matches_ci(&h.reason) || m.matches_ci(badge))
    }
}

pub(super) enum ConfirmAction {
    Close,
    Confirm,
    Continue,
}

pub(super) fn handle_simple_confirm_key(
    code: KeyCode,
    confirm_yes: &mut bool,
    scroll: &mut usize,
    total_items: usize,
    visible_items: usize,
) -> ConfirmAction {
    match code {
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => ConfirmAction::Close,
        KeyCode::Up | KeyCode::Char('k') => {
            *scroll = scroll.saturating_sub(1);
            ConfirmAction::Continue
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let max_scroll = total_items.saturating_sub(visible_items);
            if *scroll < max_scroll {
                *scroll += 1;
            }
            ConfirmAction::Continue
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h') | KeyCode::Char('l') => {
            *confirm_yes = !*confirm_yes;
            ConfirmAction::Continue
        }
        KeyCode::Char('y') | KeyCode::Enter => {
            if code == KeyCode::Enter && !*confirm_yes {
                ConfirmAction::Close
            } else {
                ConfirmAction::Confirm
            }
        }
        _ => ConfirmAction::Continue,
    }
}

pub(super) fn subtree_matches_all_terms(node: &FsNode, terms: &[TextMatcher]) -> bool {
    let mut stack: Vec<&FsNode> = node.children.iter().collect();
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 5_000 {
            return false;
        }
        let path_str = cur.path.to_string_lossy();
        if terms.iter().all(|m| m.matches_ci(&path_str)) {
            return true;
        }
        if cur.is_dir {
            for c in &cur.children {
                stack.push(c);
            }
        }
    }
    false
}

pub(super) fn parse_type_filter(kind: &str) -> Option<TypeFilter> {
    match kind {
        "dir" | "d" | "folder" => Some(TypeFilter::Dir),
        "file" | "f" => Some(TypeFilter::File),
        "cache" | "c" => Some(TypeFilter::Cache),
        "link" | "symlink" | "l" => Some(TypeFilter::Symlink),
        "orphan" | "orphans" => Some(TypeFilter::Orphan),
        "mime" | "mimeapp" | "mimeapps" => Some(TypeFilter::Mime),
        "pkg" | "installed" => Some(TypeFilter::Installed),
        "config" => Some(TypeFilter::Category(ArtifactCategory::Config)),
        "data" => Some(TypeFilter::Category(ArtifactCategory::Data)),
        "sandbox" => Some(TypeFilter::Category(ArtifactCategory::Sandbox)),
        "desktop" => Some(TypeFilter::Category(ArtifactCategory::Desktop)),
        "systemd" => Some(TypeFilter::Category(ArtifactCategory::Systemd)),
        "system" => Some(TypeFilter::Category(ArtifactCategory::System)),
        "dotfile" => Some(TypeFilter::Category(ArtifactCategory::Dotfile)),
        "binary" | "bin" => Some(TypeFilter::Category(ArtifactCategory::Binary)),
        "pacman" | "apt" | "dnf" | "zypper" | "flatpak" | "snap" | "standalone" => {
            Some(TypeFilter::Manager(kind.to_string()))
        }
        _ => None,
    }
}

pub(super) fn parse_size_filter(token_lower: &str) -> Option<(SizeCmp, u64)> {
    let (cmp, rest) = if let Some(r) = token_lower.strip_prefix(">=") {
        (SizeCmp::Ge, r)
    } else if let Some(r) = token_lower.strip_prefix("<=") {
        (SizeCmp::Le, r)
    } else if let Some(r) = token_lower.strip_prefix('>') {
        (SizeCmp::Gt, r)
    } else {
        let r = token_lower.strip_prefix('<')?;
        (SizeCmp::Lt, r)
    };
    let mut num_end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let val: f64 = rest[..num_end].parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let unit = rest[num_end..].trim();
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = val * mult;
    let clamped = if bytes >= u64::MAX as f64 {
        u64::MAX
    } else {
        bytes.round() as u64
    };
    Some((cmp, clamped))
}

pub(super) fn contains_ci(haystack: &str, pat_lower: &str) -> bool {
    if pat_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && pat_lower.is_ascii() {
        let p = pat_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(p.len())
            .any(|w| w.eq_ignore_ascii_case(p))
    } else {
        haystack.to_lowercase().contains(pat_lower)
    }
}

pub(super) fn slash_segments_match_arena(
    raw_lower: &str,
    parent_arena: &[(&str, Option<usize>)],
    dir_slot: Option<usize>,
    leaf_name: &str,
) -> bool {
    let trimmed = raw_lower.trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let (anc_pat, last_pat) = match trimmed.rsplit_once('/') {
        Some((a, l)) => (a, l),
        None => ("", trimmed),
    };
    if !contains_ci(leaf_name, last_pat) {
        return false;
    }
    if anc_pat.is_empty() {
        return true;
    }
    let mut anc_rev = anc_pat.rsplit('/').filter(|s| !s.is_empty());
    let Some(mut needed) = anc_rev.next() else {
        return true;
    };
    let mut cur = dir_slot;
    while let Some(idx) = cur {
        let (seg, parent) = parent_arena[idx];
        if contains_ci(seg, needed) {
            match anc_rev.next() {
                Some(next_pat) => needed = next_pat,
                None => return true,
            }
        }
        cur = parent;
    }
    false
}

pub(super) fn eq_ci(haystack: &str, pat_lower: &str) -> bool {
    if haystack.is_ascii() && pat_lower.is_ascii() {
        haystack.eq_ignore_ascii_case(pat_lower)
    } else {
        haystack.to_lowercase() == pat_lower
    }
}

pub(super) fn starts_with_ci(haystack: &str, pat_lower: &str) -> bool {
    if haystack.is_ascii() && pat_lower.is_ascii() {
        let p = pat_lower.as_bytes();
        haystack.len() >= p.len() && haystack.as_bytes()[..p.len()].eq_ignore_ascii_case(p)
    } else {
        haystack.to_lowercase().starts_with(pat_lower)
    }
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

pub(super) fn glob_matches_ascii(pat: &[u8], txt: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

pub(super) fn glob_matches(pattern_lower: &str, text_lower: &str) -> bool {
    let pat: Vec<char> = pattern_lower.chars().collect();
    let txt: Vec<char> = text_lower.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

pub(super) fn theme_label(theme: ThemeName) -> &'static str {
    match theme {
        ThemeName::Retro => "retro",
        ThemeName::Amber => "amber",
        ThemeName::Cyber => "cyber",
        ThemeName::Plain => "plain",
    }
}

pub(super) fn cycle_option<T: Copy + PartialEq>(order: &[T], current: T, forward: bool) -> T {
    let idx = order.iter().position(|item| *item == current).unwrap_or(0);
    let next = if forward {
        (idx + 1) % order.len()
    } else {
        (idx + order.len() - 1) % order.len()
    };
    order[next]
}

pub(super) fn cycle_theme(theme: ThemeName, forward: bool) -> ThemeName {
    cycle_option(
        &[
            ThemeName::Retro,
            ThemeName::Amber,
            ThemeName::Cyber,
            ThemeName::Plain,
        ],
        theme,
        forward,
    )
}

pub(super) fn graph_mode_label(mode: GraphMode) -> &'static str {
    match mode {
        GraphMode::Both => "Bar+Pct",
        GraphMode::Bar => "Bar",
        GraphMode::Percent => "Percent",
        GraphMode::None => "Off",
    }
}

pub(super) fn cycle_graph_mode(mode: GraphMode, forward: bool) -> GraphMode {
    cycle_option(
        &[
            GraphMode::Both,
            GraphMode::Bar,
            GraphMode::Percent,
            GraphMode::None,
        ],
        mode,
        forward,
    )
}

pub(super) fn collect_cache_fs_nodes(
    node: &FsNode,
    size_mode: SizeMode,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    out: &mut Vec<PathBuf>,
    total: &mut u64,
) {
    collect_cache_fs_nodes_inner(node, size_mode, paths, guard, out, total);
}

pub(super) fn collect_cache_fs_nodes_inner(
    node: &FsNode,
    size_mode: SizeMode,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    out: &mut Vec<PathBuf>,
    total: &mut u64,
) {
    if is_preserved_toolchain_cache(&node.path, paths) {
        return;
    }
    if node.is_dir
        && node.is_cache
        && is_user_cache_dir(&node.path, true, paths)
        && guard.check_deletable(&node.path).is_ok()
    {
        out.push(node.path.clone());
        let sz = match size_mode {
            SizeMode::DiskUsage => node.disk_usage,
            SizeMode::Apparent => node.apparent_size,
        };
        *total = total.saturating_add(sz);
        return;
    }
    for c in &node.children {
        collect_cache_fs_nodes_inner(c, size_mode, paths, guard, out, total);
    }
}

pub(super) fn prune_fs_node(node: &mut FsNode, deleted: &[PathBuf]) {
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
