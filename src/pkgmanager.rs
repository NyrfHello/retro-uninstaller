pub mod apt;
pub mod dnf;
pub mod flatpak;
pub mod pacman;
pub mod snap;
pub mod standalone;
pub mod zypper;

use std::collections::BTreeSet;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait CommandRunner: Send + Sync {
    fn is_available(&self, program: &str) -> bool;
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput>;
    fn run_interactive(&self, program: &str, args: &[&str]) -> Result<i32> {
        Ok(self.run(program, args)?.status_code)
    }
}

#[derive(Debug, Clone)]
pub struct RealCommandRunner {
    pub path_dirs: Vec<PathBuf>,
}

impl RealCommandRunner {
    pub fn from_paths(paths: &SystemPaths) -> Self {
        Self {
            path_dirs: paths.path_dirs.clone(),
        }
    }
}

impl CommandRunner for RealCommandRunner {
    fn is_available(&self, program: &str) -> bool {
        if program.contains('/') {
            return is_executable_file(Path::new(program));
        }
        self.path_dirs
            .iter()
            .map(|dir| dir.join(program))
            .any(|cand| is_executable_file(&cand))
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let out = Command::new(program)
            .env("LC_ALL", "C")
            .args(args)
            .output()?;
        Ok(CommandOutput {
            status_code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn run_interactive(&self, program: &str, args: &[&str]) -> Result<i32> {
        let status = Command::new(program).args(args).status()?;
        Ok(status.code().unwrap_or(-1))
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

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

const GENERIC_REVERSE_DNS_TAILS: &[&str] = &[
    "desktop", "app", "client", "gui", "cli", "linux", "bin", "browser",
];

const PKG_VARIANT_SUFFIXES: &[&str] = &[
    "-appimage",
    "-nightly",
    "-stable",
    "-unstable",
    "-snapshot",
    "-developer",
    "-beta",
    "-dev",
    "-canary",
    "-bin",
    "-git",
    "-esr",
    "-hg",
    "-svn",
];

const RDNS_PREFIXES: &[&str] = &[
    "com.", "org.", "net.", "io.", "dev.", "app.", "me.", "uk.", "de.", "fr.", "ch.", "ru.", "jp.",
    "tv.", "im.", "sh.", "cc.", "co.", "edu.", "gov.", "re.", "xyz.", "page.", "ink.", "one.",
    "rocks.", "social.", "studio.", "cloud.", "cafe.", "moe.", "pm.", "eu.", "nl.", "se.", "fi.",
    "ca.", "au.", "br.",
];

pub(crate) fn is_reverse_dns(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains('.') && RDNS_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

const GENERIC_REVERSE_DNS_NAMESPACES: &[&str] = &[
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
    "mozilla",
    "google",
    "microsoft",
    "apple",
    "gnu",
    "linux",
    "xdg",
    "system",
    "org",
    "com",
    "net",
    "io",
    "dev",
    "app",
];

/// Extracts the meaningful app identifier segment from a reverse-DNS ID,
/// stepping back one segment when the final token is generic (e.g. `org.telegram.desktop` -> `telegram`),
/// while refusing to promote broad desktop/vendor namespace prefixes like `gnome` or `kde`.
pub(crate) fn reverse_dns_app_token(id_lower: &str) -> Option<&str> {
    if !is_reverse_dns(id_lower) {
        return None;
    }
    let mut segs = id_lower.rsplit('.');
    let last = segs.next()?;
    if GENERIC_REVERSE_DNS_TAILS.contains(&last) {
        let prev = segs.next()?;
        if segs.next().is_some()
            && prev.len() >= 2
            && !GENERIC_REVERSE_DNS_NAMESPACES.contains(&prev)
        {
            return Some(prev);
        }
        return None;
    }
    (!GENERIC_REVERSE_DNS_NAMESPACES.contains(&last) && last.len() >= 2).then_some(last)
}

pub(crate) fn is_generic_launcher_exec(bin_lower: &str) -> bool {
    matches!(
        bin_lower,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "env"
            | "python"
            | "python3"
            | "perl"
            | "ruby"
            | "node"
            | "nodejs"
            | "electron"
            | "java"
            | "javaw"
            | "wine"
            | "wine64"
            | "pkexec"
            | "sudo"
            | "xdg-open"
            | "gio"
            | "flatpak"
            | "snap"
            | "steam-runtime"
            | "files"
            | "terminal"
    )
}

#[derive(Debug, Clone, Default)]
pub struct InstalledInventory {
    pub ids: BTreeSet<String>,
    pub failed_managers: BTreeSet<&'static str>,
    pub flatpak_ok: bool,
    pub snap_ok: bool,
}

const BROWSER_FAMILY_PREFIX_ALIASES: &[(&str, &[&str])] = &[
    ("brave", &["bravesoftware", "brave", "brave-browser"]),
    ("google-chrome", &["google-chrome", "chrome"]),
    ("chromium", &["chromium", "chromium-browser"]),
    ("microsoft-edge", &["microsoft-edge", "edge"]),
    ("vivaldi", &["vivaldi"]),
    ("opera", &["opera"]),
];

const EXACT_APP_ALIASES: &[(&str, &[&str])] = &[
    ("firefox", &["mozilla", "firefox"]),
    ("firefox-developer-edition", &["mozilla", "firefox"]),
    ("firefox-esr", &["mozilla", "firefox"]),
    ("firefox-nightly", &["mozilla", "firefox"]),
    ("firefox-beta", &["mozilla", "firefox"]),
    ("chrome", &["google-chrome", "chrome"]),
    ("ungoogled-chromium", &["chromium", "chromium-browser"]),
    ("chromium-browser", &["chromium"]),
    ("edge", &["microsoft-edge", "edge"]),
    ("librewolf", &["librewolf"]),
    ("librewolf-community", &["librewolf"]),
    ("floorp", &["floorp"]),
    ("thorium", &["thorium", "thorium-browser"]),
    ("thorium-browser", &["thorium", "thorium-browser"]),
    ("waterfox", &["waterfox"]),
    ("helium", &["helium", "helium-browser"]),
    ("helium-browser", &["helium", "helium-browser"]),
    ("torbrowser", &["torbrowser", "tor-browser", "tor browser"]),
    (
        "torbrowser-launcher",
        &["torbrowser", "tor-browser", "tor browser"],
    ),
    ("tor-browser", &["torbrowser", "tor-browser", "tor browser"]),
    ("zen", &["zen", "zen-browser"]),
    ("zen-browser", &["zen", "zen-browser"]),
    ("zen_browser", &["zen", "zen-browser"]),
    ("zen-twilight", &["zen", "zen-browser"]),
    ("visual-studio-code", &["code"]),
    ("vscode", &["code"]),
    ("hyprland", &["hypr"]),
    ("neovim", &["nvim"]),
    ("heroic-games-launcher", &["heroic"]),
    ("com.heroicgameslauncher.hgl", &["heroic"]),
    ("obs-studio", &["obs"]),
    ("jetbrains-toolbox", &["jetbrains"]),
    ("intellij-idea-community", &["jetbrains"]),
    ("intellij-idea-ultimate", &["jetbrains"]),
    ("pycharm", &["jetbrains"]),
    ("pycharm-community", &["jetbrains"]),
    ("pycharm-professional", &["jetbrains"]),
    ("clion", &["jetbrains"]),
    ("webstorm", &["jetbrains"]),
    ("goland", &["jetbrains"]),
    ("rustrover", &["jetbrains"]),
    ("rider", &["jetbrains"]),
    ("datagrip", &["jetbrains"]),
    ("phpstorm", &["jetbrains"]),
    ("rubymine", &["jetbrains"]),
    ("unityhub", &["unity3d", "unity-hub", "unityhub", "unity"]),
    ("unity", &["unity3d", "unity-hub", "unityhub", "unity"]),
    ("agy", &["antigravity", "agy"]),
    ("antigravity", &["antigravity", "agy"]),
    ("mysql", &["mysqldb", "mysql"]),
    ("mysqld", &["mysqldb", "mysql"]),
    ("mariadb", &["mysqldb", "mysql"]),
    ("mariadbd", &["mysqldb", "mysql"]),
    ("lampp", &["mysqldb", "mysql"]),
    ("cachyos-kernel-manager", &["cachyos-km", "cachyos"]),
];

fn is_generic_pkg_subtoken(tok: &str) -> bool {
    matches!(
        tok,
        "gtk"
            | "gtk2"
            | "gtk3"
            | "gtk4"
            | "qt"
            | "qt5"
            | "qt6"
            | "qtbase"
            | "configtool"
            | "common"
            | "data"
            | "bin"
            | "lib"
            | "libs"
            | "devel"
            | "dev"
            | "headers"
            | "doc"
            | "docs"
            | "utils"
            | "tools"
            | "plugins"
            | "plugin"
            | "theme"
            | "themes"
            | "icons"
            | "wayland"
            | "x11"
            | "chinese-addons"
            | "table-extra"
    )
}

fn expand_ecosystem_prefix_aliases(key: &str, out: &mut BTreeSet<String>) {
    for distro in ["cachyos", "garuda", "endeavouros", "manjaro"] {
        if key.starts_with(distro) && key.as_bytes().get(distro.len()) == Some(&b'-') {
            out.insert(distro.to_string());
        }
    }
    for ime_prefix in ["fcitx5-", "fcitx-", "ibus-"] {
        if let Some(rest) = key.strip_prefix(ime_prefix)
            && rest.len() >= 2
            && !is_generic_pkg_subtoken(rest)
        {
            out.insert(rest.to_string());
        }
    }
    if let Some(rest) = key.strip_prefix("lib")
        && rest.len() >= 4
        && !is_generic_pkg_subtoken(rest)
    {
        out.insert(rest.to_string());
    }
    if matches!(
        key,
        "qt5" | "qt6" | "qt5ct" | "qt6ct" | "qt5-base" | "qt6-base"
    ) {
        out.insert("qtproject".to_string());
    }
    for qt_prefix in ["qt5-", "qt6-"] {
        if let Some(rest) = key.strip_prefix(qt_prefix)
            && rest.len() >= 3
            && !is_generic_pkg_subtoken(rest)
        {
            out.insert(format!("qt{rest}"));
        }
    }
}

/// Expands a lowercased installed package/binary identifier with its reverse-DNS app token,
/// iteratively stripped packaging suffixes (e.g. `foo-bin-git` -> `foo-bin`, `foo`),
/// ecosystem/library/IME prefixes (`fcitx5-mozc`, `libqalculate`, `qt6-virtualkeyboard`),
/// and well-known XDG folder / browser aliases.
pub(crate) fn expand_installed_aliases(id_lower: &str, out: &mut BTreeSet<String>) {
    out.insert(id_lower.to_string());
    let mut keys: Vec<&str> = vec![id_lower];
    if let Some(tok) = reverse_dns_app_token(id_lower) {
        out.insert(tok.to_string());
        keys.push(tok);
    }
    let mut cur = id_lower;
    loop {
        let mut stripped_any = false;
        for suffix in PKG_VARIANT_SUFFIXES {
            if let Some(stripped) = cur.strip_suffix(suffix)
                && stripped.len() >= 2
            {
                out.insert(stripped.to_string());
                cur = stripped;
                keys.push(cur);
                stripped_any = true;
                break;
            }
        }
        if !stripped_any {
            break;
        }
    }
    for key in keys {
        expand_ecosystem_prefix_aliases(key, out);
        for (prefix, aliases) in BROWSER_FAMILY_PREFIX_ALIASES {
            if key
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            {
                for alias in *aliases {
                    out.insert((*alias).to_string());
                }
            }
        }
        for (exact, aliases) in EXACT_APP_ALIASES {
            if key == *exact {
                for alias in *aliases {
                    out.insert((*alias).to_string());
                }
            }
        }
    }
}

pub fn collect_installed_inventory(
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> InstalledInventory {
    let mut inv = InstalledInventory {
        ids: BTreeSet::new(),
        failed_managers: BTreeSet::new(),
        flatpak_ok: true,
        snap_ok: true,
    };

    for mgr in detect_available(runner) {
        let name = mgr.name();
        if name == "flatpak" {
            match flatpak::try_list_installed_apps(runner) {
                Some(apps) => {
                    for entry in apps {
                        let id_trimmed = entry.app_id.trim();
                        if !id_trimmed.is_empty() {
                            expand_installed_aliases(
                                &id_trimmed.to_ascii_lowercase(),
                                &mut inv.ids,
                            );
                        }
                        let app_name = entry.app_name.trim();
                        if !app_name.is_empty() {
                            expand_installed_aliases(&app_name.to_ascii_lowercase(), &mut inv.ids);
                        }
                    }
                }
                None => {
                    inv.flatpak_ok = false;
                    inv.failed_managers.insert("flatpak");
                }
            }
            continue;
        }
        if name == "snap" {
            match snap::try_list_installed_snaps(runner) {
                Some(snaps) => {
                    for s in snaps {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                        }
                    }
                }
                None => {
                    inv.snap_ok = false;
                    inv.failed_managers.insert("snap");
                }
            }
            continue;
        }

        let batch_opt = match name {
            "pacman" => pacman::list_batch_packages(runner),
            "apt" => apt::list_batch_packages(runner, paths),
            "dnf" | "zypper" => rpm_list_batch(name, runner),
            _ => None,
        };
        if let Some(batch) = batch_opt {
            for info in batch {
                let trimmed = info.name.trim();
                if !trimmed.is_empty() {
                    expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                }
                for stem in &info.desktop_stems {
                    let s = stem.trim().to_ascii_lowercase();
                    if !s.is_empty() && !is_generic_launcher_exec(&s) {
                        expand_installed_aliases(&s, &mut inv.ids);
                    }
                }
                for extra in &info.extra_identifiers {
                    let e = extra.trim().to_ascii_lowercase();
                    if !e.is_empty() && !is_generic_launcher_exec(&e) {
                        expand_installed_aliases(&e, &mut inv.ids);
                    }
                }
            }
            continue;
        }

        match mgr.list_installed_names_checked(runner, paths) {
            Some(names) => {
                for raw in names {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        expand_installed_aliases(&trimmed.to_ascii_lowercase(), &mut inv.ids);
                    }
                }
            }
            None => {
                inv.failed_managers.insert(name);
            }
        }
    }

    for sys_app in crate::scanner::desktop::list_system_desktop_apps(paths) {
        let active = sys_app.exec_present
            || sys_app
                .flatpak_app_id_lower
                .as_deref()
                .is_some_and(|fp| inv.ids.contains(fp));
        if !active {
            continue;
        }
        expand_installed_aliases(&sys_app.stem_lower, &mut inv.ids);
        if let Some(ref wm) = sys_app.wm_class_lower {
            expand_installed_aliases(wm, &mut inv.ids);
        }
        if let Some(ref exec_bin) = sys_app.exec_bin_lower
            && !is_generic_launcher_exec(exec_bin)
        {
            expand_installed_aliases(exec_bin, &mut inv.ids);
        }
        for wrapped in &sys_app.wrapper_bins_lower {
            if !is_generic_launcher_exec(wrapped) {
                expand_installed_aliases(wrapped, &mut inv.ids);
            }
        }
        if let Some(ref disp) = sys_app.name_lower
            && !is_generic_launcher_exec(disp)
        {
            expand_installed_aliases(disp, &mut inv.ids);
        }
    }

    inv
}

pub fn collect_installed_identifiers(
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> BTreeSet<String> {
    collect_installed_inventory(runner, paths).ids
}

pub fn collect_manager_orphans(runner: &dyn CommandRunner) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for mgr in detect_available(runner) {
        for pkg in mgr.list_orphans(runner) {
            out.push((mgr.name().to_string(), pkg));
        }
    }
    out
}

pub fn is_effective_root() -> bool {
    #[cfg(unix)]
    {
        std::fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

pub(crate) fn maybe_sudo(args: &[&str], runner: &dyn CommandRunner) -> Vec<String> {
    let mut cmd = Vec::new();
    if !is_effective_root() && runner.is_available("sudo") {
        cmd.push("sudo".to_string());
    }
    cmd.extend(args.iter().map(|s| (*s).to_string()));
    cmd
}

pub(crate) fn try_lines_from_cmd(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
) -> Option<Vec<String>> {
    runner
        .run(program, args)
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| {
            o.stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
}

pub(crate) fn lines_from_cmd(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
) -> Vec<String> {
    try_lines_from_cmd(runner, program, args).unwrap_or_default()
}

pub(crate) fn parse_human_size(raw: &str) -> u64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "?" || trimmed == "-" {
        return 0;
    }
    let normalized = trimmed.replace(',', ".");
    let mut num_end = 0usize;
    for (idx, ch) in normalized.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return 0;
    }
    let Ok(val) = normalized[..num_end].parse::<f64>() else {
        return 0;
    };
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    let unit = normalized[num_end..].trim().to_ascii_lowercase();
    let mult: f64 = match unit.as_str() {
        "" | "b" | "byte" | "bytes" => 1.0,
        "kib" | "k" => 1024.0,
        "kb" => 1000.0,
        "mib" | "m" => 1024.0 * 1024.0,
        "mb" => 1000.0 * 1000.0,
        "gib" | "g" => 1024.0 * 1024.0 * 1024.0,
        "gb" => 1000.0 * 1000.0 * 1000.0,
        "tib" | "t" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "tb" => 1000.0 * 1000.0 * 1000.0 * 1000.0,
        _ => return 0,
    };
    let bytes = val * mult;
    if bytes >= u64::MAX as f64 {
        u64::MAX
    } else {
        bytes.round() as u64
    }
}

pub(crate) fn rpm_find_package(
    manager: &'static str,
    remove_cmd: &[&str],
    query: &str,
    runner: &dyn CommandRunner,
) -> Option<InstalledPackage> {
    let mut installed_size_bytes = 0u64;
    let size_out = runner.run("rpm", &["-q", "--qf", "%{SIZE}\\n", query]).ok();
    if let Some(ref out) = size_out
        && out.status_code == 0
    {
        installed_size_bytes = out
            .stdout
            .lines()
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
    } else {
        let info = runner.run("rpm", &["-q", query]).ok()?;
        if info.status_code != 0 {
            return None;
        }
    }
    let extra_identifiers = runner
        .run("rpm", &["-ql", query])
        .ok()
        .filter(|o| o.status_code == 0)
        .map(|o| extract_identifiers_from_filelist(&o.stdout))
        .unwrap_or_default();

    let mut args: Vec<&str> = remove_cmd.to_vec();
    args.push(query);
    Some(InstalledPackage {
        manager,
        canonical_id: query.to_string(),
        display_name: query.to_string(),
        extra_identifiers,
        uninstall_cmd: maybe_sudo(&args, runner),
        standalone_paths: Vec::new(),
        installed_size_bytes,
    })
}

pub(crate) fn rpm_try_list_installed(runner: &dyn CommandRunner) -> Option<Vec<String>> {
    try_lines_from_cmd(runner, "rpm", &["-qa", "--qf", "%{NAME}\\n"])
}

pub(crate) fn rpm_list_installed(runner: &dyn CommandRunner) -> Vec<String> {
    rpm_try_list_installed(runner).unwrap_or_default()
}

pub(crate) fn rpm_list_batch(
    manager: &'static str,
    runner: &dyn CommandRunner,
) -> Option<Vec<BatchPkgInfo>> {
    let out = runner
        .run("rpm", &["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"])
        .ok()?;
    if out.status_code != 0 {
        return None;
    }
    let mut name_to_idx: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut pkgs: Vec<BatchPkgInfo> = Vec::new();
    for line in out.stdout.lines() {
        let Some((name, size_s)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let size_bytes = size_s.trim().parse::<u64>().unwrap_or(0);
        if let Some(&idx) = name_to_idx.get(name) {
            pkgs[idx].installed_size_bytes =
                pkgs[idx].installed_size_bytes.saturating_add(size_bytes);
        } else {
            name_to_idx.insert(name.to_string(), pkgs.len());
            pkgs.push(BatchPkgInfo {
                manager,
                name: name.to_string(),
                installed_size_bytes: size_bytes,
                explicit: true,
                extra_identifiers: Vec::new(),
                desktop_stems: Vec::new(),
                opt_paths: Vec::new(),
            });
        }
    }
    if pkgs.is_empty() {
        return None;
    }

    if let Ok(files_out) = runner.run("rpm", &["-qa", "--qf", "[%{=NAME}\\t%{FILENAMES}\\n]"])
        && files_out.status_code == 0
    {
        let mut extra_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut desktop_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        let mut opt_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pkgs.len()];
        for line in files_out.stdout.lines() {
            let Some((pkg_name, path_part)) = line.split_once('\t') else {
                continue;
            };
            if let Some(&idx) = name_to_idx.get(pkg_name.trim()) {
                let p_trimmed = path_part.trim();
                record_filelist_path(
                    p_trimmed,
                    &mut extra_sets[idx],
                    Some(&mut desktop_sets[idx]),
                );
                if let Some(opt_rel) = extract_opt_bundle_rel(p_trimmed) {
                    opt_sets[idx].insert(opt_rel);
                }
            }
        }
        for (idx, pkg) in pkgs.iter_mut().enumerate() {
            pkg.extra_identifiers = std::mem::take(&mut extra_sets[idx]).into_iter().collect();
            pkg.desktop_stems = std::mem::take(&mut desktop_sets[idx]).into_iter().collect();
            pkg.opt_paths = std::mem::take(&mut opt_sets[idx]).into_iter().collect();
        }
    }

    Some(pkgs)
}

pub(crate) fn execute_uninstall_cmd(
    manager: &'static str,
    cmd: &[String],
    runner: &dyn CommandRunner,
    dry_run: bool,
) -> Result<String> {
    let joined = cmd.join(" ");
    if dry_run {
        return Ok(format!("Would execute {joined}"));
    }
    let Some((prog, args)) = cmd.split_first() else {
        return Err(SmflError::PackageManager {
            manager: manager.into(),
            message: "empty uninstall command".into(),
        });
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = runner.run_interactive(prog, &arg_refs)?;
    if code != 0 {
        return Err(SmflError::PackageManager {
            manager: manager.into(),
            message: format!("command `{joined}` exited with status {code}"),
        });
    }
    Ok(format!("Executed {joined}"))
}

/// Builds a readable `sudo rm -rf -- ...` command preview for confirmation popups and logs.
pub fn format_sudo_rm_preview(targets: &[PathBuf]) -> String {
    let mut cmd = String::from("sudo rm -rf --");
    for p in targets.iter().take(2) {
        cmd.push(' ');
        cmd.push_str(&p.display().to_string());
    }
    if targets.len() > 2 {
        cmd.push_str(&format!(" (+{} more)", targets.len() - 2));
    }
    cmd
}

/// Removes verified paths via `sudo rm -rf -- <paths...>` after checking every target
/// against `SafetyGuard`.
pub fn remove_paths_with_sudo(
    targets: &[PathBuf],
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    for p in targets {
        guard.check_deletable(p)?;
    }
    if !runner.is_available("sudo") {
        return Err(SmflError::Environment(
            "sudo is not available to remove root-owned targets".into(),
        ));
    }
    let mut args: Vec<String> = vec!["rm".into(), "-rf".into(), "--".into()];
    for p in targets {
        let s = p.to_str().ok_or_else(|| SmflError::SafetyViolation {
            path: p.clone(),
            reason: "non-UTF-8 path cannot be passed to sudo rm".into(),
        })?;
        args.push(s.to_string());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = runner.run_interactive("sudo", &arg_refs)?;
    if code != 0 {
        return Err(SmflError::PackageManager {
            manager: "sudo".into(),
            message: format!("command `sudo rm -rf` exited with status {code}"),
        });
    }
    Ok(())
}

pub(crate) fn extract_opt_bundle_rel(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("/opt/")?;
    let mut segs = rest.split('/').filter(|s| !s.is_empty());
    let first = segs.next()?;
    if matches!(
        first.to_ascii_lowercase().as_str(),
        "google" | "microsoft" | "jetbrains" | "mozilla"
    ) {
        segs.next().map(|sub| format!("{first}/{sub}"))
    } else {
        Some(first.to_string())
    }
}

pub(crate) fn record_filelist_path(
    trimmed: &str,
    ids: &mut BTreeSet<String>,
    desktop_stems: Option<&mut BTreeSet<String>>,
) {
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return;
    }
    let p = Path::new(trimmed);
    if let Some(ext) = p.extension().and_then(|e| e.to_str())
        && ext == "desktop"
        && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
    {
        ids.insert(stem.to_string());
        if let Some(stems) = desktop_stems
            && (trimmed.starts_with("/usr/share/applications/")
                || trimmed.starts_with("/usr/local/share/applications/"))
        {
            stems.insert(stem.to_string());
        }
    } else if p.parent() == Some(Path::new("/usr/bin"))
        && let Some(name) = p.file_name().and_then(|n| n.to_str())
    {
        ids.insert(name.to_string());
    } else if let Some(rest) = trimmed.strip_prefix("/opt/") {
        let mut segs = rest.split('/').filter(|s| !s.is_empty());
        if let (Some(first), second) = (segs.next(), segs.next()) {
            if matches!(
                first.to_ascii_lowercase().as_str(),
                "google" | "microsoft" | "jetbrains" | "mozilla"
            ) {
                if let Some(sub) = second {
                    ids.insert(sub.to_string());
                }
            } else {
                ids.insert(first.to_string());
            }
        }
        if p.parent()
            .and_then(|par| par.file_name())
            .and_then(|n| n.to_str())
            == Some("bin")
            && let Some(exec_name) = p.file_name().and_then(|n| n.to_str())
        {
            ids.insert(exec_name.to_string());
        }
    }
}

pub(crate) fn extract_identifiers_from_filelist(stdout: &str) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for line in stdout.lines() {
        record_filelist_path(line.trim(), &mut ids, None);
    }
    ids.into_iter().collect()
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathOwner {
    pub manager: &'static str,
    pub package: String,
    pub via_path: Option<PathBuf>,
}

/// Returns `true` when querying OS package ownership is meaningful (outside `$HOME`,
/// a symlink targeting a path outside `$HOME`, or inside `~/.var/app`).
pub fn should_query_system_owner(path: &Path, paths: &SystemPaths) -> bool {
    let var_app = paths.home.join(".var/app");
    path.starts_with(&var_app) || !system_owner_candidates(path, paths).is_empty()
}

fn system_owner_candidates(path: &Path, paths: &SystemPaths) -> Vec<(PathBuf, Option<PathBuf>)> {
    let resolved_home = std::fs::canonicalize(&paths.home).unwrap_or_else(|_| paths.home.clone());
    let is_home_path = |p: &Path| p.starts_with(&paths.home) || p.starts_with(&resolved_home);
    let is_symlink = std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    let mut candidates = Vec::new();
    if !is_home_path(path) {
        candidates.push((path.to_path_buf(), None));
    }
    if is_symlink
        && let Ok(canon) = std::fs::canonicalize(path)
        && canon != path
        && !is_home_path(&canon)
    {
        candidates.push((canon.clone(), Some(canon)));
    }
    candidates
}

/// Finds reverse package ownership for `path` using `pacman -Qo`, `dpkg -S`, `rpm -qf`,
/// or Flatpak `~/.var/app/<app-id>`. Symlinks under `$HOME` follow their canonical target
/// outside `$HOME`.
pub fn find_path_owners(
    path: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Vec<PathOwner> {
    let mut owners = Vec::new();
    let mut seen: BTreeSet<(&'static str, String)> = BTreeSet::new();

    if let Some(owner) = find_flatpak_app_owner(path, runner, paths)
        && seen.insert((owner.manager, owner.package.clone()))
    {
        owners.push(owner);
    }

    for (cand, via_path) in system_owner_candidates(path, paths) {
        let Some(cand_str) = cand.to_str() else {
            continue;
        };
        collect_native_owners(
            cand_str,
            via_path.as_deref(),
            runner,
            &mut seen,
            &mut owners,
        );
    }

    owners
}

fn find_flatpak_app_owner(
    path: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Option<PathOwner> {
    let var_app = paths.home.join(".var/app");
    let rel = path.strip_prefix(&var_app).ok()?;
    let app_id = rel.components().next()?.as_os_str().to_str()?;
    if app_id.is_empty() || !runner.is_available("flatpak") {
        return None;
    }
    let pkg = flatpak::FlatpakManager.find_package(app_id, runner, paths)?;
    if pkg.canonical_id != app_id {
        return None;
    }
    Some(PathOwner {
        manager: "flatpak",
        package: pkg.canonical_id,
        via_path: None,
    })
}

fn push_owner(
    manager: &'static str,
    package: String,
    via_path: Option<&Path>,
    seen: &mut BTreeSet<(&'static str, String)>,
    out: &mut Vec<PathOwner>,
) {
    let trimmed = package.trim();
    if trimmed.is_empty() {
        return;
    }
    if seen.insert((manager, trimmed.to_string())) {
        out.push(PathOwner {
            manager,
            package: trimmed.to_string(),
            via_path: via_path.map(Path::to_path_buf),
        });
    }
}

fn collect_native_owners(
    path_str: &str,
    via_path: Option<&Path>,
    runner: &dyn CommandRunner,
    seen: &mut BTreeSet<(&'static str, String)>,
    out: &mut Vec<PathOwner>,
) {
    if runner.is_available("pacman")
        && let Ok(res) = runner.run("pacman", &["-Qo", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            if let Some((_, rhs)) = line.split_once(" is owned by ")
                && let Some(pkg) = rhs.split_whitespace().next()
            {
                push_owner("pacman", pkg.to_string(), via_path, seen, out);
            }
        }
    }

    let dpkg_bin = if runner.is_available("dpkg") {
        Some("dpkg")
    } else if runner.is_available("dpkg-query") {
        Some("dpkg-query")
    } else {
        None
    };
    if let Some(bin) = dpkg_bin
        && let Ok(res) = runner.run(bin, &["-S", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with("diversion by ")
                || trimmed.starts_with("local diversion ")
            {
                continue;
            }
            if let Some((lhs, _)) = trimmed.split_once(": ") {
                for pkg in lhs.split(',') {
                    push_owner("dpkg", pkg.to_string(), via_path, seen, out);
                }
            }
        }
    }

    if runner.is_available("rpm")
        && let Ok(res) = runner.run("rpm", &["-qf", "--", path_str])
        && res.status_code == 0
    {
        for line in res.stdout.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.contains("is not owned by any package") {
                push_owner("rpm", trimmed.to_string(), via_path, seen, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::collections::HashMap;
    use tempfile::TempDir;

    struct FakeRunner {
        bins: Vec<&'static str>,
        responses: HashMap<String, CommandOutput>,
    }

    impl FakeRunner {
        fn new(bins: Vec<&'static str>) -> Self {
            Self {
                bins,
                responses: HashMap::new(),
            }
        }

        fn with_cmd(mut self, program: &str, args: &[&str], code: i32, stdout: &str) -> Self {
            let key = format!("{program} {}", args.join(" "));
            self.responses.insert(
                key,
                CommandOutput {
                    status_code: code,
                    stdout: stdout.to_string(),
                    stderr: String::new(),
                },
            );
            self
        }
    }

    impl CommandRunner for FakeRunner {
        fn is_available(&self, program: &str) -> bool {
            self.bins.contains(&program)
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            let key = format!("{program} {}", args.join(" "));
            Ok(self.responses.get(&key).cloned().unwrap_or(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: "not mocked".into(),
            }))
        }
    }

    #[test]
    fn detects_flatpak_app_by_short_name_and_extracts_app_id() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["flatpak"]).with_cmd(
            "flatpak",
            &["list", "--app", "--columns=application,name"],
            0,
            "com.example.FakeDiscord\tDiscord\ncom.discordapp.Discord\tDiscord\norg.mozilla.firefox\tFirefox\n",
        );

        let matches = find_matching_packages("discord", &runner, &paths);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].manager, "flatpak");
        assert_eq!(matches[0].canonical_id, "com.discordapp.Discord");
        assert!(
            matches[0]
                .extra_identifiers
                .iter()
                .any(|id| id == "com.discordapp.Discord")
        );
    }

    #[test]
    fn detects_pacman_package_extracts_desktop_ids_and_orphans() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["pacman"])
            .with_cmd("pacman", &["-Qi", "lutris"], 0, "Name : lutris\n")
            .with_cmd(
                "pacman",
                &["-Qlq", "lutris"],
                0,
                "/usr/bin/lutris\n/usr/share/applications/net.lutris.Lutris.desktop\n",
            )
            .with_cmd("pacman", &["-Qdtq"], 0, "old-lib\nunused-dep\n");

        let matches = find_matching_packages("lutris", &runner, &paths);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].manager, "pacman");
        assert!(
            matches[0]
                .extra_identifiers
                .iter()
                .any(|id| id == "net.lutris.Lutris")
        );

        let orphans = collect_manager_orphans(&runner);
        assert_eq!(
            orphans,
            vec![
                ("pacman".into(), "old-lib".into()),
                ("pacman".into(), "unused-dep".into()),
            ]
        );
    }

    #[test]
    fn standalone_manager_finds_and_dry_runs_local_appimage() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let apps = paths.home.join("Applications");
        std::fs::create_dir_all(&apps).unwrap();
        let appimage = apps.join("Obsidian-1.7.AppImage");
        std::fs::write(&appimage, b"elf").unwrap();

        let runner = FakeRunner::new(vec![]);
        let matches = find_matching_packages("obsidian", &runner, &paths);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].manager, "standalone");

        let mgr = standalone::StandaloneManager;
        let msg = mgr.uninstall(&matches[0], &runner, &guard, true).unwrap();
        assert!(msg.contains("Would remove"));
        assert!(appimage.exists());
    }

    #[test]
    fn apt_and_dnf_and_snap_resolution_work_via_runner() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["dpkg-query", "apt-get", "dnf", "rpm", "snap"])
            .with_cmd(
                "dpkg-query",
                &["-W", "-f=${Status}\\n", "vlc"],
                0,
                "install ok installed\n",
            )
            .with_cmd("dpkg-query", &["-L", "vlc"], 0, "/usr/bin/vlc\n")
            .with_cmd("rpm", &["-q", "vlc"], 0, "vlc-3.0\n")
            .with_cmd("rpm", &["-ql", "vlc"], 0, "/usr/bin/vlc\n")
            .with_cmd("snap", &["list"], 0, "Name Version Rev\nvlc 3.0 100\n");

        let matches = find_matching_packages("vlc", &runner, &paths);
        let mgrs: Vec<&str> = matches.iter().map(|m| m.manager).collect();
        assert_eq!(mgrs, vec!["apt", "dnf", "snap"]);
    }

    #[test]
    fn extract_identifiers_ignores_directory_lines_like_usr_bin() {
        let ids = extract_identifiers_from_filelist(
            "/usr/bin/\n/usr/share/applications/\n/usr/bin/lutris\n/opt/lutris/\n",
        );
        assert_eq!(ids, vec!["lutris"]);
    }

    #[test]
    fn snap_handles_blank_lines_and_apt_dnf_list_orphans() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["snap", "apt-get", "dpkg-query", "dnf", "rpm"])
            .with_cmd("snap", &["list"], 0, "Name Version Rev\n\nfirefox 130 1\n")
            .with_cmd(
                "apt-get",
                &["--dry-run", "autoremove"],
                0,
                "NOTE: This is only a simulation!\nRemv libold1 [1.0]\nRemv libunused2 [2.0]\n",
            )
            .with_cmd("dnf", &["repoquery", "--unneeded", "-q"], 0, "orphan-pkg\n");

