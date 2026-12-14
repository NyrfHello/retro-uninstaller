use super::super::*;
use super::FakeRunner;
use crate::config::Config;
use tempfile::TempDir;

#[test]
fn detects_flatpak_app_by_short_name_and_extracts_app_id() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["flatpak"]).with_cmd(
        "flatpak",
        &["list", "--app", "--columns=application,name"],
        0,
        "com.example.FakeDiscord\tDiscord\ncom.discordapp.Discord\tDiscord\norg.mozilla.firefox\tFirefox\n",
    );

    let matches = find_matching_packages("discord", &runner, &paths);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].manager, "flatpak");
    assert_eq!(matches[0].canonical_id, "com.discordapp.Discord");
    assert!(
        matches[0]
            .extra_identifiers
            .iter()
            .any(|id| id == "com.discordapp.Discord")
    );
}

#[test]
fn detects_pacman_package_extracts_desktop_ids_and_orphans() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["pacman"])
        .with_cmd("pacman", &["-Qi", "lutris"], 0, "Name : lutris\n")
        .with_cmd(
            "pacman",
            &["-Qlq", "lutris"],
            0,
            "/usr/bin/lutris\n/usr/share/applications/net.lutris.Lutris.desktop\n",
        )
        .with_cmd("pacman", &["-Qdtq"], 0, "old-lib\nunused-dep\n");

    let matches = find_matching_packages("lutris", &runner, &paths);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].manager, "pacman");
    assert!(
        matches[0]
            .extra_identifiers
            .iter()
            .any(|id| id == "net.lutris.Lutris")
    );

    let orphans = collect_manager_orphans(&runner);
    assert_eq!(
        orphans,
        vec![
            ("pacman".into(), "old-lib".into()),
            ("pacman".into(), "unused-dep".into()),
        ]
    );
}

#[test]
fn standalone_manager_finds_and_dry_runs_local_appimage() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    let apps = paths.home.join("Applications");
    std::fs::create_dir_all(&apps).unwrap();
    let appimage = apps.join("Obsidian-1.7.AppImage");
    std::fs::write(&appimage, b"elf").unwrap();

    let runner = FakeRunner::new(vec![]);
    let matches = find_matching_packages("obsidian", &runner, &paths);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].manager, "standalone");

    let mgr = standalone::StandaloneManager;
    let msg = mgr.uninstall(&matches[0], &runner, &guard, true).unwrap();
    assert!(msg.contains("Would remove"));
    assert!(appimage.exists());
}

#[test]
fn apt_and_dnf_and_snap_resolution_work_via_runner() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["dpkg-query", "apt-get", "dnf", "rpm", "snap"])
        .with_cmd(
            "dpkg-query",
            &["-W", "-f=${Status}\\n", "vlc"],
            0,
            "install ok installed\n",
        )
        .with_cmd("dpkg-query", &["-L", "vlc"], 0, "/usr/bin/vlc\n")
        .with_cmd("rpm", &["-q", "vlc"], 0, "vlc-3.0\n")
        .with_cmd("rpm", &["-ql", "vlc"], 0, "/usr/bin/vlc\n")
        .with_cmd("snap", &["list"], 0, "Name Version Rev\nvlc 3.0 100\n");

    let matches = find_matching_packages("vlc", &runner, &paths);
    let mgrs: Vec<&str> = matches.iter().map(|m| m.manager).collect();
    assert_eq!(mgrs, vec!["apt", "dnf", "snap"]);
}

#[test]
fn extract_identifiers_ignores_directory_lines_like_usr_bin() {
    let ids = extract_identifiers_from_filelist(
        "/usr/bin/\n/usr/share/applications/\n/usr/bin/lutris\n/opt/lutris/\n",
    );
    assert_eq!(ids, vec!["lutris"]);
}

