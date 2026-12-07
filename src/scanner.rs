pub mod desktop;
pub mod references;
pub mod reverse;
pub mod sandbox;
pub mod system;
pub mod systemd;
pub mod xdg;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::config::Config;
use crate::disktree::size::path_size;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, collect_installed_identifiers, collect_manager_orphans,
    reverse_dns_app_token,
};
use crate::safety::SafetyGuard;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArtifactCategory {
    Config,
    Data,
    Cache,
    Sandbox,
    Desktop,
    Systemd,
    System,
    Dotfile,
    Binary,
    Symlink,
}

impl ArtifactCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Config => "CONFIG",
            Self::Data => "DATA",
            Self::Cache => "CACHE",
            Self::Sandbox => "SANDBOX",
            Self::Desktop => "DESKTOP",
            Self::Systemd => "SYSTEMD",
            Self::System => "SYSTEM",
            Self::Dotfile => "DOTFILE",
            Self::Binary => "BINARY",
            Self::Symlink => "SYMLINK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub category: ArtifactCategory,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ScanQuery {
    pub primary: String,
    pub terms: Vec<String>,
}

impl ScanQuery {
    pub fn from_packages(primary: &str, packages: &[InstalledPackage]) -> Self {
        let mut terms = BTreeSet::new();
        Self::push_term(&mut terms, primary);
        for pkg in packages {
            Self::push_term(&mut terms, &pkg.canonical_id);
            for extra in &pkg.extra_identifiers {
                Self::push_term(&mut terms, extra);
            }
        }
        Self {
            primary: primary.to_string(),
            terms: terms.into_iter().collect(),
        }
    }

    fn push_term(set: &mut BTreeSet<String>, raw: &str) {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return;
        }
        set.insert(lower.clone());
        if let Some(tok) = reverse_dns_app_token(&lower) {
            set.insert(tok.to_string());
        }
    }

    pub fn matches_name(&self, candidate: &str) -> bool {
        let mut norm = candidate.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return false;
        }
        for ext in [
            ".desktop",
            ".service",
            ".timer",
            ".socket",
            ".target",
            ".appimage",
        ] {
            if let Some(stripped) = norm.strip_suffix(ext) {
                norm = stripped.to_string();
                break;
            }
        }

        let rdns_tok = reverse_dns_app_token(&norm);
        for term in &self.terms {
            if norm == *term || rdns_tok == Some(term.as_str()) {
                return true;
            }
            for sep in ['-', '_', '.'] {
                if norm.starts_with(&format!("{term}{sep}")) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub artifacts: Vec<Artifact>,
    pub skipped_protected: Vec<(PathBuf, String)>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SystemHealthScan {
    pub orphan_residuals: Vec<Artifact>,
    pub broken_desktops: Vec<Artifact>,
    pub dead_symlinks: Vec<Artifact>,
    pub manager_orphans: Vec<(String, String)>,
}

pub(crate) struct ScanCollector<'a> {
    guard: &'a SafetyGuard,
    seen: BTreeSet<PathBuf>,
    artifacts: Vec<Artifact>,
    skipped_protected: Vec<(PathBuf, String)>,
}

impl<'a> ScanCollector<'a> {
    pub fn new(guard: &'a SafetyGuard) -> Self {
        Self {
            guard,
            seen: BTreeSet::new(),
            artifacts: Vec::new(),
            skipped_protected: Vec::new(),
        }
    }

    pub fn push(&mut self, category: ArtifactCategory, path: PathBuf, reason: impl Into<String>) {
        let dedup_key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if self.seen.contains(&dedup_key)
            || dedup_key
                .ancestors()
                .skip(1)
                .any(|anc| self.seen.contains(anc))
        {
            return;
        }
        self.seen.insert(dedup_key);
        if let Err(err) = self.guard.check_deletable(&path) {
            self.skipped_protected.push((path, err.to_string()));
            return;
        }
        let size_bytes = path_size(&path);
        self.artifacts.push(Artifact {
            category,
            path,
            size_bytes,
            reason: reason.into(),
        });
    }

    pub fn finish(mut self) -> ScanResult {
        self.artifacts.sort_by(|a, b| {
            a.category
                .cmp(&b.category)
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| a.path.cmp(&b.path))
        });
        let total_bytes = self
            .artifacts
            .iter()
            .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
        ScanResult {
            artifacts: self.artifacts,
            skipped_protected: self.skipped_protected,
            total_bytes,
        }
    }
}

pub(crate) fn scan_dir_matches(
    dir: &Path,
    category: ArtifactCategory,
    query: &ScanQuery,
    collector: &mut ScanCollector<'_>,
    reason: &str,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if query.matches_name(&name) {
            collector.push(category, entry.path(), reason);
        }
    }
}

