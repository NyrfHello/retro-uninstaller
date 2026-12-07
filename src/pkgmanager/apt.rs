use std::collections::{BTreeSet, HashMap, HashSet};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    BatchPkgInfo, CommandRunner, InstalledPackage, PackageManager, execute_uninstall_cmd,
    extract_identifiers_from_filelist, maybe_sudo,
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
            manager: self.name(),
            canonical_id: query.to_string(),
            display_name: query.to_string(),
            extra_identifiers,
            uninstall_cmd: maybe_sudo(&["apt-get", "remove", "-y", query], runner),
            standalone_paths: Vec::new(),
            installed_size_bytes,
        })
    }

    fn list_installed_names(
        &self,
        runner: &dyn CommandRunner,
        _paths: &SystemPaths,
    ) -> Vec<String> {
        runner
            .run(
                "dpkg-query",
                &["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
            )
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| {
                let mut seen = HashSet::new();
                o.stdout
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
                    .collect()
            })
            .unwrap_or_default()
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

pub(crate) fn list_batch_packages(runner: &dyn CommandRunner) -> Option<Vec<BatchPkgInfo>> {
    let out = runner
        .run(
            "dpkg-query",
            &[
                "-W",
                "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
            ],
        )
        .ok()?;
    if out.status_code != 0 {
        return None;
    }
    let manual: BTreeSet<String> = if runner.is_available("apt-mark") {
        runner
            .run("apt-mark", &["showmanual"])
            .ok()
            .filter(|o| o.status_code == 0)
            .map(|o| {
                let mut set = BTreeSet::new();
                for line in o.stdout.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    set.insert(trimmed.to_string());
                    if let Some((base, _)) = trimmed.split_once(':')
                        && !base.is_empty()
                    {
                        set.insert(base.to_string());
                    }
                }
                set
            })
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    let mut pkgs: Vec<BatchPkgInfo> = Vec::new();
    let mut idx_by_name: HashMap<String, usize> = HashMap::new();
    for line in out.stdout.lines() {
        let mut cols = line.splitn(3, '\t');
        let Some(status) = cols.next().map(str::trim) else {
            continue;
        };
        if status != "installed" {
            continue;
        }
        let Some(pkg) = cols.next().map(str::trim) else {
            continue;
        };
        if pkg.is_empty() {
            continue;
        }
        let size_bytes = cols
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|kib| kib.saturating_mul(1024))
            .unwrap_or(0);
        let is_explicit = manual.is_empty() || manual.contains(pkg);
        if let Some(&idx) = idx_by_name.get(pkg) {
            pkgs[idx].installed_size_bytes =
                pkgs[idx].installed_size_bytes.saturating_add(size_bytes);
            pkgs[idx].explicit |= is_explicit;
        } else {
            idx_by_name.insert(pkg.to_string(), pkgs.len());
            pkgs.push(BatchPkgInfo {
                manager: "apt",
                name: pkg.to_string(),
                installed_size_bytes: size_bytes,
                explicit: is_explicit,
                extra_identifiers: Vec::new(),
                desktop_stems: Vec::new(),
            });
        }
    }
    Some(pkgs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmanager::CommandOutput;

    struct StubRunner(Vec<(&'static str, Vec<&'static str>, i32, &'static str)>);

    impl CommandRunner for StubRunner {
        fn is_available(&self, program: &str) -> bool {
            self.0.iter().any(|(p, _, _, _)| *p == program)
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            for (p, a, code, out) in &self.0 {
                if *p == program && a.as_slice() == args {
                    return Ok(CommandOutput {
                        status_code: *code,
                        stdout: (*out).to_string(),
                        stderr: String::new(),
                    });
                }
            }
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }

        fn run_interactive(&self, _program: &str, _args: &[&str]) -> Result<i32> {
            Ok(0)
        }
    }

    #[test]
    fn coalesces_multiarch_duplicate_packages_and_sums_sizes() {
        let runner = StubRunner(vec![
            (
                "dpkg-query",
                vec![
                    "-W",
                    "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
                ],
                0,
                "installed\tlibfoo\t100\ninstalled\tlibfoo\t80\ndeinstall\told\t50\ninstalled\tvlc\t200\n",
            ),
            (
                "dpkg-query",
                vec!["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
                0,
                "installed\tlibfoo\ninstalled\tlibfoo\ninstalled\tvlc\n",
            ),
            (
                "dpkg-query",
                vec!["-W", "-f=${Status}\\t${Installed-Size}\\n", "libfoo"],
                0,
                "install ok installed\t100\ninstall ok installed\t80\n",
            ),
            ("apt-mark", vec!["showmanual"], 0, "libfoo:i386\n"),
        ]);

        let batch = list_batch_packages(&runner).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].name, "libfoo");
        assert_eq!(batch[0].installed_size_bytes, 180 * 1024);
        assert!(batch[0].explicit);
        assert_eq!(batch[1].name, "vlc");
        assert!(!batch[1].explicit);

        let paths = SystemPaths::from_root(std::path::Path::new("/tmp"));
        let names = AptManager.list_installed_names(&runner, &paths);
        assert_eq!(names, vec!["libfoo".to_string(), "vlc".to_string()]);

        let found = AptManager.find_package("libfoo", &runner, &paths).unwrap();
        assert_eq!(found.installed_size_bytes, 180 * 1024);
    }
}