#[test]
fn snap_handles_blank_lines_and_apt_dnf_list_orphans() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["snap", "apt-get", "dpkg-query", "dnf", "rpm"])
        .with_cmd("snap", &["list"], 0, "Name Version Rev\n\nfirefox 130 1\n")
        .with_cmd(
            "apt-get",
            &["--dry-run", "autoremove"],
            0,
            "NOTE: This is only a simulation!\nRemv libold1 [1.0]\nRemv libunused2 [2.0]\n",
        )
        .with_cmd("dnf", &["repoquery", "--unneeded", "-q"], 0, "orphan-pkg\n");

    let snaps = find_matching_packages("firefox", &runner, &paths);
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].manager, "snap");

    let orphans = collect_manager_orphans(&runner);
    assert!(orphans.contains(&("apt".into(), "libold1".into())));
    assert!(orphans.contains(&("apt".into(), "libunused2".into())));
    assert!(orphans.contains(&("dnf".into(), "orphan-pkg".into())));
}

#[test]
fn flatpak_uses_delete_data_and_pacman_supports_preview_and_qs_search() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["flatpak", "pacman"])
        .with_cmd(
            "flatpak",
            &["list", "--app", "--columns=application,name"],
            0,
            "com.discordapp.Discord\tDiscord\n",
        )
        .with_cmd(
            "pacman",
            &["-Qi", "lutris"],
            0,
            "Name            : lutris\nRequired By     : heroic-games-launcher None\n",
        )
        .with_cmd(
            "pacman",
            &["-Rsp", "lutris"],
            0,
            "lutris-0.5.17-1\npython-evdev-1.7.0-1\n",
        )
        .with_cmd(
            "pacman",
            &["-Qs", "lutris"],
            0,
            "local/lutris 0.5.17-1\n    Open Gaming Platform\nlocal/lutris-git 0.5-1\n",
        );

    let fp = find_matching_packages("discord", &runner, &paths);
    assert!(fp[0].uninstall_cmd.contains(&"--delete-data".to_string()));

    let pac = find_matching_packages("lutris", &runner, &paths);
    let pac_pkg = pac.iter().find(|p| p.manager == "pacman").unwrap();
    assert_eq!(
        preview_removal_targets(pac_pkg, &runner),
        vec!["lutris-0.5.17-1", "python-evdev-1.7.0-1"]
    );
    assert_eq!(
        pacman::search_packages("lutris", &runner),
        vec!["lutris", "lutris-git"]
    );
    assert_eq!(
        pacman::query_required_by("lutris", &runner),
        vec!["heroic-games-launcher"]
    );
}

#[test]
fn standalone_detects_downloads_appimage_and_which_a_path_executables() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let mut paths = SystemPaths::from_root(dir.path());
    let user_bin = paths.home.join("bin");
    let sys_bin = dir.path().join("usr/bin");
    let downloads = paths.home.join("Downloads");
    std::fs::create_dir_all(&user_bin).unwrap();
    std::fs::create_dir_all(&sys_bin).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();

    let u_bin = user_bin.join("mytool");
    let s_bin = sys_bin.join("mytool");
    let sibling_bin = sys_bin.join("mytool-helper");
    let non_exec = user_bin.join("mytool-nonexec");
    let appimage = downloads.join("MyTool-2.1.AppImage");
    let notes = downloads.join("mytool-notes.txt");
    let home_trap = paths.home.join("mytool");
    std::fs::write(&u_bin, b"#!/bin/sh\n").unwrap();
    std::fs::write(&s_bin, b"elf").unwrap();
    std::fs::write(&sibling_bin, b"elf").unwrap();
    std::fs::write(&non_exec, b"readme").unwrap();
    std::fs::write(&appimage, b"appimage").unwrap();
    std::fs::write(&notes, b"keep me").unwrap();
    std::fs::create_dir_all(&home_trap).unwrap();

    std::fs::set_permissions(&u_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&s_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&sibling_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink("/nonexistent/bin", sys_bin.join("mytool-broken")).unwrap();

    paths.path_dirs = vec![paths.home.clone(), user_bin.clone(), sys_bin.clone()];

    let runner = FakeRunner::new(vec![]);
    let matches = find_matching_packages("mytool", &runner, &paths);
    assert_eq!(matches.len(), 1);
    assert!(matches[0].standalone_paths.contains(&u_bin));
    assert!(matches[0].standalone_paths.contains(&appimage));
    assert!(!matches[0].standalone_paths.contains(&notes));
    assert!(!matches[0].standalone_paths.contains(&s_bin));
    assert!(!matches[0].standalone_paths.contains(&home_trap));

    let which_hits = standalone::find_path_executables("mytool", &paths);
    assert_eq!(which_hits, vec![u_bin, s_bin]);
}