pub(crate) struct ResidualIndex {
    desktop: desktop::DesktopIndex,
    systemd: systemd::SystemdIndex,
}

impl ResidualIndex {
    pub(crate) fn build(paths: &SystemPaths, cancel: &AtomicBool) -> Self {
        Self {
            desktop: desktop::DesktopIndex::build(paths, cancel),
            systemd: systemd::SystemdIndex::build(paths, cancel),
        }
    }
}

pub(crate) fn scan_package_residuals_with_index(
    query: &ScanQuery,
    index: &ResidualIndex,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    deep: bool,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);

    xdg::scan_residuals(query, paths, config, deep, &mut collector);
    sandbox::scan_residuals(query, paths, &mut collector);
    system::scan_residuals(query, paths, &mut collector);
    index.desktop.scan(query, &mut collector);
    index.systemd.scan(query, &mut collector);

    Ok(collector.finish())
}

pub fn scan_package_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    deep: bool,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);

    xdg::scan_residuals(query, paths, config, deep, &mut collector);
    sandbox::scan_residuals(query, paths, &mut collector);
    system::scan_residuals(query, paths, &mut collector);
    desktop::scan_residuals(query, paths, &mut collector);
    systemd::scan_residuals(query, paths, &mut collector);

    Ok(collector.finish())
}

pub fn scan_system_health(
    paths: &SystemPaths,
    _config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    orphans_only: bool,
) -> Result<SystemHealthScan> {
    let installed_ids = collect_installed_identifiers(runner, paths);
    let path_bins = xdg::collect_path_executables(paths);

    let mut orphan_collector = ScanCollector::new(guard);
    xdg::scan_orphans(paths, &installed_ids, &path_bins, &mut orphan_collector);
    sandbox::scan_orphans(paths, &installed_ids, &mut orphan_collector);
    let orphan_residuals = orphan_collector.finish().artifacts;
    let manager_orphans = collect_manager_orphans(runner);

    if orphans_only {
        return Ok(SystemHealthScan {
            orphan_residuals,
            broken_desktops: Vec::new(),
            dead_symlinks: Vec::new(),
            manager_orphans,
        });
    }

    let mut desktop_collector = ScanCollector::new(guard);
    desktop::scan_broken(paths, &installed_ids, &mut desktop_collector);

    let mut link_collector = ScanCollector::new(guard);
    systemd::scan_dead_symlinks(paths, &mut link_collector);

    Ok(SystemHealthScan {
        orphan_residuals,
        broken_desktops: desktop_collector.finish().artifacts,
        dead_symlinks: link_collector.finish().artifacts,
        manager_orphans,
    })
}

