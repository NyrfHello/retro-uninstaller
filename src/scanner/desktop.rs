use std::collections::BTreeSet;
use std::path::Path;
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
                _ => {}
            }
        }
    }
    Some(meta)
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
    if tokens.first().map(String::as_str) == Some("env") {
        idx += 1;
        while idx < tokens.len() && (tokens[idx].contains('=') || tokens[idx].starts_with('-')) {
            idx += 1;
        }
    }
    let bin = tokens.get(idx)?.clone();
    if bin.is_empty() {
        return None;
    }
    Some((bin, tokens[idx + 1..].to_vec()))
}

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let mut icon_names = Vec::new();
    scan_desktop_dir(
        &paths.data_dir.join("applications"),
        query,
        &mut icon_names,
        "Application .desktop entry",
        collector,
    );
    scan_desktop_dir(
        &paths.config_dir.join("autostart"),
        query,
        &mut icon_names,
        "Autostart .desktop entry",
        collector,
    );

    let icons_dir = paths.data_dir.join("icons");
    if icons_dir.is_dir() {
        for entry in WalkDir::new(&icons_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let stem = entry
                .path()
                .file_stem()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if query.matches_name(&stem) || icon_names.iter().any(|ic| ic == &stem) {
                collector.push(
                    ArtifactCategory::Desktop,
                    entry.path().to_path_buf(),
                    "Application icon asset",
                );
            }
        }
    }
}

fn scan_desktop_dir(
    dir: &Path,
    query: &ScanQuery,
    icon_names: &mut Vec<String>,
    reason: &str,
    collector: &mut ScanCollector<'_>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let mut matched = query.matches_name(&file_name);

        let meta = parse_desktop_file(&path);
        if let Some(ref m) = meta {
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

        if matched {
            collector.push(ArtifactCategory::Desktop, path, reason);
        }
    }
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
                && let Some(app_id) = args
                    .iter()
                    .skip_while(|t| *t != "run")
                    .nth(1)
                    .filter(|t| !t.starts_with('-'))
            {
                if !installed_ids.contains(&app_id.to_ascii_lowercase()) {
                    collector.push(
                        ArtifactCategory::Desktop,
                        path,
                        format!(
                            "Broken Flatpak .desktop {label} (app '{}' not installed)",
                            crate::scanner::reverse::sanitize_terminal_text(app_id)
                        ),
                    );
                }
                continue;
            }

            if !binary_exists(&bin, paths) {
                collector.push(
                    ArtifactCategory::Desktop,
                    path,
                    format!(
                        "Broken .desktop {label} (missing '{}')",
                        crate::scanner::reverse::sanitize_terminal_text(&bin)
                    ),
                );
            }
        }
    }
}

fn binary_exists(bin: &str, paths: &SystemPaths) -> bool {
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
