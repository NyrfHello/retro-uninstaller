use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use crate::backup;
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, RealCommandRunner, is_effective_root};
use crate::safety::SafetyGuard;
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::{Popup, SizeMode, TuiState};

use super::{ActionMessage, ActionOutcome};

pub(super) fn done_msg(outcome: ActionOutcome) -> ActionMessage {
    ActionMessage::Done(Box::new(outcome))
}

fn measured_file_bytes(
    len: u64,
    #[cfg(unix)] blocks: u64,
    #[cfg(unix)] nlink_dev_ino: (u64, u64, u64),
    mode: SizeMode,
    seen: &mut HashSet<(u64, u64)>,
) -> u64 {
    #[cfg(unix)]
    {
        let (nlink, dev, ino) = nlink_dev_ino;
        if nlink > 1 && !seen.insert((dev, ino)) {
            return 0;
        }
    }
    #[cfg(not(unix))]
    let _ = seen;
    match mode {
        SizeMode::Apparent => len,
        #[cfg(unix)]
        SizeMode::DiskUsage => blocks.saturating_mul(512),
        #[cfg(not(unix))]
        SizeMode::DiskUsage => len,
    }
}

pub(super) fn measure_paths_unique(paths: &[PathBuf], mode: SizeMode) -> u64 {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as FsMetadataExt;
    #[cfg(unix)]
    use walkdir::os::unix::MetadataExt as WalkdirMetadataExt;

    let mut seen = HashSet::new();
    let mut total = 0u64;
    for p in paths {
        let Ok(root_meta) = std::fs::symlink_metadata(p) else {
            continue;
        };
        if root_meta.file_type().is_symlink() || root_meta.is_file() {
            if !root_meta.file_type().is_symlink() {
                #[cfg(unix)]
                let sz = measured_file_bytes(
                    root_meta.len(),
                    root_meta.blocks(),
                    (root_meta.nlink(), root_meta.dev(), root_meta.ino()),
                    mode,
                    &mut seen,
                );
                #[cfg(not(unix))]
                let sz = measured_file_bytes(root_meta.len(), mode, &mut seen);
                total = total.saturating_add(sz);
            } else {
                #[cfg(unix)]
                let _ = root_meta.nlink() > 1 && !seen.insert((root_meta.dev(), root_meta.ino()));
            }
            continue;
        }
        for entry in walkdir::WalkDir::new(p)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                #[cfg(unix)]
                let sz = measured_file_bytes(
                    meta.len(),
                    meta.blocks(),
                    (meta.nlink(), meta.dev(), meta.ino()),
                    mode,
                    &mut seen,
                );
                #[cfg(not(unix))]
                let sz = measured_file_bytes(meta.len(), mode, &mut seen);
                total = total.saturating_add(sz);
            }
        }
    }
    total
}

pub(super) fn measure_reclaimed_bytes(
    pre_bytes: u64,
    targets: &[PathBuf],
    removed: &[PathBuf],
    mode: SizeMode,
) -> u64 {
    if removed.is_empty() {
        return 0;
    }
    let removed_set: HashSet<&PathBuf> = removed.iter().collect();
    let remaining: Vec<PathBuf> = targets
        .iter()
        .filter(|p| !removed_set.contains(p))
        .cloned()
        .collect();
    if remaining.is_empty() {
        pre_bytes
    } else {
        pre_bytes.saturating_sub(measure_paths_unique(&remaining, mode))
    }
}

pub(super) fn validate_targets_deletable(
    state: &mut TuiState,
    targets: &[PathBuf],
    guard: &SafetyGuard,
) -> bool {
    for p in targets {
        if let Err(err) = guard.check_deletable(p) {
            state.popup = Popup::Notice {
                title: "Safety Guardrail Blocked".into(),
                message: err.to_string(),
                is_error: true,
            };
            return false;
        }
    }
    true
}

