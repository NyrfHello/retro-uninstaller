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
