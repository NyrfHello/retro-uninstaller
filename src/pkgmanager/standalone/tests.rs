use super::index::is_system_non_standalone_exec;
use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use tempfile::TempDir;

#[test]
fn standalone_normalization_recursion_vendor_filtering_and_strict_matching() {
    assert_eq!(normalized_standalone_base("App-x86_64.AppImage"), "app");
    assert_eq!(normalized_standalone_base("Helium-v0.5.AppImage"), "helium");
    assert_eq!(normalized_standalone_base("App_1.0.AppImage"), "app");
    assert_eq!(
        normalized_standalone_base("Zen-1.0.0-aarch64.AppImage"),
        "zen"
    );

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());

    // 1. Nested ~/Applications/Browsers/Zen.AppImage + ~/.cargo/bin + ~/opt/tarapp
    let browsers_dir = paths.home.join("Applications/Browsers");
    std::fs::create_dir_all(&browsers_dir).unwrap();
    let zen_ai = browsers_dir.join("Zen-v1.2-x86_64.AppImage");
    std::fs::write(&zen_ai, b"appimage").unwrap();

    let cargo_bin_dir = paths.home.join(".cargo/bin");
    std::fs::create_dir_all(&cargo_bin_dir).unwrap();
    let cargo_tool = cargo_bin_dir.join("ripgrep-custom");
    std::fs::write(&cargo_tool, b"elf").unwrap();
    std::fs::set_permissions(&cargo_tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 2. ~/bin/git and ~/bin/git-sync + broken symlink & non-exec file
    let bin_dir = paths.home.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let git_bin = bin_dir.join("git");
    let git_sync = bin_dir.join("git-sync");
    let readme = bin_dir.join("not-a-tool");
    std::fs::write(&git_bin, b"elf").unwrap();
    std::fs::write(&git_sync, b"elf").unwrap();
    std::fs::write(&readme, b"doc").unwrap();
    std::fs::set_permissions(&git_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&git_sync, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&readme, std::fs::Permissions::from_mode(0o644)).unwrap();
    symlink("/nonexistent/ghosttool", bin_dir.join("broken-ghost")).unwrap();

    // 3. /opt/google/chrome vendor container vs app dir
    std::fs::create_dir_all(paths.system_opt.join("google/chrome")).unwrap();
    std::fs::write(paths.system_opt.join("google/chrome/chrome"), b"elf").unwrap();

    // 4. Custom tarball referenced via ~/.local/share/applications/*.desktop
    let custom_dir = paths.home.join("tarballs/coolapp");
    std::fs::create_dir_all(&custom_dir).unwrap();
    let custom_bin = custom_dir.join("coolapp-run");
    std::fs::write(&custom_bin, b"elf").unwrap();
    std::fs::set_permissions(&custom_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/coolapp.desktop"),
        format!(
            "[Desktop Entry]\nName=CoolApp\nExec={}\n",
            custom_bin.display()
        ),
    )
    .unwrap();

    let idx = StandaloneIndex::build(&paths);
    let stems = idx.installed_stems();

    assert!(
        stems.contains(&"zen".to_string()),
        "missing nested zen stem: {stems:?}"
    );
    assert!(
        stems.contains(&"ripgrep-custom".to_string()),
        "missing .cargo/bin stem: {stems:?}"
    );
    assert!(
        !stems.contains(&"not-a-tool".to_string()),
        "non-exec leaked into installed_stems"
    );
    assert!(
        !stems.contains(&"broken-ghost".to_string()),
        "broken symlink leaked into installed_stems"
    );
    assert!(
        !stems.contains(&"google".to_string()),
        "/opt/google vendor dir leaked as standalone stem: {stems:?}"
    );
    assert!(idx.find_package("zen").is_some());
    assert!(idx.find_package("chrome").is_some());
    assert!(idx.find_package("coolapp").is_some());

    let git_pkg = idx.find_package("git").unwrap();
    assert_eq!(git_pkg.standalone_paths, vec![git_bin]);
    assert!(!git_pkg.standalone_paths.contains(&git_sync));

    // Ensure normalized AppImage variants match their active XDG config without duplicate orphan entries
    std::fs::write(browsers_dir.join("Helium-v0.5.AppImage"), b"appimage").unwrap();
    std::fs::create_dir_all(paths.config_dir.join("helium")).unwrap();
    let cfg = crate::config::Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    struct NoPkgRunner;
    impl CommandRunner for NoPkgRunner {
        fn is_available(&self, _p: &str) -> bool {
            false
        }
        fn run(&self, _p: &str, _a: &[&str]) -> Result<crate::pkgmanager::CommandOutput> {
            Ok(crate::pkgmanager::CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }
    let apps = crate::ui::tui::scanner_bg::scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &NoPkgRunner,
        false,
        &cancel,
        &mut |_| {},
    );
    let helium_hits: Vec<_> = apps
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().contains("helium"))
        .collect();
    assert_eq!(
        helium_hits.len(),
        1,
        "helium split into orphan + standalone: {helium_hits:?}"
    );
    assert!(!helium_hits[0].is_orphan);

    // 5. Native-owned /opt/google/chrome must NOT duplicate into standalone `chrome` entry
    struct ChromeNativeRunner;
    impl CommandRunner for ChromeNativeRunner {
        fn is_available(&self, p: &str) -> bool {
            p == "pacman"
        }
        fn run(&self, p: &str, args: &[&str]) -> Result<crate::pkgmanager::CommandOutput> {
            match (p, args) {
                ("pacman", ["-Qi"]) => Ok(crate::pkgmanager::CommandOutput {
                    status_code: 0,
                    stdout: "Name : google-chrome-stable\nInstalled Size : 300 MiB\nInstall Reason : Explicitly installed\n\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Ql"]) => Ok(crate::pkgmanager::CommandOutput {
                    status_code: 0,
                    stdout: "google-chrome-stable /opt/google/chrome/chrome\ngoogle-chrome-stable /usr/share/applications/google-chrome.desktop\n".into(),
                    stderr: String::new(),
                }),
                _ => Ok(crate::pkgmanager::CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }
    }
    let native_apps = crate::ui::tui::scanner_bg::scan_apps_sync(
        &paths,
        &cfg,
        &guard,
        &ChromeNativeRunner,
        false,
        &cancel,
        &mut |_| {},
    );
    let standalone_chrome: Vec<_> = native_apps
        .iter()
        .filter(|a| a.manager == "standalone" && a.name.eq_ignore_ascii_case("chrome"))
        .collect();
    assert!(
        standalone_chrome.is_empty(),
        "native-owned /opt/google/chrome must not duplicate as standalone: {standalone_chrome:?}"
    );

    // 6. Exclude /nix/store, /snap, /var/lib/flatpak, /lib* from standalone .desktop discovery
    assert!(is_system_non_standalone_exec(
        Path::new("/nix/store/abc-foo/bin/foo"),
        &paths
    ));
    assert!(is_system_non_standalone_exec(
        Path::new("/snap/firefox/123/bin/firefox"),
        &paths
    ));
    assert!(is_system_non_standalone_exec(
        Path::new("/var/lib/snapd/snap/bin/spotify"),
        &paths
    ));
    assert!(is_system_non_standalone_exec(
        Path::new("/var/lib/flatpak/exports/bin/app"),
        &paths
    ));
    assert!(is_system_non_standalone_exec(
        Path::new("/lib64/ld-linux.so.2"),
        &paths
    ));

    // 7. Standalone name matching collapses separators cleanly (`Prism-Launcher` <-> `prismlauncher`)
    let app_dir = paths.home.join("Applications");
    std::fs::create_dir_all(&app_dir).unwrap();
    let prism_appimage = app_dir.join("Prism-Launcher-x86_64.AppImage");
    std::fs::write(&prism_appimage, b"app").unwrap();
    let idx = StandaloneIndex::build(&paths);
    let found = idx
        .find_package("prismlauncher")
        .expect("collapsed standalone query should match Prism-Launcher-x86_64.AppImage");
    assert!(found.standalone_paths.contains(&prism_appimage));
}
