use std::collections::{BTreeSet, HashMap};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    BatchPkgInfo, CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd,
    extract_identifiers_from_filelist, extract_opt_bundle_rel, lines_from_cmd, maybe_sudo,
    parse_human_size, record_filelist_path, try_lines_from_cmd,
};
use crate::safety::SafetyGuard;

pub struct PacmanManager;

impl PackageManager for PacmanManager {
    fn name(&self) -> &'static str {
        "pacman"
    }

    fn is_available(&self, runner: &dyn CommandRunner) -> bool {
        runner.is_available("pacman")
    }

    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        if let Some(pkg) = pacman_find_exact(query, runner) {
            return Some(pkg);
        }
        let canonical = try_lines_from_cmd(runner, "pacman", &["-Qq"])?
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(query) && n != query)?;
        pacman_find_exact(&canonical, runner)
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        lines_from_cmd(runner, "pacman", &["-Qq"])
    }

    fn list_installed_names_checked(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<Vec<String>> {
        try_lines_from_cmd(runner, "pacman", &["-Qq"])
    }

    fn list_orphans(&self, runner: &dyn CommandRunner) -> Vec<String> {
        lines_from_cmd(runner, "pacman", &["-Qdtq"])
    }

    fn uninstall(
        &self,
        pkg: &InstalledPackage,
        runner: &dyn CommandRunner,
        _guard: &SafetyGuard,
        dry_run: bool,
    ) -> Result<String> {
        execute_uninstall_cmd(self.name(), &pkg.uninstall_cmd, runner, dry_run)
    }

    fn removal_preview(&self, pkg: &InstalledPackage, runner: &dyn CommandRunner) -> Vec<String> {
        preview_remove(&pkg.canonical_id, runner)
    }
}

fn pacman_find_exact(query: &str, runner: &dyn CommandRunner) -> Option<InstalledPackage> {
    let info = runner.run("pacman", &["-Qi", query]).ok()?;
    if info.status_code != 0 {
        return None;
    }
    let installed_size_bytes = parse_pacman_qi_size(&info.stdout);
    let extra_identifiers = runner
        .run("pacman", &["-Qlq", query])
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| extract_identifiers_from_filelist(&o.stdout))
        .unwrap_or_default();

    Some(InstalledPackage {
        manager: "pacman",
        canonical_id: query.to_string(),
        display_name: query.to_string(),
        extra_identifiers,
        uninstall_cmd: maybe_sudo(&["pacman", "-Rns", "--noconfirm", query], runner),
        standalone_paths: Vec::new(),
        installed_size_bytes,
    })
}

fn parse_pacman_qi_size(stdout: &str) -> u64 {
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim() == "Installed Size"
        {
            return parse_human_size(v);
        }
    }
    0
}

/// Fetches installed package sizes, install reasons, and filelists across all pacman packages
/// in two batch calls (`pacman -Qi` and `pacman -Ql`) instead of per-package subprocesses.
pub(crate) fn list_batch_packages(runner: &dyn CommandRunner) -> Option<Vec<BatchPkgInfo>> {
    let qi = runner.run("pacman", &["-Qi"]).ok()?;
    if qi.status_code != 0 || qi.stdout.trim().is_empty() {
        return None;
    }

    let mut pkgs = Vec::new();
    let mut name_to_idx: HashMap<String, usize> = HashMap::new();
    let mut cur_name: Option<String> = None;
    let mut cur_size = 0u64;
    let mut cur_explicit = false;

    let flush_pkg = |name: Option<String>,
                     size: u64,
                     explicit: bool,
                     pkgs: &mut Vec<BatchPkgInfo>,
                     map: &mut HashMap<String, usize>| {
        if let Some(n) = name
            && !n.is_empty()
        {
            let idx = pkgs.len();
            map.insert(n.clone(), idx);
            pkgs.push(BatchPkgInfo {
                manager: "pacman",
                name: n,
                installed_size_bytes: size,
                explicit,
                extra_identifiers: Vec::new(),
                desktop_stems: Vec::new(),
                opt_paths: Vec::new(),
            });
        }
    };

    for line in qi.stdout.lines() {
        if line.trim().is_empty() {
            flush_pkg(
                cur_name.take(),
                cur_size,
                cur_explicit,
                &mut pkgs,
                &mut name_to_idx,
            );
            cur_size = 0;
            cur_explicit = false;
            continue;
        }
        if !line.starts_with(char::is_whitespace)
            && let Some((k, v)) = line.split_once(':')
        {
            match k.trim() {
                "Name" => cur_name = Some(v.trim().to_string()),
                "Installed Size" => cur_size = parse_human_size(v),
                "Install Reason" => cur_explicit = v.contains("Explicitly installed"),
                _ => {}
            }
        }
    }
    flush_pkg(
        cur_name,
        cur_size,
        cur_explicit,
        &mut pkgs,
        &mut name_to_idx,
    );

    if pkgs.is_empty() {
        return None;
    }

    if let Ok(ql) = runner.run("pacman", &["-Ql"])
        && ql.status_code == 0
    {
        let mut extra_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut desktop_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut opt_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        for line in ql.stdout.lines() {
            if let Some((pkg_name, path_part)) = line.split_once(' ')
                && let Some(&idx) = name_to_idx.get(pkg_name.trim())
            {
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

/// Simulates `pacman -Rs -p <pkg>` to list target and orphan dependencies that would be removed.
pub fn preview_remove(pkg_name: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    lines_from_cmd(runner, "pacman", &["-Rsp", pkg_name])
}

/// Searches installed pacman/AUR packages via `pacman -Qs <query>`.
pub fn search_packages(query: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    let Ok(out) = runner.run("pacman", &["-Qs", query]) else {
        return Vec::new();
    };
    if out.status_code != 0 {
        return Vec::new();
    }
    let mut pkgs = Vec::new();
    for line in out.stdout.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("local/")
            && let Some(name) = rest.split_whitespace().next()
            && !name.is_empty()
        {
            pkgs.push(name.to_string());
        }
    }
    pkgs
}

/// Queries packages listed in `Required By` from `pacman -Qi <pkg>`.
pub fn query_required_by(pkg_name: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    let Ok(info) = runner.run("pacman", &["-Qi", pkg_name]) else {
        return Vec::new();
    };
    if info.status_code != 0 {
        return Vec::new();
    }
    parse_required_by(&info.stdout)
}

fn parse_required_by(stdout: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_field = false;
    for line in stdout.lines() {
        if in_field {
            if line.starts_with(char::is_whitespace) {
                for tok in line.split_whitespace() {
                    if tok != "None" && !out.iter().any(|x| x == tok) {
                        out.push(tok.to_string());
                    }
                }
                continue;
            }
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim() == "Required By"
        {
            in_field = true;
            for tok in v.split_whitespace() {
                if tok != "None" && !out.iter().any(|x| x == tok) {
                    out.push(tok.to_string());
                }
            }
        }
    }
    out
}
