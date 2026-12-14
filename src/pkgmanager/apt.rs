use std::collections::HashSet;

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd,
    extract_identifiers_from_filelist, maybe_sudo,
};
use crate::safety::SafetyGuard;

mod batch;

pub(crate) use batch::list_batch_packages;

pub struct AptManager;

impl PackageManager for AptManager {
    fn name(&self) -> &'static str {
        "apt"
    }

    fn is_available(&self, runner: &dyn CommandRunner) -> bool {
        runner.is_available("apt-get") && runner.is_available("dpkg-query")
    }

    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        if let Some(pkg) = apt_find_exact(query, runner) {
            return Some(pkg);
        }
        let canonical = self
            .list_installed_names_checked(runner, paths)?
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(query) && n != query)?;
        apt_find_exact(&canonical, runner)
    }

    fn list_installed_names(&self, runner: &dyn CommandRunner, paths: &SystemPaths) -> Vec<String> {
        self.list_installed_names_checked(runner, paths)
            .unwrap_or_default()
    }

    fn list_installed_names_checked(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<Vec<String>> {
        let out = runner
            .run(
                "dpkg-query",
                &["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
            )
            .ok()?;
        if out.status_code != 0 {
            return None;
        }
        let mut seen = HashSet::new();
        Some(
            out.stdout
                .lines()
                .filter_map(|line| {
                    let (status, pkg) = line.split_once('\t')?;
                    let trimmed = pkg.trim();
                    if status.trim() == "installed"
                        && !trimmed.is_empty()
                        && seen.insert(trimmed.to_string())
                    {
                        Some(trimmed.to_string())
                    } else {
                        None
                    }
                })
                .collect(),
        )
    }

    fn list_orphans(&self, runner: &dyn CommandRunner) -> Vec<String> {
        runner
            .run("apt-get", &["--dry-run", "autoremove"])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| {
                o.stdout
                    .lines()
                    .filter_map(|line| {
                        let rest = line.trim().strip_prefix("Remv ")?;
                        rest.split_whitespace().next().map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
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

fn apt_find_exact(query: &str, runner: &dyn CommandRunner) -> Option<InstalledPackage> {
    let mut installed_size_bytes = 0u64;
    if let Ok(out) = runner.run(
        "dpkg-query",
        &["-W", "-f=${Status}\\t${Installed-Size}\\n", query],
    ) && out.status_code == 0
    {
        let mut matched = false;
        for line in out.stdout.lines() {
            let (status, sz) = line.split_once('\t').unwrap_or((line, ""));
            if status.contains("install ok installed") {
                matched = true;
                let line_bytes = sz
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .map(|kib| kib.saturating_mul(1024))
                    .unwrap_or(0);
                installed_size_bytes = installed_size_bytes.saturating_add(line_bytes);
            }
        }
        if !matched {
            return None;
        }
    } else {
        let status = runner
            .run("dpkg-query", &["-W", "-f=${Status}\\n", query])
            .ok()?;
        if status.status_code != 0 || !status.stdout.contains("install ok installed") {
            return None;
        }
    }
    let extra_identifiers = runner
        .run("dpkg-query", &["-L", query])
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| extract_identifiers_from_filelist(&o.stdout))
        .unwrap_or_default();

    Some(InstalledPackage {
        manager: "apt",
        canonical_id: query.to_string(),
        display_name: query.to_string(),
        extra_identifiers,
        uninstall_cmd: maybe_sudo(&["apt-get", "purge", "-y", query], runner),
        standalone_paths: Vec::new(),
        installed_size_bytes,
    })
}

#[cfg(test)]
mod tests;