pub fn scan_cleanable_caches(
    target: Option<&str>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);
    xdg::scan_caches(target, paths, &mut collector);
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    struct EmptyRunner;
    impl CommandRunner for EmptyRunner {
        fn is_available(&self, _program: &str) -> bool {
            false
        }
        fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn scans_all_residual_categories_and_skips_protected_paths() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        let d_cfg = paths.config_dir.join("discord");
        let d_data = paths.data_dir.join("discord");
        let d_cache = paths.cache_dir.join("discord");
        let d_sandbox = paths.home.join(".var/app/com.discordapp.Discord");
        let apps = paths.data_dir.join("applications");
        let units = paths.config_dir.join("systemd/user");
        let docs = paths.home.join("Documents");

        std::fs::create_dir_all(&d_cfg).unwrap();
        std::fs::create_dir_all(&d_data).unwrap();
        std::fs::create_dir_all(&d_cache).unwrap();
        std::fs::create_dir_all(&d_sandbox).unwrap();
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&units).unwrap();
        std::fs::create_dir_all(&docs).unwrap();

        std::fs::write(d_cfg.join("settings.json"), b"1234").unwrap();
        std::fs::write(d_data.join("db"), b"123456").unwrap();
        std::fs::write(d_cache.join("cache.bin"), b"12345678").unwrap();
        std::fs::write(d_sandbox.join("state"), b"1234567890").unwrap();
        std::fs::write(
            apps.join("discord-custom.desktop"),
            "[Desktop Entry]\nName=Discord\nExec=discord --start\n",
        )
        .unwrap();
        std::fs::write(
            units.join("discord-rpc.service"),
            "[Service]\nExecStart=/usr/bin/discord\n",
        )
        .unwrap();
        std::fs::write(docs.join("discord"), b"user notes").unwrap();
        std::fs::create_dir_all(paths.home.join(".discord")).unwrap();
        std::fs::write(paths.home.join(".discord/token"), b"abc").unwrap();

        let pkg = InstalledPackage {
            manager: "flatpak",
            canonical_id: "com.discordapp.Discord".into(),
            display_name: "Discord".into(),
            extra_identifiers: vec!["com.discordapp.Discord".into()],
            uninstall_cmd: vec![],
            standalone_paths: vec![],
            installed_size_bytes: 0,
        };
        let query = ScanQuery::from_packages("discord", &[pkg]);

        let shallow = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
        let found_paths: Vec<&PathBuf> = shallow.artifacts.iter().map(|a| &a.path).collect();
        assert!(found_paths.contains(&&d_cfg));
        assert!(found_paths.contains(&&d_data));
        assert!(found_paths.contains(&&d_cache));
        assert!(found_paths.contains(&&d_sandbox));
        assert!(found_paths.contains(&&apps.join("discord-custom.desktop")));
        assert!(found_paths.contains(&&units.join("discord-rpc.service")));
        assert!(!found_paths.contains(&&paths.home.join(".discord")));
        assert!(!found_paths.contains(&&docs.join("discord")));

        let deep = scan_package_residuals(&query, &paths, &cfg, &guard, true).unwrap();
        assert!(
            deep.artifacts
                .iter()
                .any(|a| a.path == paths.home.join(".discord"))
        );
    }

    #[test]
    fn scan_system_health_finds_orphans_broken_desktops_and_dead_symlinks() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(paths.config_dir.join("ghost-app")).unwrap();
        std::fs::write(paths.config_dir.join("ghost-app/conf"), b"x").unwrap();
        std::fs::create_dir_all(paths.config_dir.join("retro-uninstaller")).unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/ghost.desktop"),
            "[Desktop Entry]\nName=Ghost\nExec=missing-ghost-binary --flag\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        symlink(
            "/nonexistent/binary",
            paths.home.join(".local/bin/dead-link"),
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            health
                .orphan_residuals
                .iter()
                .any(|a| a.path == paths.config_dir.join("ghost-app"))
        );
        assert!(
            !health
                .orphan_residuals
                .iter()
                .any(|a| a.path.ends_with("retro-uninstaller"))
        );
        assert!(
            health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("ghost.desktop"))
        );
        assert!(
            health
                .dead_symlinks
                .iter()
                .any(|a| a.path.ends_with("dead-link"))
        );
    }

    #[test]
    fn scan_cleanable_caches_excludes_retro_uninstaller_backups() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        std::fs::create_dir_all(paths.cache_dir.join("mesa_shader_cache")).unwrap();
        std::fs::write(paths.cache_dir.join("mesa_shader_cache/s.bin"), b"123").unwrap();
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::write(paths.backup_dir().join("keep.tar.gz"), b"important").unwrap();

        let res = scan_cleanable_caches(None, &paths, &guard).unwrap();
        assert!(
            res.artifacts
                .iter()
                .any(|a| a.path == paths.cache_dir.join("mesa_shader_cache"))
        );
        assert!(
            !res.artifacts
                .iter()
                .any(|a| a.path.to_string_lossy().contains("retro-uninstaller"))
        );
    }

    #[test]
    fn scan_query_does_not_split_version_dots_and_orphans_skip_appimages_and_chromium_locks() {
        let q = ScanQuery::from_packages("python3.12", &[]);
        assert!(!q.matches_name("12"));

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(paths.home.join("Applications")).unwrap();
        std::fs::write(
            paths.home.join("Applications/Obsidian-1.7.0.AppImage"),
            b"elf",
        )
        .unwrap();
        std::fs::create_dir_all(paths.config_dir.join("obsidian")).unwrap();
        std::fs::write(paths.config_dir.join("mimeapps.list"), b"[Default]\n").unwrap();
        std::fs::create_dir_all(paths.config_dir.join("chromium")).unwrap();
        symlink(
            "myhost-99999",
            paths.config_dir.join("chromium/SingletonLock"),
        )
        .unwrap();

        // Quoted exec with spaces that exists vs uninstalled flatpak desktop entry
        std::fs::create_dir_all(paths.system_opt.join("My App")).unwrap();
        std::fs::write(paths.system_opt.join("My App/run"), b"bin").unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/myapp.desktop"),
            format!(
                "[Desktop Entry]\nName=My App\nExec=\"{}\" --flag\n",
                paths.system_opt.join("My App/run").display()
            ),
        )
        .unwrap();
        std::fs::write(
            paths.data_dir.join("applications/missing-flatpak.desktop"),
            "[Desktop Entry]\nName=Gone\nExec=/usr/bin/flatpak run com.gone.App\n",
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            !health
                .orphan_residuals
                .iter()
                .any(|a| a.path.ends_with("obsidian") || a.path.ends_with("mimeapps.list"))
        );
        assert!(
            !health
                .dead_symlinks
                .iter()
                .any(|a| a.path.ends_with("SingletonLock"))
        );
        assert!(
            !health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("myapp.desktop"))
        );
        assert!(
            health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("missing-flatpak.desktop"))
        );
    }

    #[test]
    fn scans_rc_files_aur_caches_fish_completions_and_autostart_entries() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let rc_file = paths.config_dir.join("obsidianrc");
        let noise_rc = paths.config_dir.join("obrc");
        std::fs::write(&rc_file, b"k=v").unwrap();
        std::fs::write(&noise_rc, b"ignore").unwrap();

        let yay_pkg = paths.cache_dir.join("yay/obsidian-bin");
        let paru_pkg = paths.cache_dir.join("paru/clone/obsidian-git");
        let fish_comp = paths
            .cache_dir
            .join("fish/generated_completions/obsidian.fish");
        let autostart = paths.config_dir.join("autostart/obsidian-tray.desktop");
        std::fs::create_dir_all(&yay_pkg).unwrap();
        std::fs::create_dir_all(&paru_pkg).unwrap();
        std::fs::create_dir_all(fish_comp.parent().unwrap()).unwrap();
        std::fs::create_dir_all(autostart.parent().unwrap()).unwrap();
        std::fs::write(yay_pkg.join("PKGBUILD"), b"pkg").unwrap();
        std::fs::write(paru_pkg.join("PKGBUILD"), b"pkg").unwrap();
        std::fs::write(&fish_comp, b"complete -c obsidian").unwrap();
        std::fs::write(
            &autostart,
            "[Desktop Entry]\nName=Obsidian Tray\nExec=obsidian --tray\n",
        )
        .unwrap();

        let query = ScanQuery::from_packages("obsidian", &[]);
        let res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
        let found: Vec<&PathBuf> = res.artifacts.iter().map(|a| &a.path).collect();

        assert!(found.contains(&&rc_file));
        assert!(!found.contains(&&noise_rc));
        assert!(found.contains(&&yay_pkg));
        assert!(found.contains(&&paru_pkg));
        assert!(found.contains(&&fish_comp));
        assert!(found.contains(&&autostart));

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, true).unwrap();
        assert!(
            !health
                .orphan_residuals
                .iter()
                .any(|a| a.path.ends_with("yay") || a.path.ends_with("paru"))
        );
    }

    #[test]
    fn generic_rdns_tail_does_not_match_desktop_directories_and_flags_broken_flatpak_with_args() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(paths.data_dir.join("desktop-directories")).unwrap();
        std::fs::write(
            paths.data_dir.join("desktop-directories/apps.directory"),
            b"[Desktop Entry]\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.data_dir.join("TelegramDesktop")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("telegram")).unwrap();

        let tg_pkg = InstalledPackage {
            manager: "flatpak",
            canonical_id: "org.telegram.desktop".into(),
            display_name: "org.telegram.desktop (Telegram Desktop)".into(),
            extra_identifiers: vec!["org.telegram.desktop".into(), "Telegram Desktop".into()],
            uninstall_cmd: vec![],
            standalone_paths: vec![],
            installed_size_bytes: 0,
        };
        let query = ScanQuery::from_packages("telegram", &[tg_pkg]);
        let res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
        assert!(
            !res.artifacts
                .iter()
                .any(|a| a.path.ends_with("desktop-directories")),
            "generic '.desktop' tail must not match desktop-directories"
        );
        assert!(res.artifacts.iter().any(|a| a.path.ends_with("telegram")));

        // Real flatpak desktop file with --branch/--arch/--command flags + /usr/bin/env launcher
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/real-flatpak.desktop"),
            "[Desktop Entry]\nName=Gone\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=gone com.gone.App @@u %u @@\n",
        )
        .unwrap();
        std::fs::write(
            paths.data_dir.join("applications/env-missing.desktop"),
            "[Desktop Entry]\nName=EnvMissing\nExec=/usr/bin/env FOO=1 missing-env-bin --run\n",
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("real-flatpak.desktop"))
        );
        assert!(
            health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("env-missing.desktop"))
        );

        // Multi-ExecStart systemd unit matches second ExecStart= binary
        std::fs::create_dir_all(paths.config_dir.join("systemd/user")).unwrap();
        std::fs::write(
            paths.config_dir.join("systemd/user/custom.service"),
            "[Service]\nExecStart=/bin/true\nExecStart=/usr/bin/telegram\n",
        )
        .unwrap();
        let tg_res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
        assert!(
            tg_res
                .artifacts
                .iter()
                .any(|a| a.path.ends_with("custom.service"))
        );
    }
}
