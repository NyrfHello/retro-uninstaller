use super::*;
use crate::pkgmanager::reverse_dns_app_token;
use tempfile::TempDir;

#[test]
fn final_review_systemd_combined_prefix_percent_home_and_flatpak_mime() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // Install a real executable binary under ~/.local/bin/my-daemon for %h/ expansion
    std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
    let my_daemon = paths.home.join(".local/bin/my-daemon");
    std::fs::write(&my_daemon, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&my_daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let unit_dir = paths.config_dir.join("systemd/user");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::write(
        unit_dir.join("combo.service"),
        "[Service]\nExecStart=@-/nonexistent/optional-helper\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("spec.service"),
        "[Service]\nExecStart=%h/.local/bin/my-daemon --fg\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("runtime.service"),
        "[Service]\nExecStart=%t/custom/socket-helper\n",
    )
    .unwrap();

    // Flatpak desktop entry referenced in mimeapps.list must NOT be flagged
    std::fs::create_dir_all(paths.data_dir.join("flatpak/exports/share/applications")).unwrap();
    std::fs::write(
        paths
            .data_dir
            .join("flatpak/exports/share/applications/org.example.App.desktop"),
        "[Desktop Entry]\nName=Ex\nExec=flatpak run org.example.App\n",
    )
    .unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.config_dir.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=org.example.App.desktop;\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(
        health.broken_systemd.is_empty(),
        "unexpected broken systemd: {:?}",
        health.broken_systemd
    );
    assert!(
        health.broken_mimeapps.is_empty(),
        "unexpected broken mimeapps: {:?}",
        health.broken_mimeapps
    );
}

#[test]
fn health_does_not_flag_active_browsers_hidden_wrappers_or_failed_sandbox_queries() {
    struct BrowserAndFailingSandboxRunner;
    impl CommandRunner for BrowserAndFailingSandboxRunner {
        fn is_available(&self, program: &str) -> bool {
            matches!(program, "pacman" | "flatpak" | "snap")
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            match (program, args) {
                ("pacman", ["-Qi"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "Name : google-chrome-stable\nInstalled Size : 300.00 MiB\nInstall Reason : Explicitly installed\n\n".into(),
                    stderr: String::new(),
                }),
                ("pacman", ["-Ql"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "google-chrome-stable /usr/share/applications/google-chrome.desktop\ngoogle-chrome-stable /opt/google/chrome/google-chrome\n".into(),
                    stderr: String::new(),
                }),
                ("flatpak", ["list", "--app", "--columns=application,name,size"])
                | ("flatpak", ["list", "--app", "--columns=application,name"]) => Ok(CommandOutput {
                    status_code: 0,
                    stdout: "com.brave.Browser\tBrave Browser\t200 MB\n".into(),
                    stderr: String::new(),
                }),
                // Simulate stopped snapd returning non-zero!
                ("snap", ["list"]) => Ok(CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: "error: cannot communicate with server\n".into(),
                }),
                _ => Ok(CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }
    }

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // Active browser & wrapper/hidden .desktop folders
    std::fs::create_dir_all(paths.config_dir.join("BraveSoftware")).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("google-chrome")).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("wrapperapp")).unwrap();
    std::fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
    let wrap_bin = paths.home.join(".local/bin/wrap-bin");
    std::fs::write(&wrap_bin, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrap_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/wrapperapp.desktop"),
        "[Desktop Entry]\nName=Wrapper App\nNoDisplay=true\nExec=sh -c \"exec wrap-bin --tray\"\n",
    )
    .unwrap();

    // Active/failed snap dirs and snap/common + snap/<pkg>_<instance>
    std::fs::create_dir_all(paths.home.join("snap/common")).unwrap();
    std::fs::create_dir_all(paths.home.join("snap/firefox_123")).unwrap();

    let health =
        scan_system_health(&paths, &cfg, &guard, &BrowserAndFailingSandboxRunner, true).unwrap();
    let orphan_paths: Vec<String> = health
        .orphan_residuals
        .iter()
        .map(|a| a.path.to_string_lossy().into_owned())
        .collect();

    assert!(
        orphan_paths.is_empty(),
        "expected no false orphans for active browsers, hidden wrappers, snap common, or failed snapd, got: {orphan_paths:?}"
    );
}

