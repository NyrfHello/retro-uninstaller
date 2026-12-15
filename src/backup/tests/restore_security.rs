use super::super::restore::map_archive_entry_dest;
use super::super::*;
use crate::config::Config;
use crate::error::SmflError;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use flate2::Compression;
use flate2::write::GzEncoder;
use std::fs::File;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use tar::{Builder, EntryType, Header};
use tempfile::TempDir;

#[test]
fn roundtrip_backup_and_restore_preserves_nested_files_and_symlinks() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    let app_cfg = paths.config_dir.join("discord");
    let app_cache = paths.cache_dir.join("discord");
    std::fs::create_dir_all(app_cfg.join("nested")).unwrap();
    std::fs::create_dir_all(&app_cache).unwrap();

    let cfg_file = app_cfg.join("nested/settings.json");
    let cache_file = app_cache.join("blob.bin");
    let link_path = app_cfg.join("current.json");
    std::fs::write(&cfg_file, r#"{"theme":"retro"}"#).unwrap();
    std::fs::write(&cache_file, b"cached-data").unwrap();
    symlink("nested/settings.json", &link_path).unwrap();

    let archive = create_backup("discord", &[app_cfg.clone(), app_cache.clone()], &paths).unwrap();
    assert!(archive.exists());
    assert!(archive.starts_with(paths.backup_dir()));

    let manifest = inspect_backup(&archive).unwrap();
    assert_eq!(manifest.target, "discord");
    assert_eq!(manifest.entries.len(), 2);

    // Simulate purge
    guard.safe_remove(&app_cfg).unwrap();
    guard.safe_remove(&app_cache).unwrap();
    assert!(!cfg_file.exists());
    assert!(!cache_file.exists());

    // Dry-run restore makes no disk edits
    let dry = restore_backup(&archive, &guard, true).unwrap();
    assert!(dry.dry_run);
    assert!(!cfg_file.exists());

    // Real restore brings everything back including symlink
    let real = restore_backup(&archive, &guard, false).unwrap();
    assert!(!real.dry_run);
    assert_eq!(
        std::fs::read_to_string(&cfg_file).unwrap(),
        r#"{"theme":"retro"}"#
    );
    assert_eq!(std::fs::read(&cache_file).unwrap(), b"cached-data");
    assert!(
        std::fs::symlink_metadata(&link_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn restore_blocks_malicious_manifest_targeting_protected_paths() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let evil_tar = dir.path().join("evil.tar.gz");
    let file = File::create(&evil_tar).unwrap();
    let enc = GzEncoder::new(file, Compression::default());
    let mut builder = Builder::new(enc);

    let manifest = BackupManifest {
        version: 1,
        target: "evil".into(),
        created_unix_secs: 0,
        entries: vec![BackupEntry {
            archive_root: "items/0".into(),
            original_path: PathBuf::from("/etc/passwd"),
            is_dir: false,
            is_symlink: false,
        }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let mut header = Header::new_gnu();
    header.set_size(manifest_bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder
        .append_data(&mut header, MANIFEST_NAME, manifest_bytes.as_slice())
        .unwrap();

    let payload = b"pwned";
    let mut p_hdr = Header::new_gnu();
    p_hdr.set_size(payload.len() as u64);
    p_hdr.set_mode(0o644);
    p_hdr.set_cksum();
    builder
        .append_data(&mut p_hdr, "items/0", payload.as_slice())
        .unwrap();

    let enc = builder.into_inner().unwrap();
    enc.finish().unwrap();

    let err = restore_backup(&evil_tar, &guard, false).unwrap_err();
    assert!(matches!(err, SmflError::SafetyViolation { .. }));
}

#[test]
fn map_archive_entry_dest_rejects_traversal_and_unknown_indices() {
    let manifest = BackupManifest {
        version: 1,
        target: "app".into(),
        created_unix_secs: 0,
        entries: vec![BackupEntry {
            archive_root: "items/0".into(),
            original_path: PathBuf::from("/tmp/app"),
            is_dir: true,
            is_symlink: false,
        }],
    };

    assert!(map_archive_entry_dest(Path::new("/etc/passwd"), &manifest).is_err());
    assert!(map_archive_entry_dest(Path::new("items/0/../../etc/shadow"), &manifest).is_err());
    assert!(map_archive_entry_dest(Path::new("items/9/foo"), &manifest).is_err());
    assert_eq!(
        map_archive_entry_dest(Path::new("items/0/sub/a.txt"), &manifest)
            .unwrap()
            .1,
        PathBuf::from("/tmp/app/sub/a.txt")
    );
}

#[test]
fn backup_skips_missing_first_path_without_index_mismatch() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let missing = paths.config_dir.join("gone");
    let cfg_dir = paths.config_dir.join("app_a");
    let cache_dir = paths.cache_dir.join("app_b");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    std::fs::write(cfg_dir.join("a.txt"), b"alpha").unwrap();
    std::fs::write(cache_dir.join("b.txt"), b"beta").unwrap();

    let archive = create_backup(
        "app",
        &[missing, cfg_dir.clone(), cache_dir.clone()],
        &paths,
    )
    .unwrap();
    guard.safe_remove(&cfg_dir).unwrap();
    guard.safe_remove(&cache_dir).unwrap();

    let report = restore_backup(&archive, &guard, false).unwrap();
    assert_eq!(
        report.restored_paths,
        vec![cfg_dir.clone(), cache_dir.clone()]
    );
    assert_eq!(std::fs::read(cfg_dir.join("a.txt")).unwrap(), b"alpha");
    assert_eq!(std::fs::read(cache_dir.join("b.txt")).unwrap(), b"beta");
}

#[test]
fn restore_rejects_archive_symlink_traversal_even_in_dry_run() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let protected_ssh = paths.system_etc.join("ssh");
    std::fs::create_dir_all(&protected_ssh).unwrap();

    let evil_tar = dir.path().join("sym-escape.tar.gz");
    let file = File::create(&evil_tar).unwrap();
    let enc = GzEncoder::new(file, Compression::default());
    let mut builder = Builder::new(enc);

    let manifest = BackupManifest {
        version: 1,
        target: "sym".into(),
        created_unix_secs: 0,
        entries: vec![BackupEntry {
            archive_root: "items/0".into(),
            original_path: paths.config_dir.join("app"),
            is_dir: true,
            is_symlink: false,
        }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let mut m_hdr = Header::new_gnu();
    m_hdr.set_size(manifest_bytes.len() as u64);
    m_hdr.set_mode(0o644);
    m_hdr.set_cksum();
    builder
        .append_data(&mut m_hdr, MANIFEST_NAME, manifest_bytes.as_slice())
        .unwrap();

    let mut sym_hdr = Header::new_gnu();
    sym_hdr.set_entry_type(EntryType::Symlink);
    sym_hdr.set_size(0);
    sym_hdr.set_mode(0o777);
    sym_hdr.set_link_name(&protected_ssh).unwrap();
    sym_hdr.set_cksum();
    builder
        .append_data(&mut sym_hdr, "items/0/link", std::io::empty())
        .unwrap();

    let key = b"ssh-ed25519 AAA";
    let mut f_hdr = Header::new_gnu();
    f_hdr.set_size(key.len() as u64);
    f_hdr.set_mode(0o600);
    f_hdr.set_cksum();
    builder
        .append_data(&mut f_hdr, "items/0/link/authorized_keys", key.as_slice())
        .unwrap();

    builder.into_inner().unwrap().finish().unwrap();

    assert!(restore_backup(&evil_tar, &guard, true).is_err());
    assert!(restore_backup(&evil_tar, &guard, false).is_err());
    assert!(!protected_ssh.join("authorized_keys").exists());
}

#[test]
fn restore_handles_readonly_dir_and_does_not_chmod_symlink_target() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let app_dir = paths.config_dir.join("ro_app");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("data.txt"), b"hello").unwrap();
    std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

    let archive = create_backup("ro_app", std::slice::from_ref(&app_dir), &paths).unwrap();
    std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    guard.safe_remove(&app_dir).unwrap();

    restore_backup(&archive, &guard, false).unwrap();
    assert_eq!(std::fs::read(app_dir.join("data.txt")).unwrap(), b"hello");
    std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    guard.safe_remove(&app_dir).unwrap();

    let protected_ssh = paths.system_etc.join("ssh");
    std::fs::create_dir_all(&protected_ssh).unwrap();
    std::fs::set_permissions(&protected_ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&protected_ssh, &app_dir).unwrap();
    assert!(restore_backup(&archive, &guard, false).is_err());
    let mode = std::fs::metadata(&protected_ssh)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn restore_blocks_over_escaped_symlink_and_does_not_chmod_colliding_symlink() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    // 1. Over-escaped relative symlink targeting /etc/shadow must be rejected
    let esc_tar = dir.path().join("over-escape.tar.gz");
    {
        let file = File::create(&esc_tar).unwrap();
        let mut builder = Builder::new(GzEncoder::new(file, Compression::default()));
        let manifest = BackupManifest {
            version: 1,
            target: "esc".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: paths.config_dir.join("app"),
                is_dir: true,
                is_symlink: false,
            }],
        };
        let mb = serde_json::to_vec(&manifest).unwrap();
        let mut mh = Header::new_gnu();
        mh.set_size(mb.len() as u64);
        mh.set_mode(0o644);
        mh.set_cksum();
        builder
            .append_data(&mut mh, MANIFEST_NAME, mb.as_slice())
            .unwrap();

        let mut sh = Header::new_gnu();
        sh.set_entry_type(EntryType::Symlink);
        sh.set_size(0);
        sh.set_mode(0o777);
        sh.set_link_name("../../../../../../../../../etc/shadow")
            .unwrap();
        sh.set_cksum();
        builder
            .append_data(&mut sh, "items/0/evil", std::io::empty())
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }
    assert!(restore_backup(&esc_tar, &guard, true).is_err());
    assert!(restore_backup(&esc_tar, &guard, false).is_err());

    // 2. Nested directory followed by symlink replacing parent must not chmod symlink target subdirs
    let target_dir = paths.home.join("victim_dir");
    let target_sub = target_dir.join("sub");
    std::fs::create_dir_all(&target_sub).unwrap();
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&target_sub, std::fs::Permissions::from_mode(0o700)).unwrap();

    let collide_tar = dir.path().join("collide.tar.gz");
    {
        let file = File::create(&collide_tar).unwrap();
        let mut builder = Builder::new(GzEncoder::new(file, Compression::default()));
        let manifest = BackupManifest {
            version: 1,
            target: "collide".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: paths.config_dir.join("collide_app"),
                is_dir: true,
                is_symlink: false,
            }],
        };
        let mb = serde_json::to_vec(&manifest).unwrap();
        let mut mh = Header::new_gnu();
        mh.set_size(mb.len() as u64);
        mh.set_mode(0o644);
        mh.set_cksum();
        builder
            .append_data(&mut mh, MANIFEST_NAME, mb.as_slice())
            .unwrap();

        for path in ["items/0/slot", "items/0/slot/sub"] {
            let mut dh = Header::new_gnu();
            dh.set_entry_type(EntryType::Directory);
            dh.set_size(0);
            dh.set_mode(0o777);
            dh.set_cksum();
            builder
                .append_data(&mut dh, path, std::io::empty())
                .unwrap();
        }

        let mut sh = Header::new_gnu();
        sh.set_entry_type(EntryType::Symlink);
        sh.set_size(0);
        sh.set_mode(0o777);
        sh.set_link_name(&target_dir).unwrap();
        sh.set_cksum();
        builder
            .append_data(&mut sh, "items/0/slot", std::io::empty())
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }
    restore_backup(&collide_tar, &guard, false).unwrap();
    let victim_mode = std::fs::metadata(&target_dir).unwrap().permissions().mode() & 0o777;
    let victim_sub_mode = std::fs::metadata(&target_sub).unwrap().permissions().mode() & 0o777;
    assert_eq!(victim_mode, 0o700);
    assert_eq!(victim_sub_mode, 0o700);
}