pub(super) fn spawn_action_worker<F>(
    state: &mut TuiState,
    title: &str,
    detail: &str,
    total: usize,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
    work: F,
) where
    F: FnOnce(mpsc::Sender<ActionMessage>, Arc<AtomicBool>) + Send + 'static,
{
    action_cancel.store(true, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    *action_cancel = Arc::clone(&cancel);
    state.action_running = true;
    state.action_quit_warned = false;
    state.action_title = title.to_string();
    state.action_detail = detail.to_string();
    state.action_progress = (0, total);
    let (tx, rx) = mpsc::channel();
    *action_rx = Some(rx);
    std::thread::spawn(move || work(tx, cancel));
}

pub(super) fn run_backup_step(
    label: &str,
    targets: &[PathBuf],
    paths: &SystemPaths,
) -> std::result::Result<String, String> {
    match backup::create_backup_checked(label, targets, paths) {
        Ok(backup::BackupOutcome::Created(arc)) => {
            Ok(format!(" (backup: {})", paths.display_path(&arc)))
        }
        Ok(backup::BackupOutcome::SkippedSelfContained) => {
            Ok(" (backup skipped: target includes backup dir)".into())
        }
        Err(err) => Err(err.to_string()),
    }
}

pub(super) struct RemoveTargetsResult {
    pub removed: Vec<PathBuf>,
    pub perm_denied: Vec<PathBuf>,
    pub error: Option<String>,
}

fn can_offer_sudo_remove(perm_denied: &[PathBuf], paths: &SystemPaths) -> bool {
    !perm_denied.is_empty()
        && !is_effective_root()
        && RealCommandRunner::from_paths(paths).is_available("sudo")
}

pub(super) fn run_suspended<F, T>(
    term: &mut TerminalGuard,
    cmd_notice: Option<&str>,
    f: F,
) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    term.suspend()?;
    if let Some(cmd) = cmd_notice {
        eprintln!("[smfl] Running: {cmd}");
    }
    let res = f();
    let resume_res = term.resume();
    if res.is_ok() {
        resume_res?;
    } else {
        let _ = resume_res;
    }
    res
}

fn format_perm_denied_msg(perm_denied: &[PathBuf], paths: &SystemPaths) -> String {
    let shown: Vec<String> = perm_denied
        .iter()
        .take(3)
        .map(|p| paths.display_path(p))
        .collect();
    let suffix = if perm_denied.len() > 3 {
        format!(" (+{} more)", perm_denied.len() - 3)
    } else {
        String::new()
    };
    format!("Permission denied removing {}{suffix}", shown.join(", "))
}

pub(super) fn combine_remove_error(
    perm_denied: &[PathBuf],
    other_err: Option<String>,
    paths: &SystemPaths,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(m) = other_err {
        parts.push(m);
    }
    if !perm_denied.is_empty() {
        parts.push(format_perm_denied_msg(perm_denied, paths));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

pub(super) fn remove_targets_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    title: &str,
    targets: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> RemoveTargetsResult {
    let mut removed = Vec::new();
    let mut perm_denied = Vec::new();
    let mut errors = Vec::new();
    let total = targets.len();
    for (idx, p) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            errors.push("Operation cancelled by user.".to_string());
            break;
        }
        let _ = tx.send(ActionMessage::Progress {
            title: title.to_string(),
            detail: format!("Removing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match guard.safe_remove(p) {
            Ok(()) => removed.push(p.clone()),
            Err(SmflError::Io(ref err)) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                perm_denied.push(p.clone());
            }
            Err(err) => errors.push(format!("Failed removing {}: {err}", paths.display_path(p))),
        }
    }
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    RemoveTargetsResult {
        removed,
        perm_denied,
        error,
    }
}

pub(super) fn restored_overlaps_scan_root(state: &TuiState, restored: &[PathBuf]) -> bool {
    !restored.is_empty()
        && restored
            .iter()
            .any(|p| p.starts_with(&state.scan_root) || state.scan_root.starts_with(p))
}

pub(super) fn finish_with_perm_denied(
    state: &mut TuiState,
    perm_denied: Vec<PathBuf>,
    error: Option<(String, String)>,
    err_title: &str,
    paths: &SystemPaths,
) -> bool {
    if let Some((title, msg)) = error {
        let full_msg = if perm_denied.is_empty() {
            msg
        } else {
            format!("{msg}; {}", format_perm_denied_msg(&perm_denied, paths))
        };
        state.popup = Popup::Notice {
            title,
            message: full_msg,
            is_error: true,
        };
        return true;
    }
    if can_offer_sudo_remove(&perm_denied, paths) {
        state.status_msg = format!(
            "{} root-owned path(s) require sudo (No skips them safely)",
            perm_denied.len()
        );
        state.popup = Popup::ConfirmSudoRemove {
            targets: perm_denied,
            confirm_yes: false,
            scroll: 0,
        };
        return true;
    }
    if !perm_denied.is_empty() {
        state.popup = Popup::Notice {
            title: err_title.into(),
            message: format_perm_denied_msg(&perm_denied, paths),
            is_error: true,
        };
        return true;
    }
    false
}
