use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd, maybe_sudo,
};
use crate::safety::SafetyGuard;

pub struct SnapManager;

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
        _paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        let out = runner.run("snap", &["list"]).ok()?;
        if out.status_code != 0 {
            return None;
        }
        let q_lower = query.to_ascii_lowercase();
        for line in out.stdout.lines().skip(1) {
            let Some(name) = line.split_whitespace().next() else {
                continue;
            };
            if name.eq_ignore_ascii_case(&q_lower) {
                return Some(InstalledPackage {
                    manager: self.name(),
                    canonical_id: name.to_string(),
                    display_name: name.to_string(),
                    extra_identifiers: vec![name.to_string()],
                    uninstall_cmd: maybe_sudo(&["snap", "remove", name], runner),
                    standalone_paths: Vec::new(),
                });
            }
        }
        None
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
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
