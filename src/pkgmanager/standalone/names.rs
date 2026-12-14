use std::path::{Path, PathBuf};

use crate::paths::SystemPaths;

pub(super) fn is_executable_binary(path: &Path) -> bool {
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

fn alnum_match_key(raw: &str) -> Option<String> {
    crate::pkgmanager::collapse_alnum(raw).or_else(|| {
        (raw.len() >= 4
            && raw.bytes().all(|b| b.is_ascii_alphanumeric())
            && !crate::pkgmanager::is_generic_launcher_exec(raw))
        .then(|| raw.to_string())
    })
}

pub(super) fn matches_standalone_name(entry_name: &str, query_lower: &str) -> bool {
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
    if !query_base.is_empty() && query_base != query_lower && entry_base == query_base {
        return true;
    }
    (entry_base.contains([' ', '-', '_']) || query_base.contains([' ', '-', '_']))
        && alnum_match_key(&entry_base).is_some_and(|e| alnum_match_key(&query_base) == Some(e))
}
