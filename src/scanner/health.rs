use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backup::{self, BackupOutcome};
use crate::config::Config;
use crate::disktree::size::path_size_with_seen;
use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::pkgmanager::CommandRunner;
use crate::safety::SafetyGuard;
use crate::scanner::reverse::sanitize_terminal_text;
use crate::scanner::{Artifact, scan_cleanable_caches, scan_system_health_with_cancel};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthKind {
    JunkCache,
    BrokenDesktop,
    DeadSymlink,
    OrphanResidual,
    PackageOrphan,
}

impl HealthKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::JunkCache => "CACHE",
            Self::BrokenDesktop => "BROKEN .desktop",
            Self::DeadSymlink => "DEAD SYMLINK",
            Self::OrphanResidual => "ORPHAN RESIDUAL",
            Self::PackageOrphan => "PKG ORPHAN",
        }
    }

    pub fn is_safe_default(self) -> bool {
        matches!(
            self,
            Self::JunkCache | Self::BrokenDesktop | Self::DeadSymlink
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthTarget {
    Path(PathBuf),
    Package { manager: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthItem {
    pub id: String,
    pub kind: HealthKind,
    pub target: HealthTarget,
    pub display_name: String,
    pub reason: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilesystemSweepOutcome {
    pub removed_paths: Vec<PathBuf>,
    pub reclaimed_bytes: u64,
    pub backup_archive: Option<PathBuf>,
    pub backup_skipped_self: bool,
    pub skipped_protected_symlinks: Vec<PathBuf>,
    pub failed_paths: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageSweepOutcome {
    pub removed_ids: Vec<String>,
    pub removed_messages: Vec<String>,
    pub errors: Vec<(String, String, String)>,
}

/// Collects deduplicated junk caches and system-health findings across user filesystems
/// and package managers.
pub fn collect_health_items(
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    include_caches: bool,
    orphans_only: bool,
) -> Result<Vec<HealthItem>> {
    collect_health_items_with_cancel(
        paths,
        config,
        guard,
        runner,
        include_caches,
        orphans_only,
        &AtomicBool::new(false),
    )
}

/// Cancellable variant of [`collect_health_items`].
pub fn collect_health_items_with_cancel(
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    include_caches: bool,
    orphans_only: bool,
    cancel: &AtomicBool,
) -> Result<Vec<HealthItem>> {
    let report =
        scan_system_health_with_cancel(paths, config, guard, runner, orphans_only, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();
    let mut covered_paths = BTreeSet::new();

    // Parent orphan residuals precede granular findings so child entries inside them are covered once
    push_artifact_items(
        &report.orphan_residuals,
        HealthKind::OrphanResidual,
        paths,
        &mut covered_paths,
        &mut items,
    );
    push_artifact_items(
        &report.broken_desktops,
        HealthKind::BrokenDesktop,
        paths,
        &mut covered_paths,
        &mut items,
    );
    push_artifact_items(
        &report.dead_symlinks,
        HealthKind::DeadSymlink,
        paths,
        &mut covered_paths,
        &mut items,
    );

    if include_caches && !orphans_only && !cancel.load(Ordering::Relaxed) {
        let caches = scan_cleanable_caches(None, paths, guard)?;
        push_artifact_items(
            &caches.artifacts,
            HealthKind::JunkCache,
            paths,
            &mut covered_paths,
            &mut items,
        );
    }

    let mut seen_pkgs = BTreeSet::new();
    for (mgr, pkg) in report.manager_orphans {
        if !seen_pkgs.insert((mgr.clone(), pkg.clone())) {
            continue;
        }
        items.push(HealthItem {
            id: format!("pkg:{mgr}:{pkg}"),
            kind: HealthKind::PackageOrphan,
            target: HealthTarget::Package {
                manager: mgr.clone(),
                name: pkg.clone(),
            },
            display_name: sanitize_terminal_text(&pkg),
            reason: sanitize_terminal_text(&format!("Unused dependency package ({mgr})")),
            size_bytes: 0,
        });
    }

    items.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    Ok(items)
}

fn path_dedup_key(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let Some(parent) = path.parent()
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
        && let Some(name) = path.file_name()
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

fn push_artifact_items(
    artifacts: &[Artifact],
    kind: HealthKind,
    paths: &SystemPaths,
    covered_paths: &mut BTreeSet<PathBuf>,
    out: &mut Vec<HealthItem>,
) {
    for art in artifacts {
        let key = path_dedup_key(&art.path);
        if covered_paths
            .iter()
            .any(|existing| key == *existing || key.starts_with(existing))
        {
            continue;
        }
        covered_paths.retain(|existing| !existing.starts_with(&key));
        out.retain(|item| match &item.target {
            HealthTarget::Path(p) => !path_dedup_key(p).starts_with(&key),
            HealthTarget::Package { .. } => true,
        });
        covered_paths.insert(key);
        out.push(HealthItem {
            id: format!("path:{}", art.path.display()),
            kind,
            target: HealthTarget::Path(art.path.clone()),
            display_name: sanitize_terminal_text(&paths.display_path(&art.path)),
            reason: sanitize_terminal_text(&art.reason),
            size_bytes: art.size_bytes,
        });
    }
}

fn dedup_disjoint_targets(targets: &[PathBuf]) -> Vec<PathBuf> {
    let mut keyed: Vec<(usize, PathBuf, PathBuf)> = targets
        .iter()
        .map(|p| {
            let k = path_dedup_key(p);
            let depth = k.components().count();
            (depth, k, p.clone())
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut kept_keys: Vec<PathBuf> = Vec::with_capacity(keyed.len());
    let mut out = Vec::with_capacity(keyed.len());
    for (_, key, raw) in keyed {
        if kept_keys
            .iter()
            .any(|anc| key == *anc || key.starts_with(anc))
        {
            continue;
        }
        kept_keys.push(key);
        out.push(raw);
    }
    out
}

/// Validates every target path with `SafetyGuard`, creates a single `.tar.gz` rollback
/// archive when `do_backup` is true, and safely deletes all target paths.
pub fn sweep_filesystem_items(
    targets: &[PathBuf],
    backup_label: &str,
    do_backup: bool,
    dry_run: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<FilesystemSweepOutcome> {
    if targets.is_empty() {
        return Ok(FilesystemSweepOutcome::default());
    }
    for p in targets {
        guard.check_deletable(p)?;
    }

    let disjoint = dedup_disjoint_targets(targets);
    let mut seen_inodes = HashSet::new();
    let existing_with_sizes: Vec<(PathBuf, u64)> = disjoint
        .iter()
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .map(|p| {
            let bytes = path_size_with_seen(p, &mut seen_inodes);
            (p.clone(), bytes)
        })
        .collect();

    let planned_bytes: u64 = existing_with_sizes
        .iter()
        .fold(0u64, |acc, (_, b)| acc.saturating_add(*b));
    if dry_run {
        return Ok(FilesystemSweepOutcome {
            removed_paths: existing_with_sizes.into_iter().map(|(p, _)| p).collect(),
            reclaimed_bytes: planned_bytes,
            ..FilesystemSweepOutcome::default()
        });
    }

    let mut outcome = FilesystemSweepOutcome {
        removed_paths: Vec::with_capacity(existing_with_sizes.len()),
        ..FilesystemSweepOutcome::default()
    };

    if do_backup && !existing_with_sizes.is_empty() {
        let mut backup_targets = Vec::with_capacity(existing_with_sizes.len());
        for (p, _) in &existing_with_sizes {
            if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
                && std::fs::read_link(p)
                    .is_ok_and(|target| guard.check_symlink_target(p, &target).is_err())
            {
                outcome.skipped_protected_symlinks.push(p.clone());
            } else {
                backup_targets.push(p.clone());
            }
        }
        if !backup_targets.is_empty() {
            match backup::create_backup_checked(backup_label, &backup_targets, paths)? {
                BackupOutcome::Created(arc) => outcome.backup_archive = Some(arc),
                BackupOutcome::SkippedSelfContained => outcome.backup_skipped_self = true,
            }
        }
    }

    for (p, bytes) in existing_with_sizes {
        match guard.safe_remove(&p) {
            Ok(()) => {
                outcome.removed_paths.push(p);
                outcome.reclaimed_bytes = outcome.reclaimed_bytes.saturating_add(bytes);
            }
            Err(err) => {
                outcome.failed_paths.push((p, err.to_string()));
            }
        }
    }
    Ok(outcome)
}

/// Removes selected `HealthTarget::Package` items sequentially, treating a `NotFound`
/// error after an earlier removal as a cascade dependency cleanup.
pub fn sweep_orphan_packages<F>(items: &[HealthItem], mut invoke: F) -> PackageSweepOutcome
where
    F: FnMut(&str, &str) -> Result<String>,
{
    let mut outcome = PackageSweepOutcome::default();
    let mut any_removed = false;

    for item in items {
        let HealthTarget::Package { manager, name } = &item.target else {
            continue;
        };
        match invoke(manager, name) {
            Ok(msg) => {
                any_removed = true;
                outcome.removed_ids.push(item.id.clone());
                outcome.removed_messages.push(msg);
            }
            Err(RetroError::NotFound(_)) if any_removed => {
                outcome.removed_ids.push(item.id.clone());
                outcome.removed_messages.push(format!(
                    "Removed orphan package '{name}' via {manager} dependency cascade"
                ));
            }
            Err(err) => {
                outcome
                    .errors
                    .push((manager.clone(), name.clone(), err.to_string()));
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    struct OrphanRunner;
    impl CommandRunner for OrphanRunner {
        fn is_available(&self, prog: &str) -> bool {
            prog == "pacman"
        }
        fn run(&self, prog: &str, args: &[&str]) -> Result<CommandOutput> {
            let out = match (prog, args) {
                ("pacman", &["-Qq"]) => "bash\n".into(),
                ("pacman", &["-Qdtq"]) => "libunused\n".into(),
                _ => String::new(),
            };
            Ok(CommandOutput {
                status_code: if out.is_empty() { 1 } else { 0 },
                stdout: out,
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn collect_health_items_deduplicates_caches_ancestors_and_preserves_reasons() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // 1. Orphan cache dir + orphan config dir containing a dead symlink (parent should subsume child)
        std::fs::create_dir_all(paths.cache_dir.join("ghost-app")).unwrap();
        std::fs::write(paths.cache_dir.join("ghost-app/blob"), vec![1u8; 500]).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("ghost-cfg")).unwrap();
        symlink(
            paths.home.join("missing/nested-target"),
            paths.config_dir.join("ghost-cfg/bad.service"),
        )
        .unwrap();

        // 2. Installed/general cache dir ('bash' matches installed pkg -> JunkCache)
        std::fs::create_dir_all(paths.cache_dir.join("bash")).unwrap();
        std::fs::write(paths.cache_dir.join("bash/cache.bin"), vec![2u8; 1000]).unwrap();

        // 3. Broken .desktop entry
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/ghost.desktop"),
            "[Desktop Entry]\nName=Ghost\nExec=/opt/ghost/missing-bin\n",
        )
        .unwrap();

        // 4. Top-level dead symlink outside orphan folders
        std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        symlink(
            paths.home.join("missing/target-bin"),
            paths.home.join(".local/bin/dead-bin"),
        )
        .unwrap();

        let items = collect_health_items(&paths, &cfg, &guard, &OrphanRunner, true, false).unwrap();

        // ghost-app appears once as OrphanResidual (NOT duplicated as JunkCache)
        let ghost_hits: Vec<_> = items
            .iter()
            .filter(|i| matches!(&i.target, HealthTarget::Path(p) if p == &paths.cache_dir.join("ghost-app")))
            .collect();
        assert_eq!(ghost_hits.len(), 1);
        assert_eq!(ghost_hits[0].kind, HealthKind::OrphanResidual);

        // Nested dead symlink inside ghost-cfg is subsumed by parent OrphanResidual ghost-cfg
        assert!(!items.iter().any(|i| {
            matches!(&i.target, HealthTarget::Path(p) if p == &paths.config_dir.join("ghost-cfg/bad.service"))
        }));
        assert!(items.iter().any(|i| {
            i.kind == HealthKind::OrphanResidual
                && i.target == HealthTarget::Path(paths.config_dir.join("ghost-cfg"))
        }));

        // bash cache appears as JunkCache
        assert!(items.iter().any(|i| {
            i.kind == HealthKind::JunkCache
                && i.target == HealthTarget::Path(paths.cache_dir.join("bash"))
        }));

        // Broken .desktop preserves missing binary Exec= reason
        let desktop_item = items
            .iter()
            .find(|i| i.kind == HealthKind::BrokenDesktop)
            .expect("broken desktop item");
        assert!(desktop_item.reason.contains("/opt/ghost/missing-bin"));

        // Top-level dead symlink preserves dangling target path
        let link_item = items
            .iter()
            .find(|i| i.kind == HealthKind::DeadSymlink)
            .expect("dead symlink item");
        assert!(link_item.reason.contains("missing/target-bin"));

        // Manager orphan included
        assert!(items.iter().any(|i| {
            i.kind == HealthKind::PackageOrphan
                && i.target
                    == HealthTarget::Package {
                        manager: "pacman".into(),
                        name: "libunused".into(),
                    }
        }));
    }

    #[test]
    fn sweep_filesystem_items_creates_backup_including_dead_symlinks_and_deletes() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        let cache_dir = paths.cache_dir.join("junk");
        let desktop_file = paths.data_dir.join("applications/dead.desktop");
        let dead_link = paths.home.join(".local/bin/dead");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("a.tmp"), vec![1u8; 300]).unwrap();
        std::fs::create_dir_all(desktop_file.parent().unwrap()).unwrap();
        std::fs::write(&desktop_file, b"[Desktop Entry]\nExec=missing\n").unwrap();
        std::fs::create_dir_all(dead_link.parent().unwrap()).unwrap();
        symlink("/does/not/exist", &dead_link).unwrap();

        let targets = vec![cache_dir.clone(), desktop_file.clone(), dead_link.clone()];
        let out =
            sweep_filesystem_items(&targets, "health-sweep", true, false, &paths, &guard).unwrap();
        assert_eq!(out.removed_paths.len(), 3);
        let arc = out.backup_archive.expect("expected rollback backup");
        assert!(arc.exists());
        assert!(!cache_dir.exists());
        assert!(!desktop_file.exists());
        assert!(std::fs::symlink_metadata(&dead_link).is_err());

        // Restore brings cache, desktop file, and dead symlink cleanly back
        crate::backup::restore_backup(&arc, &guard, false).unwrap();
        assert!(cache_dir.join("a.tmp").exists());
        assert!(desktop_file.exists());
        assert!(std::fs::symlink_metadata(&dead_link).is_ok());
    }

    #[test]
    fn sweep_handles_vanished_targets_protected_symlinks_guards_and_cascade_packages() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // SafetyGuard blocks protected targets pre-flight
        assert!(
            sweep_filesystem_items(
                std::slice::from_ref(&paths.system_etc),
                "blocked",
                true,
                false,
                &paths,
                &guard,
            )
            .is_err()
        );

        // All vanished targets do not error in backup phase
        let missing = paths.cache_dir.join("already-gone");
        let gone_out = sweep_filesystem_items(
            std::slice::from_ref(&missing),
            "gone",
            true,
            false,
            &paths,
            &guard,
        )
        .unwrap();
        assert!(gone_out.removed_paths.is_empty());
        assert!(gone_out.backup_archive.is_none());

        // Self-overlap with backup_dir sets backup_skipped_self cleanly without failing backup
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        let dummy = paths.cache_dir.join("cache-item");
        std::fs::create_dir_all(&dummy).unwrap();
        let self_out = sweep_filesystem_items(
            std::slice::from_ref(&paths.cache_dir),
            "self-cache",
            true,
            false,
            &paths,
            &guard,
        )
        .unwrap();
        assert!(self_out.backup_skipped_self);
        assert!(self_out.backup_archive.is_none());
        assert_eq!(self_out.removed_paths.len(), 1);

        // Dead symlink pointing inside protected /usr is removed without poisoning batch backup archive
        let keep_cache = paths.cache_dir.join("recoverable");
        std::fs::create_dir_all(&keep_cache).unwrap();
        std::fs::write(keep_cache.join("data.bin"), vec![7u8; 256]).unwrap();
        let usr_link = paths.home.join(".local/bin/usr-dead");
        std::fs::create_dir_all(usr_link.parent().unwrap()).unwrap();
        let protected_target = paths.system_etc.join("ssh/missing-bin");
        symlink(&protected_target, &usr_link).unwrap();

        let batch = sweep_filesystem_items(
            &[keep_cache.clone(), usr_link.clone()],
            "mixed-sweep",
            true,
            false,
            &paths,
            &guard,
        )
        .unwrap();
        assert_eq!(batch.removed_paths.len(), 2);
        assert_eq!(batch.skipped_protected_symlinks, vec![usr_link.clone()]);
        let arc = batch.backup_archive.expect("cache backup still created");
        crate::backup::restore_backup(&arc, &guard, false).unwrap();
        assert!(keep_cache.join("data.bin").exists());

        // Package cascade handling: NotFound after first removal succeeds; initial NotFound fails
        let pkg_items = vec![
            HealthItem {
                id: "pkg:pacman:parent".into(),
                kind: HealthKind::PackageOrphan,
                target: HealthTarget::Package {
                    manager: "pacman".into(),
                    name: "parent".into(),
                },
                display_name: "parent".into(),
                reason: "orphan".into(),
                size_bytes: 0,
            },
            HealthItem {
                id: "pkg:pacman:child".into(),
                kind: HealthKind::PackageOrphan,
                target: HealthTarget::Package {
                    manager: "pacman".into(),
                    name: "child".into(),
                },
                display_name: "child".into(),
                reason: "orphan".into(),
                size_bytes: 0,
            },
        ];
        let pkg_out = sweep_orphan_packages(&pkg_items, |_, name| {
            if name == "parent" {
                Ok("Removed parent".into())
            } else {
                Err(RetroError::NotFound("gone".into()))
            }
        });
        assert_eq!(pkg_out.removed_ids.len(), 2);
        assert!(pkg_out.errors.is_empty());

        let first_missing = sweep_orphan_packages(&pkg_items[1..], |_, _| {
            Err(RetroError::NotFound("not installed".into()))
        });
        assert!(first_missing.removed_ids.is_empty());
        assert_eq!(first_missing.errors.len(), 1);
    }
}
