use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

#[derive(Debug, Default)]
pub(crate) struct DesktopMeta {
    pub(crate) name: Option<String>,
    pub(crate) exec: Option<String>,
    pub(crate) try_exec: Option<String>,
    pub(crate) work_dir: Option<String>,
    pub(crate) wm_class: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) no_display: bool,
    pub(crate) hidden: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SystemDesktopApp {
    pub stem_lower: String,
    pub name_lower: Option<String>,
    pub wm_class_lower: Option<String>,
    pub exec_bin_lower: Option<String>,
    pub wrapper_bins_lower: Vec<String>,
    pub flatpak_app_id_lower: Option<String>,
    pub exec_present: bool,
    pub hidden: bool,
}

pub(crate) fn parse_desktop_file(path: &Path) -> Option<DesktopMeta> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut meta = DesktopMeta::default();
    let mut in_main_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_main_section = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let val = v.trim().to_string();
            match k.trim() {
                "Name" => meta.name = Some(val),
                "Exec" => meta.exec = Some(val),
                "TryExec" => meta.try_exec = Some(val),
                "Path" => meta.work_dir = Some(val),
                "StartupWMClass" => meta.wm_class = Some(val),
                "Icon" => meta.icon = Some(val),
                "NoDisplay" => meta.no_display = val.eq_ignore_ascii_case("true"),
                "Hidden" => meta.hidden = val.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    Some(meta)
}

pub(crate) fn application_desktop_dirs_with_xdg(
    paths: &SystemPaths,
    xdg_data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs = vec![
        paths.system_usr_share.join("applications"),
        paths.data_dir.join("applications"),
        paths
            .system_var
            .join("lib/flatpak/exports/share/applications"),
        paths.data_dir.join("flatpak/exports/share/applications"),
        paths.system_var.join("lib/snapd/desktop/applications"),
        paths.home.join(".nix-profile/share/applications"),
        paths
            .home
            .join(".local/state/nix/profiles/profile/share/applications"),
    ];
    if paths.system_usr_share == Path::new("/usr/share") {
        for sys_dir in [
            "/usr/local/share/applications",
            "/run/current-system/sw/share/applications",
            "/nix/var/nix/profiles/default/share/applications",
        ] {
            let p = PathBuf::from(sys_dir);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if let Some(raw_xdg) = xdg_data_dirs {
        for base in raw_xdg.split(':').map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(base).join("applications");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

fn application_desktop_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    let xdg_env = (paths.system_usr_share == Path::new("/usr/share"))
        .then(|| std::env::var("XDG_DATA_DIRS").ok())
        .flatten();
    application_desktop_dirs_with_xdg(paths, xdg_env.as_deref())
}

/// Collects lowercase `.desktop` file stems (and `<stem>.desktop` / nested `<sub-stem>.desktop` IDs)
/// across all standard app dirs, `$XDG_DATA_DIRS`, and Nix profiles.
pub(crate) fn collect_known_desktop_ids_with_xdg(
    paths: &SystemPaths,
    xdg_data_dirs: Option<&str>,
) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for dir in application_desktop_dirs_with_xdg(paths, xdg_data_dirs) {
        if !dir.is_dir() {
            continue;
        }
        let walk_root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        for entry in WalkDir::new(&walk_root)
            .max_depth(4)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() && !entry.file_type().is_symlink() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
            {
                ids.insert(format!("{stem}.desktop"));
                ids.insert(stem);
            }
            if let Ok(rel) = path.strip_prefix(&walk_root) {
                let parts: Vec<String> = rel
                    .components()
                    .filter_map(|c| c.as_os_str().to_str().map(str::to_ascii_lowercase))
                    .collect();
                if parts.len() > 1 {
                    let dashed = parts.join("-");
                    if let Some(dashed_stem) = dashed.strip_suffix(".desktop") {
                        ids.insert(dashed.clone());
                        ids.insert(dashed_stem.to_string());
                    }
                }
            }
        }
    }
    ids
}

pub(crate) fn collect_known_desktop_ids(paths: &SystemPaths) -> BTreeSet<String> {
    let xdg_env = (paths.system_usr_share == Path::new("/usr/share"))
        .then(|| std::env::var("XDG_DATA_DIRS").ok())
        .flatten();
    collect_known_desktop_ids_with_xdg(paths, xdg_env.as_deref())
}

pub(crate) fn list_system_desktop_apps(paths: &SystemPaths) -> Vec<SystemDesktopApp> {
    let dirs = application_desktop_dirs(paths);
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let walk_root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        for entry in WalkDir::new(&walk_root)
            .max_depth(4)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() && !entry.file_type().is_symlink() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
            else {
                continue;
            };
            let Some(meta) = parse_desktop_file(path) else {
                continue;
            };
            let hidden = meta.no_display || meta.hidden;
            let raw_target = meta.try_exec.as_deref().or(meta.exec.as_deref());
            let parsed_exec = raw_target.and_then(extract_exec_cmd_and_args);
            let flatpak_app_id_lower = parsed_exec.as_ref().and_then(|(bin, args)| {
                let base = Path::new(bin)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(bin);
                if base == "flatpak" {
                    extract_flatpak_run_app_id(args).map(str::to_ascii_lowercase)
                } else {
                    None
                }
            });
            let is_shell_inline = parsed_exec.as_ref().is_some_and(|(bin, args)| {
                is_shell_binary(bin)
                    && args
                        .first()
                        .is_some_and(|f| f.starts_with('-') && f.contains('c'))
            });
            let exec_bin_lower = if is_shell_inline {
                None
            } else {
                parsed_exec
                    .as_ref()
                    .and_then(|(bin, _)| {
                        Path::new(bin)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_ascii_lowercase)
                    })
                    .filter(|b| !b.is_empty())
            };
            let wrapper_cmds = raw_target.map(extract_wrapper_cmds).unwrap_or_default();
            let wrapper_bins_lower: Vec<String> = wrapper_cmds
                .iter()
                .filter_map(|cmd| {
                    Path::new(cmd)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_ascii_lowercase)
                })
                .filter(|b| !b.is_empty())
                .collect();
            let exec_present = if flatpak_app_id_lower.is_some() {
                false
            } else if is_shell_inline && !wrapper_cmds.is_empty() {
                wrapper_cmds
                    .iter()
                    .any(|cmd| binary_exists_in(cmd, meta.work_dir.as_deref(), paths))
            } else {
                parsed_exec
                    .as_ref()
                    .is_some_and(|(bin, _)| binary_exists_in(bin, meta.work_dir.as_deref(), paths))
            };
            out.push(SystemDesktopApp {
                stem_lower: stem,
                name_lower: meta
                    .name
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty()),
                wm_class_lower: meta
                    .wm_class
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty()),
                exec_bin_lower,
                wrapper_bins_lower,
                flatpak_app_id_lower,
                exec_present,
                hidden,
            });
        }
    }
    out
}