#[test]
fn rpm_multiarch_case_fallback_snap_sums_and_owners_and_zypper_orphans() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());

    // Multi-revision .snap files sum cleanly
    let snaps_dir = paths.system_var.join("lib/snapd/snaps");
    std::fs::create_dir_all(&snaps_dir).unwrap();
    std::fs::write(snaps_dir.join("firefox_101.snap"), vec![1u8; 400]).unwrap();
    std::fs::write(snaps_dir.join("firefox_102.snap"), vec![2u8; 600]).unwrap();
    let snap_home = paths.home.join("snap/firefox/common");
    let snap_ghost = paths.home.join("snap/ghost/common");
    std::fs::create_dir_all(&snap_home).unwrap();
    std::fs::create_dir_all(&snap_ghost).unwrap();

    let runner = FakeRunner::new(vec!["dnf", "zypper", "rpm", "pacman", "snap"])
        .with_cmd("rpm", &["-qa", "--qf", "%{NAME}\\n"], 0, "Mesa\n")
        .with_cmd("rpm", &["-q", "--qf", "%{SIZE}\\n", "Mesa"], 0, "1000\n2500\n")
        .with_cmd("pacman", &["-Qq"], 0, "firefox\n")
        .with_cmd(
            "pacman",
            &["-Qi", "firefox"],
            0,
            "Name : firefox\nInstalled Size : 10 MiB\n",
        )
        .with_cmd("snap", &["list"], 0, "Name Version Rev\nfirefox 130 102\n")
        .with_cmd(
            "zypper",
            &["-q", "packages", "--unneeded"],
            0,
            "S | Repository | Name | Version | Arch\n--+--+--+--+--\ni | main | libunused1 | 1.0 | x86_64\ni+ | main | oldtool | 2.0 | noarch\n",
        );

    let dnf_pkg = dnf::DnfManager
        .find_package("mesa", &runner, &paths)
        .unwrap();
    assert_eq!(dnf_pkg.canonical_id, "Mesa");
    assert_eq!(dnf_pkg.installed_size_bytes, 3500);

    let pac_pkg = pacman::PacmanManager
        .find_package("Firefox", &runner, &paths)
        .unwrap();
    assert_eq!(pac_pkg.canonical_id, "firefox");

    let snap_pkg = snap::SnapManager
        .find_package("firefox", &runner, &paths)
        .unwrap();
    assert_eq!(snap_pkg.installed_size_bytes, 1000);

    assert!(should_query_system_owner(&snap_home, &paths));
    let owners = find_path_owners(&snap_home, &runner, &paths);
    assert_eq!(
        owners,
        vec![PathOwner {
            manager: "snap",
            package: "firefox".into(),
            via_path: None
        }]
    );
    assert!(find_path_owners(&snap_ghost, &runner, &paths).is_empty());

    let orphans = collect_manager_orphans(&runner);
    assert!(orphans.contains(&("zypper".into(), "libunused1".into())));
    assert!(orphans.contains(&("zypper".into(), "oldtool".into())));

    let mut fl_ids = std::collections::BTreeSet::new();
    record_filelist_path("/usr/games/nethack", &mut fl_ids, None);
    record_filelist_path("/usr/local/bin/custom-cli", &mut fl_ids, None);
    assert!(fl_ids.contains("nethack"));
    assert!(fl_ids.contains("custom-cli"));
}
