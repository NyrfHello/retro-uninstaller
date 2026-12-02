use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd,
    extract_identifiers_from_filelist, lines_from_cmd, maybe_sudo,
};
use crate::safety::SafetyGuard;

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
        _paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        let status = runner
            .run("dpkg-query", &["-W", "-f=${Status}\\n", query])
            .ok()?;
        if status.status_code != 0 || !status.stdout.contains("install ok installed") {
            return None;
        }
        let extra_identifiers = runner
            .run("dpkg-query", &["-L", query])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| extract_identifiers_from_filelist(&o.stdout))
            .unwrap_or_default();

        Some(InstalledPackage {
            manager: self.name(),
            canonical_id: query.to_string(),
            display_name: query.to_string(),
            extra_identifiers,
            uninstall_cmd: maybe_sudo(&["apt-get", "remove", "-y", query], runner),
            standalone_paths: Vec::new(),
        })
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        lines_from_cmd(runner, "dpkg-query", &["-W", "-f=${Package}\\n"])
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