#[test]
fn restore_blocks_preexisting_symlink_parent_chain_within_root_and_symlink_archive() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    let app_root = paths.config_dir.join("chain_app");
    let outside_dir = paths.home.join("outside_target");
    std::fs::create_dir_all(&app_root).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    let evil_tar = dir.path().join("chain.tar.gz");
    {
        let file = File::create(&evil_tar).unwrap();
        let mut builder = Builder::new(GzEncoder::new(file, Compression::default()));
        let manifest = BackupManifest {
            version: 1,
            target: "chain".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: app_root.clone(),
                is_dir: true,
                is_symlink: false,
            }],
        };
        let mb = serde_json::to_vec(&manifest).unwrap();
        let mut mh = Header::new_gnu();
        mh.set_size(mb.len() as u64);
        mh.set_mode(0o644);
        mh.set_cksum();
        builder
            .append_data(&mut mh, MANIFEST_NAME, mb.as_slice())
            .unwrap();

        let payload = b"escaped";
        let mut fh = Header::new_gnu();
        fh.set_size(payload.len() as u64);
        fh.set_mode(0o644);
        fh.set_cksum();
        builder
            .append_data(&mut fh, "items/0/slot/sub/file.txt", payload.as_slice())
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }

    // Existing symlink on disk inside app_root must be rejected BEFORE creating subdirs/files
    symlink(&outside_dir, app_root.join("slot")).unwrap();
    assert!(restore_backup(&evil_tar, &guard, true).is_err());
    assert!(restore_backup(&evil_tar, &guard, false).is_err());
    assert!(!outside_dir.join("sub").exists());

    // Symlink archive itself must also be refused
    let link_tar = dir.path().join("link-archive.tar.gz");
    symlink(&evil_tar, &link_tar).unwrap();
    assert!(inspect_backup(&link_tar).is_err());
    assert!(prepare_restore(&link_tar, &guard).is_err());
}