#[test]
fn scan_query_avoids_generic_rdns_and_short_prefix_collateral() {
    assert_eq!(reverse_dns_app_token("org.gnome.desktop"), None);
    assert_eq!(reverse_dns_app_token("org.kde.client"), None);
    assert_eq!(reverse_dns_app_token("org.freedesktop.app"), None);
    assert_eq!(
        reverse_dns_app_token("org.telegram.desktop"),
        Some("telegram")
    );

    let gnome_pkg = ScanQuery::from_packages("org.gnome.Desktop", &[]);
    assert!(!gnome_pkg.matches_name("gnome-shell"));
    assert!(!gnome_pkg.matches_name("gnome-control-center"));

    let kde_pkg = ScanQuery::from_packages("org.kde.Client", &[]);
    assert!(!kde_pkg.matches_name("kdeconnect"));

    let git_pkg = ScanQuery::from_packages("git", &[]);
    assert!(git_pkg.matches_name("git"));
    assert!(!git_pkg.matches_name("git-cola"));
    assert!(!git_pkg.matches_name("git-lfs"));

    let obs_pkg = ScanQuery::from_packages("obs", &[]);
    assert!(obs_pkg.matches_name("obs"));
    assert!(!obs_pkg.matches_name("obs-random-plugin"));
}

#[test]
fn health_handles_desktop_workdir_nix_profile_mimeapps_drift_and_systemd_continuations() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // 1. .desktop with Path= working dir + relative Exec=./launch-app
    let app_dir = paths.system_opt.join("custombundle");
    std::fs::create_dir_all(&app_dir).unwrap();
    let launch_app = app_dir.join("launch-app");
    std::fs::write(&launch_app, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launch_app, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/custombundle.desktop"),
        format!(
            "[Desktop Entry]\nName=CustomBundle\nPath={}\nExec=./launch-app --flag\n",
            app_dir.display()
        ),
    )
    .unwrap();

    // 2. Nix profile desktop entry used in mimeapps.list + nested applications/sub/nested.desktop
    let nix_apps = paths.home.join(".nix-profile/share/applications");
    std::fs::create_dir_all(&nix_apps).unwrap();
    std::fs::write(
        nix_apps.join("nix-browser.desktop"),
        "[Desktop Entry]\nName=NixBrowser\nExec=nix-browser\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.data_dir.join("applications/sub")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/sub/nested.desktop"),
        "[Desktop Entry]\nName=Nested\nExec=sh\n",
    )
    .unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.config_dir.join("mimeapps.list"),
        "[Default Applications]\ntext/html=nix-browser.desktop;\nx-scheme-handler/x=sub-nested.desktop;\n",
    )
    .unwrap();

    // 3. Systemd unit with trailing `\` line continuations invoking nonexistent binary
    let unit_dir = paths.config_dir.join("systemd/user");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::write(
        unit_dir.join("multiline.service"),
        "[Service]\nExecStart=/usr/bin/env \\\n  FOO=1 \\\n  /nonexistent/cont-daemon --fg\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(
        !health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("custombundle.desktop")),
        ".desktop with Path= relative Exec=./launch-app should not be flagged broken: {:?}",
        health.broken_desktops
    );
    assert!(
        health.broken_mimeapps.is_empty(),
        "Nix profile & sub-nested.desktop in mimeapps.list should be known: {:?}",
        health.broken_mimeapps
    );
    assert!(
        health
            .broken_systemd
            .iter()
            .any(|a| a.path.ends_with("multiline.service")),
        "multiline ExecStart= continuation missing binary should be flagged: {:?}",
        health.broken_systemd
    );

    // 4. $XDG_DATA_DIRS lookup recognizes extra colonized data roots
    let xdg_extra = dir.path().join("custom_xdg_share");
    std::fs::create_dir_all(xdg_extra.join("applications")).unwrap();
    std::fs::write(
        xdg_extra.join("applications/xdg-app.desktop"),
        "[Desktop Entry]\nName=XdgApp\nExec=sh\n",
    )
    .unwrap();
    let xdg_known = desktop::collect_known_desktop_ids_with_xdg(
        &paths,
        Some(&format!(
            "{}:{}",
            xdg_extra.display(),
            dir.path().join("missing_xdg").display()
        )),
    );
    assert!(xdg_known.contains("xdg-app.desktop"));

    // 5. clean_broken_mimeapps_entries remains accurate after line number shifts between scan & clean
    let mime_file = paths.config_dir.join("mimeapps.list");
    std::fs::write(
        &mime_file,
        "[Default Applications]\ntext/plain=sub-nested.desktop;gone-a.desktop;\n",
    )
    .unwrap();
    let scanned_ref = references::scan_broken_mimeapps(&paths, &xdg_known);
    assert_eq!(scanned_ref.len(), 1);
    let parsed = references::parse_mime_entry_from_preview(&scanned_ref[0].line_preview).unwrap();
    // Mutate file externally before cleaning to shift line numbers from line 2 -> line 5
    std::fs::write(
        &mime_file,
        "# shifted line 1\n# shifted line 2\n# shifted line 3\n[Default Applications]\ntext/plain=sub-nested.desktop;gone-a.desktop;\n",
    )
    .unwrap();
    let cleaned =
        references::clean_broken_mimeapps_entries(&mime_file, &[parsed], &xdg_known, &guard)
            .unwrap();
    assert_eq!(cleaned, 1);
    let after = std::fs::read_to_string(&mime_file).unwrap();
    assert!(after.contains("text/plain=sub-nested.desktop;"));
    assert!(!after.contains("gone-a.desktop"));
}

