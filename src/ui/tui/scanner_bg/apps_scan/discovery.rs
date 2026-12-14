use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    collapse_alnum, expand_installed_aliases, is_generic_launcher_exec, reverse_dns_app_token,
};
use crate::scanner::{desktop, xdg};

use super::inventory::{AppsInventory, push_alias_target};

/// Bridge system .desktop metadata (Name / StartupWMClass / Exec) to installed packages
/// and seed untouched GUI apps into `query_groups` so heavy desktop apps appear even at 0 residuals.
pub(super) fn bridge_desktop_apps(
    inv: &mut AppsInventory,
    paths: &SystemPaths,
    cancel: &AtomicBool,
) -> bool {
    for sys_app in desktop::list_system_desktop_apps(paths) {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let active_desktop = sys_app.exec_present
            || sys_app
                .flatpak_app_id_lower
                .as_deref()
                .is_some_and(|fp| inv.known_installed.contains(fp));
        let exec_cand = sys_app
            .exec_bin_lower
            .as_deref()
            .filter(|b| !is_generic_launcher_exec(b));
        let name_cand = sys_app
            .name_lower
            .as_deref()
            .filter(|n| !is_generic_launcher_exec(n));
        if active_desktop {
            expand_installed_aliases(&sys_app.stem_lower, &mut inv.known_installed);
            if let Some(ref wm) = sys_app.wm_class_lower {
                expand_installed_aliases(wm, &mut inv.known_installed);
            }
            if let Some(ec) = exec_cand {
                expand_installed_aliases(ec, &mut inv.known_installed);
            }
            for wb in &sys_app.wrapper_bins_lower {
                if !is_generic_launcher_exec(wb) {
                    expand_installed_aliases(wb, &mut inv.known_installed);
                }
            }
            if let Some(nc) = name_cand {
                expand_installed_aliases(nc, &mut inv.known_installed);
            }
        }
        let mut matched_pkgs: Vec<(&'static str, String)> = Vec::new();
        for cand in [Some(sys_app.stem_lower.as_str()), exec_cand, name_cand]
            .into_iter()
            .flatten()
            .chain(
                sys_app
                    .wrapper_bins_lower
                    .iter()
                    .map(String::as_str)
                    .filter(|b| !is_generic_launcher_exec(b)),
            )
        {
            if let Some(hits) = inv.alias_to_pkgs.get(cand) {
                for hit in hits {
                    if !matched_pkgs.contains(hit) {
                        matched_pkgs.push(hit.clone());
                    }
                }
            }
        }
        for (mgr_name, pkg_id) in matched_pkgs {
            let pkg_lower = pkg_id.to_ascii_lowercase();
            if xdg::is_desktop_infra_dir(&pkg_lower) || is_generic_launcher_exec(&pkg_lower) {
                continue;
            }
            let is_explicit = inv
                .batch_by_key
                .get(&(mgr_name, pkg_lower.clone()))
                .is_none_or(|b| b.explicit);
            if is_explicit && !sys_app.hidden {
                inv.desktop_app_candidates
                    .insert((mgr_name, pkg_id.clone()));
            }
            for bridge in [
                Some(sys_app.stem_lower.as_str()),
                sys_app.wm_class_lower.as_deref(),
                name_cand,
                exec_cand,
            ]
            .into_iter()
            .flatten()
            .chain(
                sys_app
                    .wrapper_bins_lower
                    .iter()
                    .map(String::as_str)
                    .filter(|b| !is_generic_launcher_exec(b)),
            ) {
                if bridge.len() >= 2
                    && !xdg::is_desktop_infra_dir(bridge)
                    && !is_generic_launcher_exec(bridge)
                {
                    inv.known_installed.insert(bridge.to_string());
                    push_alias_target(
                        &mut inv.alias_to_pkgs,
                        bridge.to_string(),
                        mgr_name,
                        &pkg_id,
                    );
                    let list = inv
                        .bridged_terms
                        .entry((mgr_name, pkg_lower.clone()))
                        .or_default();
                    if !list.iter().any(|x| x == bridge) {
                        list.push(bridge.to_string());
                    }
                }
            }
        }
    }

    for (mgr_name, pkg_id) in &inv.desktop_app_candidates {
        if matches!(*mgr_name, "flatpak" | "snap" | "standalone") {
            continue;
        }
        let lower = pkg_id.to_ascii_lowercase();
        let group = inv.query_groups.entry(lower).or_default();
        if !group.contains(pkg_id) {
            group.push(pkg_id.clone());
        }
    }
    true
}

/// Match on-disk XDG, sandbox, state, and configured custom_scan_dirs (plus $HOME dotfiles when deep).
pub(super) fn discover_dir_candidates(
    inv: &mut AppsInventory,
    paths: &SystemPaths,
    config: &Config,
    deep: bool,
    cancel: &AtomicBool,
) -> bool {
    let mut scan_roots = vec![
        paths.config_dir.clone(),
        paths.data_dir.clone(),
        paths.cache_dir.clone(),
        paths.state_dir.clone(),
        paths.home.join(".var/app"),
        paths.home.join("snap"),
    ];
    for raw_dir in &config.paths.custom_scan_dirs {
        let expanded = paths.expand_tilde(raw_dir);
        if !scan_roots.contains(&expanded) {
            scan_roots.push(expanded);
        }
    }

    let record_dir_match = |inv: &mut AppsInventory, dir: &Path, lower: String| {
        if lower.is_empty() || lower.starts_with('-') || xdg::is_desktop_infra_dir(&lower) {
            return;
        }
        let snap_base = if dir.ends_with("snap") {
            lower
                .rsplit_once('_')
                .and_then(|(base, inst)| (!base.is_empty() && !inst.is_empty()).then_some(base))
        } else {
            None
        };
        let has_direct = inv.alias_to_pkgs.contains_key(&lower);
        let companion_stem = xdg::strip_companion_dir_suffix(&lower);
        let collapsed = collapse_alnum(&lower);
        let companion_collapsed = companion_stem.and_then(collapse_alnum);
        let lookup_key = reverse_dns_app_token(&lower)
            .filter(|tok| !has_direct && inv.alias_to_pkgs.contains_key(*tok))
            .or_else(|| {
                snap_base.filter(|base| !has_direct && inv.alias_to_pkgs.contains_key(*base))
            })
            .or_else(|| {
                companion_stem.filter(|stem| !has_direct && inv.alias_to_pkgs.contains_key(*stem))
            })
            .or_else(|| {
                collapsed
                    .as_deref()
                    .filter(|c| !has_direct && inv.alias_to_pkgs.contains_key(*c))
            })
            .or_else(|| {
                companion_collapsed
                    .as_deref()
                    .filter(|c| !has_direct && inv.alias_to_pkgs.contains_key(*c))
            })
            .unwrap_or(lower.as_str());
        if let Some(pkg_targets) = inv.alias_to_pkgs.get(lookup_key) {
            let group_key = if pkg_targets.iter().all(|(m, _)| *m == "flatpak")
                && let Some((_, fp_id)) = pkg_targets.first()
            {
                fp_id.to_ascii_lowercase()
            } else {
                lookup_key.to_string()
            };
            let group = inv.query_groups.entry(group_key.clone()).or_default();
            for (_, target_id) in pkg_targets {
                if !group.contains(target_id) {
                    group.push(target_id.clone());
                }
            }
            let extra_terms = inv.matched_dir_terms.entry(group_key).or_default();
            if !extra_terms.contains(&lower) {
                extra_terms.push(lower);
            }
        }
    };

    for dir in &scan_roots {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                record_dir_match(inv, dir, lower);
            }
        }
    }
    if deep
        && !cancel.load(Ordering::Relaxed)
        && let Ok(entries) = std::fs::read_dir(&paths.home)
    {
        for entry in entries.flatten() {
            let raw = entry.file_name().to_string_lossy().into_owned();
            let raw_lower = raw.to_ascii_lowercase();
            if !raw_lower.starts_with('.') || xdg::is_protected_home_dotfile(&raw_lower) {
                continue;
            }
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let stripped = raw_lower.trim_start_matches('.').to_string();
            record_dir_match(inv, &paths.home, stripped);
        }
    }

    !cancel.load(Ordering::Relaxed)
}
