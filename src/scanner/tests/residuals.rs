use super::*;
use crate::pkgmanager::InstalledPackage;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

#[test]
fn scans_all_residual_categories_and_skips_protected_paths() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    let d_cfg = paths.config_dir.join("discord");
    let d_data = paths.data_dir.join("discord");
    let d_cache = paths.cache_dir.join("discord");
    let d_sandbox = paths.home.join(".var/app/com.discordapp.Discord");
    let apps = paths.data_dir.join("applications");
    let units = paths.config_dir.join("systemd/user");
    let docs = paths.home.join("Documents");

    std::fs::create_dir_all(&d_cfg).unwrap();
    std::fs::create_dir_all(&d_data).unwrap();
    std::fs::create_dir_all(&d_cache).unwrap();
    std::fs::create_dir_all(&d_sandbox).unwrap();
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::create_dir_all(&units).unwrap();
    std::fs::create_dir_all(&docs).unwrap();

    std::fs::write(d_cfg.join("settings.json"), b"1234").unwrap();
    std::fs::write(d_data.join("db"), b"123456").unwrap();
    std::fs::write(d_cache.join("cache.bin"), b"12345678").unwrap();
    std::fs::write(d_sandbox.join("state"), b"1234567890").unwrap();
    std::fs::write(
        apps.join("discord-custom.desktop"),
        "[Desktop Entry]\nName=Discord\nExec=discord --start\n",
    )
    .unwrap();
    std::fs::write(
        units.join("discord-rpc.service"),
        "[Service]\nExecStart=/usr/bin/discord\n",
    )
    .unwrap();
    std::fs::write(docs.join("discord"), b"user notes").unwrap();
    std::fs::create_dir_all(paths.home.join(".discord")).unwrap();
    std::fs::write(paths.home.join(".discord/token"), b"abc").unwrap();

    let pkg = InstalledPackage {
        manager: "flatpak",
        canonical_id: "com.discordapp.Discord".into(),
        display_name: "Discord".into(),
        extra_identifiers: vec!["com.discordapp.Discord".into()],
        uninstall_cmd: vec![],
        standalone_paths: vec![],
        installed_size_bytes: 0,
    };
    let query = ScanQuery::from_packages("discord", &[pkg]);

    let shallow = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
    let found_paths: Vec<&PathBuf> = shallow.artifacts.iter().map(|a| &a.path).collect();
    assert!(found_paths.contains(&&d_cfg));
    assert!(found_paths.contains(&&d_data));
    assert!(found_paths.contains(&&d_cache));
    assert!(found_paths.contains(&&d_sandbox));
    assert!(found_paths.contains(&&apps.join("discord-custom.desktop")));
    assert!(found_paths.contains(&&units.join("discord-rpc.service")));
    assert!(!found_paths.contains(&&paths.home.join(".discord")));
    assert!(!found_paths.contains(&&docs.join("discord")));

    let deep = scan_package_residuals(&query, &paths, &cfg, &guard, true).unwrap();
    assert!(
        deep.artifacts
            .iter()
            .any(|a| a.path == paths.home.join(".discord"))
    );

    // Protected core $HOME dotfiles (.bashrc, .ssh, .gnupg, .gitconfig) are never matched by deep scan
    std::fs::write(paths.home.join(".bashrc"), b"export PATH=$PATH\n").unwrap();
    std::fs::create_dir_all(paths.home.join(".ssh")).unwrap();
    let bash_q = ScanQuery::from_packages("bash", &[]);
    let bash_deep = scan_package_residuals(&bash_q, &paths, &cfg, &guard, true).unwrap();
    assert!(
        !bash_deep
            .artifacts
            .iter()
            .any(|a| a.path == paths.home.join(".bashrc"))
    );
    let ssh_q = ScanQuery::from_packages("ssh", &[]);
    let ssh_deep = scan_package_residuals(&ssh_q, &paths, &cfg, &guard, true).unwrap();
    assert!(
        !ssh_deep
            .artifacts
            .iter()
            .any(|a| a.path == paths.home.join(".ssh"))
    );
}

