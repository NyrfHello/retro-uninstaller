use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, PathOwner, find_path_owners};
use crate::safety::normalize_lexical;
use crate::scanner::desktop::{extract_exec_cmd_and_args, parse_desktop_file};
use crate::scanner::references::user_dotfile_paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReferenceSource {
    Desktop,
    Autostart,
    SystemdUser,
    Dotfile,
    MimeApps,
}

impl ReferenceSource {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Desktop => ".desktop",
            Self::Autostart => "autostart",
            Self::SystemdUser => "systemd",
            Self::Dotfile => "dotfile",
            Self::MimeApps => "mimeapps",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathReference {
    pub source: ReferenceSource,
    pub origin: PathBuf,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathRelations {
    pub owners: Vec<PathOwner>,
    pub references: Vec<PathReference>,
}

impl PathReference {
    /// Formats a concise one-line reverse reference suitable for TUI popups and `tree` CLI.
    pub fn format_concise(&self, paths: &SystemPaths) -> String {
        let origin = sanitize_terminal_text(&paths.display_path(&self.origin));
        let detail = sanitize_terminal_text(&self.detail);
        match self.source {
            ReferenceSource::Dotfile | ReferenceSource::MimeApps => {
                if let Some((line_part, preview)) = detail.split_once(": ") {
                    let line_num = line_part.strip_prefix("line ").unwrap_or(line_part);
                    let clipped = truncate_chars(preview, 44);
                    format!(
                        "[{}] {}:{} -> {}",
                        self.source.tag(),
                        origin,
                        line_num,
                        clipped
                    )
                } else {
                    format!("[{}] {} ({})", self.source.tag(), origin, detail)
                }
            }
            _ => format!("[{}] {} ({})", self.source.tag(), origin, detail),
        }
    }
}

/// Formats package ownership into a single concise display string.
pub fn format_owners_summary(owners: &[PathOwner], paths: &SystemPaths) -> String {
    owners
        .iter()
        .map(|o| {
            let pkg = sanitize_terminal_text(&o.package);
            match &o.via_path {
                Some(via) => format!(
                    "{}: {} (via {})",
                    o.manager,
                    pkg,
                    sanitize_terminal_text(&paths.display_path(via))
                ),
                None => format!("{}: {}", o.manager, pkg),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn sanitize_terminal_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}...")
}

struct TargetMatcher {
    norm_target: PathBuf,
    canon_target: Option<PathBuf>,
    path_bin: Option<String>,
    dotfile_patterns: Vec<String>,
    desktop_filename: Option<String>,
}

impl TargetMatcher {
    fn new(target: &Path, paths: &SystemPaths) -> Self {
        let norm_target = normalize_lexical(target).unwrap_or_else(|| target.to_path_buf());
        let canon_target = std::fs::canonicalize(target)
            .ok()
            .filter(|c| c != &norm_target && c.parent().is_some());

        let path_bin = executable_path_name(&norm_target, paths);
        let mut dotfile_patterns = Vec::new();
        Self::push_path_variants(&norm_target, paths, &mut dotfile_patterns);
        if let Some(ref c) = canon_target {
            Self::push_path_variants(c, paths, &mut dotfile_patterns);
        }

        let desktop_filename = (norm_target.extension().and_then(|e| e.to_str())
            == Some("desktop"))
        .then(|| {
            norm_target
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        })
        .flatten();

        Self {
            norm_target,
            canon_target,
            path_bin,
            dotfile_patterns,
            desktop_filename,
        }
    }

    fn push_path_variants(p: &Path, paths: &SystemPaths, out: &mut Vec<String>) {
        let s = p.to_string_lossy();
        if !s.is_empty() && s != "/" && !out.iter().any(|x| x == s.as_ref()) {
            out.push(s.into_owned());
        }
        if let Ok(rel) = p.strip_prefix(&paths.home) {
            let rel_str = rel.to_string_lossy();
            if !rel_str.is_empty() {
                for prefix in ["~/", "$HOME/", "${HOME}/"] {
                    let v = format!("{prefix}{rel_str}");
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
            }
        }
    }

    fn matches_expanded_path(&self, cand: &Path) -> bool {
        // Never match filesystem root '/' against all absolute paths
        if self.norm_target.parent().is_none() {
            return false;
        }
        let norm_cand = normalize_lexical(cand).unwrap_or_else(|| cand.to_path_buf());
        if norm_cand == self.norm_target || norm_cand.starts_with(&self.norm_target) {
            return true;
        }
        if let Some(ref c) = self.canon_target
            && (norm_cand == *c || norm_cand.starts_with(c))
        {
            return true;
        }
        if let Ok(canon_cand) = std::fs::canonicalize(&norm_cand)
            && (canon_cand == self.norm_target
                || canon_cand.starts_with(&self.norm_target)
                || self
                    .canon_target
                    .as_ref()
                    .is_some_and(|c| canon_cand == *c || canon_cand.starts_with(c)))
        {
            return true;
        }
        false
    }

    fn matches_path_value(
        &self,
        raw: &str,
        paths: &SystemPaths,
        expand_systemd_home: bool,
    ) -> bool {
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
        if trimmed.is_empty() {
            return false;
        }
        let expanded = expand_token_path(trimmed, paths, expand_systemd_home);
        expanded.contains('/') && self.matches_expanded_path(Path::new(&expanded))
    }

    fn matches_exec_cmd(&self, raw: &str, paths: &SystemPaths, expand_systemd_home: bool) -> bool {
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
        if trimmed.is_empty() {
            return false;
        }
        let expanded = expand_token_path(trimmed, paths, expand_systemd_home);
        if expanded.contains('/') {
            return self.matches_expanded_path(Path::new(&expanded));
        }
        self.path_bin.as_ref().is_some_and(|b| b == trimmed)
    }

    fn matches_dotfile_line(&self, trimmed: &str) -> bool {
        for pat in &self.dotfile_patterns {
            if contains_path_pattern(trimmed, pat) {
                return true;
            }
        }
        if let Some(ref bin) = self.path_bin
            && bin.len() >= 3
            && contains_bare_command_token(trimmed, bin)
        {
            return true;
        }
        false
    }
}

/// Inspects system/flatpak package owners and reverse user-space references for `target`.
pub fn inspect_path_relations(
    target: &Path,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> PathRelations {
    PathRelations {
        owners: find_path_owners(target, runner, paths),
        references: scan_path_references(target, paths),
    }
}

/// Scans `.desktop` launchers, `autostart` entries, `systemd --user` units, and dotfiles
/// for references pointing to or inside `target`.
pub fn scan_path_references(target: &Path, paths: &SystemPaths) -> Vec<PathReference> {
    let matcher = TargetMatcher::new(target, paths);
    let mut out = Vec::new();

    scan_desktop_dir(
        &paths.data_dir.join("applications"),
        ReferenceSource::Desktop,
        &matcher,
        paths,
        &mut out,
    );
    scan_desktop_dir(
        &paths.config_dir.join("autostart"),
        ReferenceSource::Autostart,
        &matcher,
        paths,
        &mut out,
    );
    scan_systemd_units(&matcher, paths, &mut out);
    scan_dotfiles(&matcher, paths, &mut out);

    out
}

fn executable_path_name(norm_target: &Path, paths: &SystemPaths) -> Option<String> {
    let meta = std::fs::metadata(norm_target).ok()?;
    if !meta.is_file() {
        return None;
    }
    let parent = norm_target.parent()?;
    let in_user_bin = parent == paths.home.join(".local/bin")
        || parent == paths.home.join("bin")
        || paths.path_dirs.iter().any(|d| d == parent);
    if !in_user_bin {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111) == 0 {
            return None;
        }
    }
    norm_target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| n.len() >= 2)
}

fn expand_token_path(raw: &str, paths: &SystemPaths, expand_systemd_home: bool) -> String {
    let home_str = paths.home.to_string_lossy();
    let mut s = if expand_systemd_home && let Some(rest) = raw.strip_prefix("%h/") {
        format!("{home_str}/{rest}")
    } else if expand_systemd_home && raw == "%h" {
        home_str.to_string()
    } else {
        raw.to_string()
    };

    if s == "~" {
        return home_str.to_string();
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return format!("{home_str}/{rest}");
    }
    if let Some(rest) = s.strip_prefix("${HOME}/") {
        return format!("{home_str}/{rest}");
    }
    if let Some(rest) = s.strip_prefix("$HOME/") {
        return format!("{home_str}/{rest}");
    }
    if s == "$HOME" || s == "${HOME}" {
        s = home_str.to_string();
    }
    s
}

fn contains_path_pattern(line: &str, pat: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = line[start..].find(pat) {
        let abs = start + pos;
        let end = abs + pat.len();
        let left_ok = line[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '=' | '"' | '\'' | ':' | ';' | '('));
        let right_ok = line[end..].chars().next().is_none_or(|c| {
            c.is_whitespace() || matches!(c, '/' | ':' | ';' | '"' | '\'' | ')' | ',')
        });
        if left_ok && right_ok {
            return true;
        }
        start = abs + pat.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn contains_bare_command_token(line: &str, cmd: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = line[start..].find(cmd) {
        let abs = start + pos;
        let end = abs + cmd.len();
        let left_ok = line[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '=' | '"' | '\'' | ';' | '&' | '|'));
        let right_ok = line[end..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '"' | '\'' | ')'));
        if left_ok && right_ok {
            return true;
        }
        start = abs + cmd.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn scan_desktop_dir(
    dir: &Path,
    source: ReferenceSource,
    matcher: &TargetMatcher,
    paths: &SystemPaths,
    out: &mut Vec<PathReference>,
) {
    if !dir.is_dir() {
        return;
    }
    for entry in WalkDir::new(dir)
        .max_depth(2)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Some(meta) = parse_desktop_file(path) else {
            continue;
        };
        let mut keys = Vec::new();
        if let Some(ref exec) = meta.exec
            && let Some((cmd, args)) = extract_exec_cmd_and_args(exec)
            && (matcher.matches_exec_cmd(&cmd, paths, false)
                || args
                    .iter()
                    .any(|arg| matcher.matches_path_value(arg, paths, false)))
        {
            keys.push("Exec=");
        }
        if let Some(ref try_exec) = meta.try_exec
            && matcher.matches_exec_cmd(try_exec, paths, false)
        {
            keys.push("TryExec=");
        }
        if let Some(ref work_dir) = meta.work_dir
            && matcher.matches_path_value(work_dir, paths, false)
        {
            keys.push("Path=");
        }
        if let Some(ref icon) = meta.icon
            && matcher.matches_path_value(icon, paths, false)
        {
            keys.push("Icon=");
        }
        if !keys.is_empty() {
            out.push(PathReference {
                source,
                origin: path.to_path_buf(),
                detail: keys.join(", "),
            });
        }
    }
}

fn scan_systemd_units(matcher: &TargetMatcher, paths: &SystemPaths, out: &mut Vec<PathReference>) {
    let roots = [
        paths.config_dir.join("systemd/user"),
        paths.data_dir.join("systemd/user"),
    ];
    let mut seen_origins = BTreeSet::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&root)
            .max_depth(3)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if path == root {
                continue;
            }
            let ft = entry.file_type();
            if ft.is_dir() {
                continue;
            }
            if ft.is_symlink() {
                if let Ok(raw_target) = std::fs::read_link(path) {
                    let resolved = if raw_target.is_absolute() {
                        raw_target
                    } else if let Some(parent) = path.parent() {
                        parent.join(raw_target)
                    } else {
                        raw_target
                    };
                    if matcher.matches_expanded_path(&resolved)
                        && seen_origins.insert(path.to_path_buf())
                    {
                        out.push(PathReference {
                            source: ReferenceSource::SystemdUser,
                            origin: path.to_path_buf(),
                            detail: format!("symlink -> {}", paths.display_path(&resolved)),
                        });
                    }
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(path) else {
                continue;
            };
            let mut keys = Vec::new();
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                    continue;
                }
                let Some((k, v)) = trimmed.split_once('=') else {
                    continue;
                };
                let key = k.trim();
                let val = v.trim();
                let matched = match key {
                    "ExecStart" | "ExecStartPre" | "ExecStartPost" | "ExecReload" | "ExecStop"
                    | "ExecStopPost" => {
                        let cleaned = val.trim_start_matches(['-', '@', '+', '!', ':']);
                        extract_exec_cmd_and_args(cleaned).is_some_and(|(cmd, args)| {
                            let clean_cmd = cmd.trim_start_matches(['-', '@', '+', '!', ':']);
                            matcher.matches_exec_cmd(clean_cmd, paths, true)
                                || args
                                    .iter()
                                    .any(|arg| matcher.matches_path_value(arg, paths, true))
                        })
                    }
                    "WorkingDirectory" | "EnvironmentFile" => {
                        let cleaned = val.trim_start_matches('-');
                        matcher.matches_path_value(cleaned, paths, true)
                    }
                    _ => false,
                };
                if matched && !keys.contains(&key) {
                    keys.push(key);
                }
            }
            if !keys.is_empty() && seen_origins.insert(path.to_path_buf()) {
                out.push(PathReference {
                    source: ReferenceSource::SystemdUser,
                    origin: path.to_path_buf(),
                    detail: keys.join(", "),
                });
            }
        }
    }
}

fn strip_unquoted_hash_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '#'
                && (idx == 0
                    || line[..idx]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_whitespace)) =>
            {
                return line[..idx].trim_end();
            }
            None => {}
        }
    }
    line
}