pub(crate) fn parse_exec_args(raw_exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in raw_exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn skip_env_prefix(tokens: &[String]) -> usize {
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let base = Path::new(tok)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tok);
        if idx == 0 && base == "env" {
            idx += 1;
            continue;
        }
        if tok == "-u" || tok == "--unset" {
            idx += 2;
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            idx += 1;
            continue;
        }
        if idx > 0 && tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    idx
}

fn is_shell_binary(bin: &str) -> bool {
    let base = Path::new(bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(bin);
    matches!(base, "sh" | "bash" | "dash" | "zsh")
}

fn is_shell_builtin_or_keyword(tok: &str) -> bool {
    matches!(
        tok,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "do"
            | "done"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "["
            | "[["
            | "test"
            | "export"
            | "unset"
            | "eval"
            | "cd"
            | "exit"
            | "return"
            | "true"
            | "false"
            | ":"
            | "echo"
            | "printf"
            | "exec"
            | "command"
            | "env"
    )
}

fn extract_shell_inline_script(tokens: &[String], idx: usize) -> Option<&str> {
    let bin = tokens.get(idx)?;
    if !is_shell_binary(bin) {
        return None;
    }
    let flag = tokens.get(idx + 1)?;
    if flag.starts_with('-') && flag.contains('c') {
        tokens.get(idx + 2).map(String::as_str)
    } else {
        None
    }
}

pub(crate) fn extract_exec_cmd_and_args(raw_exec: &str) -> Option<(String, Vec<String>)> {
    let tokens = parse_exec_args(raw_exec);
    let idx = skip_env_prefix(&tokens);
    if let Some(script) = extract_shell_inline_script(&tokens, idx)
        && !script.contains([';', '|', '&', '`', '\n'])
        && !script.contains("$(")
    {
        let inner = parse_exec_args(script);
        let mut inner_idx = skip_env_prefix(&inner);
        while inner
            .get(inner_idx)
            .is_some_and(|t| matches!(t.as_str(), "exec" | "command"))
        {
            inner_idx += 1;
            while inner.get(inner_idx).is_some_and(|t| t.starts_with('-')) {
                inner_idx += 1;
            }
        }
        if let Some(inner_bin) = inner.get(inner_idx)
            && !inner_bin.is_empty()
            && !is_shell_builtin_or_keyword(inner_bin)
        {
            return Some((inner_bin.clone(), inner[inner_idx + 1..].to_vec()));
        }
    }
    let bin = tokens.get(idx)?.clone();
    if bin.is_empty() {
        return None;
    }
    Some((bin, tokens[idx + 1..].to_vec()))
}

fn extract_wrapper_cmds(raw_exec: &str) -> Vec<String> {
    let tokens = parse_exec_args(raw_exec);
    let idx = skip_env_prefix(&tokens);
    let Some(script) = extract_shell_inline_script(&tokens, idx) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for part in script.split([';', '&', '|', '\n']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let inner = parse_exec_args(trimmed);
        let mut i = 0usize;
        while i < inner.len() {
            let tok = inner[i].as_str();
            if tok.contains('=') && !tok.starts_with('-') {
                i += 1;
                continue;
            }
            if matches!(tok, "exec" | "command" | "env") {
                i += 1;
                while inner.get(i).is_some_and(|t| t.starts_with('-')) {
                    i += 1;
                }
                continue;
            }
            if is_shell_builtin_or_keyword(tok) || is_shell_binary(tok) {
                break;
            }
            if !tok.is_empty() && !out.iter().any(|x| x == tok) {
                out.push(tok.to_string());
            }
            break;
        }
    }
    out
}

fn binary_exists_in(bin: &str, work_dir: Option<&str>, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.exists();
    }
    if let Some(wd) = work_dir {
        let wd_expanded = paths.expand_tilde(wd);
        if wd_expanded.join(bin).exists() {
            return true;
        }
    }
    binary_exists(bin, paths)
}

