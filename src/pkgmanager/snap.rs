use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd, maybe_sudo,
};
use crate::safety::SafetyGuard;

pub struct SnapManager;

pub(crate) fn try_list_installed_snaps(runner: &dyn CommandRunner) -> Option<Vec<String>> {
    runner
        .run("snap", &["list"])
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| {
            o.stdout
                .lines()
                .skip(1)
                .filter_map(|l| l.split_whitespace().next())
                .map(str::to_string)
                .collect()
        })
}

pub(crate) fn list_installed_snaps(runner: &dyn CommandRunner) -> Vec<String> {
    try_list_installed_snaps(runner).unwrap_or_default()
}

pub(crate) fn snap_installed_size(name: &str, paths: &SystemPaths) -> u64 {
    let snaps_dir = paths.system_var.join("lib/snapd/snaps");
    let Ok(entries) = std::fs::read_dir(snaps_dir) else {
        return 0;
    };
    let prefix = format!("{name}_");
    entries
        .flatten()
        .filter_map(|e| {
            let fname = e.file_name().to_string_lossy().into_owned();
            if fname.starts_with(&prefix) && fname.ends_with(".snap") {
                e.metadata().ok().map(|m| m.len())
            } else {
                None
            }
        })
        .fold(0u64, u64::saturating_add)
}

pub(crate) fn match_in_list(
    query: &str,
    snaps: &[String],
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Option<InstalledPackage> {
    let q_lower = query.to_ascii_lowercase();
    for name in snaps {
        if name.eq_ignore_ascii_case(&q_lower) {
            return Some(InstalledPackage {
                manager: "snap",
                canonical_id: name.clone(),
                display_name: name.clone(),
                extra_identifiers: vec![name.clone()],
                uninstall_cmd: maybe_sudo(&["snap", "remove", "--purge", name], runner),
                standalone_paths: Vec::new(),
                installed_size_bytes: snap_installed_size(name, paths),
            });
        }
    }
    None
}

impl PackageManager for SnapManager {
    fn name(&self) -> &'static str {
        "snap"
    }

    fn is_available(&self, runner: &dyn CommandRunner) -> bool {
        runner.is_available("snap")
    }

    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        let snaps = list_installed_snaps(runner);
        match_in_list(query, &snaps, runner, paths)
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        list_installed_snaps(runner)
    }

    fn list_installed_names_checked(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<Vec<String>> {
        try_list_installed_snaps(runner)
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
}
