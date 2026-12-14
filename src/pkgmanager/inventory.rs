use std::collections::BTreeSet;
use std::path::Path;

use crate::paths::SystemPaths;

use super::aliases::{expand_installed_aliases, is_generic_launcher_exec};
use super::rpm::rpm_list_batch;
use super::{CommandRunner, apt, detect_available, flatpak, pacman, snap};

#[derive(Debug, Clone, Default)]
pub struct InstalledInventory {
    pub ids: BTreeSet<String>,
    pub failed_managers: BTreeSet<&'static str>,
    pub flatpak_ok: bool,
    pub snap_ok: bool,
}

pub fn collect_installed_inventory(
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> InstalledInventory {
    let mut inv = InstalledInventory {
        ids: BTreeSet::new(),
        failed_managers: BTreeSet::new(),
        flatpak_ok: true,
        snap_ok: true,
    };

    for mgr in detect_available(runner) {
        let name = mgr.name();
        if name == "flatpak" {
            match flatpak::try_list_installed_apps(runner) {
                Some(apps) => {
                    for entry in apps {
                        let id_trimmed = entry.app_id.trim();
                        if !id_trimmed.is_empty() {
                            expand_installed_aliases(
                                &id_trimmed.to_ascii_lowercase(),
                                &mut inv.ids,
                            );
                        }
                        let app_name = entry.app_name.trim();
                        if !app_name.is_empty() {
                            expand_installed_aliases(&app_name.to_ascii_lowercase(), &mut inv.ids);
                        }
                    }
                }
                None => {
                    inv.flatpak_ok = false;
                    inv.failed_managers.insert("flatpak");
                }
            }
            continue;
        }
        if name == "snap" {
            match snap::try_list_installed_snaps(runner) {
                Some(snaps) => {
                    for s in snaps {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                        }
                    }
                }
                None => {
                    inv.snap_ok = false;
                    inv.failed_managers.insert("snap");
                }
            }
            continue;
        }

        let batch_opt = match name {
            "pacman" => pacman::list_batch_packages(runner),
            "apt" => apt::list_batch_packages(runner, paths),
            "dnf" | "zypper" => rpm_list_batch(name, runner),
            _ => None,
        };
        if let Some(batch) = batch_opt {
            for info in batch {
                let trimmed = info.name.trim();
                if !trimmed.is_empty() {
                    expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                }
                for stem in &info.desktop_stems {
                    let s = stem.trim().to_ascii_lowercase();
                    if !s.is_empty() && !is_generic_launcher_exec(&s) {
                        expand_installed_aliases(&s, &mut inv.ids);
                    }
                }
                for extra in &info.extra_identifiers {
                    let e = extra.trim().to_ascii_lowercase();
                    if !e.is_empty() && !is_generic_launcher_exec(&e) {
                        expand_installed_aliases(&e, &mut inv.ids);
                    }
                }
            }
            continue;
        }

        match mgr.list_installed_names_checked(runner, paths) {
            Some(names) => {
                for raw in names {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                    }
                }
            }
            None => {
                inv.failed_managers.insert(name);
            }
        }
    }

    for sys_app in crate::scanner::desktop::list_system_desktop_apps(paths) {
        let active = sys_app.exec_present
            || sys_app
                .flatpak_app_id_lower
                .as_deref()
                .is_some_and(|fp| inv.ids.contains(fp));
        if !active {
            continue;
        }
        expand_installed_aliases(&sys_app.stem_lower, &mut inv.ids);
        if let Some(ref wm) = sys_app.wm_class_lower {
            expand_installed_aliases(wm, &mut inv.ids);
        }
        if let Some(ref exec_bin) = sys_app.exec_bin_lower
            && !is_generic_launcher_exec(exec_bin)
        {
            expand_installed_aliases(exec_bin, &mut inv.ids);
        }
        for wrapped in &sys_app.wrapper_bins_lower {
            if !is_generic_launcher_exec(wrapped) {
                expand_installed_aliases(wrapped, &mut inv.ids);
            }
        }
        if let Some(ref disp) = sys_app.name_lower
            && !is_generic_launcher_exec(disp)
        {
            expand_installed_aliases(disp, &mut inv.ids);
        }
    }

    inv
}

pub fn collect_installed_identifiers(
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> BTreeSet<String> {
    collect_installed_inventory(runner, paths).ids
}

pub fn collect_manager_orphans(runner: &dyn CommandRunner) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for mgr in detect_available(runner) {
        for pkg in mgr.list_orphans(runner) {
            out.push((mgr.name().to_string(), pkg));
        }
    }
    out
}

pub(crate) fn extract_opt_bundle_rel(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("/opt/")?;
    let mut segs = rest.split('/').filter(|s| !s.is_empty());
    let first = segs.next()?;
    if matches!(
        first.to_ascii_lowercase().as_str(),
        "google" | "microsoft" | "jetbrains" | "mozilla"
    ) {
        segs.next().map(|sub| format!("{first}/{sub}"))
    } else {
        Some(first.to_string())
    }
}

pub(crate) fn record_filelist_path(
    trimmed: &str,
    ids: &mut BTreeSet<String>,
    desktop_stems: Option<&mut BTreeSet<String>>,
) {
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return;
    }
    let p = Path::new(trimmed);
    if let Some(ext) = p.extension().and_then(|e| e.to_str())
        && ext == "desktop"
        && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
    {
        ids.insert(stem.to_string());
        if let Some(stems) = desktop_stems
            && (trimmed.starts_with("/usr/share/applications/")
                || trimmed.starts_with("/usr/local/share/applications/"))
        {
            stems.insert(stem.to_string());
        }
    } else if matches!(
        p.parent().and_then(|d| d.to_str()),
        Some("/usr/bin" | "/usr/sbin" | "/usr/games" | "/usr/local/bin" | "/bin" | "/sbin")
    ) && let Some(name) = p.file_name().and_then(|n| n.to_str())
    {
        ids.insert(name.to_string());
    } else if let Some(rest) = trimmed.strip_prefix("/opt/") {
        let mut segs = rest.split('/').filter(|s| !s.is_empty());
        if let (Some(first), second) = (segs.next(), segs.next()) {
            if matches!(
                first.to_ascii_lowercase().as_str(),
                "google" | "microsoft" | "jetbrains" | "mozilla"
            ) {
                if let Some(sub) = second {
                    ids.insert(sub.to_string());
                }
            } else {
                ids.insert(first.to_string());
            }
        }
        if p.parent()
            .and_then(|par| par.file_name())
            .and_then(|n| n.to_str())
            == Some("bin")
            && let Some(exec_name) = p.file_name().and_then(|n| n.to_str())
        {
            ids.insert(exec_name.to_string());
        }
    }
}

pub(crate) fn extract_identifiers_from_filelist(stdout: &str) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for line in stdout.lines() {
        record_filelist_path(line.trim(), &mut ids, None);
    }
    ids.into_iter().collect()
}
