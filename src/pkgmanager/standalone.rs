use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, InstalledPackage, PackageManager};
use crate::safety::SafetyGuard;

pub struct StandaloneManager;

fn is_executable_binary(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Equivalent to `which -a <query>` across `$PATH` and standard local binary folders.
pub fn find_path_executables(query: &str, paths: &SystemPaths) -> Vec<PathBuf> {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    for dir in paths.path_dirs.iter().cloned().chain([
        paths.home.join(".local/bin"),
        paths.home.join("bin"),
        paths.system_local_bin.clone(),
    ]) {
        if dir != paths.home && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let mut hits = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case(q_trimmed) {
                let path = entry.path();
                if is_executable_binary(&path) && !hits.contains(&path) {
                    hits.push(path);
                }
            }
        }
    }
    hits
}

pub(crate) fn normalized_standalone_base(entry_name: &str) -> String {
    const ARCH_AND_CHANNEL_SUFFIXES: &[&str] = &[
        "-x86_64",
        "_x86_64",
        ".x86_64",
        "-x86-64",
        "_x86-64",
        "-amd64",
        "_amd64",
        ".amd64",
        "-aarch64",
        "_aarch64",
        ".aarch64",
        "-arm64",
        "_arm64",
        ".arm64",
        "-i386",
        "_i386",
        "-i686",
        "_i686",
        "-linux",
        "_linux",
        "-appimage",
        "_appimage",
        "-portable",
        "-bin",
        "-nightly",
        "-stable",
        "-beta",
        "-dev",
    ];
    let lower = entry_name.to_ascii_lowercase();
    let mut s = lower
        .strip_suffix(".appimage")
        .unwrap_or(&lower)
        .to_string();
    loop {
        let mut stripped_any = false;
        for suf in ARCH_AND_CHANNEL_SUFFIXES {
            if let Some(prefix) = s.strip_suffix(suf)
                && !prefix.is_empty()
            {
                s = prefix.to_string();
                stripped_any = true;
                break;
            }
        }
        if !stripped_any {
            break;
        }
    }
    for (idx, sep) in s.match_indices(['-', '_', '.']) {
        if idx == 0 {
            continue;
        }
        let rest = &s[idx + 1..];
        let starts_ver = rest.chars().next().is_some_and(|c| c.is_ascii_digit())
            || (rest.starts_with('v')
                && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit()));
        let is_dot_v_only = sep == "." && !rest.starts_with('v');
        if starts_ver && !is_dot_v_only {
            return s[..idx].to_string();
        }
    }
    s
}

pub(crate) fn normalized_standalone_stems(entry_name: &str) -> Vec<String> {
    let lower = entry_name.to_ascii_lowercase();
    let mut stems = vec![lower.clone()];
    let no_ext = lower.strip_suffix(".appimage").unwrap_or(&lower);
    if no_ext != lower {
        stems.push(no_ext.to_string());
    }
    let base = normalized_standalone_base(entry_name);
    if !stems.contains(&base) {
        stems.push(base);
    }
    stems
}

fn matches_standalone_name(entry_name: &str, query_lower: &str) -> bool {
    let lower = entry_name.to_ascii_lowercase();
    if lower == query_lower {
        return true;
    }
    let stem = lower.strip_suffix(".appimage").unwrap_or(&lower);
    if stem == query_lower {
        return true;
    }
    let entry_base = normalized_standalone_base(&lower);
    if entry_base == query_lower {
        return true;
    }
    let query_base = normalized_standalone_base(query_lower);
    !query_base.is_empty() && query_base != query_lower && entry_base == query_base
}

const OPT_VENDOR_NAMESPACES: &[&str] = &["google", "microsoft", "jetbrains", "mozilla"];

fn is_container_dir(path: &Path, check_vendor_name: bool) -> bool {
    if check_vendor_name
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
        && OPT_VENDOR_NAMESPACES
            .iter()
            .any(|v| v.eq_ignore_ascii_case(name))
    {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    let mut saw_child = false;
    for entry in entries.flatten() {
        saw_child = true;
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let fname = entry.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            if matches!(
                fname.to_ascii_lowercase().as_str(),
                "bin" | "lib" | "lib64" | "share" | "resources" | "usr" | "etc"
            ) {
                return false;
            }
            continue;
        }
        if fname.to_ascii_lowercase().ends_with(".appimage") {
            continue;
        }
        return false;
    }
    saw_child
}

