use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::paths::SystemPaths;

mod exec;
mod index;

pub(crate) use exec::{binary_exists, extract_exec_cmd_and_args};
use exec::{binary_exists_in, extract_flatpak_run_app_id, extract_wrapper_cmds, is_shell_binary};
pub(crate) use index::{DesktopIndex, scan_broken, scan_residuals};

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
    pub wrapper_bins_lower: Vec<String>,
    pub flatpak_app_id_lower: Option<String>,
    pub exec_present: bool,
    pub hidden: bool,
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

pub(crate) fn application_desktop_dirs_with_xdg(
    paths: &SystemPaths,
    xdg_data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs = vec![
        paths.system_usr_share.join("applications"),
        paths.data_dir.join("applications"),
        paths
            .system_var
            .join("lib/flatpak/exports/share/applications"),
        paths.data_dir.join("flatpak/exports/share/applications"),
        paths.system_var.join("lib/snapd/desktop/applications"),
        paths.home.join(".nix-profile/share/applications"),
        paths
            .home
            .join(".local/state/nix/profiles/profile/share/applications"),
    ];
    if paths.system_usr_share == Path::new("/usr/share") {
        for sys_dir in [
            "/usr/local/share/applications",
            "/run/current-system/sw/share/applications",
            "/nix/var/nix/profiles/default/share/applications",
        ] {
            let p = PathBuf::from(sys_dir);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if let Some(raw_xdg) = xdg_data_dirs {
        for base in raw_xdg.split(':').map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(base).join("applications");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

fn application_desktop_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    let xdg_env = (paths.system_usr_share == Path::new("/usr/share"))
        .then(|| std::env::var("XDG_DATA_DIRS").ok())
        .flatten();
    application_desktop_dirs_with_xdg(paths, xdg_env.as_deref())
}

/// Collects lowercase `.desktop` file stems (and `<stem>.desktop` / nested `<sub-stem>.desktop` IDs)
/// across all standard app dirs, `$XDG_DATA_DIRS`, and Nix profiles.
pub(crate) fn collect_known_desktop_ids_with_xdg(
    paths: &SystemPaths,
    xdg_data_dirs: Option<&str>,
) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for dir in application_desktop_dirs_with_xdg(paths, xdg_data_dirs) {
        if !dir.is_dir() {
            continue;
        }
        let walk_root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        for entry in WalkDir::new(&walk_root)
            .max_depth(4)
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
            if let Ok(rel) = path.strip_prefix(&walk_root) {
                let parts: Vec<String> = rel
                    .components()
                    .filter_map(|c| c.as_os_str().to_str().map(str::to_ascii_lowercase))
                    .collect();
                if parts.len() > 1 {
                    let dashed = parts.join("-");
                    if let Some(dashed_stem) = dashed.strip_suffix(".desktop") {
                        ids.insert(dashed.clone());
                        ids.insert(dashed_stem.to_string());
                    }
                }
            }
        }
    }
    ids
}

pub(crate) fn collect_known_desktop_ids(paths: &SystemPaths) -> BTreeSet<String> {
    let xdg_env = (paths.system_usr_share == Path::new("/usr/share"))
        .then(|| std::env::var("XDG_DATA_DIRS").ok())
        .flatten();
    collect_known_desktop_ids_with_xdg(paths, xdg_env.as_deref())
}

pub(crate) fn list_system_desktop_apps(paths: &SystemPaths) -> Vec<SystemDesktopApp> {
    let dirs = application_desktop_dirs(paths);
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let walk_root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        for entry in WalkDir::new(&walk_root)
            .max_depth(4)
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
            let hidden = meta.no_display || meta.hidden;
            let raw_target = meta.try_exec.as_deref().or(meta.exec.as_deref());
            let parsed_exec = raw_target.and_then(extract_exec_cmd_and_args);
            let flatpak_app_id_lower = parsed_exec.as_ref().and_then(|(bin, args)| {
                let base = Path::new(bin)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(bin);
                if base == "flatpak" {
                    extract_flatpak_run_app_id(args).map(str::to_ascii_lowercase)
                } else {
                    None
                }
            });
            let is_shell_inline = parsed_exec.as_ref().is_some_and(|(bin, args)| {
                is_shell_binary(bin)
                    && args
                        .first()
                        .is_some_and(|f| f.starts_with('-') && f.contains('c'))
            });
            let exec_bin_lower = if is_shell_inline {
                None
            } else {
                parsed_exec
                    .as_ref()
                    .and_then(|(bin, _)| {
                        Path::new(bin)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_ascii_lowercase)
                    })
                    .filter(|b| !b.is_empty())
            };
            let wrapper_cmds = raw_target.map(extract_wrapper_cmds).unwrap_or_default();
            let wrapper_bins_lower: Vec<String> = wrapper_cmds
                .iter()
                .filter_map(|cmd| {
                    Path::new(cmd)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_ascii_lowercase)
                })
                .filter(|b| !b.is_empty())
                .collect();
            let exec_present = if flatpak_app_id_lower.is_some() {
                false
            } else if is_shell_inline && !wrapper_cmds.is_empty() {
                wrapper_cmds
                    .iter()
                    .any(|cmd| binary_exists_in(cmd, meta.work_dir.as_deref(), paths))
            } else {
                parsed_exec
                    .as_ref()
                    .is_some_and(|(bin, _)| binary_exists_in(bin, meta.work_dir.as_deref(), paths))
            };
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
                wrapper_bins_lower,
                flatpak_app_id_lower,
                exec_present,
                hidden,
            });
        }
    }
    out
}
