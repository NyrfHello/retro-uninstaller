use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd};
use crate::safety::SafetyGuard;

pub struct FlatpakManager;

impl PackageManager for FlatpakManager {
    fn name(&self) -> &'static str {
        "flatpak"
    }

    fn is_available(&self, runner: &dyn CommandRunner) -> bool {
        runner.is_available("flatpak")
    }

    fn find_package(
        &self,
        query: &str,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        let out = runner
            .run("flatpak", &["list", "--app", "--columns=application,name"])
            .ok()?;
        if out.status_code != 0 {
            return None;
        }
        let q_lower = query.to_ascii_lowercase();
        let mut fallback: Option<(u8, String, String)> = None;

        for line in out.stdout.lines() {
            let mut cols = line.splitn(2, '\t');
            let Some(app_id) = cols.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let app_name = cols.next().unwrap_or("").trim();
            let id_lower = app_id.to_ascii_lowercase();
            let name_lower = app_name.to_ascii_lowercase();
            let last_seg = id_lower.rsplit('.').next().unwrap_or("");

            let rank = if id_lower == q_lower {
                Some(0)
            } else if last_seg == q_lower {
                Some(1)
            } else if name_lower == q_lower {
                Some(2)
            } else {
                None
            };

            if let Some(r) = rank {
                let replace = fallback.as_ref().is_none_or(|(best_r, _, _)| r < *best_r);
                if replace {
                    fallback = Some((r, app_id.to_string(), app_name.to_string()));
                }
                if r == 0 {
                    break;
                }
            }
        }

        let (_, app_id, app_name) = fallback?;
        let mut extra = vec![app_id.clone()];
        if !app_name.is_empty() {
            extra.push(app_name.clone());
        }
        Some(InstalledPackage {
            manager: self.name(),
            canonical_id: app_id.clone(),
            display_name: if app_name.is_empty() {
                app_id.clone()
            } else {
                format!("{app_id} ({app_name})")
            },
            extra_identifiers: extra,
            uninstall_cmd: vec![
                "flatpak".into(),
                "uninstall".into(),
                "-y".into(),
                "--delete-data".into(),
                app_id,
            ],
            standalone_paths: Vec::new(),
        })
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        runner
            .run("flatpak", &["list", "--app", "--columns=application,name"])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| {
                o.stdout
                    .lines()
                    .flat_map(|line| {
                        line.split('\t')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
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
