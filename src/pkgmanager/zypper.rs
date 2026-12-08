use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd, rpm_find_package,
    rpm_list_installed, rpm_try_list_installed,
};
use crate::safety::SafetyGuard;

pub struct ZypperManager;

impl PackageManager for ZypperManager {
    fn name(&self) -> &'static str {
        "zypper"
    }

    fn is_available(&self, runner: &dyn CommandRunner) -> bool {
        runner.is_available("zypper") && runner.is_available("rpm")
    }

    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        rpm_find_package(self.name(), &["zypper", "remove", "-y"], query, runner)
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        rpm_list_installed(runner)
    }

    fn list_installed_names_checked(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<Vec<String>> {
        rpm_try_list_installed(runner)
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