        let snaps = find_matching_packages("firefox", &runner, &paths);
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].manager, "snap");

        let orphans = collect_manager_orphans(&runner);
        assert!(orphans.contains(&("apt".into(), "libold1".into())));
        assert!(orphans.contains(&("apt".into(), "libunused2".into())));
        assert!(orphans.contains(&("dnf".into(), "orphan-pkg".into())));
    }

    #[test]
    fn flatpak_uses_delete_data_and_pacman_supports_preview_and_qs_search() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["flatpak", "pacman"])
            .with_cmd(
                "flatpak",
                &["list", "--app", "--columns=application,name"],
                0,
                "com.discordapp.Discord\tDiscord\n",
            )
            .with_cmd(
                "pacman",
                &["-Qi", "lutris"],
                0,
                "Name            : lutris\nRequired By     : heroic-games-launcher None\n",
            )
            .with_cmd(
                "pacman",
                &["-Rsp", "lutris"],
                0,
                "lutris-0.5.17-1\npython-evdev-1.7.0-1\n",
            )
            .with_cmd(
                "pacman",
                &["-Qs", "lutris"],
                0,
                "local/lutris 0.5.17-1\n    Open Gaming Platform\nlocal/lutris-git 0.5-1\n",
            );

        let fp = find_matching_packages("discord", &runner, &paths);
        assert!(fp[0].uninstall_cmd.contains(&"--delete-data".to_string()));

        let pac = find_matching_packages("lutris", &runner, &paths);
        let pac_pkg = pac.iter().find(|p| p.manager == "pacman").unwrap();
        assert_eq!(
            preview_removal_targets(pac_pkg, &runner),
            vec!["lutris-0.5.17-1", "python-evdev-1.7.0-1"]
        );
        assert_eq!(
            pacman::search_packages("lutris", &runner),
            vec!["lutris", "lutris-git"]
        );
        assert_eq!(
            pacman::query_required_by("lutris", &runner),
            vec!["heroic-games-launcher"]
        );
    }

    #[test]
    fn standalone_detects_downloads_appimage_and_which_a_path_executables() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let mut paths = SystemPaths::from_root(dir.path());
        let user_bin = paths.home.join("bin");
        let sys_bin = dir.path().join("usr/bin");
        let downloads = paths.home.join("Downloads");
        std::fs::create_dir_all(&user_bin).unwrap();
        std::fs::create_dir_all(&sys_bin).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();

        let u_bin = user_bin.join("mytool");
        let s_bin = sys_bin.join("mytool");
        let sibling_bin = sys_bin.join("mytool-helper");
        let non_exec = user_bin.join("mytool-nonexec");
        let appimage = downloads.join("MyTool-2.1.AppImage");
        let notes = downloads.join("mytool-notes.txt");
        let home_trap = paths.home.join("mytool");
        std::fs::write(&u_bin, b"#!/bin/sh\n").unwrap();
        std::fs::write(&s_bin, b"elf").unwrap();
        std::fs::write(&sibling_bin, b"elf").unwrap();
        std::fs::write(&non_exec, b"readme").unwrap();
        std::fs::write(&appimage, b"appimage").unwrap();
        std::fs::write(&notes, b"keep me").unwrap();
        std::fs::create_dir_all(&home_trap).unwrap();

        std::fs::set_permissions(&u_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&s_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&sibling_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink("/nonexistent/bin", sys_bin.join("mytool-broken")).unwrap();

        paths.path_dirs = vec![paths.home.clone(), user_bin.clone(), sys_bin.clone()];

        let runner = FakeRunner::new(vec![]);
        let matches = find_matching_packages("mytool", &runner, &paths);
        assert_eq!(matches.len(), 1);
        assert!(matches[0].standalone_paths.contains(&u_bin));
        assert!(matches[0].standalone_paths.contains(&appimage));
        assert!(!matches[0].standalone_paths.contains(&notes));
        assert!(!matches[0].standalone_paths.contains(&s_bin));
        assert!(!matches[0].standalone_paths.contains(&home_trap));

        let which_hits = standalone::find_path_executables("mytool", &paths);
        assert_eq!(which_hits, vec![u_bin, s_bin]);
    }

    #[test]
    fn finds_path_owners_via_pacman_dpkg_rpm_and_home_symlink_target() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let sys_bin = dir.path().join("usr/bin/ripgrep");
        std::fs::create_dir_all(sys_bin.parent().unwrap()).unwrap();
        std::fs::write(&sys_bin, b"bin").unwrap();

        let home_link = paths.home.join(".local/bin/rg");
        std::fs::create_dir_all(home_link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&sys_bin, &home_link).unwrap();

        let home_plain = paths.home.join(".local/share/untracked");
        std::fs::create_dir_all(&home_plain).unwrap();
        assert!(!should_query_system_owner(&home_plain, &paths));
        assert!(should_query_system_owner(&home_link, &paths));

        let canon_str = std::fs::canonicalize(&sys_bin)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let pac_runner = FakeRunner::new(vec!["pacman"]).with_cmd(
            "pacman",
            &["-Qo", "--", &canon_str],
            0,
            &format!("{canon_str} is owned by ripgrep 14.1.0-1\n"),
        );
        let pac_owners = find_path_owners(&home_link, &pac_runner, &paths);
        assert_eq!(
            pac_owners,
            vec![PathOwner {
                manager: "pacman",
                package: "ripgrep".into(),
                via_path: Some(std::fs::canonicalize(&sys_bin).unwrap()),
            }]
        );
        // Unrelated regular file inside $HOME never invokes external package queries
        assert!(find_path_owners(&home_plain, &pac_runner, &paths).is_empty());

        let sys_str = sys_bin.to_string_lossy().into_owned();
        let dpkg_runner = FakeRunner::new(vec!["dpkg"]).with_cmd(
            "dpkg",
            &["-S", "--", &sys_str],
            0,
            &format!(
                "diversion by custom from: {sys_str}\nlocal diversion from: {sys_str}\nlocal diversion to: {sys_str}.orig\nripgrep, otherpkg: {sys_str}\n"
            ),
        );
        let dpkg_owners = find_path_owners(&sys_bin, &dpkg_runner, &paths);
        assert_eq!(
            dpkg_owners,
            vec![
                PathOwner {
                    manager: "dpkg",
                    package: "ripgrep".into(),
                    via_path: None,
                },
                PathOwner {
                    manager: "dpkg",
                    package: "otherpkg".into(),
                    via_path: None,
                },
            ]
        );

        let rpm_runner = FakeRunner::new(vec!["rpm"]).with_cmd(
            "rpm",
            &["-qf", "--", &sys_str],
            0,
            "ripgrep-14.1.0-1.fc40.x86_64\n",
        );
        let rpm_owners = find_path_owners(&sys_bin, &rpm_runner, &paths);
        assert_eq!(
            rpm_owners,
            vec![PathOwner {
                manager: "rpm",
                package: "ripgrep-14.1.0-1.fc40.x86_64".into(),
                via_path: None,
            }]
        );
    }

    #[test]
    fn dpkg_list_installed_skips_rc_config_files_and_flatpak_handles_generic_rdns_tail() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let runner = FakeRunner::new(vec!["dpkg-query", "apt-get", "flatpak"])
            .with_cmd(
                "dpkg-query",
                &["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
                0,
                "installed\tvlc\nconfig-files\told-removed-app\ninstalled\tbrave-bin\n",
            )
            .with_cmd(
                "flatpak",
                &["list", "--app", "--columns=application,name"],
                0,
                "org.telegram.desktop\tTelegram Desktop\n",
            );

        let ids = collect_installed_identifiers(&runner, &paths);
        assert!(ids.contains("vlc"));
        assert!(!ids.contains("old-removed-app"));
        assert!(ids.contains("brave-bin"));
        assert!(ids.contains("brave"));
        assert!(ids.contains("bravesoftware"));
        assert!(ids.contains("telegram"));
        assert!(!ids.contains("desktop"));

        let tg = find_matching_packages("telegram", &runner, &paths);
        assert_eq!(tg.len(), 1);
        assert_eq!(tg[0].canonical_id, "org.telegram.desktop");
        assert_eq!(
            standalone::normalized_standalone_base("My-App-1.2.3.AppImage"),
            "my-app"
        );
        assert_eq!(parse_human_size("285.42 MiB"), 299_284_562);
        assert_eq!(parse_human_size("1.5 GB"), 1_500_000_000);
        assert_eq!(parse_human_size("512 B"), 512);
        assert_eq!(parse_human_size("?"), 0);
    }

    #[test]
    fn expanded_rdns_aliases_and_opt_vendor_extraction() {
        assert_eq!(reverse_dns_app_token("im.riot.riot"), Some("riot"));
        assert_eq!(reverse_dns_app_token("tv.plex.plex"), Some("plex"));
        assert_eq!(reverse_dns_app_token("sh.cider.cider"), Some("cider"));

        let mut aliases = BTreeSet::new();
        expand_installed_aliases("hyprland", &mut aliases);
        assert!(aliases.contains("hypr"));
        expand_installed_aliases("neovim", &mut aliases);
        assert!(aliases.contains("nvim"));
        expand_installed_aliases("heroic-games-launcher", &mut aliases);
        assert!(aliases.contains("heroic"));

        let mut ids = BTreeSet::new();
        record_filelist_path("/opt/google/chrome/chrome", &mut ids, None);
        record_filelist_path("/opt/jetbrains/pycharm/bin/pycharm.sh", &mut ids, None);
        record_filelist_path("/opt/discord/Discord", &mut ids, None);
        assert!(ids.contains("chrome"));
        assert!(!ids.contains("google"));
        assert!(ids.contains("pycharm"));
        assert!(!ids.contains("jetbrains"));
        assert!(ids.contains("discord") || ids.contains("Discord"));
    }

    #[test]
    fn browser_aliases_multi_suffix_stripping_and_rpm_filelists() {
        assert_eq!(reverse_dns_app_token("com.brave.browser"), Some("brave"));

        let mut aliases = BTreeSet::new();
        expand_installed_aliases("com.brave.browser", &mut aliases);
        assert!(aliases.contains("brave"));
        assert!(aliases.contains("bravesoftware"));

        let mut multi = BTreeSet::new();
        expand_installed_aliases("zen-browser-bin", &mut multi);
        assert!(multi.contains("zen-browser"));
        assert!(multi.contains("zen"));

        let mut stacked = BTreeSet::new();
        expand_installed_aliases("fooapp-bin-git", &mut stacked);
        assert!(stacked.contains("fooapp-bin"));
        assert!(stacked.contains("fooapp"));

        for (pkg, expected) in [
            ("google-chrome-stable", "google-chrome"),
            ("ungoogled-chromium", "chromium"),
            ("vivaldi-snapshot", "vivaldi"),
            ("microsoft-edge-beta", "microsoft-edge"),
            ("opera-developer", "opera"),
            ("librewolf", "librewolf"),
            ("floorp", "floorp"),
            ("thorium-browser", "thorium"),
            ("waterfox", "waterfox"),
            ("helium-browser", "helium"),
            ("torbrowser-launcher", "torbrowser"),
        ] {
            let mut out = BTreeSet::new();
            expand_installed_aliases(pkg, &mut out);
            assert!(
                out.contains(expected),
                "expected alias '{expected}' for '{pkg}', got: {out:?}"
            );
        }

        let rpm_runner = FakeRunner::new(vec!["rpm"])
            .with_cmd("rpm", &["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"], 0, "google-chrome-stable\t1024\n")
            .with_cmd(
                "rpm",
                &["-qa", "--qf", "[%{=NAME}\\t%{FILENAMES}\\n]"],
                0,
                "google-chrome-stable\t/usr/share/applications/google-chrome.desktop\ngoogle-chrome-stable\t/opt/google/chrome/chrome\n",
            );
        let batch = rpm_list_batch("dnf", &rpm_runner).unwrap();
        assert_eq!(batch.len(), 1);
        assert!(batch[0].desktop_stems.iter().any(|s| s == "google-chrome"));
        assert!(batch[0].extra_identifiers.iter().any(|s| s == "chrome"));
    }

    #[test]
    fn distro_browser_channel_library_ime_qt_and_app_aliases_protect_active_configs() {
        for (pkg, expected) in [
            ("brave-origin-bin", "bravesoftware"),
            ("brave-beta-bin", "bravesoftware"),
            ("brave-nightly", "bravesoftware"),
            ("fcitx5-mozc", "mozc"),
            ("ibus-anthy", "anthy"),
            ("libqalculate", "qalculate"),
            ("qt6-virtualkeyboard", "qtvirtualkeyboard"),
            ("qt6-base", "qtproject"),
            ("unityhub", "unity3d"),
            ("unityhub", "unity-hub"),
            ("cachyos-hello", "cachyos"),
            ("cachyos-kernel-manager", "cachyos-km"),
            ("agy", "antigravity"),
            ("mysql", "mysqldb"),
            ("mariadb", "mysqldb"),
        ] {
            let mut out = BTreeSet::new();
            expand_installed_aliases(pkg, &mut out);
            assert!(
                out.contains(expected),
                "expected alias '{expected}' for '{pkg}', got: {out:?}"
            );
        }

        // Guard against over-broad prefix stripping (never emit short/generic toolkit tokens)
        let mut guard_out = BTreeSet::new();
        expand_installed_aliases("fcitx5-qt", &mut guard_out);
        assert!(!guard_out.contains("qt"));
        expand_installed_aliases("libmicrodns", &mut guard_out);
        assert!(!guard_out.contains("micro"));

        // Native packages bundling executables under /opt/<bundle>/bin/<exec> expose exec names
        let mut opt_ids = BTreeSet::new();
        record_filelist_path("/opt/brave-origin-bin/bin/brave", &mut opt_ids, None);
        assert!(opt_ids.contains("brave"));
    }

    #[test]
    fn remove_paths_with_sudo_checks_guardrails_and_runs_rm_rf() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &crate::config::Config::default());
        let target = paths.system_opt.join("manual-app");
        let target_str = target.to_str().unwrap().to_string();

        // Guardrail blocks protected paths before touching runner
        let empty_runner = FakeRunner::new(vec!["sudo"]);
        let blocked = remove_paths_with_sudo(&[PathBuf::from("/usr/bin")], &guard, &empty_runner);
        assert!(blocked.is_err());

        // Validated target executes sudo rm -rf -- <target>
        let runner = FakeRunner::new(vec!["sudo"]).with_cmd(
            "sudo",
            &["rm", "-rf", "--", &target_str],
            0,
            "",
        );
        remove_paths_with_sudo(std::slice::from_ref(&target), &guard, &runner).unwrap();
        assert_eq!(
            format_sudo_rm_preview(&[
                target.clone(),
                PathBuf::from("/etc/a"),
                PathBuf::from("/etc/b")
            ]),
            format!("sudo rm -rf -- {target_str} /etc/a (+1 more)")
        );
    }
}