fn is_standalone_candidate(path: &Path, dir_allows_bundle_dir: bool) -> bool {
    let Ok(link_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if link_meta.file_type().is_symlink() {
        return std::fs::metadata(path).is_ok_and(|m| m.is_file());
    }
    if link_meta.is_dir() {
        return dir_allows_bundle_dir;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
    {
        return link_meta.is_file();
    }
    is_executable_binary(path)
}

#[derive(Default)]
pub(crate) struct StandaloneIndex {
    candidates: Vec<(String, PathBuf)>,
    all_names: Vec<String>,
}

fn is_system_non_standalone_exec(bin_path: &Path, paths: &SystemPaths) -> bool {
    let check_prefix = |p: &Path| {
        p.starts_with("/usr/")
            || p.starts_with("/bin/")
            || p.starts_with("/sbin/")
            || p.starts_with("/lib/")
            || p.starts_with("/lib64/")
            || p.starts_with("/snap/")
            || p.starts_with("/var/lib/flatpak/")
            || p.starts_with("/nix/store/")
            || p.starts_with("/run/")
            || p.starts_with(paths.backup_dir())
            || p.starts_with(paths.legacy_backup_dir())
            || p.starts_with(paths.data_dir.join("Trash"))
            || p.starts_with(paths.data_dir.join("flatpak"))
    };
    if check_prefix(bin_path) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(bin_path)
        && check_prefix(&canon)
    {
        return true;
    }
    false
}

impl StandaloneIndex {
    fn push_candidate(&mut self, name: String, path: PathBuf) {
        if !self.candidates.iter().any(|(_, p)| p == &path) {
            self.all_names.push(name.clone());
            self.candidates.push((name, path));
        }
    }

    fn scan_bundle_dir(&mut self, dir: &Path, depth: u8, max_depth: u8, is_opt_root: bool) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if path.is_dir() {
                if depth < max_depth && is_container_dir(&path, is_opt_root && depth == 1) {
                    self.scan_bundle_dir(&path, depth + 1, max_depth, is_opt_root);
                } else {
                    self.push_candidate(name, path);
                }
            } else if is_standalone_candidate(&path, false) {
                self.push_candidate(name, path);
            }
        }
    }

    pub(crate) fn build(paths: &SystemPaths) -> Self {
        let mut index = Self::default();
        for dir in [
            paths.home.join(".local/bin"),
            paths.home.join("bin"),
            paths.home.join(".cargo/bin"),
            paths.system_local_bin.clone(),
        ] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if is_standalone_candidate(&path, false) {
                    index.push_candidate(name, path);
                }
            }
        }

        for (bundle_root, is_opt_root) in [
            (paths.home.join("Applications"), false),
            (paths.home.join("opt"), true),
            (paths.system_opt.clone(), true),
        ] {
            if bundle_root != paths.home {
                index.scan_bundle_dir(&bundle_root, 1, 3, is_opt_root);
            }
        }

        let downloads = paths.home.join("Downloads");
        if let Ok(entries) = std::fs::read_dir(&downloads) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.to_ascii_lowercase().ends_with(".appimage") {
                    let path = entry.path();
                    if is_standalone_candidate(&path, false) {
                        index.push_candidate(name, path);
                    }
                }
            }
        }

        let user_apps = paths.data_dir.join("applications");
        if let Ok(entries) = std::fs::read_dir(&user_apps) {
            for entry in entries.flatten() {
                let d_path = entry.path();
                if d_path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let Some(stem) = d_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                let Some(meta) = crate::scanner::desktop::parse_desktop_file(&d_path) else {
                    continue;
                };
                if meta.no_display || meta.hidden {
                    continue;
                }
                let Some((bin, _)) = meta
                    .exec
                    .as_deref()
                    .and_then(crate::scanner::desktop::extract_exec_cmd_and_args)
                else {
                    continue;
                };
                let bin_path = PathBuf::from(&bin);
                if !bin_path.is_absolute() || is_system_non_standalone_exec(&bin_path, paths) {
                    continue;
                }
                if !is_executable_binary(&bin_path) {
                    continue;
                }
                if index
                    .candidates
                    .iter()
                    .any(|(_, p)| bin_path == *p || bin_path.starts_with(p))
                {
                    continue;
                }
                index.push_candidate(stem, bin_path);
            }
        }

        index
    }

    pub(crate) fn find_package(&self, query: &str) -> Option<InstalledPackage> {
        let q_lower = query.to_ascii_lowercase();
        let mut matched: Vec<PathBuf> = self
            .candidates
            .iter()
            .filter(|(name, _)| matches_standalone_name(name, &q_lower))
            .map(|(_, p)| p.clone())
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched.sort();
        matched.dedup();
        Some(InstalledPackage {
            manager: "standalone",
            canonical_id: normalized_standalone_base(query),
            display_name: format!("{query} ({} standalone binary/dir)", matched.len()),
            extra_identifiers: vec![query.to_string()],
            uninstall_cmd: Vec::new(),
            standalone_paths: matched,
            installed_size_bytes: 0,
        })
    }

    pub(crate) fn remove_paths_matching(
        &mut self,
        owned_opt_roots: &std::collections::BTreeSet<PathBuf>,
    ) {
        if owned_opt_roots.is_empty() {
            return;
        }
        self.candidates.retain(|(_, p)| {
            !owned_opt_roots
                .iter()
                .any(|owned| p == owned || p.starts_with(owned))
        });
        self.all_names = self.candidates.iter().map(|(n, _)| n.clone()).collect();
    }

    pub(crate) fn installed_stems(&self) -> Vec<String> {
        self.all_names
            .iter()
            .flat_map(|name| normalized_standalone_stems(name))
            .collect()
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::TempDir;

    #[test]
    fn standalone_normalization_recursion_vendor_filtering_and_strict_matching() {
        assert_eq!(normalized_standalone_base("App-x86_64.AppImage"), "app");
        assert_eq!(normalized_standalone_base("Helium-v0.5.AppImage"), "helium");
        assert_eq!(normalized_standalone_base("App_1.0.AppImage"), "app");
        assert_eq!(
            normalized_standalone_base("Zen-1.0.0-aarch64.AppImage"),
            "zen"
        );

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());

        // 1. Nested ~/Applications/Browsers/Zen.AppImage + ~/.cargo/bin + ~/opt/tarapp
        let browsers_dir = paths.home.join("Applications/Browsers");
        std::fs::create_dir_all(&browsers_dir).unwrap();
        let zen_ai = browsers_dir.join("Zen-v1.2-x86_64.AppImage");
        std::fs::write(&zen_ai, b"appimage").unwrap();

        let cargo_bin_dir = paths.home.join(".cargo/bin");
        std::fs::create_dir_all(&cargo_bin_dir).unwrap();
        let cargo_tool = cargo_bin_dir.join("ripgrep-custom");
        std::fs::write(&cargo_tool, b"elf").unwrap();
        std::fs::set_permissions(&cargo_tool, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 2. ~/bin/git and ~/bin/git-sync + broken symlink & non-exec file
        let bin_dir = paths.home.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let git_bin = bin_dir.join("git");
        let git_sync = bin_dir.join("git-sync");
        let readme = bin_dir.join("not-a-tool");
        std::fs::write(&git_bin, b"elf").unwrap();
        std::fs::write(&git_sync, b"elf").unwrap();
        std::fs::write(&readme, b"doc").unwrap();
        std::fs::set_permissions(&git_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&git_sync, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&readme, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink("/nonexistent/ghosttool", bin_dir.join("broken-ghost")).unwrap();

        // 3. /opt/google/chrome vendor container vs app dir
        std::fs::create_dir_all(paths.system_opt.join("google/chrome")).unwrap();
        std::fs::write(paths.system_opt.join("google/chrome/chrome"), b"elf").unwrap();

        // 4. Custom tarball referenced via ~/.local/share/applications/*.desktop
        let custom_dir = paths.home.join("tarballs/coolapp");
        std::fs::create_dir_all(&custom_dir).unwrap();
        let custom_bin = custom_dir.join("coolapp-run");
        std::fs::write(&custom_bin, b"elf").unwrap();
        std::fs::set_permissions(&custom_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/coolapp.desktop"),
            format!(
                "[Desktop Entry]\nName=CoolApp\nExec={}\n",
                custom_bin.display()
            ),
        )
        .unwrap();

        let idx = StandaloneIndex::build(&paths);
        let stems = idx.installed_stems();

        assert!(
            stems.contains(&"zen".to_string()),
            "missing nested zen stem: {stems:?}"
        );
        assert!(
            stems.contains(&"ripgrep-custom".to_string()),
            "missing .cargo/bin stem: {stems:?}"
        );
        assert!(
            !stems.contains(&"not-a-tool".to_string()),
            "non-exec leaked into installed_stems"
        );
        assert!(
            !stems.contains(&"broken-ghost".to_string()),
            "broken symlink leaked into installed_stems"
        );
        assert!(
            !stems.contains(&"google".to_string()),
            "/opt/google vendor dir leaked as standalone stem: {stems:?}"
        );
        assert!(idx.find_package("zen").is_some());
        assert!(idx.find_package("chrome").is_some());
        assert!(idx.find_package("coolapp").is_some());

        let git_pkg = idx.find_package("git").unwrap();
        assert_eq!(git_pkg.standalone_paths, vec![git_bin]);
        assert!(!git_pkg.standalone_paths.contains(&git_sync));

        // Ensure normalized AppImage variants match their active XDG config without duplicate orphan entries
        std::fs::write(browsers_dir.join("Helium-v0.5.AppImage"), b"appimage").unwrap();
        std::fs::create_dir_all(paths.config_dir.join("helium")).unwrap();
        let cfg = crate::config::Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        struct NoPkgRunner;
        impl CommandRunner for NoPkgRunner {
            fn is_available(&self, _p: &str) -> bool {
                false
            }
            fn run(&self, _p: &str, _a: &[&str]) -> Result<crate::pkgmanager::CommandOutput> {
                Ok(crate::pkgmanager::CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }
        let apps = crate::ui::tui::scanner_bg::scan_apps_sync(
            &paths,
            &cfg,
            &guard,
            &NoPkgRunner,
            false,
            &cancel,
            &mut |_| {},
        );
        let helium_hits: Vec<_> = apps
            .iter()
            .filter(|a| a.name.to_ascii_lowercase().contains("helium"))
            .collect();
        assert_eq!(
            helium_hits.len(),
            1,
            "helium split into orphan + standalone: {helium_hits:?}"
        );
        assert!(!helium_hits[0].is_orphan);

        // 5. Native-owned /opt/google/chrome must NOT duplicate into standalone `chrome` entry
        struct ChromeNativeRunner;
        impl CommandRunner for ChromeNativeRunner {
            fn is_available(&self, p: &str) -> bool {
                p == "pacman"
            }
            fn run(&self, p: &str, args: &[&str]) -> Result<crate::pkgmanager::CommandOutput> {
                match (p, args) {
                    ("pacman", ["-Qi"]) => Ok(crate::pkgmanager::CommandOutput {
                        status_code: 0,
                        stdout: "Name : google-chrome-stable\nInstalled Size : 300 MiB\nInstall Reason : Explicitly installed\n\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Ql"]) => Ok(crate::pkgmanager::CommandOutput {
                        status_code: 0,
                        stdout: "google-chrome-stable /opt/google/chrome/chrome\ngoogle-chrome-stable /usr/share/applications/google-chrome.desktop\n".into(),
                        stderr: String::new(),
                    }),
                    _ => Ok(crate::pkgmanager::CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }
        let native_apps = crate::ui::tui::scanner_bg::scan_apps_sync(
            &paths,
            &cfg,
            &guard,
            &ChromeNativeRunner,
            false,
            &cancel,
            &mut |_| {},
        );
        let standalone_chrome: Vec<_> = native_apps
            .iter()
            .filter(|a| a.manager == "standalone" && a.name.eq_ignore_ascii_case("chrome"))
            .collect();
        assert!(
            standalone_chrome.is_empty(),
            "native-owned /opt/google/chrome must not duplicate as standalone: {standalone_chrome:?}"
        );

        // 6. Exclude /nix/store, /snap, /var/lib/flatpak, /lib* from standalone .desktop discovery
        assert!(is_system_non_standalone_exec(
            Path::new("/nix/store/abc-foo/bin/foo"),
            &paths
        ));
        assert!(is_system_non_standalone_exec(
            Path::new("/snap/firefox/123/bin/firefox"),
            &paths
        ));
        assert!(is_system_non_standalone_exec(
            Path::new("/var/lib/flatpak/exports/bin/app"),
            &paths
        ));
        assert!(is_system_non_standalone_exec(
            Path::new("/lib64/ld-linux.so.2"),
            &paths
        ));
    }
}
