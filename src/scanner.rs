pub mod desktop;
pub mod references;
pub mod reverse;
pub mod sandbox;
pub mod system;
pub mod systemd;
pub mod xdg;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::disktree::size::path_size;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, collect_installed_inventory, collect_manager_orphans,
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
        let norm_collapsed: String = norm.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        for term in &self.terms {
            if norm == *term || rdns_tok == Some(term.as_str()) {
                return true;
            }
            if term.contains([' ', '-', '_']) {
                let term_collapsed: String =
                    term.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                if term_collapsed.len() >= 4 && norm_collapsed == term_collapsed {
                    return true;
                }
            }
            if term.len() >= 4 {
                for tail in ["desktop", "app", "client", "gui", "linux"] {
                    if norm.len() == term.len() + tail.len()
                        && norm.starts_with(term.as_str())
                        && norm.ends_with(tail)
                    {
                        return true;
                    }
                }
            }
            const GENERIC_PREFIX_TERMS: &[&str] = &[
                "gnome",
                "kde",
                "plasma",
                "xfce",
                "lxqt",
                "mate",
                "cinnamon",
                "freedesktop",
                "gtk",
                "qt",
                "qt5",
                "qt6",
                "gnu",
                "linux",
                "xdg",
                "system",
                "python",
                "node",
                "git",
                "obs",
                "org",
                "com",
                "net",
                "app",
            ];
            const SAFE_COMPONENT_SUFFIXES: &[&str] = &[
                "bin",
                "git",
                "hg",
                "svn",
                "nightly",
                "stable",
                "unstable",
                "snapshot",
                "beta",
                "dev",
                "canary",
                "esr",
                "appimage",
                "desktop",
                "app",
                "client",
                "gui",
                "cli",
                "tray",
                "custom",
                "rpc",
                "daemon",
                "helper",
                "agent",
                "service",
                "autostart",
                "browser",
                "qt",
                "qt5",
                "qt6",
                "gtk",
            ];
            for sep in ['-', '_', '.'] {
                let prefix = format!("{term}{sep}");
                if let Some(rest) = norm.strip_prefix(&prefix) {
                    let is_version_rest = (sep != '.' || rest.starts_with('v'))
                        && (rest.chars().next().is_some_and(|c| c.is_ascii_digit())
                            || (rest.starts_with('v')
                                && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit())));
                    let is_safe_component = SAFE_COMPONENT_SUFFIXES.iter().any(|suf| {
                        rest == *suf
                            || rest.starts_with(&format!("{suf}-"))
                            || rest.starts_with(&format!("{suf}_"))
                            || rest.starts_with(&format!("{suf}."))
                    });
                    let is_specific_long_term =
                        term.len() >= 5 && !GENERIC_PREFIX_TERMS.contains(&term.as_str());
                    if is_version_rest || is_safe_component || is_specific_long_term {
                        return true;
                    }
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
    pub broken_systemd: Vec<Artifact>,
    pub broken_mimeapps: Vec<references::ConfigReference>,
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

pub(crate) type DirCache = HashMap<PathBuf, Vec<(String, PathBuf)>>;

pub(crate) fn scan_dir_matches(
    dir: &Path,
    category: ArtifactCategory,
    query: &ScanQuery,
    collector: &mut ScanCollector<'_>,
    reason: &str,
    dir_cache: Option<&DirCache>,
) {
    if let Some(cached) = dir_cache.and_then(|c| c.get(dir)) {
        for (name, path) in cached {
            if query.matches_name(name) {
                collector.push(category, path.clone(), reason);
            }
        }
        return;
    }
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
    dir_cache: DirCache,
}

impl ResidualIndex {
    pub(crate) fn build(
        paths: &SystemPaths,
        config: &Config,
        deep: bool,
        cancel: &AtomicBool,
    ) -> Self {
        let mut dirs = vec![
            paths.config_dir.clone(),
            paths.data_dir.clone(),
            paths.cache_dir.clone(),
            paths.cache_dir.join("yay"),
            paths.cache_dir.join("paru/clone"),
            paths.cache_dir.join("fish/generated_completions"),
            paths.state_dir.clone(),
            paths.home.join(".var/app"),
            paths.home.join("snap"),
            paths.system_etc.clone(),
            paths.system_opt.clone(),
            paths.system_var.join("log"),
            paths.system_var.join("cache"),
            paths.system_var.join("lib"),
        ];
        if deep {
            dirs.push(paths.home.clone());
        }
        for raw in &config.paths.custom_scan_dirs {
            let expanded = paths.expand_tilde(raw);
            if !dirs.contains(&expanded) {
                dirs.push(expanded);
            }
        }
        let mut dir_cache = HashMap::new();
        for dir in dirs {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if dir_cache.contains_key(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let list: Vec<(String, PathBuf)> = entries
                .flatten()
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .collect();
            dir_cache.insert(dir, list);
        }
        Self {
            desktop: desktop::DesktopIndex::build(paths, cancel),
            systemd: systemd::SystemdIndex::build(paths, cancel),
            dir_cache,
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

    xdg::scan_residuals(
        query,
        paths,
        config,
        deep,
        Some(&index.dir_cache),
        &mut collector,
    );
    sandbox::scan_residuals(query, paths, Some(&index.dir_cache), &mut collector);
    system::scan_residuals(query, paths, Some(&index.dir_cache), &mut collector);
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

    xdg::scan_residuals(query, paths, config, deep, None, &mut collector);
    sandbox::scan_residuals(query, paths, None, &mut collector);
    system::scan_residuals(query, paths, None, &mut collector);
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
    let inventory = collect_installed_inventory(runner, paths);
    let installed_ids = &inventory.ids;
    let path_bins = xdg::collect_path_executables(paths);

    let mut orphan_collector = ScanCollector::new(guard);
    if inventory.failed_managers.is_empty() {
        xdg::scan_orphans(paths, installed_ids, &path_bins, &mut orphan_collector);
    }
    sandbox::scan_orphans_with_status(
        paths,
        installed_ids,
        inventory.flatpak_ok,
        inventory.snap_ok,
        &mut orphan_collector,
    );
    let orphan_residuals = orphan_collector.finish().artifacts;
    let manager_orphans = collect_manager_orphans(runner);

    if orphans_only {
        return Ok(SystemHealthScan {
            orphan_residuals,
            broken_desktops: Vec::new(),
            broken_systemd: Vec::new(),
            broken_mimeapps: Vec::new(),
            dead_symlinks: Vec::new(),
            manager_orphans,
        });
    }

    let mut desktop_collector = ScanCollector::new(guard);
    desktop::scan_broken(paths, installed_ids, &mut desktop_collector);

    let mut systemd_collector = ScanCollector::new(guard);
    systemd::scan_broken_units(paths, &mut systemd_collector);

    let known_desktops = desktop::collect_known_desktop_ids(paths);
    let broken_mimeapps = references::scan_broken_mimeapps(paths, &known_desktops);

    let mut link_collector = ScanCollector::new(guard);
    systemd::scan_dead_symlinks(paths, &mut link_collector);

    Ok(SystemHealthScan {
        orphan_residuals,
        broken_desktops: desktop_collector.finish().artifacts,
        broken_systemd: systemd_collector.finish().artifacts,
        broken_mimeapps,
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

/// Scans `~/.config/mimeapps.list` for broken `.desktop` handler references.
pub fn scan_broken_mimeapps_for_paths(paths: &SystemPaths) -> Vec<references::ConfigReference> {
    let known = desktop::collect_known_desktop_ids(paths);
    references::scan_broken_mimeapps(paths, &known)
}

/// Removes dangling `.desktop` handlers on the specified 1-based lines of `~/.config/mimeapps.list`.
pub fn clean_broken_mimeapps_for_paths(
    paths: &SystemPaths,
    broken_lines: &[usize],
    guard: &SafetyGuard,
) -> Result<usize> {
    let mimeapps = paths.config_dir.join("mimeapps.list");
    let known = desktop::collect_known_desktop_ids(paths);
    references::clean_broken_mimeapps_lines(&mimeapps, broken_lines, &known, guard)
}

/// Removes dangling `.desktop` handlers matching `(mime_key, token)` entries in `~/.config/mimeapps.list`.
pub fn clean_broken_mimeapps_entries_for_paths(
    paths: &SystemPaths,
    targets: &[(String, Vec<String>)],
    guard: &SafetyGuard,
) -> Result<usize> {
    let mimeapps = paths.config_dir.join("mimeapps.list");
    let known = desktop::collect_known_desktop_ids(paths);
    references::clean_broken_mimeapps_entries(&mimeapps, targets, &known, guard)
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

        // Protected core $HOME dotfiles (.bashrc, .ssh, .gnupg, .gitconfig) are never matched by deep scan
        std::fs::write(paths.home.join(".bashrc"), b"export PATH=$PATH\n").unwrap();
        std::fs::create_dir_all(paths.home.join(".ssh")).unwrap();
        let bash_q = ScanQuery::from_packages("bash", &[]);
        let bash_deep = scan_package_residuals(&bash_q, &paths, &cfg, &guard, true).unwrap();
        assert!(
            !bash_deep
                .artifacts
                .iter()
                .any(|a| a.path == paths.home.join(".bashrc"))
        );
        let ssh_q = ScanQuery::from_packages("ssh", &[]);
        let ssh_deep = scan_package_residuals(&ssh_q, &paths, &cfg, &guard, true).unwrap();
        assert!(
            !ssh_deep
                .artifacts
                .iter()
                .any(|a| a.path == paths.home.join(".ssh"))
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
        std::fs::create_dir_all(paths.config_dir.join("smfl")).unwrap();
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
                .any(|a| a.path.ends_with("smfl"))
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
    fn scan_cleanable_caches_excludes_smfl_backups() {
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
                .any(|a| a.path.to_string_lossy().contains("smfl"))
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

    #[test]
    fn scan_query_matches_camelcase_avoids_short_prefix_and_residual_index_matches_uncached() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // CamelCase / collapsed matching ('telegram-desktop' -> 'TelegramDesktop')
        let tg = ScanQuery::from_packages("telegram-desktop", &[]);
        assert!(tg.matches_name("TelegramDesktop"));

        // Short <3-char terms do not match separator-prefixed longer names ('go' -> 'google-chrome')
        let go = ScanQuery::from_packages("go", &[]);
        assert!(go.matches_name("go"));
        assert!(!go.matches_name("google-chrome"));
        assert!(!go.matches_name("go-task"));

        // Nested system .desktop directory + XDG/sandbox/system artifacts via ResidualIndex
        std::fs::create_dir_all(paths.system_usr_share.join("applications/extra")).unwrap();
        std::fs::write(
            paths
                .system_usr_share
                .join("applications/extra/nested-app.desktop"),
            "[Desktop Entry]\nName=NestedApp\nExec=nested-app\n",
        )
        .unwrap();
        let desktop_apps = desktop::list_system_desktop_apps(&paths);
        assert!(
            desktop_apps
                .iter()
                .any(|a| a.exec_bin_lower.as_deref() == Some("nested-app"))
        );

        std::fs::create_dir_all(paths.config_dir.join("telegram-desktop")).unwrap();
        std::fs::write(paths.config_dir.join("telegram-desktop/s.ini"), b"1").unwrap();
        std::fs::create_dir_all(paths.home.join(".var/app/org.telegram.desktop")).unwrap();

        let cancel = AtomicBool::new(false);
        let idx = ResidualIndex::build(&paths, &cfg, false, &cancel);
        let with_idx =
            scan_package_residuals_with_index(&tg, &idx, &paths, &cfg, &guard, false).unwrap();
        let without_idx = scan_package_residuals(&tg, &paths, &cfg, &guard, false).unwrap();
        let paths_a: BTreeSet<_> = with_idx.artifacts.iter().map(|a| &a.path).collect();
        let paths_b: BTreeSet<_> = without_idx.artifacts.iter().map(|a| &a.path).collect();
        assert_eq!(paths_a, paths_b);
        assert!(paths_a.contains(&paths.config_dir.join("telegram-desktop")));
    }

    #[test]
    fn scan_system_health_detects_broken_systemd_units_and_dangling_mimeapps() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Create a real binary in paths.path_dirs[0] and a valid NoDisplay .desktop handler
        std::fs::create_dir_all(&paths.path_dirs[0]).unwrap();
        std::fs::write(paths.path_dirs[0].join("valid-bin"), b"ok").unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/valid.desktop"),
            "[Desktop Entry]\nName=Valid\nExec=valid-bin\nNoDisplay=true\n",
        )
        .unwrap();

        // Systemd user units: valid, optional (- prefix), and genuinely broken
        let unit_dir = paths.config_dir.join("systemd/user");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::write(
            unit_dir.join("ok.service"),
            "[Service]\nExecStart=valid-bin --fg\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("opt.service"),
            "[Service]\nExecStart=-/nonexistent/opt-bin\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("dead.service"),
            "[Service]\nExecStart=/nonexistent/dead-daemon --serve\n",
        )
        .unwrap();

        // mimeapps.list with shared line (valid + gone), pure broken line, and Removed Associations
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let mimeapps = paths.config_dir.join("mimeapps.list");
        std::fs::write(
            &mimeapps,
            "[Default Applications]\ntext/plain=valid.desktop;gone.desktop;\nx-scheme-handler/foo=deleted-app.desktop;\n[Removed Associations]\ntext/html=gone.desktop;\n",
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert_eq!(health.broken_systemd.len(), 1);
        assert!(health.broken_systemd[0].path.ends_with("dead.service"));

        assert_eq!(health.broken_mimeapps.len(), 2);
        assert!(health.broken_mimeapps.iter().all(|r| r.is_mimeapps));
        assert!(
            health
                .broken_mimeapps
                .iter()
                .any(|r| r.line_preview.contains("gone.desktop"))
        );
        assert!(
            health
                .broken_mimeapps
                .iter()
                .any(|r| r.line_preview.contains("deleted-app.desktop"))
        );

        let lines: Vec<usize> = health
            .broken_mimeapps
            .iter()
            .map(|r| r.line_number)
            .collect();
        let known = desktop::collect_known_desktop_ids(&paths);
        let removed =
            references::clean_broken_mimeapps_lines(&mimeapps, &lines, &known, &guard).unwrap();
        assert_eq!(removed, 2);
        let updated = std::fs::read_to_string(&mimeapps).unwrap();
        let default_sec = updated.split("[Removed Associations]").next().unwrap();
        assert!(default_sec.contains("text/plain=valid.desktop;"));
        assert!(!default_sec.contains("gone.desktop"));
        assert!(!updated.contains("deleted-app.desktop"));
        assert!(updated.contains("[Removed Associations]\ntext/html=gone.desktop;"));
    }

    #[test]
    fn final_review_systemd_combined_prefix_percent_home_and_flatpak_mime() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Install a real binary under ~/.local/bin/my-daemon for %h/ expansion
        std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        std::fs::write(paths.home.join(".local/bin/my-daemon"), b"ok").unwrap();

        let unit_dir = paths.config_dir.join("systemd/user");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::write(
            unit_dir.join("combo.service"),
            "[Service]\nExecStart=@-/nonexistent/optional-helper\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("spec.service"),
            "[Service]\nExecStart=%h/.local/bin/my-daemon --fg\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("runtime.service"),
            "[Service]\nExecStart=%t/custom/socket-helper\n",
        )
        .unwrap();

        // Flatpak desktop entry referenced in mimeapps.list must NOT be flagged
        std::fs::create_dir_all(paths.data_dir.join("flatpak/exports/share/applications")).unwrap();
        std::fs::write(
            paths
                .data_dir
                .join("flatpak/exports/share/applications/org.example.App.desktop"),
            "[Desktop Entry]\nName=Ex\nExec=flatpak run org.example.App\n",
        )
        .unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.config_dir.join("mimeapps.list"),
            "[Default Applications]\ntext/plain=org.example.App.desktop;\n",
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            health.broken_systemd.is_empty(),
            "unexpected broken systemd: {:?}",
            health.broken_systemd
        );
        assert!(
            health.broken_mimeapps.is_empty(),
            "unexpected broken mimeapps: {:?}",
            health.broken_mimeapps
        );
    }

    #[test]
    fn health_does_not_flag_active_browsers_hidden_wrappers_or_failed_sandbox_queries() {
        struct BrowserAndFailingSandboxRunner;
        impl CommandRunner for BrowserAndFailingSandboxRunner {
            fn is_available(&self, program: &str) -> bool {
                matches!(program, "pacman" | "flatpak" | "snap")
            }
            fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
                match (program, args) {
                    ("pacman", ["-Qi"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name : google-chrome-stable\nInstalled Size : 300.00 MiB\nInstall Reason : Explicitly installed\n\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Ql"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "google-chrome-stable /usr/share/applications/google-chrome.desktop\ngoogle-chrome-stable /opt/google/chrome/google-chrome\n".into(),
                        stderr: String::new(),
                    }),
                    ("flatpak", ["list", "--app", "--columns=application,name,size"])
                    | ("flatpak", ["list", "--app", "--columns=application,name"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "com.brave.Browser\tBrave Browser\t200 MB\n".into(),
                        stderr: String::new(),
                    }),
                    // Simulate stopped snapd returning non-zero!
                    ("snap", ["list"]) => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: "error: cannot communicate with server\n".into(),
                    }),
                    _ => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Active browser & wrapper/hidden .desktop folders
        std::fs::create_dir_all(paths.config_dir.join("BraveSoftware")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("google-chrome")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("wrapperapp")).unwrap();
        std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        std::fs::write(paths.home.join(".local/bin/wrap-bin"), b"#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/wrapperapp.desktop"),
            "[Desktop Entry]\nName=Wrapper App\nNoDisplay=true\nExec=sh -c \"exec wrap-bin --tray\"\n",
        )
        .unwrap();

        // Active/failed snap dirs and snap/common + snap/<pkg>_<instance>
        std::fs::create_dir_all(paths.home.join("snap/common")).unwrap();
        std::fs::create_dir_all(paths.home.join("snap/firefox_123")).unwrap();

        let health =
            scan_system_health(&paths, &cfg, &guard, &BrowserAndFailingSandboxRunner, true)
                .unwrap();
        let orphan_paths: Vec<String> = health
            .orphan_residuals
            .iter()
            .map(|a| a.path.to_string_lossy().into_owned())
            .collect();

        assert!(
            orphan_paths.is_empty(),
            "expected no false orphans for active browsers, hidden wrappers, snap common, or failed snapd, got: {orphan_paths:?}"
        );
    }

    #[test]
    fn scan_query_avoids_generic_rdns_and_short_prefix_collateral() {
        assert_eq!(reverse_dns_app_token("org.gnome.desktop"), None);
        assert_eq!(reverse_dns_app_token("org.kde.client"), None);
        assert_eq!(reverse_dns_app_token("org.freedesktop.app"), None);
        assert_eq!(
            reverse_dns_app_token("org.telegram.desktop"),
            Some("telegram")
        );

        let gnome_pkg = ScanQuery::from_packages("org.gnome.Desktop", &[]);
        assert!(!gnome_pkg.matches_name("gnome-shell"));
        assert!(!gnome_pkg.matches_name("gnome-control-center"));

        let kde_pkg = ScanQuery::from_packages("org.kde.Client", &[]);
        assert!(!kde_pkg.matches_name("kdeconnect"));

        let git_pkg = ScanQuery::from_packages("git", &[]);
        assert!(git_pkg.matches_name("git"));
        assert!(!git_pkg.matches_name("git-cola"));
        assert!(!git_pkg.matches_name("git-lfs"));

        let obs_pkg = ScanQuery::from_packages("obs", &[]);
        assert!(obs_pkg.matches_name("obs"));
        assert!(!obs_pkg.matches_name("obs-random-plugin"));
    }

    #[test]
    fn health_handles_desktop_workdir_nix_profile_mimeapps_drift_and_systemd_continuations() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // 1. .desktop with Path= working dir + relative Exec=./launch-app
        let app_dir = paths.system_opt.join("custombundle");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(app_dir.join("launch-app"), b"bin").unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/custombundle.desktop"),
            format!(
                "[Desktop Entry]\nName=CustomBundle\nPath={}\nExec=./launch-app --flag\n",
                app_dir.display()
            ),
        )
        .unwrap();

        // 2. Nix profile desktop entry used in mimeapps.list + nested applications/sub/nested.desktop
        let nix_apps = paths.home.join(".nix-profile/share/applications");
        std::fs::create_dir_all(&nix_apps).unwrap();
        std::fs::write(
            nix_apps.join("nix-browser.desktop"),
            "[Desktop Entry]\nName=NixBrowser\nExec=nix-browser\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications/sub")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/sub/nested.desktop"),
            "[Desktop Entry]\nName=Nested\nExec=sh\n",
        )
        .unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.config_dir.join("mimeapps.list"),
            "[Default Applications]\ntext/html=nix-browser.desktop;\nx-scheme-handler/x=sub-nested.desktop;\n",
        )
        .unwrap();

        // 3. Systemd unit with trailing `\` line continuations invoking nonexistent binary
        let unit_dir = paths.config_dir.join("systemd/user");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::write(
            unit_dir.join("multiline.service"),
            "[Service]\nExecStart=/usr/bin/env \\\n  FOO=1 \\\n  /nonexistent/cont-daemon --fg\n",
        )
        .unwrap();

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            !health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("custombundle.desktop")),
            ".desktop with Path= relative Exec=./launch-app should not be flagged broken: {:?}",
            health.broken_desktops
        );
        assert!(
            health.broken_mimeapps.is_empty(),
            "Nix profile & sub-nested.desktop in mimeapps.list should be known: {:?}",
            health.broken_mimeapps
        );
        assert!(
            health
                .broken_systemd
                .iter()
                .any(|a| a.path.ends_with("multiline.service")),
            "multiline ExecStart= continuation missing binary should be flagged: {:?}",
            health.broken_systemd
        );

        // 4. $XDG_DATA_DIRS lookup recognizes extra colonized data roots
        let xdg_extra = dir.path().join("custom_xdg_share");
        std::fs::create_dir_all(xdg_extra.join("applications")).unwrap();
        std::fs::write(
            xdg_extra.join("applications/xdg-app.desktop"),
            "[Desktop Entry]\nName=XdgApp\nExec=sh\n",
        )
        .unwrap();
        let xdg_known = desktop::collect_known_desktop_ids_with_xdg(
            &paths,
            Some(&format!(
                "{}:{}",
                xdg_extra.display(),
                dir.path().join("missing_xdg").display()
            )),
        );
        assert!(xdg_known.contains("xdg-app.desktop"));

        // 5. clean_broken_mimeapps_entries remains accurate after line number shifts between scan & clean
        let mime_file = paths.config_dir.join("mimeapps.list");
        std::fs::write(
            &mime_file,
            "[Default Applications]\ntext/plain=sub-nested.desktop;gone-a.desktop;\n",
        )
        .unwrap();
        let scanned_ref = references::scan_broken_mimeapps(&paths, &xdg_known);
        assert_eq!(scanned_ref.len(), 1);
        let parsed =
            references::parse_mime_entry_from_preview(&scanned_ref[0].line_preview).unwrap();
        // Mutate file externally before cleaning to shift line numbers from line 2 -> line 5
        std::fs::write(
            &mime_file,
            "# shifted line 1\n# shifted line 2\n# shifted line 3\n[Default Applications]\ntext/plain=sub-nested.desktop;gone-a.desktop;\n",
        )
        .unwrap();
        let cleaned =
            references::clean_broken_mimeapps_entries(&mime_file, &[parsed], &xdg_known, &guard)
                .unwrap();
        assert_eq!(cleaned, 1);
        let after = std::fs::read_to_string(&mime_file).unwrap();
        assert!(after.contains("text/plain=sub-nested.desktop;"));
        assert!(!after.contains("gone-a.desktop"));
    }

    #[test]
    fn review_fixes_dead_multi_sh_wrapper_symlinked_nix_dir_and_systemd_purge_continuation() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // 1. Dead multi-command `sh -c "cd ... && ./deadbin"` MUST be flagged broken & NOT protect orphan
        std::fs::create_dir_all(paths.config_dir.join("deadwrap")).unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/deadwrap.desktop"),
            format!(
                "[Desktop Entry]\nName=DeadWrap\nPath={}\nExec=sh -c \"cd {} && ./missing-wrap-bin\"\n",
                paths.system_opt.display(),
                paths.system_opt.display(),
            ),
        )
        .unwrap();

        // 2. Symlinked ~/.nix-profile/share/applications dir (common on NixOS/Home Manager)
        let real_nix_apps = dir.path().join("nix_store_apps");
        std::fs::create_dir_all(&real_nix_apps).unwrap();
        std::fs::write(
            real_nix_apps.join("hm-tool.desktop"),
            "[Desktop Entry]\nName=HmTool\nExec=sh\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.home.join(".nix-profile/share")).unwrap();
        symlink(
            &real_nix_apps,
            paths.home.join(".nix-profile/share/applications"),
        )
        .unwrap();
        let known = desktop::collect_known_desktop_ids(&paths);
        assert!(
            known.contains("hm-tool.desktop"),
            "symlinked nix profile applications dir should be indexed: {known:?}"
        );

        // 3. SystemdIndex::build parses multiline ExecStart=\ continuations during purge residual scans
        std::fs::create_dir_all(paths.config_dir.join("systemd/user")).unwrap();
        let ml_unit = paths.config_dir.join("systemd/user/ml-purge.service");
        std::fs::write(
            &ml_unit,
            "[Service]\nExecStart=/usr/bin/env \\\n  FOO=1 \\\n  /usr/bin/mywrappeddaemon --fg\n",
        )
        .unwrap();
        let q = ScanQuery::from_packages("mywrappeddaemon", &[]);
        let ml_res = scan_package_residuals(&q, &paths, &cfg, &guard, false).unwrap();
        assert!(
            ml_res.artifacts.iter().any(|a| a.path == ml_unit),
            "multiline systemd unit must match purge query: {:?}",
            ml_res.artifacts
        );

        let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
        assert!(
            health
                .broken_desktops
                .iter()
                .any(|a| a.path.ends_with("deadwrap.desktop")),
            "dead multi-statement sh -c wrapper must be flagged broken: {:?}",
            health.broken_desktops
        );
        assert!(
            health
                .orphan_residuals
                .iter()
                .any(|a| a.path.ends_with("deadwrap")),
            "dead multi-statement sh -c wrapper must NOT shield XDG orphan: {:?}",
            health.orphan_residuals
        );
    }

    #[test]
    fn active_configs_from_aliases_tool_bins_companion_suffixes_and_infra_are_never_orphans() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Simulated active host apps/bins outside /usr/bin:
        // ~/.local/bin/agy, ~/.local/bin/horizon-launcher, /opt/lampp/bin/mysql, ~/.local/share/nvim/mason/bin/intelephense
        let local_bin = paths.home.join(".local/bin");
        let lampp_bin = paths.system_opt.join("lampp/bin");
        let mason_bin = paths.data_dir.join("nvim/mason/bin");
        std::fs::create_dir_all(&local_bin).unwrap();
        std::fs::create_dir_all(&lampp_bin).unwrap();
        std::fs::create_dir_all(&mason_bin).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let exec_mode = std::fs::Permissions::from_mode(0o755);
            for bin_path in [
                local_bin.join("agy"),
                local_bin.join("horizon-launcher"),
                lampp_bin.join("mysql"),
                mason_bin.join("intelephense"),
            ] {
                std::fs::write(&bin_path, b"#!/bin/sh\n").unwrap();
                std::fs::set_permissions(&bin_path, exec_mode.clone()).unwrap();
            }
        }

        // Active XDG configs/data/caches that previously had false orphan reports
        for rel_cfg in [
            "BraveSoftware",
            "unity3d",
            "unity-hub",
            "mozc",
            "qalculate",
            "cachyos",
            "antigravity",
            "qtvirtualkeyboard",
            "horizon-launcher-location",
            "intelephense",
        ] {
            std::fs::create_dir_all(paths.config_dir.join(rel_cfg)).unwrap();
        }
        for rel_data in [
            "mysqldb",
            "shelly-icons",
            "sounds",
            "color-schemes",
            "remoteview",
        ] {
            std::fs::create_dir_all(paths.data_dir.join(rel_data)).unwrap();
        }
        for rel_cache in [
            "BraveSoftware",
            "cachyos-km",
            "QtProject",
            "debuginfod_client",
            "typescript",
        ] {
            std::fs::create_dir_all(paths.cache_dir.join(rel_cache)).unwrap();
        }

        // Genuine orphans (uninstalled apps + companion dirs whose parent app is uninstalled)
        for gen_orphan in ["spicetify", "spicetify-themes", "ghostapp"] {
            std::fs::create_dir_all(paths.config_dir.join(gen_orphan)).unwrap();
        }

        struct HostPkgRunner;
        impl CommandRunner for HostPkgRunner {
            fn is_available(&self, program: &str) -> bool {
                program == "pacman"
            }
            fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
                match (program, args) {
                    ("pacman", ["-Qq"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: [
                            "brave-origin-bin",
                            "unityhub",
                            "fcitx5-mozc",
                            "libqalculate",
                            "cachyos-hello",
                            "cachyos-kernel-manager",
                            "qt6-virtualkeyboard",
                            "qt6-base",
                            "shelly",
                            "neovim",
                        ]
                        .join("\n"),
                        stderr: String::new(),
                    }),
                    _ => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }

        let health = scan_system_health(&paths, &cfg, &guard, &HostPkgRunner, false).unwrap();
        let orphan_names: Vec<String> = health
            .orphan_residuals
            .iter()
            .filter_map(|a| a.path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();

        for expected_protected in [
            "BraveSoftware",
            "unity3d",
            "unity-hub",
            "mozc",
            "qalculate",
            "cachyos",
            "antigravity",
            "qtvirtualkeyboard",
            "horizon-launcher-location",
            "intelephense",
            "mysqldb",
            "shelly-icons",
            "sounds",
            "color-schemes",
            "remoteview",
            "cachyos-km",
            "QtProject",
            "debuginfod_client",
            "typescript",
        ] {
            assert!(
                !orphan_names.iter().any(|n| n == expected_protected),
                "active dir '{expected_protected}' must NOT be flagged as orphan; orphans={orphan_names:?}"
            );
        }

        for expected_orphan in ["spicetify", "spicetify-themes", "ghostapp"] {
            assert!(
                orphan_names.iter().any(|n| n == expected_orphan),
                "genuine leftover '{expected_orphan}' SHOULD be flagged as orphan; orphans={orphan_names:?}"
            );
        }
    }
}
