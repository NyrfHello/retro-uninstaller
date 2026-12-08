use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

#[derive(Debug, Default)]
pub(crate) struct DesktopMeta {
    pub(crate) name: Option<String>,
    pub(crate) exec: Option<String>,
    pub(crate) try_exec: Option<String>,
    pub(crate) work_dir: Option<String>,
    pub(crate) wm_class: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) no_display: bool,
    pub(crate) hidden: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SystemDesktopApp {
    pub stem_lower: String,
    pub name_lower: Option<String>,
    pub wm_class_lower: Option<String>,
    pub exec_bin_lower: Option<String>,
}

pub(crate) fn parse_desktop_file(path: &Path) -> Option<DesktopMeta> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut meta = DesktopMeta::default();
    let mut in_main_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_main_section = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let val = v.trim().to_string();
            match k.trim() {
                "Name" => meta.name = Some(val),
                "Exec" => meta.exec = Some(val),
                "TryExec" => meta.try_exec = Some(val),
                "Path" => meta.work_dir = Some(val),
                "StartupWMClass" => meta.wm_class = Some(val),
                "Icon" => meta.icon = Some(val),
                "NoDisplay" => meta.no_display = val.eq_ignore_ascii_case("true"),
                "Hidden" => meta.hidden = val.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    Some(meta)
}

fn application_desktop_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    let mut dirs = vec![
        paths.system_usr_share.join("applications"),
        paths.data_dir.join("applications"),
        paths
            .system_var
            .join("lib/flatpak/exports/share/applications"),
        paths.data_dir.join("flatpak/exports/share/applications"),
        paths.system_var.join("lib/snapd/desktop/applications"),
    ];
    if paths.system_usr_share == Path::new("/usr/share") {
        dirs.push(PathBuf::from("/usr/local/share/applications"));
    }
    dirs
}

/// Collects lowercase `.desktop` file stems (and `<stem>.desktop` IDs) across all standard app dirs,
/// including `NoDisplay=true` / `Hidden=true` entries used as MIME handlers.
pub(crate) fn collect_known_desktop_ids(paths: &SystemPaths) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for dir in application_desktop_dirs(paths) {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .max_depth(2)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() && !entry.file_type().is_symlink() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
            {
                ids.insert(format!("{stem}.desktop"));
                ids.insert(stem);
            }
        }
    }
    ids
}

pub(crate) fn list_system_desktop_apps(paths: &SystemPaths) -> Vec<SystemDesktopApp> {
    let dirs = application_desktop_dirs(paths);
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .max_depth(2)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
            else {
                continue;
            };
            let Some(meta) = parse_desktop_file(path) else {
                continue;
            };
            if meta.no_display || meta.hidden {
                continue;
            }
            let exec_bin_lower = meta
                .exec
                .as_deref()
                .and_then(extract_exec_cmd_and_args)
                .and_then(|(bin, _)| {
                    Path::new(&bin)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_ascii_lowercase)
                })
                .filter(|b| !b.is_empty());
            out.push(SystemDesktopApp {
                stem_lower: stem,
                name_lower: meta
                    .name
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty()),
                wm_class_lower: meta
                    .wm_class
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty()),
                exec_bin_lower,
            });
        }
    }
    out
}

