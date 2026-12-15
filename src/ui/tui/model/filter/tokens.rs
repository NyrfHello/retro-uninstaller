use crate::scanner::ArtifactCategory;
use crate::ui::tui::scanner_bg::FsNode;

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
        "pacman" | "apt" | "dnf" | "zypper" | "flatpak" | "snap" | "standalone" | "aur" | "pip"
        | "pipx" | "cargo" | "npm" | "appimage" => Some(TypeFilter::Manager(kind.to_string())),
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

fn glob_matches_ascii(pat: &[u8], txt: &[u8]) -> bool {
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

fn glob_matches(pattern_lower: &str, text_lower: &str) -> bool {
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
