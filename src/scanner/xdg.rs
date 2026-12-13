use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::paths::SystemPaths;
use crate::pkgmanager::reverse_dns_app_token;
use crate::pkgmanager::standalone::{StandaloneIndex, normalized_standalone_stems};
use crate::scanner::{ArtifactCategory, DirCache, ScanCollector, ScanQuery, scan_dir_matches};

const DESKTOP_INFRA_ALLOWLIST: &[&str] = &[
    "akonadi",
    "amdvlk",
    "applications",
    "autostart",
    "baloo",
    "bash",
    "bash-completion",
    "cargo",
    "cef_user_data",
    "color",
    "color-schemes",
    "containers",
    "dconf",
    "dbus-1",
    "debuginfod_client",
    "desktop-directories",
    "enchant",
    "environment.d",
    "evolution",
    "fcitx",
    "fcitx5",
    "fish",
    "flatpak",
    "fontconfig",
    "fonts",
    "git",
    "glib-2.0",
    "gnupg",
    "go",
    "go-build",
    "gsettings",
    "gstreamer-1.0",
    "gtk-2.0",
    "gtk-3.0",
    "gtk-4.0",
    "gvfs",
    "gvfs-metadata",
    "huggingface",
    "hypr",
    "ibus",
    "icc",
    "icons",
    "kde.org",
    "kdedefaults",
    "keyrings",
    "kwalletd",
    "kxmlgui5",
    "locale",
    "mangohud",
    "menus",
    "mesa",
    "mesa_shader_cache",
    "mesa_shader_cache_db",
    "mime",
    "nautilus",
    "npm",
    "nvidia",
    "paru",
    "pip",
    "pipewire",
    "pki",
    "plasma",
    "plasma-workspace",
    "pnpm",
    "procps",
    "pulse",
    "qt5ct",
    "qt6",
    "qt6ct",
    "qtproject",
    "qtshadercache",
    "radv_builtin_shaders",
    "remoteview",
    "smfl",
    "rustup",
    "session",
    "snapd",
    "sounds",
    "ssh",
    "sway",
    "systemd",
    "themes",
    "thumbnails",
    "torch",
    "tracker3",
    "trash",
    "typescript",
    "user-dirs.dirs",
    "user-dirs.locale",
    "uv",
    "vulkan",
    "waybar",
    "wayland",
    "wireplumber",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "xdg-desktop-portal-hyprland",
    "xdg-desktop-portal-kde",
    "xorg",
    "yarn",
    "yay",
    "zsh",
];

const COMPANION_DIR_SUFFIXES: &[&str] = &[
    "-icons",
    "-themes",
    "-theme",
    "-location",
    "-cache",
    "-data",
    "-state",
    "-config",
    "-plugins",
    "-extensions",
];

pub(crate) fn strip_companion_dir_suffix(name_lower: &str) -> Option<&str> {
    COMPANION_DIR_SUFFIXES
        .iter()
        .find_map(|suf| name_lower.strip_suffix(suf).filter(|stem| stem.len() >= 2))
}

const PROTECTED_HOME_DOTFILES: &[&str] = &[
    ".config",
    ".cache",
    ".local",
    ".var",
    ".ssh",
    ".gnupg",
    ".pki",
    ".trash",
    ".icons",
    ".themes",
    ".fonts",
    ".bashrc",
    ".bash_profile",
    ".bash_history",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zshenv",
    ".zsh_history",
    ".zprofile",
    ".zlogin",
    ".zlogout",
    ".inputrc",
    ".gitconfig",
    ".git-credentials",
    ".git",
    ".xinitrc",
    ".xauthority",
    ".xsession",
    ".dmrc",
    ".pam_environment",
    ".cargo",
    ".rustup",
    ".npm",
];

pub(crate) fn is_protected_home_dotfile(name_lower: &str) -> bool {
    PROTECTED_HOME_DOTFILES.contains(&name_lower)
}

pub(crate) fn is_desktop_infra_dir(name_lower: &str) -> bool {
    DESKTOP_INFRA_ALLOWLIST.contains(&name_lower)
        || name_lower.starts_with("mesa_shader_cache")
        || name_lower.starts_with("qtshadercache")
}

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    config: &Config,
    deep: bool,
    dir_cache: Option<&DirCache>,
    collector: &mut ScanCollector<'_>,
) {
    scan_dir_matches(
        &paths.config_dir,
        ArtifactCategory::Config,
        query,
        collector,
        "XDG config directory",
        dir_cache,
    );
    scan_config_rc_matches(query, paths, dir_cache, collector);
    scan_dir_matches(
        &paths.data_dir,
        ArtifactCategory::Data,
        query,
        collector,
        "XDG data directory",
        dir_cache,
    );
    scan_dir_matches(
        &paths.cache_dir,
        ArtifactCategory::Cache,
        query,
        collector,
        "XDG cache directory",
        dir_cache,
    );
    scan_dir_matches(
        &paths.cache_dir.join("yay"),
        ArtifactCategory::Cache,
        query,
        collector,
        "AUR yay build cache",
        dir_cache,
    );
    scan_dir_matches(
        &paths.cache_dir.join("paru/clone"),
        ArtifactCategory::Cache,
        query,
        collector,
        "AUR paru clone cache",
        dir_cache,
    );
    scan_fish_completions(query, paths, dir_cache, collector);
    scan_dir_matches(
        &paths.state_dir,
        ArtifactCategory::Data,
        query,
        collector,
        "XDG state directory",
        dir_cache,
    );

    if deep {
        let mut handle_home_entry = |name: &str, entry_path: PathBuf| {
            let lower = name.to_ascii_lowercase();
            if is_protected_home_dotfile(&lower) {
                return;
            }
            if let Some(stripped) = name.strip_prefix('.') {
                let stripped_rc = stripped.strip_suffix("rc").unwrap_or(stripped);
                if query.matches_name(stripped) || query.matches_name(stripped_rc) {
                    collector.push(
                        ArtifactCategory::Dotfile,
                        entry_path,
                        "Deep scan home dotfile",
                    );
                }
            }
        };
        if let Some(cached) = dir_cache.and_then(|c| c.get(&paths.home)) {
            for (name, p) in cached {
                handle_home_entry(name, p.clone());
            }
        } else if let Ok(entries) = std::fs::read_dir(&paths.home) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                handle_home_entry(&name, entry.path());
            }
        }
    }

    for raw_dir in &config.paths.custom_scan_dirs {
        let expanded = paths.expand_tilde(raw_dir);
        scan_dir_matches(
            &expanded,
            ArtifactCategory::Data,
            query,
            collector,
            "Custom scan directory match",
            dir_cache,
        );
    }
}