fn extract_flatpak_run_app_id(args: &[String]) -> Option<&str> {
    const VALUE_FLAGS: &[&str] = &[
        "--branch",
        "--arch",
        "--command",
        "--commit",
        "--runtime",
        "--runtime-version",
        "--env",
        "--filesystem",
        "--share",
        "--unshare",
        "--socket",
        "--nosocket",
        "--device",
        "--own-name",
        "--talk-name",
        "--system-own-name",
        "--system-talk-name",
        "--persist",
        "--parent-pid",
        "--installation",
    ];
    let run_pos = args.iter().position(|t| t == "run")?;
    let mut i = run_pos + 1;
    while i < args.len() {
        let tok = args[i].as_str();
        if tok == "--" {
            return args
                .get(i + 1)
                .map(String::as_str)
                .filter(|s| !s.starts_with("@@"));
        }
        if tok.starts_with('-') {
            if !tok.contains('=') && VALUE_FLAGS.contains(&tok) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if tok.starts_with("@@") {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

struct IndexedDesktopEntry {
    path: PathBuf,
    file_name: String,
    meta: Option<DesktopMeta>,
    reason: &'static str,
}

#[derive(Default)]
pub(crate) struct DesktopIndex {
    entries: Vec<IndexedDesktopEntry>,
    icons: Vec<(PathBuf, String)>,
}

impl DesktopIndex {
    pub(crate) fn build(paths: &SystemPaths, cancel: &AtomicBool) -> Self {
        let mut index = Self::default();
        for (dir, reason) in [
            (
                paths.data_dir.join("applications"),
                "Application .desktop entry",
            ),
            (
                paths.config_dir.join("autostart"),
                "Autostart .desktop entry",
            ),
        ] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let meta = parse_desktop_file(&path);
                index.entries.push(IndexedDesktopEntry {
                    path,
                    file_name,
                    meta,
                    reason,
                });
            }
        }

        let icons_dir = paths.data_dir.join("icons");
        if icons_dir.is_dir() {
            for entry in WalkDir::new(&icons_dir)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                if !entry.file_type().is_file() {
                    continue;
                }
                let stem = entry
                    .path()
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                index.icons.push((entry.path().to_path_buf(), stem));
            }
        }
        index
    }

    pub(crate) fn scan(&self, query: &ScanQuery, collector: &mut ScanCollector<'_>) {
        let mut icon_names = Vec::new();
        for entry in &self.entries {
            if match_desktop_entry(
                &entry.file_name,
                entry.meta.as_ref(),
                query,
                &mut icon_names,
            )
            .is_some()
            {
                collector.push(ArtifactCategory::Desktop, entry.path.clone(), entry.reason);
            }
        }
        for (icon_path, stem) in &self.icons {
            if query.matches_name(stem) || icon_names.iter().any(|ic| ic == stem) {
                collector.push(
                    ArtifactCategory::Desktop,
                    icon_path.clone(),
                    "Application icon asset",
                );
            }
        }
    }
}

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let cancel = AtomicBool::new(false);
    DesktopIndex::build(paths, &cancel).scan(query, collector);
}

