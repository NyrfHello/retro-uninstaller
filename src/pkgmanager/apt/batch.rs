use std::collections::{BTreeSet, HashMap};

use crate::paths::SystemPaths;
use crate::pkgmanager::{
    BatchPkgInfo, CommandRunner, extract_opt_bundle_rel, record_filelist_path,
};

pub(crate) fn list_batch_packages(
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Option<Vec<BatchPkgInfo>> {
    let out = runner
        .run(
            "dpkg-query",
            &[
                "-W",
                "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
            ],
        )
        .ok()?;
    if out.status_code != 0 {
        return None;
    }
    let manual: BTreeSet<String> = if runner.is_available("apt-mark") {
        runner
            .run("apt-mark", &["showmanual"])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| {
                let mut set = BTreeSet::new();
                for line in o.stdout.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    set.insert(trimmed.to_string());
                    if let Some((base, _)) = trimmed.split_once(':')
                        && !base.is_empty()
                    {
                        set.insert(base.to_string());
                    }
                }
                set
            })
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    let mut pkgs: Vec<BatchPkgInfo> = Vec::new();
    let mut idx_by_name: HashMap<String, usize> = HashMap::new();
    for line in out.stdout.lines() {
        let mut cols = line.splitn(3, '\t');
        let Some(status) = cols.next().map(str::trim) else {
            continue;
        };
        if status != "installed" {
            continue;
        }
        let Some(pkg) = cols.next().map(str::trim) else {
            continue;
        };
        if pkg.is_empty() {
            continue;
        }
        let size_bytes = cols
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|kib| kib.saturating_mul(1024))
            .unwrap_or(0);
        let is_explicit = manual.is_empty() || manual.contains(pkg);
        if let Some(&idx) = idx_by_name.get(pkg) {
            pkgs[idx].installed_size_bytes =
                pkgs[idx].installed_size_bytes.saturating_add(size_bytes);
            pkgs[idx].explicit |= is_explicit;
        } else {
            idx_by_name.insert(pkg.to_string(), pkgs.len());
            pkgs.push(BatchPkgInfo {
                manager: "apt",
                name: pkg.to_string(),
                installed_size_bytes: size_bytes,
                explicit: is_explicit,
                extra_identifiers: Vec::new(),
                desktop_stems: Vec::new(),
                opt_paths: Vec::new(),
            });
        }
    }

    if !pkgs.is_empty() {
        let mut extra_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut desktop_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut opt_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];

        // Fast pure-Rust read of installed dpkg .list manifests when present
        let info_dir = paths.system_var.join("lib/dpkg/info");
        let mut loaded_from_info = false;
        if let Ok(entries) = std::fs::read_dir(&info_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("list") {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let pkg_name = stem.split(':').next().unwrap_or(stem);
                if let Some(&idx) = idx_by_name.get(pkg_name)
                    && let Ok(content) = std::fs::read_to_string(&p)
                {
                    loaded_from_info = true;
                    for line in content.lines() {
                        let t = line.trim();
                        record_filelist_path(t, &mut extra_sets[idx], Some(&mut desktop_sets[idx]));
                        if let Some(opt_rel) = extract_opt_bundle_rel(t) {
                            opt_sets[idx].insert(opt_rel);
                        }
                    }
                }
            }
        }

        // Targeted dpkg-query -S fallback when .list manifests are unavailable
        if !loaded_from_info {
            for pattern in [
                "/usr/share/applications/*.desktop",
                "/usr/local/share/applications/*.desktop",
                "/opt/*",
            ] {
                if let Ok(q_out) = runner.run("dpkg-query", &["-S", pattern])
                    && q_out.status_code == 0
                {
                    for line in q_out.stdout.lines() {
                        let Some((pkg_cols, path_part)) = line.split_once(':') else {
                            continue;
                        };
                        let trimmed_path = path_part.trim();
                        for raw_pkg in pkg_cols.split(',') {
                            let pkg_name = raw_pkg.trim().split(':').next().unwrap_or("").trim();
                            if let Some(&idx) = idx_by_name.get(pkg_name) {
                                record_filelist_path(
                                    trimmed_path,
                                    &mut extra_sets[idx],
                                    Some(&mut desktop_sets[idx]),
                                );
                                if let Some(opt_rel) = extract_opt_bundle_rel(trimmed_path) {
                                    opt_sets[idx].insert(opt_rel);
                                }
                            }
                        }
                    }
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
