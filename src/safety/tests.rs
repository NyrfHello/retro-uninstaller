use super::*;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

fn make_guard(root: &Path) -> (SystemPaths, SafetyGuard) {
    let paths = SystemPaths::from_root(root);
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    std::fs::create_dir_all(&paths.cache_dir).unwrap();
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    (paths, guard)
}

#[test]
fn blocks_critical_system_roots_and_system_subtrees() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());

    let blocked = [
        PathBuf::from("/"),
        PathBuf::from("/home"),
        PathBuf::from("/root"),
        PathBuf::from("/tmp"),
        PathBuf::from("/bin"),
        PathBuf::from("/usr/bin/bash"),
        PathBuf::from("/etc"),
        PathBuf::from("/etc/shadow"),
        PathBuf::from("/etc/fstab"),
        PathBuf::from("/etc/pam.d/system-auth"),
        PathBuf::from("/etc/pacman.d/mirrorlist"),
        PathBuf::from("/var/lib/pacman/local"),
        paths.system_etc.clone(),
        paths.system_etc.join("ssh"),
        paths.system_var.clone(),
        paths.system_var.join("lib/pacman/local"),
    ];

    for path in blocked {
        assert!(
            guard.check_deletable(&path).is_err(),
            "expected {:?} to be blocked",
            path
        );
    }
}

#[test]
fn allows_everything_under_or_in_home_by_default() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());

    let allowed = [
        paths.home.clone(),
        paths.config_dir.clone(),
        paths.data_dir.clone(),
        paths.cache_dir.clone(),
        paths.state_dir.clone(),
        paths.home.join(".local"),
        paths.home.join(".local/bin"),
        paths.home.join(".var"),
        paths.home.join(".var/app"),
        paths.home.join("snap"),
        paths.data_dir.join("applications"),
        paths.data_dir.join("icons"),
        paths.config_dir.join("systemd"),
        paths.config_dir.join("systemd/user"),
        paths.data_dir.join("systemd"),
        paths.data_dir.join("systemd/user"),
        paths.data_dir.join("flatpak/repo"),
        paths.data_dir.join("keyrings"),
        paths.config_dir.join("autostart/app.desktop"),
        paths.cache_dir.join("smfl"),
        paths.data_dir.join("smfl/backups/x.tar.gz"),
        paths.config_dir.join("smfl"),
        paths.home.join(".ssh"),
        paths.home.join(".ssh/id_ed25519"),
        paths.home.join(".gnupg"),
        paths.home.join(".pki"),
        paths.home.join(".password-store"),
        paths.home.join(".bashrc"),
        paths.home.join(".zshrc"),
        paths.home.join(".gitconfig"),
        paths.home.join("Downloads"),
        paths.home.join("Downloads/sample.dat"),
        paths.home.join("Music"),
        paths.home.join("Pictures"),
        paths.home.join("Videos"),
        paths.home.join("Documents"),
        paths.home.join("Desktop"),
        paths.home.join("Public"),
        paths.home.join("Templates"),
    ];

    for path in allowed {
        assert!(
            guard.check_deletable(&path).is_ok(),
            "expected {:?} to be allowed",
            path
        );
        assert!(
            guard.check_restorable(&path).is_ok(),
            "expected {:?} to be restorable",
            path
        );
    }
}

#[test]
fn allows_app_residuals_inside_xdg_and_etc() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());

    let allowed = [
        paths.config_dir.join("discord"),
        paths.cache_dir.join("discord"),
        paths.data_dir.join("lutris"),
        paths.system_etc.join("discord"),
        paths.home.join(".var/app/com.discordapp.Discord"),
    ];

    for path in allowed {
        assert!(
            guard.check_deletable(&path).is_ok(),
            "expected {:?} to be allowed",
            path
        );
    }
}

#[test]
fn blocks_parent_traversal_and_symlink_escape_into_protected_dir() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());

    let protected_dir = paths.system_etc.join("ssh");
    std::fs::create_dir_all(&protected_dir).unwrap();
    let secret = protected_dir.join("sshd_config");
    std::fs::write(&secret, "keep me").unwrap();

    let escape_link = paths.config_dir.join("evil-app");
    symlink(&protected_dir, &escape_link).unwrap();

    let via_symlink = escape_link.join("sshd_config");
    assert!(guard.check_deletable(&via_symlink).is_err());

    let traversal = paths.config_dir.join("../../etc/ssh/sshd_config");
    assert!(guard.check_deletable(&traversal).is_err());
    assert!(secret.exists());
}

#[test]
fn safe_remove_unlinks_symlink_without_deleting_target_dir() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());

    let protected_dir = paths.system_etc.join("ssh");
    std::fs::create_dir_all(&protected_dir).unwrap();
    let keep = protected_dir.join("keep.txt");
    std::fs::write(&keep, "important").unwrap();

    let link = paths.config_dir.join("app-link");
    symlink(&protected_dir, &link).unwrap();

    guard.safe_remove(&link).unwrap();
    assert!(!link.exists());
    assert!(keep.exists());
}

#[test]
fn validates_package_queries_against_empty_globs_and_paths() {
    assert!(SafetyGuard::validate_package_query("discord").is_ok());
    assert!(SafetyGuard::validate_package_query("com.discordapp.Discord").is_ok());
    for bad in [
        "", "   ", ".", "..", "-V", "-rf", "*", "foo/bar", "foo*", "a\0b",
    ] {
        assert!(
            SafetyGuard::validate_package_query(bad).is_err(),
            "expected query {:?} to fail",
            bad
        );
    }
}

#[test]
fn check_symlink_target_blocks_over_escaped_relative_and_root_paths() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());
    let link_path = paths.config_dir.join("app/evil");

    assert!(
        guard
            .check_symlink_target(
                &link_path,
                Path::new("../../../../../../../../../etc/shadow")
            )
            .is_err()
    );
    assert!(
        guard
            .check_symlink_target(&link_path, Path::new("/../etc/ssh"))
            .is_err()
    );
    assert!(
        guard
            .check_symlink_target(&link_path, Path::new("/etc"))
            .is_err()
    );
    assert!(
        guard
            .check_symlink_target(&link_path, Path::new("../other/settings.json"))
            .is_ok()
    );
}

#[test]
fn enforces_custom_safelist_entries_from_config() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let mut cfg = Config::default();
    cfg.safelist.protected.push("~/.config/my-precious".into());
    let guard = SafetyGuard::new(&paths, &cfg);

    assert!(
        guard
            .check_deletable(&paths.config_dir.join("my-precious"))
            .is_err()
    );
    assert!(
        guard
            .check_deletable(&paths.config_dir.join("my-precious/sub"))
            .is_err()
    );
    assert!(
        guard
            .check_deletable(&paths.config_dir.join("discord"))
            .is_ok()
    );
}

#[test]
fn check_restorable_allows_app_config_and_blocks_passwd() {
    let dir = TempDir::new().unwrap();
    let (paths, guard) = make_guard(dir.path());
    assert!(
        guard
            .check_restorable(&paths.config_dir.join("discord/settings.json"))
            .is_ok()
    );
    assert!(guard.check_restorable(Path::new("/etc/passwd")).is_err());
    assert!(guard.check_restorable(Path::new("relative/path")).is_err());
}