pub(crate) fn scan_caches(
    target: Option<&str>,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let query = target.map(|t| ScanQuery::from_packages(t, &[]));
    let Ok(entries) = std::fs::read_dir(&paths.cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "smfl" {
            continue;
        }
        if let Some(ref q) = query
            && !q.matches_name(&name)
        {
            continue;
        }
        collector.push(ArtifactCategory::Cache, entry.path(), "Application cache");
    }
}

fn insert_exec_stems(raw_name: &str, bins: &mut BTreeSet<String>) {
    for stem in normalized_standalone_stems(raw_name) {
        if !stem.is_empty() {
            crate::pkgmanager::expand_installed_aliases(&stem, bins);
        }
    }
}

fn scan_exec_dir(dir: &Path, bins: &mut BTreeSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        insert_exec_stems(&name, bins);
    }
}

pub(crate) fn collect_path_executables(paths: &SystemPaths) -> BTreeSet<String> {
    let mut bins = BTreeSet::new();
    for stem in StandaloneIndex::build(paths).installed_stems() {
        insert_exec_stems(&stem, &mut bins);
    }
    for dir in &paths.path_dirs {
        scan_exec_dir(dir, &mut bins);
    }
    // Neovim Mason LSP/tool binaries and /opt/<bundle>/bin executables
    scan_exec_dir(&paths.data_dir.join("nvim/mason/bin"), &mut bins);
    for opt_root in [paths.system_opt.clone(), paths.home.join("opt")] {
        if let Ok(entries) = std::fs::read_dir(&opt_root) {
            for entry in entries.flatten() {
                let bin_dir = entry.path().join("bin");
                if bin_dir.is_dir() {
                    scan_exec_dir(&bin_dir, &mut bins);
                }
            }
        }
    }
    bins
}

fn scan_config_rc_matches(
    query: &ScanQuery,
    paths: &SystemPaths,
    dir_cache: Option<&HashMap<PathBuf, Vec<(String, PathBuf)>>>,
    collector: &mut ScanCollector<'_>,
) {
    let mut handle = |name: &str, path: PathBuf| {
        if name.starts_with('.') {
            return;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(stem) = lower.strip_suffix("rc")
            && stem.len() >= 2
            && query.terms.iter().any(|t| t == stem)
        {
            collector.push(ArtifactCategory::Config, path, "XDG config rc file");
        }
    };
    if let Some(cached) = dir_cache.and_then(|c| c.get(&paths.config_dir)) {
        for (name, path) in cached {
            handle(name, path.clone());
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(&paths.config_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        handle(&name, entry.path());
    }
}

fn scan_fish_completions(
    query: &ScanQuery,
    paths: &SystemPaths,
    dir_cache: Option<&HashMap<PathBuf, Vec<(String, PathBuf)>>>,
    collector: &mut ScanCollector<'_>,
) {
    let dir = paths.cache_dir.join("fish/generated_completions");
    let mut handle = |name: &str, path: PathBuf| {
        if let Some(stem) = name.to_ascii_lowercase().strip_suffix(".fish")
            && query.matches_name(stem)
        {
            collector.push(ArtifactCategory::Cache, path, "Fish shell completion cache");
        }
    };
    if let Some(cached) = dir_cache.and_then(|c| c.get(&dir)) {
        for (name, path) in cached {
            handle(name, path.clone());
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        handle(&name, entry.path());
    }
}

pub(crate) fn scan_orphans(
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    path_bins: &BTreeSet<String>,
    collector: &mut ScanCollector<'_>,
) {
    let roots = [
        (ArtifactCategory::Config, &paths.config_dir),
        (ArtifactCategory::Data, &paths.data_dir),
        (ArtifactCategory::Cache, &paths.cache_dir),
        (ArtifactCategory::Data, &paths.state_dir),
    ];

    for (cat, dir) in roots {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            if is_desktop_infra_dir(&lower) {
                continue;
            }
            if is_known_installed(&lower, installed_ids, path_bins) {
                continue;
            }
            collector.push(cat, entry.path(), "No matching installed package");
        }
    }
}

fn is_known_installed(
    name_lower: &str,
    installed_ids: &BTreeSet<String>,
    path_bins: &BTreeSet<String>,
) -> bool {
    if installed_ids.contains(name_lower) || path_bins.contains(name_lower) {
        return true;
    }
    if let Some(tok) = reverse_dns_app_token(name_lower)
        && (installed_ids.contains(tok) || path_bins.contains(tok))
    {
        return true;
    }
    if let Some(stem) = strip_companion_dir_suffix(name_lower)
        && (installed_ids.contains(stem) || path_bins.contains(stem))
    {
        return true;
    }
    false
}