fn scan_dotfiles(matcher: &TargetMatcher, paths: &SystemPaths, out: &mut Vec<PathReference>) {
    for file in user_dotfile_paths(paths) {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for (idx, line) in text.lines().enumerate() {
            let trimmed = strip_unquoted_hash_comment(line.trim());
            if trimmed.is_empty() {
                continue;
            }
            if matcher.matches_dotfile_line(trimmed) {
                out.push(PathReference {
                    source: ReferenceSource::Dotfile,
                    origin: file.clone(),
                    detail: format!("line {}: {trimmed}", idx + 1),
                });
            }
        }
    }

    let mimeapps = paths.config_dir.join("mimeapps.list");
    if let Ok(bytes) = std::fs::read(&mimeapps) {
        let text = String::from_utf8_lossy(&bytes);
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                continue;
            }
            let desktop_hit = matcher.desktop_filename.as_ref().is_some_and(|fname| {
                trimmed
                    .split_once('=')
                    .map(|(_, rhs)| {
                        rhs.split(';')
                            .map(str::trim)
                            .any(|t| t.eq_ignore_ascii_case(fname))
                    })
                    .unwrap_or(false)
            });
            if desktop_hit || matcher.matches_dotfile_line(trimmed) {
                out.push(PathReference {
                    source: ReferenceSource::MimeApps,
                    origin: mimeapps.clone(),
                    detail: format!("line {}: {trimmed}", idx + 1),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    struct DummyRunner;
    impl CommandRunner for DummyRunner {
        fn is_available(&self, _program: &str) -> bool {
            false
        }
        fn run(
            &self,
            _program: &str,
            _args: &[&str],
        ) -> crate::error::Result<crate::pkgmanager::CommandOutput> {
            Ok(crate::pkgmanager::CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn scans_desktop_systemd_and_dotfiles_for_paths_and_user_binaries() {
        let dir = TempDir::new().unwrap();
        let mut paths = SystemPaths::from_root(dir.path());
        let share_dir = paths.data_dir.join("mytool");
        let sibling_dir = paths.data_dir.join("mytool2");
        let bin_dir = paths.home.join(".local/bin");
        let bin_file = bin_dir.join("mytool-cli");
        let apps_dir = paths.data_dir.join("applications");
        let autostart_dir = paths.config_dir.join("autostart");
        let systemd_dir = paths.config_dir.join("systemd/user");
        let wants_dir = systemd_dir.join("default.target.wants");
        let fish_conf = paths.config_dir.join("fish/conf.d");
        let hypr_dir = paths.config_dir.join("hypr");

        for d in [
            &share_dir,
            &sibling_dir,
            &bin_dir,
            &apps_dir,
            &autostart_dir,
            &systemd_dir,
            &wants_dir,
            &fish_conf,
            &hypr_dir,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&bin_file, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&bin_file, std::fs::Permissions::from_mode(0o755)).unwrap();
        paths.path_dirs = vec![bin_dir.clone()];

        let desktop_file = apps_dir.join("mytool.desktop");
        std::fs::write(
            &desktop_file,
            format!(
                "[Desktop Entry]\nName=MyTool\nExec={} --tray\nIcon={}/icon.png\n",
                bin_file.display(),
                share_dir.display()
            ),
        )
        .unwrap();

        std::fs::write(
            autostart_dir.join("mytool-tray.desktop"),
            "[Desktop Entry]\nName=Tray\nExec=mytool-cli\n",
        )
        .unwrap();

        std::fs::write(
            autostart_dir.join("unrelated.desktop"),
            format!(
                "[Desktop Entry]\nName=Other\nExec={}/run.sh\n",
                sibling_dir.display()
            ),
        )
        .unwrap();

        std::fs::write(
            systemd_dir.join("mytool.service"),
            format!(
                "[Service]\nWorkingDirectory={}\nExecStart=%h/.local/bin/mytool-cli --daemon\n",
                share_dir.display()
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            share_dir.join("helper.service"),
            wants_dir.join("helper.service"),
        )
        .unwrap();

        std::fs::write(
            paths.config_dir.join("fish/config.fish"),
            format!(
                "# {}\nfish_add_path {}\nfish_add_path {}/bin\n",
                share_dir.display(),
                share_dir.display(),
                sibling_dir.display()
            ),
        )
        .unwrap();
        std::fs::write(
            hypr_dir.join("exec.conf"),
            "exec-once = mytool-cli --background\n",
        )
        .unwrap();
        std::fs::write(
            paths.config_dir.join("mimeapps.list"),
            "[Default Applications]\ntext/plain=mytool.desktop;\n",
        )
        .unwrap();

        let bin_refs = scan_path_references(&bin_file, &paths);
        assert!(
            bin_refs
                .iter()
                .any(|r| r.source == ReferenceSource::Desktop && r.origin == desktop_file)
        );
        assert!(
            bin_refs
                .iter()
                .any(|r| r.source == ReferenceSource::Autostart
                    && r.origin.ends_with("mytool-tray.desktop"))
        );
        assert!(
            bin_refs
                .iter()
                .any(|r| r.source == ReferenceSource::SystemdUser
                    && r.origin.ends_with("mytool.service"))
        );
        assert!(
            bin_refs
                .iter()
                .any(|r| r.source == ReferenceSource::Dotfile && r.origin.ends_with("exec.conf"))
        );

        let share_rels = inspect_path_relations(&share_dir, &DummyRunner, &paths);
        assert!(share_rels.owners.is_empty());
        assert!(
            share_rels
                .references
                .iter()
                .any(|r| r.source == ReferenceSource::Desktop && r.detail.contains("Icon="))
        );
        assert!(
            share_rels
                .references
                .iter()
                .any(|r| r.source == ReferenceSource::SystemdUser
                    && r.origin.ends_with("mytool.service"))
        );
        assert!(
            share_rels
                .references
                .iter()
                .any(|r| r.source == ReferenceSource::SystemdUser
                    && r.origin.ends_with("helper.service"))
        );
        // Sibling mytool2 and commented line in config.fish must not produce false matches
        assert!(
            !share_rels
                .references
                .iter()
                .any(|r| r.origin.ends_with("unrelated.desktop"))
        );
        let fish_hits: Vec<_> = share_rels
            .references
            .iter()
            .filter(|r| r.origin.ends_with("config.fish"))
            .collect();
        assert_eq!(fish_hits.len(), 1);
        assert!(fish_hits[0].detail.starts_with("line 2:"));

        let desktop_refs = scan_path_references(&desktop_file, &paths);
        assert!(
            desktop_refs
                .iter()
                .any(|r| r.source == ReferenceSource::MimeApps
                    && r.origin.ends_with("mimeapps.list"))
        );

        // Edge cases: root '/', symlink targeting '/', systemd ExecStart arg with bare bin name, inline '#' comment, ANSI injection
        assert!(scan_path_references(Path::new("/"), &paths).is_empty());
        let root_link = paths.data_dir.join("root-link");
        std::os::unix::fs::symlink("/", &root_link).unwrap();
        assert!(scan_path_references(&root_link, &paths).is_empty());

        let status_bin = bin_dir.join("status");
        std::fs::write(&status_bin, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&status_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            systemd_dir.join("git-check.service"),
            "[Service]\nExecStart=/usr/bin/git status\n",
        )
        .unwrap();
        assert!(
            !scan_path_references(&status_bin, &paths)
                .iter()
                .any(|r| r.origin.ends_with("git-check.service"))
        );

        std::fs::write(
            paths.home.join(".bashrc"),
            format!("echo ok # fish_add_path {}\n", share_dir.display()),
        )
        .unwrap();
        assert!(
            !scan_path_references(&share_dir, &paths)
                .iter()
                .any(|r| r.origin.ends_with(".bashrc"))
        );

        let evil_ref = PathReference {
            source: ReferenceSource::Dotfile,
            origin: paths.home.join(".bashrc"),
            detail: "line 1: echo \x1b[31mred\x1b[0m\r\n".into(),
        };
        let rendered = evil_ref.format_concise(&paths);
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\r'));
        assert!(rendered.contains("echo red"));
    }
}
