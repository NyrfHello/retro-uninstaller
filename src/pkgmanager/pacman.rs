use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd,
    extract_identifiers_from_filelist, lines_from_cmd, maybe_sudo,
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
        let info = runner.run("pacman", &["-Qi", query]).ok()?;
        if info.status_code != 0 {
            return None;
        }
        let extra_identifiers = runner
            .run("pacman", &["-Qlq", query])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| extract_identifiers_from_filelist(&o.stdout))
            .unwrap_or_default();

        Some(InstalledPackage {
            manager: self.name(),
            canonical_id: query.to_string(),
            display_name: query.to_string(),
            extra_identifiers,
            uninstall_cmd: maybe_sudo(&["pacman", "-Rns", "--noconfirm", query], runner),
            standalone_paths: Vec::new(),
        })
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        lines_from_cmd(runner, "pacman", &["-Qq"])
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
}
