pub mod apps_scan;
pub mod fs_scan;

pub use apps_scan::{scan_apps_sync, spawn_apps_scan};
pub use fs_scan::{scan_fs_sync, spawn_fs_scan};

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use crate::config::Config;
use crate::paths::SystemPaths;
use crate::pkgmanager::{InstalledPackage, RealCommandRunner};
use crate::safety::SafetyGuard;
use crate::scanner::{Artifact, SystemHealthScan, scan_system_health};

#[derive(Debug, Clone)]
pub struct FsNode {
    pub name: String,
    pub path: PathBuf,
    pub apparent_size: u64,
    pub disk_usage: u64,
    pub item_count: u64,
    pub mtime_secs: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    pub is_cache: bool,
    pub read_error: bool,
    pub children: Vec<FsNode>,
}

#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub current_path: PathBuf,
    pub items_scanned: u64,
    pub dirs_scanned: u64,
    pub apparent_bytes: u64,
    pub disk_bytes: u64,
    pub errors: u64,
}

#[derive(Debug)]
pub enum ScanMessage {
    Progress(ScanProgress),
    Finished(FsNode),
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct AppFootprint {
    pub name: String,
    pub manager: String,
    pub is_orphan: bool,
    pub packages: Vec<InstalledPackage>,
    pub artifacts: Vec<Artifact>,
    pub pkg_bytes: u64,
    pub residual_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct AppsScanProgress {
    pub current_label: String,
    pub scanned: usize,
    pub total: usize,
}

#[derive(Debug)]
pub enum AppsScanMessage {
    Progress(AppsScanProgress),
    Finished(Vec<AppFootprint>),
    Cancelled,
}

#[derive(Debug)]
pub enum HealthScanMessage {
    Finished(SystemHealthScan),
    Cancelled,
    Error(String),
}

pub fn spawn_health_scan(
    paths: SystemPaths,
    config: Config,
    guard: SafetyGuard,
    cancel: Arc<AtomicBool>,
) -> Receiver<HealthScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(HealthScanMessage::Cancelled);
            return;
        }
        let runner = RealCommandRunner::from_paths(&paths);
        match scan_system_health(&paths, &config, &guard, &runner, false) {
            Ok(report) => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(HealthScanMessage::Cancelled);
                } else {
                    let _ = tx.send(HealthScanMessage::Finished(report));
                }
            }
            Err(err) => {
                let _ = tx.send(HealthScanMessage::Error(err.to_string()));
            }
        }
    });
    rx
}
