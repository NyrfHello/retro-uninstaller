use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

use super::exec::{
    binary_exists_in, extract_exec_cmd_and_args, extract_exec_cmd_args_and_chdir,
    extract_flatpak_run_app_id, extract_wrapper_cmds, is_shell_binary,
};
use super::{DesktopMeta, parse_desktop_file};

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
        for (dir, max_depth, reason) in [
            (
                paths.data_dir.join("applications"),
                4,
                "Application .desktop entry",
            ),
            (
                paths.config_dir.join("autostart"),
                1,
                "Autostart .desktop entry",
            ),
        ] {
            if !dir.is_dir() {
                continue;
            }
            for entry in WalkDir::new(&dir)
                .max_depth(max_depth)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                let ft = entry.file_type();
                if !ft.is_file() && !(ft.is_symlink() && entry.path().is_file()) {
                    continue;
                }
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let meta = parse_desktop_file(path);
                index.entries.push(IndexedDesktopEntry {
                    path: path.to_path_buf(),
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

fn check_desktop_cmd(
    raw: &str,
    work_dir: Option<&str>,
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    check_flatpak: bool,
    path: &Path,
    label: &str,
    collector: &mut ScanCollector<'_>,
) -> bool {
    let Some((bin, args, env_chdir)) = extract_exec_cmd_args_and_chdir(raw) else {
        return false;
    };
    let effective_wd = env_chdir.as_deref().or(work_dir);

    let bin_base = Path::new(&bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&bin);

    if bin_base == "flatpak"
        && let Some(app_id) = extract_flatpak_run_app_id(&args)
    {
        if check_flatpak && !installed_ids.contains(&app_id.to_ascii_lowercase()) {
            collector.push(
                ArtifactCategory::Desktop,
                path.to_path_buf(),
                format!("Broken Flatpak .desktop {label} (app '{app_id}' not installed)"),
            );
            return true;
        }
        return false;
    }

    let is_shell_inline = is_shell_binary(&bin)
        && args
            .first()
            .is_some_and(|f| f.starts_with('-') && f.contains('c'));
    let wrapper_cmds = if is_shell_inline {
        extract_wrapper_cmds(raw)
    } else {
        Vec::new()
    };
    if is_shell_inline && !wrapper_cmds.is_empty() {
        for wrapped in &wrapper_cmds {
            if !binary_exists_in(wrapped, effective_wd, paths) {
                collector.push(
                    ArtifactCategory::Desktop,
                    path.to_path_buf(),
                    format!("Broken .desktop {label} (missing '{wrapped}')"),
                );
                return true;
            }
        }
        return false;
    }

    if !binary_exists_in(&bin, effective_wd, paths) {
        collector.push(
            ArtifactCategory::Desktop,
            path.to_path_buf(),
            format!("Broken .desktop {label} (missing '{bin}')"),
        );
        return true;
    }
    false
}

pub(crate) fn scan_broken(
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    check_flatpak: bool,
    collector: &mut ScanCollector<'_>,
) {
    for (dir, max_depth, label) in [
        (paths.data_dir.join("applications"), 4, "launcher"),
        (paths.config_dir.join("autostart"), 1, "autostart entry"),
    ] {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .max_depth(max_depth)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let ft = entry.file_type();
            if !ft.is_file() && !(ft.is_symlink() && entry.path().is_file()) {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(meta) = parse_desktop_file(path) else {
                continue;
            };
            if let Some(ref try_exec) = meta.try_exec
                && check_desktop_cmd(
                    try_exec,
                    meta.work_dir.as_deref(),
                    paths,
                    installed_ids,
                    check_flatpak,
                    path,
                    label,
                    collector,
                )
            {
                continue;
            }
            if let Some(ref exec) = meta.exec {
                let _ = check_desktop_cmd(
                    exec,
                    meta.work_dir.as_deref(),
                    paths,
                    installed_ids,
                    check_flatpak,
                    path,
                    label,
                    collector,
                );
            }
        }
    }
}