#[test]
fn nested_desktop_env_split_exec_perms_systemd_conditions_and_collector_dedup() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // 1. Nested ~/.local/share/applications/sub/broken.desktop + DesktopIndex recursion
    let sub_apps = paths.data_dir.join("applications/vendor");
    std::fs::create_dir_all(&sub_apps).unwrap();
    let nested_desk = sub_apps.join("nested-vendor.desktop");
    std::fs::write(
        &nested_desk,
        "[Desktop Entry]\nName=NestedVendor\nExec=missing-nested-bin\n",
    )
    .unwrap();
    let res = scan_package_residuals(
        &ScanQuery::from_packages("nested-vendor", &[]),
        &paths,
        &cfg,
        &guard,
        false,
    )
    .unwrap();
    assert!(res.artifacts.iter().any(|a| a.path == nested_desk));

    // 2. env -C / --split-string & executable bit checks in binary_exists
    let work_dir = dir.path().join("env_work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let exec_script = work_dir.join("run.sh");
    let non_exec = work_dir.join("plain.txt");
    std::fs::write(&exec_script, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&exec_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&non_exec, b"not-executable").unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

    std::fs::write(
        sub_apps.join("env-good.desktop"),
        format!(
            "[Desktop Entry]\nName=EnvGood\nExec=/usr/bin/env -C {} -S \"FOO=1 ./run.sh --flag\"\n",
            work_dir.display()
        ),
    )
    .unwrap();
    std::fs::write(
        sub_apps.join("non-exec.desktop"),
        format!(
            "[Desktop Entry]\nName=NonExec\nExec={}\n",
            non_exec.display()
        ),
    )
    .unwrap();

    // 3. Systemd ConditionPathExists= gating, external symlinked unit, masked /dev/null, and lock ignores
    let unit_dir = paths.config_dir.join("systemd/user");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::write(
        unit_dir.join("guarded.service"),
        "[Unit]\nConditionPathExists=/nonexistent/opt/flag\n[Service]\nExecStart=/nonexistent/opt/bin\n",
    )
    .unwrap();
    let ext_unit = dir.path().join("external-broken.service");
    std::fs::write(&ext_unit, "[Service]\nExecStart=/nonexistent/ext-daemon\n").unwrap();
    symlink(&ext_unit, unit_dir.join("linked-broken.service")).unwrap();
    symlink("/dev/null", unit_dir.join("masked.service")).unwrap();

    std::fs::create_dir_all(paths.config_dir.join("emacs")).unwrap();
    symlink("user@host.1234", paths.config_dir.join("emacs/.#lock")).unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(health.broken_desktops.iter().any(|a| a.path == nested_desk));
    assert!(
        !health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("env-good.desktop"))
    );
    assert!(
        health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("non-exec.desktop"))
    );
    assert!(
        !health
            .broken_systemd
            .iter()
            .any(|a| a.path.ends_with("guarded.service"))
    );
    assert!(
        health
            .broken_systemd
            .iter()
            .any(|a| a.path.ends_with("linked-broken.service"))
    );
    assert!(
        !health
            .broken_systemd
            .iter()
            .any(|a| a.path.ends_with("masked.service"))
    );
    assert!(
        !health
            .dead_symlinks
            .iter()
            .any(|a| a.path.ends_with(".#lock"))
    );

    // 4. ScanCollector deduplicates descendant-before-ancestor inserts
    let parent_dir = paths.config_dir.join("dedup_app");
    let child_file = parent_dir.join("sub/file.bin");
    std::fs::create_dir_all(child_file.parent().unwrap()).unwrap();
    std::fs::write(&child_file, vec![1u8; 100]).unwrap();
    let mut collector = ScanCollector::new(&guard);
    collector.push(ArtifactCategory::Config, child_file, "child");
    collector.push(ArtifactCategory::Config, parent_dir.clone(), "parent");
    let collected = collector.finish();
    assert_eq!(collected.artifacts.len(), 1);
    assert_eq!(collected.artifacts[0].path, parent_dir);
    assert_eq!(collected.total_bytes, 100);
}