fn match_desktop_entry(
    file_name: &str,
    meta: Option<&DesktopMeta>,
    query: &ScanQuery,
    icon_names: &mut Vec<String>,
) -> Option<()> {
    let mut matched = query.matches_name(file_name);

    if let Some(m) = meta {
        if !matched
            && let Some(ref name) = m.name
            && query.matches_name(name)
        {
            matched = true;
        }
        if !matched
            && let Some(ref wm) = m.wm_class
            && query.matches_name(wm)
        {
            matched = true;
        }
        if !matched
            && let Some(ref exec) = m.exec
            && let Some((bin, _)) = extract_exec_cmd_and_args(exec)
        {
            let bin_name = Path::new(&bin)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&bin);
            if query.matches_name(bin_name) {
                matched = true;
            }
        }
        if matched && let Some(ref icon) = m.icon {
            icon_names.push(icon.to_ascii_lowercase());
        }
    }

    matched.then_some(())
}

pub(crate) fn scan_broken(
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    collector: &mut ScanCollector<'_>,
) {
    for (dir, label) in [
        (paths.data_dir.join("applications"), "launcher"),
        (paths.config_dir.join("autostart"), "autostart entry"),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(meta) = parse_desktop_file(&path) else {
                continue;
            };
            let target = meta.try_exec.as_deref().or(meta.exec.as_deref());
            let Some(raw) = target else { continue };
            let Some((bin, args)) = extract_exec_cmd_and_args(raw) else {
                continue;
            };

            let bin_base = Path::new(&bin)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&bin);

            if bin_base == "flatpak"
                && let Some(app_id) = extract_flatpak_run_app_id(&args)
            {
                if !installed_ids.contains(&app_id.to_ascii_lowercase()) {
                    collector.push(
                        ArtifactCategory::Desktop,
                        path,
                        format!("Broken Flatpak .desktop {label} (app '{app_id}' not installed)"),
                    );
                }
                continue;
            }

            let is_shell_inline = is_shell_binary(&bin)
                && args
                    .first()
                    .is_some_and(|f| f.starts_with('-') && f.contains('c'));
            let wrapper_cmds = if is_shell_inline {
                extract_wrapper_cmds(raw)
            } else {
                Vec::new()
            };
            if is_shell_inline && !wrapper_cmds.is_empty() {
                for wrapped in &wrapper_cmds {
                    if !binary_exists_in(wrapped, meta.work_dir.as_deref(), paths) {
                        collector.push(
                            ArtifactCategory::Desktop,
                            path,
                            format!("Broken .desktop {label} (missing '{wrapped}')"),
                        );
                        break;
                    }
                }
                continue;
            }

            if !binary_exists_in(&bin, meta.work_dir.as_deref(), paths) {
                collector.push(
                    ArtifactCategory::Desktop,
                    path,
                    format!("Broken .desktop {label} (missing '{bin}')"),
                );
            }
        }
    }
}

pub(crate) fn binary_exists(bin: &str, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.exists();
    }
    let local_bin = paths.home.join(".local/bin");
    paths
        .path_dirs
        .iter()
        .chain(std::iter::once(&local_bin))
        .any(|dir| dir.join(bin).exists())
}