pub(crate) fn parse_exec_args(raw_exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in raw_exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

pub(crate) fn extract_exec_cmd_and_args(raw_exec: &str) -> Option<(String, Vec<String>)> {
    let tokens = parse_exec_args(raw_exec);
    let mut idx = 0usize;
    if tokens.first().is_some_and(|t| {
        t == "env" || Path::new(t).file_name().and_then(|n| n.to_str()) == Some("env")
    }) {
        idx += 1;
        while idx < tokens.len() {
            let tok = &tokens[idx];
            if tok == "-u" || tok == "--unset" {
                idx += 2;
                continue;
            }
            if tok.contains('=') || tok.starts_with('-') {
                idx += 1;
                continue;
            }
            break;
        }
    }
    let bin = tokens.get(idx)?.clone();
    if bin.is_empty() {
        return None;
    }
    Some((bin, tokens[idx + 1..].to_vec()))
}

fn extract_flatpak_run_app_id(args: &[String]) -> Option<&str> {
    const VALUE_FLAGS: &[&str] = &[
        "--branch",
        "--arch",
        "--command",
        "--commit",
        "--runtime",
        "--runtime-version",
        "--env",
        "--filesystem",
        "--share",
        "--unshare",
        "--socket",
        "--nosocket",
        "--device",
        "--own-name",
        "--talk-name",
        "--system-own-name",
        "--system-talk-name",
        "--persist",
        "--parent-pid",
        "--installation",
    ];
    let run_pos = args.iter().position(|t| t == "run")?;
    let mut i = run_pos + 1;
    while i < args.len() {
        let tok = args[i].as_str();
        if tok == "--" {
            return args
                .get(i + 1)
                .map(String::as_str)
                .filter(|s| !s.starts_with("@@"));
        }
        if tok.starts_with('-') {
            if !tok.contains('=') && VALUE_FLAGS.contains(&tok) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if tok.starts_with("@@") {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

struct IndexedDesktopEntry {
    path: PathBuf,
    file_name: String,
    meta: Option<DesktopMeta>,
    reason: &'static str,
}

#[derive(Default)]
pub(crate) struct DesktopIndex {
    entries: Vec<IndexedDesktopEntry>,
    icons: Vec<(PathBuf, String)>,
}

impl DesktopIndex {
    pub(crate) fn build(paths: &SystemPaths, cancel: &AtomicBool) -> Self {
        let mut index = Self::default();
        for (dir, reason) in [
            (
                paths.data_dir.join("applications"),
                "Application .desktop entry",
            ),
            (
                paths.config_dir.join("autostart"),
                "Autostart .desktop entry",
            ),
        ] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let meta = parse_desktop_file(&path);
                index.entries.push(IndexedDesktopEntry {
                    path,
                    file_name,
                    meta,
                    reason,
                });
            }
        }

        let icons_dir = paths.data_dir.join("icons");
        if icons_dir.is_dir() {
            for entry in WalkDir::new(&icons_dir)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                if !entry.file_type().is_file() {
                    continue;
                }
                let stem = entry
                    .path()
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                index.icons.push((entry.path().to_path_buf(), stem));
            }
        }
        index
    }

    pub(crate) fn scan(&self, query: &ScanQuery, collector: &mut ScanCollector<'_>) {
        let mut icon_names = Vec::new();
        for entry in &self.entries {
            if match_desktop_entry(
                &entry.file_name,
                entry.meta.as_ref(),
                query,
                &mut icon_names,
            )
            .is_some()
            {
                collector.push(ArtifactCategory::Desktop, entry.path.clone(), entry.reason);
            }
        }
        for (icon_path, stem) in &self.icons {
            if query.matches_name(stem) || icon_names.iter().any(|ic| ic == stem) {
                collector.push(
                    ArtifactCategory::Desktop,
                    icon_path.clone(),
                    "Application icon asset",
                );
            }
        }
    }
}

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let cancel = AtomicBool::new(false);
    DesktopIndex::build(paths, &cancel).scan(query, collector);
}

fn match_desktop_entry(
    file_name: &str,
    meta: Option<&DesktopMeta>,
    query: &ScanQuery,
    icon_names: &mut Vec<String>,
) -> Option<()> {
    let mut matched = query.matches_name(file_name);

    if let Some(m) = meta {
        if !matched
            && let Some(ref name) = m.name
            && query.matches_name(name)
        {
            matched = true;
        }
        if !matched
            && let Some(ref wm) = m.wm_class
            && query.matches_name(wm)
        {
            matched = true;
        }
        if !matched
            && let Some(ref exec) = m.exec
            && let Some((bin, _)) = extract_exec_cmd_and_args(exec)
        {
            let bin_name = Path::new(&bin)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&bin);
            if query.matches_name(bin_name) {
                matched = true;
            }
        }
        if matched && let Some(ref icon) = m.icon {
            icon_names.push(icon.to_ascii_lowercase());
        }
    }

    matched.then_some(())
}

pub(crate) fn scan_broken(
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    collector: &mut ScanCollector<'_>,
) {
    for (dir, label) in [
        (paths.data_dir.join("applications"), "launcher"),
        (paths.config_dir.join("autostart"), "autostart entry"),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(meta) = parse_desktop_file(&path) else {
                continue;
            };
            let target = meta.try_exec.as_deref().or(meta.exec.as_deref());
            let Some(raw) = target else { continue };
            let Some((bin, args)) = extract_exec_cmd_and_args(raw) else {
                continue;
            };

            let bin_base = Path::new(&bin)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&bin);

            if bin_base == "flatpak"
                && let Some(app_id) = extract_flatpak_run_app_id(&args)
            {
                if !installed_ids.contains(&app_id.to_ascii_lowercase()) {
                    collector.push(
                        ArtifactCategory::Desktop,
                        path,
                        format!("Broken Flatpak .desktop {label} (app '{app_id}' not installed)"),
                    );
                }
                continue;
            }

            if !binary_exists(&bin, paths) {
                collector.push(
                    ArtifactCategory::Desktop,
                    path,
                    format!("Broken .desktop {label} (missing '{bin}')"),
                );
            }
        }
    }
}

pub(crate) fn binary_exists(bin: &str, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.exists();
    }
    let local_bin = paths.home.join(".local/bin");
    paths
        .path_dirs
        .iter()
        .chain(std::iter::once(&local_bin))
        .any(|dir| dir.join(bin).exists())
}
