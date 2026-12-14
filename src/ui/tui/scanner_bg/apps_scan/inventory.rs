use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::paths::SystemPaths;
use crate::pkgmanager::standalone::{StandaloneIndex, normalized_standalone_base};
use crate::pkgmanager::{
    BatchPkgInfo, CommandRunner, PackageManager, apt, expand_installed_aliases, flatpak,
    is_generic_launcher_exec, pacman, rpm_list_batch, snap,
};
use crate::scanner::xdg;

pub(super) struct AppsInventory {
    pub(super) flatpak_apps: Option<Vec<flatpak::FlatpakAppEntry>>,
    pub(super) snap_list: Option<Vec<String>>,
    pub(super) flatpak_ok: bool,
    pub(super) snap_ok: bool,
    pub(super) standalone_index: StandaloneIndex,
    pub(super) owned_opt_roots: BTreeSet<PathBuf>,
    pub(super) known_installed: BTreeSet<String>,
    pub(super) alias_to_pkgs: BTreeMap<String, Vec<(&'static str, String)>>,
    pub(super) batch_by_key: HashMap<(&'static str, String), BatchPkgInfo>,
    pub(super) batch_loaded_mgrs: BTreeSet<&'static str>,
    pub(super) desktop_app_candidates: BTreeSet<(&'static str, String)>,
    pub(super) failed_managers: BTreeSet<&'static str>,
    pub(super) query_groups: BTreeMap<String, Vec<String>>,
    pub(super) bridged_terms: HashMap<(&'static str, String), Vec<String>>,
    pub(super) matched_dir_terms: BTreeMap<String, Vec<String>>,
}

pub(super) fn push_alias_target(
    alias_to_pkgs: &mut BTreeMap<String, Vec<(&'static str, String)>>,
    alias: String,
    mgr_name: &'static str,
    canonical: &str,
) {
    let list = alias_to_pkgs.entry(alias).or_default();
    if !list.iter().any(|(m, id)| *m == mgr_name && id == canonical) {
        list.push((mgr_name, canonical.to_string()));
    }
}

pub(super) fn collect_package_inventory(
    managers: &[Box<dyn PackageManager>],
    paths: &SystemPaths,
    runner: &dyn CommandRunner,
    cancel: &AtomicBool,
) -> Option<AppsInventory> {
    let has_flatpak = managers.iter().any(|m| m.name() == "flatpak");
    let flatpak_apps = if has_flatpak {
        flatpak::try_list_installed_apps(runner)
    } else {
        None
    };
    let flatpak_ok = !has_flatpak || flatpak_apps.is_some();

    let has_snap = managers.iter().any(|m| m.name() == "snap");
    let snap_list = if has_snap {
        snap::try_list_installed_snaps(runner)
    } else {
        None
    };
    let snap_ok = !has_snap || snap_list.is_some();

    let mut inv = AppsInventory {
        flatpak_apps,
        snap_list,
        flatpak_ok,
        snap_ok,
        standalone_index: StandaloneIndex::build(paths),
        owned_opt_roots: BTreeSet::new(),
        known_installed: BTreeSet::new(),
        alias_to_pkgs: BTreeMap::new(),
        batch_by_key: HashMap::new(),
        batch_loaded_mgrs: BTreeSet::new(),
        desktop_app_candidates: BTreeSet::new(),
        failed_managers: BTreeSet::new(),
        query_groups: BTreeMap::new(),
        bridged_terms: HashMap::new(),
        matched_dir_terms: BTreeMap::new(),
    };
    if has_flatpak && inv.flatpak_apps.is_none() {
        inv.failed_managers.insert("flatpak");
    }
    if has_snap && inv.snap_list.is_none() {
        inv.failed_managers.insert("snap");
    }

    let mut mgr_order: Vec<&Box<dyn PackageManager>> = managers
        .iter()
        .filter(|m| m.name() != "standalone")
        .collect();
    for mgr in managers {
        if mgr.name() == "standalone" {
            mgr_order.push(mgr);
        }
    }

    for mgr in mgr_order {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mgr_name = mgr.name();
        if mgr_name == "flatpak" {
            if let Some(ref apps) = inv.flatpak_apps {
                for entry in apps {
                    let id_lower = entry.app_id.to_ascii_lowercase();
                    if id_lower.starts_with('-') {
                        continue;
                    }
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&id_lower, &mut aliases);
                    let name_lower = entry.app_name.trim().to_ascii_lowercase();
                    if !name_lower.is_empty() {
                        aliases.insert(name_lower);
                    }
                    for alias in &aliases {
                        inv.known_installed.insert(alias.clone());
                        push_alias_target(
                            &mut inv.alias_to_pkgs,
                            alias.clone(),
                            "flatpak",
                            &entry.app_id,
                        );
                    }
                    inv.desktop_app_candidates
                        .insert(("flatpak", entry.app_id.clone()));
                    inv.query_groups
                        .entry(id_lower)
                        .or_default()
                        .push(entry.app_id.clone());
                }
            }
            continue;
        }

        if mgr_name == "snap" {
            if let Some(ref snaps) = inv.snap_list {
                for raw in snaps {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.starts_with('-') {
                        continue;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&lower, &mut aliases);
                    for alias in &aliases {
                        inv.known_installed.insert(alias.clone());
                        push_alias_target(&mut inv.alias_to_pkgs, alias.clone(), "snap", trimmed);
                    }
                    inv.desktop_app_candidates
                        .insert(("snap", trimmed.to_string()));
                    let entry = inv.query_groups.entry(lower).or_default();
                    if !entry.iter().any(|s| s == trimmed) {
                        entry.push(trimmed.to_string());
                    }
                }
            }
            continue;
        }

        if mgr_name == "standalone" {
            inv.standalone_index
                .remove_paths_matching(&inv.owned_opt_roots);
            for raw in inv.standalone_index.installed_stems() {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.starts_with('-') {
                    continue;
                }
                let lower = trimmed.to_ascii_lowercase();
                let canonical_target = normalized_standalone_base(trimmed);
                if canonical_target.is_empty() || canonical_target.starts_with('-') {
                    continue;
                }
                let mut aliases = BTreeSet::new();
                expand_installed_aliases(&lower, &mut aliases);
                expand_installed_aliases(&canonical_target, &mut aliases);
                aliases.insert(canonical_target.clone());
                for alias in &aliases {
                    inv.known_installed.insert(alias.clone());
                    push_alias_target(
                        &mut inv.alias_to_pkgs,
                        alias.clone(),
                        "standalone",
                        &canonical_target,
                    );
                }
                let entry = inv
                    .query_groups
                    .entry(canonical_target.clone())
                    .or_default();
                if !entry.contains(&canonical_target) {
                    entry.push(canonical_target);
                }
            }
            continue;
        }

        // Native distro managers: prefer single-command batch metadata, fall back to list_installed_names
        let batch_opt = match mgr_name {
            "pacman" => pacman::list_batch_packages(runner),
            "apt" => apt::list_batch_packages(runner, paths),
            "dnf" | "zypper" => rpm_list_batch(mgr_name, runner),
            _ => None,
        };
        if let Some(batch) = batch_opt {
            inv.batch_loaded_mgrs.insert(mgr_name);
            for info in batch {
                let trimmed = info.name.trim();
                if trimmed.is_empty() || trimmed.starts_with('-') {
                    continue;
                }
                let lower = trimmed.to_ascii_lowercase();
                let mut aliases = BTreeSet::new();
                expand_installed_aliases(&lower, &mut aliases);
                for stem in &info.desktop_stems {
                    let s_lower = stem.to_ascii_lowercase();
                    if !s_lower.is_empty() && !xdg::is_desktop_infra_dir(&s_lower) {
                        expand_installed_aliases(&s_lower, &mut aliases);
                    }
                }
                for extra in &info.extra_identifiers {
                    let e_lower = extra.to_ascii_lowercase();
                    if !e_lower.is_empty()
                        && !xdg::is_desktop_infra_dir(&e_lower)
                        && !is_generic_launcher_exec(&e_lower)
                    {
                        inv.known_installed.insert(e_lower.clone());
                        expand_installed_aliases(&e_lower, &mut inv.known_installed);
                    }
                }
                for opt_rel in &info.opt_paths {
                    inv.owned_opt_roots.insert(paths.system_opt.join(opt_rel));
                }
                for alias in &aliases {
                    inv.known_installed.insert(alias.clone());
                    push_alias_target(&mut inv.alias_to_pkgs, alias.clone(), mgr_name, trimmed);
                }
                if info.explicit
                    && !info.desktop_stems.is_empty()
                    && !xdg::is_desktop_infra_dir(&lower)
                {
                    inv.desktop_app_candidates
                        .insert((mgr_name, info.name.clone()));
                }
                inv.batch_by_key.insert((mgr_name, lower), info);
            }
            continue;
        }

        match mgr.list_installed_names_checked(runner, paths) {
            Some(names) => {
                for raw in names {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.starts_with('-') {
                        continue;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&lower, &mut aliases);
                    for alias in &aliases {
                        inv.known_installed.insert(alias.clone());
                        push_alias_target(&mut inv.alias_to_pkgs, alias.clone(), mgr_name, trimmed);
                    }
                }
            }
            None => {
                inv.failed_managers.insert(mgr_name);
            }
        }
    }

    Some(inv)
}
