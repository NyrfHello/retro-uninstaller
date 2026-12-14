pub mod apt;
pub mod dnf;
pub mod flatpak;
pub mod pacman;
pub mod snap;
pub mod standalone;
pub mod zypper;

mod aliases;
mod inventory;
mod owners;
mod rpm;
mod runner;

use std::path::PathBuf;

use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;

pub(crate) use aliases::{
    collapse_alnum, expand_installed_aliases, is_generic_launcher_exec, reverse_dns_app_token,
};
pub use inventory::{
    InstalledInventory, collect_installed_identifiers, collect_installed_inventory,
    collect_manager_orphans,
};
pub(crate) use inventory::{
    extract_identifiers_from_filelist, extract_opt_bundle_rel, record_filelist_path,
};
pub use owners::{PathOwner, find_path_owners, should_query_system_owner};
pub(crate) use rpm::{
    rpm_find_package, rpm_list_batch, rpm_list_installed, rpm_try_list_installed,
};
pub use runner::{
    CommandOutput, CommandRunner, RealCommandRunner, format_sudo_rm_preview, is_effective_root,
    remove_paths_with_sudo,
};
pub(crate) use runner::{
    execute_uninstall_cmd, lines_from_cmd, maybe_sudo, parse_human_size, try_lines_from_cmd,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    pub manager: &'static str,
    pub canonical_id: String,
    pub display_name: String,
    pub extra_identifiers: Vec<String>,
    pub uninstall_cmd: Vec<String>,
    pub standalone_paths: Vec<PathBuf>,
    pub installed_size_bytes: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct BatchPkgInfo {
    pub manager: &'static str,
    pub name: String,
    pub installed_size_bytes: u64,
    pub explicit: bool,
    pub extra_identifiers: Vec<String>,
    pub desktop_stems: Vec<String>,
    pub opt_paths: Vec<String>,
}

pub trait PackageManager: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_available(&self, runner: &dyn CommandRunner) -> bool;
    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<InstalledPackage>;
    fn list_installed_names(&self, runner: &dyn CommandRunner, paths: &SystemPaths) -> Vec<String>;
    fn list_installed_names_checked(
        &self,
        runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<Vec<String>> {
        Some(self.list_installed_names(runner, paths))
    }
    fn list_orphans(&self, runner: &dyn CommandRunner) -> Vec<String> {
        let _ = runner;
        Vec::new()
    }
    fn uninstall(
        &self,
        pkg: &InstalledPackage,
        runner: &dyn CommandRunner,
        guard: &SafetyGuard,
        dry_run: bool,
    ) -> Result<String>;
    fn removal_preview(&self, pkg: &InstalledPackage, runner: &dyn CommandRunner) -> Vec<String> {
        let _ = (pkg, runner);
        Vec::new()
    }
}

pub fn all_managers() -> Vec<Box<dyn PackageManager>> {
    vec![
        Box::new(pacman::PacmanManager),
        Box::new(apt::AptManager),
        Box::new(dnf::DnfManager),
        Box::new(zypper::ZypperManager),
        Box::new(flatpak::FlatpakManager),
        Box::new(snap::SnapManager),
        Box::new(standalone::StandaloneManager),
    ]
}

pub fn detect_available(runner: &dyn CommandRunner) -> Vec<Box<dyn PackageManager>> {
    all_managers()
        .into_iter()
        .filter(|m| m.is_available(runner))
        .collect()
}

pub fn find_matching_packages(
    query: &str,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Vec<InstalledPackage> {
    detect_available(runner)
        .into_iter()
        .filter_map(|m| m.find_package(query, runner, paths))
        .collect()
}

pub fn uninstall_via_manager(
    pkg: &InstalledPackage,
    runner: &dyn CommandRunner,
    guard: &SafetyGuard,
    dry_run: bool,
) -> Result<String> {
    for mgr in all_managers() {
        if mgr.name() == pkg.manager {
            return mgr.uninstall(pkg, runner, guard, dry_run);
        }
    }
    Err(SmflError::PackageManager {
        manager: pkg.manager.into(),
        message: "unknown package manager".into(),
    })
}

pub fn preview_removal_targets(pkg: &InstalledPackage, runner: &dyn CommandRunner) -> Vec<String> {
    for mgr in all_managers() {
        if mgr.name() == pkg.manager {
            return mgr.removal_preview(pkg, runner);
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
