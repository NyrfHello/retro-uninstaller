use std::collections::BTreeSet;

use super::inventory::{
    extract_identifiers_from_filelist, extract_opt_bundle_rel, record_filelist_path,
};
use super::runner::{maybe_sudo, try_lines_from_cmd};
use super::{BatchPkgInfo, CommandRunner, InstalledPackage};

fn rpm_find_package_exact(
    manager: &'static str,
    remove_cmd: &[&str],
    query: &str,
    runner: &dyn CommandRunner,
) -> Option<InstalledPackage> {
    let mut installed_size_bytes = 0u64;
    let size_out = runner.run("rpm", &["-q", "--qf", "%{SIZE}\\n", query]).ok();
    if let Some(ref out) = size_out
        && out.status_code == 0
    {
        installed_size_bytes = out
            .stdout
            .lines()
            .filter_map(|s| s.trim().parse::<u64>().ok())
            .fold(0u64, u64::saturating_add);
    } else {
        let info = runner.run("rpm", &["-q", query]).ok()?;
        if info.status_code != 0 {
            return None;
        }
    }
    let extra_identifiers = runner
        .run("rpm", &["-ql", query])
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| extract_identifiers_from_filelist(&o.stdout))
        .unwrap_or_default();

    let mut args: Vec<&str> = remove_cmd.to_vec();
    args.push(query);
    Some(InstalledPackage {
        manager,
        canonical_id: query.to_string(),
        display_name: query.to_string(),
        extra_identifiers,
        uninstall_cmd: maybe_sudo(&args, runner),
        standalone_paths: Vec::new(),
        installed_size_bytes,
    })
}

pub(crate) fn rpm_find_package(
    manager: &'static str,
    remove_cmd: &[&str],
    query: &str,
    runner: &dyn CommandRunner,
) -> Option<InstalledPackage> {
    if let Some(pkg) = rpm_find_package_exact(manager, remove_cmd, query, runner) {
        return Some(pkg);
    }
    let canonical = rpm_try_list_installed(runner)?
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(query) && n != query)?;
    rpm_find_package_exact(manager, remove_cmd, &canonical, runner)
}

pub(crate) fn rpm_try_list_installed(runner: &dyn CommandRunner) -> Option<Vec<String>> {
    try_lines_from_cmd(runner, "rpm", &["-qa", "--qf", "%{NAME}\\n"])
}

pub(crate) fn rpm_list_installed(runner: &dyn CommandRunner) -> Vec<String> {
    rpm_try_list_installed(runner).unwrap_or_default()
}

pub(crate) fn rpm_list_batch(
    manager: &'static str,
    runner: &dyn CommandRunner,
) -> Option<Vec<BatchPkgInfo>> {
    let out = runner
        .run("rpm", &["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"])
        .ok()?;
    if out.status_code != 0 {
        return None;
    }
    let mut name_to_idx: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut pkgs: Vec<BatchPkgInfo> = Vec::new();
    for line in out.stdout.lines() {
        let Some((name, size_s)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let size_bytes = size_s.trim().parse::<u64>().unwrap_or(0);
        if let Some(&idx) = name_to_idx.get(name) {
            pkgs[idx].installed_size_bytes =
                pkgs[idx].installed_size_bytes.saturating_add(size_bytes);
        } else {
            name_to_idx.insert(name.to_string(), pkgs.len());
            pkgs.push(BatchPkgInfo {
                manager,
                name: name.to_string(),
                installed_size_bytes: size_bytes,
                explicit: true,
                extra_identifiers: Vec::new(),
                desktop_stems: Vec::new(),
                opt_paths: Vec::new(),
            });
        }
    }
    if pkgs.is_empty() {
        return None;
    }

    if let Ok(files_out) = runner.run("rpm", &["-qa", "--qf", "[%{=NAME}\\t%{FILENAMES}\\n]"])
        && files_out.status_code == 0
    {
        let mut extra_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut desktop_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut opt_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        for line in files_out.stdout.lines() {
            let Some((pkg_name, path_part)) = line.split_once('\t') else {
                continue;
            };
            if let Some(&idx) = name_to_idx.get(pkg_name.trim()) {
                let p_trimmed = path_part.trim();
                record_filelist_path(
                    p_trimmed,
                    &mut extra_sets[idx],
                    Some(&mut desktop_sets[idx]),
                );
                if let Some(opt_rel) = extract_opt_bundle_rel(p_trimmed) {
                    opt_sets[idx].insert(opt_rel);
                }
            }
        }
        for (idx, pkg) in pkgs.iter_mut().enumerate() {
            pkg.extra_identifiers = std::mem::take(&mut extra_sets[idx]).into_iter().collect();
            pkg.desktop_stems = std::mem::take(&mut desktop_sets[idx]).into_iter().collect();
            pkg.opt_paths = std::mem::take(&mut opt_sets[idx]).into_iter().collect();
        }
    }

    Some(pkgs)
}
