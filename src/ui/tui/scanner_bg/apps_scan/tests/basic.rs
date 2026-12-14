use super::super::*;
use super::FakeAppsRunner;
use crate::error::Result;
use crate::pkgmanager::{CommandOutput, CommandRunner};
use tempfile::TempDir;

#[test]
fn scan_apps_sync_groups_installed_apps_and_orphans_biggest_first() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    std::fs::create_dir_all(paths.home.join(".var/app/com.discordapp.Discord")).unwrap();
    std::fs::write(
        paths.home.join(".var/app/com.discordapp.Discord/cache.dat"),
        vec![1u8; 2000],
    )
    .unwrap();
    std::fs::create_dir_all(paths.config_dir.join("ghost-app")).unwrap();
    std::fs::write(paths.config_dir.join("ghost-app/conf"), vec![2u8; 5000]).unwrap();

    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &FakeAppsRunner,
        false,
        &cancel,
        &mut |_| {},
    );

    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0].name, "ghost-app");
    assert!(apps[0].is_orphan);
    assert_eq!(apps[0].total_bytes, 5000);
    assert_eq!(apps[1].name, "com.discordapp.Discord");
    assert!(!apps[1].is_orphan);
    assert_eq!(apps[1].total_bytes, 2000);
}

#[test]
fn scan_apps_sync_deduplicates_standalone_appimage_and_includes_binary_artifact() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    std::fs::create_dir_all(paths.home.join("Applications")).unwrap();
    std::fs::write(
        paths.home.join("Applications/Obsidian-1.7.0.AppImage"),
        vec![7u8; 4096],
    )
    .unwrap();

    struct NoPkgRunner;
    impl CommandRunner for NoPkgRunner {
        fn is_available(&self, _p: &str) -> bool {
            false
        }
        fn run(&self, _p: &str, _a: &[&str]) -> Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &NoPkgRunner,
        false,
        &cancel,
        &mut |_| {},
    );
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].total_bytes, 4096);
    assert!(!apps[0].artifacts.is_empty());
}

#[test]
fn scan_apps_sync_resolves_mixed_case_dirs_skips_infra_and_dedups_flatpak_native() {
    use std::sync::atomic::AtomicUsize;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // Mixed-case 'Steam' dir + alias 'BraveSoftware' -> 'brave-bin'
    std::fs::create_dir_all(paths.data_dir.join("Steam")).unwrap();
    std::fs::write(paths.data_dir.join("Steam/steam.dat"), vec![1u8; 3000]).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("BraveSoftware")).unwrap();
    std::fs::write(paths.config_dir.join("BraveSoftware/prefs"), vec![4u8; 800]).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("systemd/user")).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("discord")).unwrap();
    std::fs::write(paths.config_dir.join("discord/cfg"), vec![2u8; 1000]).unwrap();
    std::fs::create_dir_all(paths.home.join(".var/app/com.discordapp.Discord")).unwrap();
    std::fs::write(
        paths.home.join(".var/app/com.discordapp.Discord/data"),
        vec![3u8; 500],
    )
    .unwrap();

    struct MixedRunner {
        flatpak_list_calls: AtomicUsize,
    }
    impl CommandRunner for MixedRunner {
        fn is_available(&self, program: &str) -> bool {
            matches!(program, "pacman" | "flatpak")
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                ("pacman", ["-Qq"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "steam\nsystemd\ndiscord\nbrave-bin\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Qi", "steam"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name : steam\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Qi", "brave-bin"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name : brave-bin\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Qi", "discord"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name : discord\n".into(),
                    stderr: String::new(),
                }),
                ("flatpak", ["list", "--app", "--columns=application,name"]) => {
                    self.flatpak_list_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(CommandOutput {
                        status_code: 0,
                        stdout: "com.discordapp.Discord\tDiscord\n".into(),
                        stderr: String::new(),
                    })
                }
                _ => Ok(CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }
    }

    let runner = MixedRunner {
        flatpak_list_calls: AtomicUsize::new(0),
    };
    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(&paths, &cfg, &guard, &runner, false, &cancel, &mut |_| {});

    // flatpak list must only be called ONCE (cached across apps)
    assert_eq!(runner.flatpak_list_calls.load(Ordering::Relaxed), 1);

    // systemd infra must not show up as an app
    assert!(!apps.iter().any(|a| a.name == "systemd"));

    // Mixed-case 'Steam' resolves lowercase 'steam' pacman package
    let steam = apps
        .iter()
        .find(|a| a.name == "steam")
        .expect("expected steam resolved from Steam dir");
    assert_eq!(steam.manager, "pacman");
    assert_eq!(steam.packages.len(), 1);
    assert_eq!(steam.total_bytes, 3000);

    let brave = apps
        .iter()
        .find(|a| a.name == "brave-bin")
        .expect("expected brave-bin matched via BraveSoftware alias");
    assert_eq!(brave.total_bytes, 800);

    // discord (pacman + flatpak + ~/.config/discord + ~/.var/app/...) appears ONCE, not duplicated
    let discord_hits: Vec<_> = apps
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().contains("discord"))
        .collect();
    assert_eq!(discord_hits.len(), 1);
    assert_eq!(discord_hits[0].total_bytes, 1500);
    assert_eq!(discord_hits[0].packages.len(), 2);
}

#[test]
fn scan_apps_sync_groups_spaced_xdg_dirs_via_collapsed_aliases() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    let subl_cfg = paths.config_dir.join("Sublime Text");
    std::fs::create_dir_all(&subl_cfg).unwrap();
    std::fs::write(subl_cfg.join("Session.sublime_session"), vec![b's'; 750]).unwrap();

    struct SpacedRunner;
    impl CommandRunner for SpacedRunner {
        fn is_available(&self, program: &str) -> bool {
            program == "pacman"
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                ("pacman", ["-Qq"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "sublime-text\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Qi", "sublime-text"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name            : sublime-text\nInstalled Size  : 0 B\n".into(),
                    stderr: String::new(),
                }),
                _ => Ok(CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }
    }

    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &SpacedRunner,
        false,
        &cancel,
        &mut |_| {},
    );
    let subl = apps
        .iter()
        .find(|a| a.name == "sublime-text")
        .expect("expected sublime-text grouped from ~/.config/Sublime Text");
    assert!(!subl.is_orphan);
    assert_eq!(subl.residual_bytes, 750);
}
