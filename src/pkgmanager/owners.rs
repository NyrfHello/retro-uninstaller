use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::paths::SystemPaths;

use super::{CommandRunner, PackageManager, flatpak, snap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathOwner {
    pub manager: &'static str,
    pub package: String,
    pub via_path: Option<PathBuf>,
}

/// Returns `true` when querying OS package ownership is meaningful (outside `$HOME`,
/// a symlink targeting a path outside `$HOME`, or inside `~/.var/app` or `~/snap`).
pub fn should_query_system_owner(path: &Path, paths: &SystemPaths) -> bool {
    let var_app = paths.home.join(".var/app");
    let snap_home = paths.home.join("snap");
    path.starts_with(&var_app)
        || path.starts_with(&snap_home)
        || !system_owner_candidates(path, paths).is_empty()
}

fn system_owner_candidates(path: &Path, paths: &SystemPaths) -> Vec<(PathBuf, Option<PathBuf>)> {
    let resolved_home = std::fs::canonicalize(&paths.home).unwrap_or_else(|_| paths.home.clone());
    let is_home_path = |p: &Path| p.starts_with(&paths.home) || p.starts_with(&resolved_home);
    let is_symlink = std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    let mut candidates = Vec::new();
    if !is_home_path(path) {
        candidates.push((path.to_path_buf(), None));
    }
    if is_symlink
        && let Ok(canon) = std::fs::canonicalize(path)
        && canon != path
        && !is_home_path(&canon)
    {
        candidates.push((canon.clone(), Some(canon)));
    }
    candidates
}

/// Finds reverse package ownership for `path` using `pacman -Qo`, `dpkg -S`, `rpm -qf`,
/// or Flatpak `~/.var/app/<app-id>`. Symlinks under `$HOME` follow their canonical target
/// outside `$HOME`.
pub fn find_path_owners(
    path: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Vec<PathOwner> {
    let mut owners = Vec::new();
    let mut seen: BTreeSet<(&'static str, String)> = BTreeSet::new();

    if let Some(owner) = find_flatpak_app_owner(path, runner, paths)
        && seen.insert((owner.manager, owner.package.clone()))
    {
        owners.push(owner);
    }

    if let Some(owner) = find_snap_owner(path, runner, paths)
        && seen.insert((owner.manager, owner.package.clone()))
    {
        owners.push(owner);
    }

    for (cand, via_path) in system_owner_candidates(path, paths) {
        let Some(cand_str) = cand.to_str() else {
            continue;
        };
        collect_native_owners(
            cand_str,
            via_path.as_deref(),
            runner,
            &mut seen,
            &mut owners,
        );
    }

    owners
}

fn find_flatpak_app_owner(
    path: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Option<PathOwner> {
    let var_app = paths.home.join(".var/app");
    let rel = path.strip_prefix(&var_app).ok()?;
    let app_id = rel.components().next()?.as_os_str().to_str()?;
    if app_id.is_empty() || !runner.is_available("flatpak") {
        return None;
    }
    let pkg = flatpak::FlatpakManager.find_package(app_id, runner, paths)?;
    if pkg.canonical_id != app_id {
        return None;
    }
    Some(PathOwner {
        manager: "flatpak",
        package: pkg.canonical_id,
        via_path: None,
    })
}

fn find_snap_owner(
    path: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Option<PathOwner> {
    if !runner.is_available("snap") {
        return None;
    }
    let snap_roots = [
        paths.home.join("snap"),
        PathBuf::from("/snap"),
        PathBuf::from("/var/lib/snapd/snap"),
    ];
    for root in &snap_roots {
        if let Ok(rel) = path.strip_prefix(root)
            && let Some(comp) = rel.components().next()
            && let Some(snap_name) = comp.as_os_str().to_str()
            && !snap_name.is_empty()
            && !matches!(snap_name, "bin" | "README")
        {
            let pkg = snap::SnapManager.find_package(snap_name, runner, paths)?;
            return Some(PathOwner {
                manager: "snap",
                package: pkg.canonical_id,
                via_path: None,
            });
        }
    }
    None
}

fn push_owner(
    manager: &'static str,
    package: String,
    via_path: Option<&Path>,
    seen: &mut BTreeSet<(&'static str, String)>,
    out: &mut Vec<PathOwner>,
) {
    let trimmed = package.trim();
    if trimmed.is_empty() {
        return;
    }
    if seen.insert((manager, trimmed.to_string())) {
        out.push(PathOwner {
            manager,
            package: trimmed.to_string(),
            via_path: via_path.map(Path::to_path_buf),
        });
    }
}

fn collect_native_owners(
    path_str: &str,
    via_path: Option<&Path>,
    runner: &dyn CommandRunner,
    seen: &mut BTreeSet<(&'static str, String)>,
    out: &mut Vec<PathOwner>,
) {
    if runner.is_available("pacman")
        && let Ok(res) = runner.run("pacman", &["-Qo", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            if let Some((_, rhs)) = line.split_once(" is owned by ")
                && let Some(pkg) = rhs.split_whitespace().next()
            {
                push_owner("pacman", pkg.to_string(), via_path, seen, out);
            }
        }
    }

    let dpkg_bin = if runner.is_available("dpkg") {
        Some("dpkg")
    } else if runner.is_available("dpkg-query") {
        Some("dpkg-query")
    } else {
        None
    };
    if let Some(bin) = dpkg_bin
        && let Ok(res) = runner.run(bin, &["-S", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with("diversion by ")
                || trimmed.starts_with("local diversion ")
            {
                continue;
            }
            if let Some((lhs, _)) = trimmed.split_once(": ") {
                for pkg in lhs.split(',') {
                    push_owner("dpkg", pkg.to_string(), via_path, seen, out);
                }
            }
        }
    }

    if runner.is_available("rpm")
        && let Ok(res) = runner.run("rpm", &["-qf", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.contains("is not owned by any package") {
                push_owner("rpm", trimmed.to_string(), via_path, seen, out);
            }
        }
    }
}
