use std::path::Path;

use crate::paths::SystemPaths;

fn is_protected_smfl_cache_dir(path: &Path, paths: &SystemPaths) -> bool {
    let protected = [paths.cache_dir.join("smfl"), paths.backup_dir()];
    for app_dir in &protected {
        if path.starts_with(app_dir) {
            return true;
        }
        if path.components().any(|c| c.as_os_str() == "smfl")
            && let (Ok(p_canon), Ok(app_canon)) =
                (std::fs::canonicalize(path), std::fs::canonicalize(app_dir))
            && p_canon.starts_with(app_canon)
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_preserved_toolchain_cache(path: &Path, paths: &SystemPaths) -> bool {
    const TOOLCHAINS: &[&str] = &[
        "huggingface",
        "torch",
        "yay",
        "paru",
        "cargo",
        "rustup",
        "uv",
        "go",
        "go-build",
        "pip",
        "pipx",
        "virtualenvs",
        "mise",
        "conda",
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "deno",
        "gradle",
        "ccache",
        "bazel",
    ];
    for base in [
        &paths.cache_dir,
        &paths.data_dir,
        &paths.config_dir,
        &paths.state_dir,
    ] {
        if let Ok(rel) = path.strip_prefix(base)
            && let Some(first) = rel.components().next().and_then(|c| c.as_os_str().to_str())
        {
            return TOOLCHAINS.iter().any(|tc| tc.eq_ignore_ascii_case(first));
        }
    }
    if let Ok(rel) = path.strip_prefix(&paths.home)
        && let Some(first) = rel.components().next().and_then(|c| c.as_os_str().to_str())
    {
        return matches!(
            first.to_ascii_lowercase().as_str(),
            ".cargo" | ".rustup" | ".npm" | ".pyenv" | ".nvm" | ".conda" | ".m2" | ".gradle"
        );
    }
    false
}

pub(crate) fn is_cache_dir(path: &Path, is_dir: bool, paths: &SystemPaths) -> bool {
    if !is_dir || is_protected_smfl_cache_dir(path, paths) {
        return false;
    }
    if is_preserved_toolchain_cache(path, paths) {
        return false;
    }
    if path.starts_with(&paths.cache_dir) && path != paths.cache_dir {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cache" | "caches" | "gpucache" | "code cache" | "shadercache"
    )
}

/// Scopes `Files` tab cache badges and `T` Trim Cache to `$XDG_CACHE_HOME` (excluding
/// toolchain caches at any nesting depth) and known app/browser/sandbox cache directories.
pub(crate) fn is_user_cache_dir(path: &Path, is_dir: bool, paths: &SystemPaths) -> bool {
    if !is_dir || is_protected_smfl_cache_dir(path, paths) {
        return false;
    }
    if is_preserved_toolchain_cache(path, paths) {
        return false;
    }
    if path.starts_with(paths.data_dir.join("Trash")) {
        return false;
    }
    if path.starts_with(&paths.cache_dir) && path != paths.cache_dir {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !matches!(
        name.to_ascii_lowercase().as_str(),
        "cache" | "caches" | "gpucache" | "code cache" | "shadercache" | ".cache"
    ) {
        return false;
    }
    if path.starts_with(&paths.config_dir)
        || path.starts_with(&paths.data_dir)
        || path.starts_with(&paths.state_dir)
        || path.starts_with(paths.home.join(".var/app"))
        || path.starts_with(paths.home.join("snap"))
    {
        return true;
    }
    if let Ok(rel) = path.strip_prefix(&paths.home)
        && let Some(first) = rel.components().next().and_then(|c| c.as_os_str().to_str())
        && first.starts_with('.')
        && first.len() >= 2
        && !matches!(
            first.to_ascii_lowercase().as_str(),
            ".cargo"
                | ".rustup"
                | ".npm"
                | ".pyenv"
                | ".nvm"
                | ".git"
                | ".hg"
                | ".svn"
                | ".ssh"
                | ".gnupg"
                | ".local"
                | ".config"
                | ".cache"
                | ".trash"
        )
    {
        return true;
    }
    false
}
