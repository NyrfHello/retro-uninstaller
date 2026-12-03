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

    fn removal_preview(&self, pkg: &InstalledPackage, runner: &dyn CommandRunner) -> Vec<String> {
        preview_remove(&pkg.canonical_id, runner)
    }
}

/// Simulates `pacman -Rs -p <pkg>` to list target and orphan dependencies that would be removed.
pub fn preview_remove(pkg_name: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    lines_from_cmd(runner, "pacman", &["-Rsp", pkg_name])
}

/// Searches installed pacman/AUR packages via `pacman -Qs <query>`.
pub fn search_packages(query: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    let Ok(out) = runner.run("pacman", &["-Qs", query]) else {
        return Vec::new();
    };
    if out.status_code != 0 {
        return Vec::new();
    }
    let mut pkgs = Vec::new();
    for line in out.stdout.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("local/")
            && let Some(name) = rest.split_whitespace().next()
            && !name.is_empty()
        {
            pkgs.push(name.to_string());
        }
    }
    pkgs
}

/// Queries packages listed in `Required By` from `pacman -Qi <pkg>`.
pub fn query_required_by(pkg_name: &str, runner: &dyn CommandRunner) -> Vec<String> {
    if !runner.is_available("pacman") {
        return Vec::new();
    }
    let Ok(info) = runner.run("pacman", &["-Qi", pkg_name]) else {
        return Vec::new();
    };
    if info.status_code != 0 {
        return Vec::new();
    }
    parse_required_by(&info.stdout)
}

fn parse_required_by(stdout: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_field = false;
    for line in stdout.lines() {
        if in_field {
            if line.starts_with(char::is_whitespace) {
                for tok in line.split_whitespace() {
                    if tok != "None" && !out.iter().any(|x| x == tok) {
                        out.push(tok.to_string());
                    }
                }
                continue;
            }
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim() == "Required By"
        {
            in_field = true;
            for tok in v.split_whitespace() {
                if tok != "None" && !out.iter().any(|x| x == tok) {
                    out.push(tok.to_string());
                }
            }
        }
    }
    out
}
