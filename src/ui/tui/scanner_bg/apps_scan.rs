use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use super::{AppFootprint, AppsScanMessage, AppsScanProgress};
use crate::config::Config;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, RealCommandRunner, detect_available};
use crate::safety::SafetyGuard;

mod discovery;
mod footprints;
mod inventory;
#[cfg(test)]
mod tests;

pub fn scan_apps_sync(
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    deep: bool,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(AppsScanProgress),
) -> Vec<AppFootprint> {
    on_progress(AppsScanProgress {
        current_label: "Discovering installed apps & packages...".into(),
        scanned: 0,
        total: 1,
    });

    let managers = detect_available(runner);
    let Some(mut inv) = inventory::collect_package_inventory(&managers, paths, runner, cancel)
    else {
        return Vec::new();
    };
    if !discovery::bridge_desktop_apps(&mut inv, paths, cancel)
        || !discovery::discover_dir_candidates(&mut inv, paths, config, deep, cancel)
    {
        return Vec::new();
    }

    footprints::build_app_footprints(
        inv,
        &managers,
        paths,
        config,
        guard,
        runner,
        deep,
        cancel,
        on_progress,
    )
    .unwrap_or_default()
}

pub fn spawn_apps_scan(
    paths: SystemPaths,
    config: Config,
    guard: SafetyGuard,
    deep: bool,
    cancel: Arc<AtomicBool>,
) -> Receiver<AppsScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runner = RealCommandRunner::from_paths(&paths);
        let mut emit = |progress| {
            let _ = tx.send(AppsScanMessage::Progress(progress));
        };
        let apps = scan_apps_sync(&paths, &config, &guard, &runner, deep, &cancel, &mut emit);
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(AppsScanMessage::Cancelled);
        } else {
            let _ = tx.send(AppsScanMessage::Finished(apps));
        }
    });
    rx
}
