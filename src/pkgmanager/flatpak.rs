use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd, parse_human_size,
    reverse_dns_app_token,
};
use crate::safety::SafetyGuard;

pub struct FlatpakManager;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlatpakAppEntry {
    pub app_id: String,
    pub app_name: String,
    pub installed_size_bytes: u64,
}

pub(crate) fn try_list_installed_apps(runner: &dyn CommandRunner) -> Option<Vec<FlatpakAppEntry>> {
    if let Ok(out) = runner.run(
        "flatpak",
        &["list", "--app", "--columns=application,name,size"],
    ) && out.status_code == 0
    {
        return Some(parse_flatpak_rows(&out.stdout, true));
    }
    let out = runner
        .run("flatpak", &["list", "--app", "--columns=application,name"])
        .ok()?;
    if out.status_code != 0 {
        return None;
    }
    Some(parse_flatpak_rows(&out.stdout, false))
}

pub(crate) fn list_installed_apps(runner: &dyn CommandRunner) -> Vec<FlatpakAppEntry> {
    try_list_installed_apps(runner).unwrap_or_default()
}

fn parse_flatpak_rows(stdout: &str, with_size: bool) -> Vec<FlatpakAppEntry> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let app_id = cols.next().map(str::trim).filter(|s| !s.is_empty())?;
            let app_name = cols.next().unwrap_or("").trim();
            let installed_size_bytes = if with_size {
                cols.next().map(parse_human_size).unwrap_or(0)
            } else {
                0
            };
            Some(FlatpakAppEntry {
                app_id: app_id.to_string(),
                app_name: app_name.to_string(),
                installed_size_bytes,
            })
        })
        .collect()
}

pub(crate) fn match_in_list(query: &str, apps: &[FlatpakAppEntry]) -> Option<InstalledPackage> {
    let q_lower = query.to_ascii_lowercase();
    let mut fallback: Option<(u8, &FlatpakAppEntry)> = None;

    for entry in apps {
        let id_lower = entry.app_id.to_ascii_lowercase();
        let name_lower = entry.app_name.to_ascii_lowercase();
        let token = reverse_dns_app_token(&id_lower).unwrap_or("");

        let rank = if id_lower == q_lower {
            Some(0)
        } else if !token.is_empty() && token == q_lower {
            Some(1)
        } else if name_lower == q_lower {
            Some(2)
        } else {
            None
        };

        if let Some(r) = rank {
            let replace = fallback.as_ref().is_none_or(|(best_r, _)| r < *best_r);
            if replace {
                fallback = Some((r, entry));
            }
            if r == 0 {
                break;
            }
        }
    }

    let (_, entry) = fallback?;
    let mut extra = vec![entry.app_id.clone()];
    if !entry.app_name.is_empty() {
        extra.push(entry.app_name.clone());
    }
    Some(InstalledPackage {
        manager: "flatpak",
        canonical_id: entry.app_id.clone(),
        display_name: if entry.app_name.is_empty() {
            entry.app_id.clone()
        } else {
            format!("{} ({})", entry.app_id, entry.app_name)
        },
        extra_identifiers: extra,
        uninstall_cmd: vec![
            "flatpak".into(),
            "uninstall".into(),
            "-y".into(),
            "--delete-data".into(),
            entry.app_id.clone(),
        ],
        standalone_paths: Vec::new(),
        installed_size_bytes: entry.installed_size_bytes,
    })
}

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
        let apps = list_installed_apps(runner);
        match_in_list(query, &apps)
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
        Some(
            try_list_installed_apps(runner)?
                .into_iter()
                .flat_map(|e| {
                    let mut out = vec![e.app_id];
                    if !e.app_name.is_empty() {
                        out.push(e.app_name);
                    }
                    out
                })
                .collect(),
        )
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