#[test]
fn scan_system_health_finds_orphans_broken_desktops_and_dead_symlinks() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    std::fs::create_dir_all(paths.config_dir.join("ghost-app")).unwrap();
    std::fs::write(paths.config_dir.join("ghost-app/conf"), b"x").unwrap();
    std::fs::create_dir_all(paths.config_dir.join("smfl")).unwrap();
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/ghost.desktop"),
        "[Desktop Entry]\nName=Ghost\nExec=missing-ghost-binary --flag\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
    symlink(
        "/nonexistent/binary",
        paths.home.join(".local/bin/dead-link"),
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(
        health
            .orphan_residuals
            .iter()
            .any(|a| a.path == paths.config_dir.join("ghost-app"))
    );
    assert!(
        !health
            .orphan_residuals
            .iter()
            .any(|a| a.path.ends_with("smfl"))
    );
    assert!(
        health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("ghost.desktop"))
    );
    assert!(
        health
            .dead_symlinks
            .iter()
            .any(|a| a.path.ends_with("dead-link"))
    );
}

#[test]
fn scan_cleanable_caches_excludes_smfl_backups() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());

    std::fs::create_dir_all(paths.cache_dir.join("mesa_shader_cache")).unwrap();
    std::fs::write(paths.cache_dir.join("mesa_shader_cache/s.bin"), b"123").unwrap();
    std::fs::create_dir_all(paths.backup_dir()).unwrap();
    std::fs::write(paths.backup_dir().join("keep.tar.gz"), b"important").unwrap();

    let res = scan_cleanable_caches(None, &paths, &guard).unwrap();
    assert!(
        res.artifacts
            .iter()
            .any(|a| a.path == paths.cache_dir.join("mesa_shader_cache"))
    );
    assert!(
        !res.artifacts
            .iter()
            .any(|a| a.path.to_string_lossy().contains("smfl"))
    );
}

#[test]
fn scan_query_does_not_split_version_dots_and_orphans_skip_appimages_and_chromium_locks() {
    let q = ScanQuery::from_packages("python3.12", &[]);
    assert!(!q.matches_name("12"));

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    std::fs::create_dir_all(paths.home.join("Applications")).unwrap();
    std::fs::write(
        paths.home.join("Applications/Obsidian-1.7.0.AppImage"),
        b"elf",
    )
    .unwrap();
    std::fs::create_dir_all(paths.config_dir.join("obsidian")).unwrap();
    std::fs::write(paths.config_dir.join("mimeapps.list"), b"[Default]\n").unwrap();
    std::fs::create_dir_all(paths.config_dir.join("chromium")).unwrap();
    symlink(
        "myhost-99999",
        paths.config_dir.join("chromium/SingletonLock"),
    )
    .unwrap();

    // Quoted exec with spaces that exists vs uninstalled flatpak desktop entry
    std::fs::create_dir_all(paths.system_opt.join("My App")).unwrap();
    let run_bin = paths.system_opt.join("My App/run");
    std::fs::write(&run_bin, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/myapp.desktop"),
        format!(
            "[Desktop Entry]\nName=My App\nExec=\"{}\" --flag\n",
            paths.system_opt.join("My App/run").display()
        ),
    )
    .unwrap();
    std::fs::write(
        paths.data_dir.join("applications/missing-flatpak.desktop"),
        "[Desktop Entry]\nName=Gone\nExec=/usr/bin/flatpak run com.gone.App\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(
        !health
            .orphan_residuals
            .iter()
            .any(|a| a.path.ends_with("obsidian") || a.path.ends_with("mimeapps.list"))
    );
    assert!(
        !health
            .dead_symlinks
            .iter()
            .any(|a| a.path.ends_with("SingletonLock"))
    );
    assert!(
        !health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("myapp.desktop"))
    );
    assert!(
        health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("missing-flatpak.desktop"))
    );
}
