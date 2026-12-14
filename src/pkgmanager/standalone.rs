mod index;
mod names;
#[cfg(test)]
mod tests;

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, InstalledPackage, PackageManager};
use crate::safety::SafetyGuard;

pub(crate) use index::StandaloneIndex;
pub use names::find_path_executables;
pub(crate) use names::{normalized_standalone_base, normalized_standalone_stems};

pub struct StandaloneManager;

impl PackageManager for StandaloneManager {
    fn name(&self) -> &'static str {
        "standalone"
    }

    fn is_available(&self, _runner: &dyn CommandRunner) -> bool {
        true
    }

    fn find_package(
        &self,
        query: &str,
        _runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        StandaloneIndex::build(paths).find_package(query)
    }

    fn list_installed_names(
        &self,
        _runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Vec<String> {
        StandaloneIndex::build(paths).installed_stems()
    }

    fn uninstall(
        &self,
        pkg: &InstalledPackage,
        _runner: &dyn CommandRunner,
        guard: &SafetyGuard,
        dry_run: bool,
    ) -> Result<String> {
        let mut summary = Vec::new();
        for path in &pkg.standalone_paths {
            guard.check_deletable(path)?;
            if dry_run {
                summary.push(format!("Would remove {}", path.display()));
            } else {
                guard.safe_remove(path)?;
                summary.push(format!("Removed {}", path.display()));
            }
        }
        Ok(summary.join("; "))
    }
}
