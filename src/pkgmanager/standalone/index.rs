use std::path::{Path, PathBuf};

use crate::paths::SystemPaths;
use crate::pkgmanager::InstalledPackage;

use super::names::{
    is_executable_binary, matches_standalone_name, normalized_standalone_base,
    normalized_standalone_stems,
};

const OPT_VENDOR_NAMESPACES: &[&str] = &["google", "microsoft", "jetbrains", "mozilla"];

fn is_container_dir(path: &Path, check_vendor_name: bool) -> bool {
    if check_vendor_name
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
        && OPT_VENDOR_NAMESPACES
            .iter()
            .any(|v| v.eq_ignore_ascii_case(name))
    {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    let mut saw_child = false;
    for entry in entries.flatten() {
        saw_child = true;
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let fname = entry.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            if matches!(
                fname.to_ascii_lowercase().as_str(),
                "bin" | "lib" | "lib64" | "share" | "resources" | "usr" | "etc"
            ) {
                return false;
            }
            continue;
        }
        if fname.to_ascii_lowercase().ends_with(".appimage") {
            continue;
        }
        return false;
    }
    saw_child
}

fn is_standalone_candidate(path: &Path, dir_allows_bundle_dir: bool) -> bool {
    let Ok(link_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if link_meta.file_type().is_symlink() {
        return std::fs::metadata(path).is_ok_and(|m| m.is_file());
    }
    if link_meta.is_dir() {
        return dir_allows_bundle_dir;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
    {
        return link_meta.is_file();
    }
    is_executable_binary(path)
}

#[derive(Default)]
pub(crate) struct StandaloneIndex {
    candidates: Vec<(String, PathBuf)>,
    all_names: Vec<String>,
}

pub(super) fn is_system_non_standalone_exec(bin_path: &Path, paths: &SystemPaths) -> bool {
    let check_prefix = |p: &Path| {
        p.starts_with("/usr/")
            || p.starts_with("/bin/")
            || p.starts_with("/sbin/")
            || p.starts_with("/lib/")
            || p.starts_with("/lib64/")
            || p.starts_with("/snap/")
            || p.starts_with("/var/lib/snapd/snap/")
            || p.starts_with("/var/lib/flatpak/")
            || p.starts_with("/nix/store/")
            || p.starts_with("/run/")
            || p.starts_with(paths.backup_dir())
            || p.starts_with(paths.legacy_backup_dir())
            || p.starts_with(paths.data_dir.join("Trash"))
            || p.starts_with(paths.data_dir.join("flatpak"))
    };
    if check_prefix(bin_path) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(bin_path)
        && check_prefix(&canon)
    {
        return true;
    }
    false
}

impl StandaloneIndex {
    fn push_candidate(&mut self, name: String, path: PathBuf) {
        if !self.candidates.iter().any(|(_, p)| p == &path) {
            self.all_names.push(name.clone());
            self.candidates.push((name, path));
        }
    }

    fn scan_bundle_dir(&mut self, dir: &Path, depth: u8, max_depth: u8, is_opt_root: bool) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if path.is_dir() {
                if depth < max_depth && is_container_dir(&path, is_opt_root && depth == 1) {
                    self.scan_bundle_dir(&path, depth + 1, max_depth, is_opt_root);
                } else {
                    self.push_candidate(name, path);
                }
            } else if is_standalone_candidate(&path, false) {
                self.push_candidate(name, path);
            }
        }
    }

    pub(crate) fn build(paths: &SystemPaths) -> Self {
        let mut index = Self::default();
        for dir in [
            paths.home.join(".local/bin"),
            paths.home.join("bin"),
            paths.home.join(".cargo/bin"),
            paths.system_local_bin.clone(),
        ] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if is_standalone_candidate(&path, false) {
                    index.push_candidate(name, path);
                }
            }
        }

        for (bundle_root, is_opt_root) in [
            (paths.home.join("Applications"), false),
            (paths.home.join("opt"), true),
            (paths.system_opt.clone(), true),
        ] {
            if bundle_root != paths.home {
                index.scan_bundle_dir(&bundle_root, 1, 3, is_opt_root);
            }
        }

        let downloads = paths.home.join("Downloads");
        if let Ok(entries) = std::fs::read_dir(&downloads) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.to_ascii_lowercase().ends_with(".appimage") {
                    let path = entry.path();
                    if is_standalone_candidate(&path, false) {
                        index.push_candidate(name, path);
                    }
                }
            }
        }

        let user_apps = paths.data_dir.join("applications");
        if let Ok(entries) = std::fs::read_dir(&user_apps) {
            for entry in entries.flatten() {
                let d_path = entry.path();
                if d_path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let Some(stem) = d_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                let Some(meta) = crate::scanner::desktop::parse_desktop_file(&d_path) else {
                    continue;
                };
                if meta.no_display || meta.hidden {
                    continue;
                }
                let Some((bin, _)) = meta
                    .exec
                    .as_deref()
                    .and_then(crate::scanner::desktop::extract_exec_cmd_and_args)
                else {
                    continue;
                };
                let bin_path = PathBuf::from(&bin);
                if !bin_path.is_absolute() || is_system_non_standalone_exec(&bin_path, paths) {
                    continue;
                }
                if !is_executable_binary(&bin_path) {
                    continue;
                }
                if index
                    .candidates
                    .iter()
                    .any(|(_, p)| bin_path == *p || bin_path.starts_with(p))
                {
                    continue;
                }
                index.push_candidate(stem, bin_path);
            }
        }

        index
    }

    pub(crate) fn find_package(&self, query: &str) -> Option<InstalledPackage> {
        let q_lower = query.to_ascii_lowercase();
        let mut matched: Vec<PathBuf> = self
            .candidates
            .iter()
            .filter(|(name, _)| matches_standalone_name(name, &q_lower))
            .map(|(_, p)| p.clone())
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched.sort();
        matched.dedup();
        Some(InstalledPackage {
            manager: "standalone",
            canonical_id: normalized_standalone_base(query),
            display_name: format!("{query} ({} standalone binary/dir)", matched.len()),
            extra_identifiers: vec![query.to_string()],
            uninstall_cmd: Vec::new(),
            standalone_paths: matched,
            installed_size_bytes: 0,
        })
    }

    pub(crate) fn remove_paths_matching(
        &mut self,
        owned_opt_roots: &std::collections::BTreeSet<PathBuf>,
    ) {
        if owned_opt_roots.is_empty() {
            return;
        }
        self.candidates.retain(|(_, p)| {
            !owned_opt_roots
                .iter()
                .any(|owned| p == owned || p.starts_with(owned))
        });
        self.all_names = self.candidates.iter().map(|(n, _)| n.clone()).collect();
    }

    pub(crate) fn installed_stems(&self) -> Vec<String> {
        self.all_names
            .iter()
            .flat_map(|name| normalized_standalone_stems(name))
            .collect()
    }
}
