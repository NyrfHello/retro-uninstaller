use super::super::*;
use crate::error::Result;
use crate::pkgmanager::{CommandOutput, CommandRunner};
use tempfile::TempDir;

#[test]
fn scan_apps_sync_batches_pacman_sizes_untouched_desktop_apps_and_custom_scan_dirs() {
    use std::sync::atomic::AtomicUsize;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let mut cfg = Config::default();
    cfg.paths
        .custom_scan_dirs
        .push("~/.wine/drive_c/Program Files".into());
    let guard = SafetyGuard::new(&paths, &cfg);

    // Untouched native GUI app (blender) with system .desktop and 0 $HOME residuals,
    // plus custom_scan_dirs app (mygame) and 3-column sized flatpak
    std::fs::create_dir_all(paths.system_usr_share.join("applications")).unwrap();
    std::fs::write(
        paths.system_usr_share.join("applications/blender.desktop"),
        "[Desktop Entry]\nName=Blender\nExec=/usr/bin/blender %f\n",
    )
    .unwrap();
    let wine_app = paths.home.join(".wine/drive_c/Program Files/mygame");
    std::fs::create_dir_all(&wine_app).unwrap();
    std::fs::write(wine_app.join("pak.dat"), vec![9u8; 4096]).unwrap();

    struct BatchRunner {
        per_pkg_qi_calls: AtomicUsize,
    }
    impl CommandRunner for BatchRunner {
        fn is_available(&self, program: &str) -> bool {
            matches!(program, "pacman" | "flatpak")
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                ("pacman", ["-Qi"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name            : blender\nInstalled Size  : 100.00 MiB\nInstall Reason  : Explicitly installed\n\nName            : glibc\nInstalled Size  : 40.00 MiB\nInstall Reason  : Installed as a dependency for another package\n\nName            : mygame\nInstalled Size  : 10.00 KiB\nInstall Reason  : Explicitly installed\n\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Ql"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "blender /usr/bin/blender\nblender /usr/share/applications/blender.desktop\nglibc /usr/lib/libc.so.6\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Qi", _]) => {
                    self.per_pkg_qi_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                ("flatpak", ["list", "--app", "--columns=application,name,size"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "org.gimp.GIMP\tGNU Image Manipulation Program\t500.0 MB\n".into(),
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

    let runner = BatchRunner {
        per_pkg_qi_calls: AtomicUsize::new(0),
    };
    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(&paths, &cfg, &guard, &runner, false, &cancel, &mut |_| {});

    assert_eq!(runner.per_pkg_qi_calls.load(Ordering::Relaxed), 0);
    assert!(!apps.iter().any(|a| a.name == "glibc"));

    let gimp = apps.iter().find(|a| a.name == "org.gimp.GIMP").unwrap();
    assert_eq!(gimp.pkg_bytes, 500_000_000);
    assert_eq!(gimp.total_bytes, 500_000_000);

    let blender = apps.iter().find(|a| a.name == "blender").unwrap();
    assert_eq!(blender.pkg_bytes, 100 * 1024 * 1024);
    assert_eq!(blender.residual_bytes, 0);
    assert_eq!(blender.total_bytes, 100 * 1024 * 1024);

    let mygame = apps.iter().find(|a| a.name == "mygame").unwrap();
    assert_eq!(mygame.pkg_bytes, 10 * 1024);
    assert_eq!(mygame.residual_bytes, 4096);
    assert_eq!(mygame.total_bytes, 10 * 1024 + 4096);
}

#[test]
fn scan_apps_sync_batches_apt_rpm_and_snap_sizes_and_bridges_wm_class() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // System .desktop with StartupWMClass=Code bridging package `code` -> ~/.config/Code
    std::fs::create_dir_all(paths.system_usr_share.join("applications")).unwrap();
    std::fs::write(
        paths.system_usr_share.join("applications/code.desktop"),
        "[Desktop Entry]\nName=Visual Studio Code\nExec=/usr/bin/code %F\nStartupWMClass=Code\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.config_dir.join("Code")).unwrap();
    std::fs::write(paths.config_dir.join("Code/User.json"), vec![1u8; 256]).unwrap();

    // Snap package with .snap squashfs file under var/lib/snapd/snaps
    std::fs::create_dir_all(paths.system_var.join("lib/snapd/snaps")).unwrap();
    std::fs::write(
        paths.system_var.join("lib/snapd/snaps/spotify_123.snap"),
        vec![2u8; 8192],
    )
    .unwrap();

    struct MultiBatchRunner;
    impl CommandRunner for MultiBatchRunner {
        fn is_available(&self, program: &str) -> bool {
            matches!(
                program,
                "dpkg-query" | "apt-get" | "apt-mark" | "dnf" | "rpm" | "snap"
            )
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                (
                    "dpkg-query",
                    [
                        "-W",
                        "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
                    ],
                ) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "installed\tcode\t100\nconfig-files\tremovedpkg\t50\n".into(),
                    stderr: String::new(),
                }),
                ("apt-mark", ["showmanual"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "code:amd64\n".into(),
                    stderr: String::new(),
                }),
                ("rpm", ["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "gimp\t20480\npython3\t40960\n".into(),
                    stderr: String::new(),
                }),
                ("snap", ["list"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name Version Rev\nspotify 1.2 123\n".into(),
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

    // System .desktop for gimp + interpreter-launched .desktop that must NOT hijack python3
    std::fs::write(
        paths.system_usr_share.join("applications/gimp.desktop"),
        "[Desktop Entry]\nName=GIMP\nExec=gimp\n",
    )
    .unwrap();
    std::fs::write(
        paths.system_usr_share.join("applications/myapplet.desktop"),
        "[Desktop Entry]\nName=MyApplet\nExec=python3 /usr/share/myapplet/run.py\nStartupWMClass=MyApplet\n",
    )
    .unwrap();

    let cancel = AtomicBool::new(false);
    let apps = scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &MultiBatchRunner,
        false,
        &cancel,
        &mut |_| {},
    );

    let code = apps.iter().find(|a| a.name == "code").unwrap();
    assert_eq!(code.pkg_bytes, 100 * 1024);
    assert_eq!(code.residual_bytes, 256);
    assert!(code.packages[0].uninstall_cmd.iter().any(|s| s == "purge"));

    let gimp = apps.iter().find(|a| a.name == "gimp").unwrap();
    assert_eq!(gimp.pkg_bytes, 20480);

    let spotify = apps.iter().find(|a| a.name == "spotify").unwrap();
    assert_eq!(spotify.pkg_bytes, 8192);
    assert!(!apps.iter().any(|a| a.name == "python3"));

    // Deep scan picks up ~/.<app> dotfiles and ~/.local/state/<app> while ignoring protected ~/.gnupg
    std::fs::create_dir_all(paths.home.join(".spotify")).unwrap();
    std::fs::write(paths.home.join(".spotify/pref.bin"), vec![1u8; 512]).unwrap();
    std::fs::create_dir_all(paths.state_dir.join("gimp")).unwrap();
    std::fs::write(paths.state_dir.join("gimp/state.bin"), vec![2u8; 128]).unwrap();
    std::fs::create_dir_all(paths.home.join(".gnupg")).unwrap();
    let deep_apps = scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &MultiBatchRunner,
        true,
        &cancel,
        &mut |_| {},
    );
    let spotify_deep = deep_apps.iter().find(|a| a.name == "spotify").unwrap();
    assert!(
        spotify_deep
            .artifacts
            .iter()
            .any(|a| a.path == paths.home.join(".spotify"))
    );
    let gimp_deep = deep_apps.iter().find(|a| a.name == "gimp").unwrap();
    assert!(
        gimp_deep
            .artifacts
            .iter()
            .any(|a| a.path == paths.state_dir.join("gimp"))
    );
    assert!(!deep_apps.iter().any(|a| {
        a.artifacts
            .iter()
            .any(|art| art.path == paths.home.join(".gnupg"))
    }));
}
