use super::*;
use crate::pkgmanager::InstalledPackage;
use tempfile::TempDir;

#[test]
fn scans_rc_files_aur_caches_fish_completions_and_autostart_entries() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let rc_file = paths.config_dir.join("obsidianrc");
    let noise_rc = paths.config_dir.join("obrc");
    std::fs::write(&rc_file, b"k=v").unwrap();
    std::fs::write(&noise_rc, b"ignore").unwrap();

    let yay_pkg = paths.cache_dir.join("yay/obsidian-bin");
    let paru_pkg = paths.cache_dir.join("paru/clone/obsidian-git");
    let fish_comp = paths
        .cache_dir
        .join("fish/generated_completions/obsidian.fish");
    let autostart = paths.config_dir.join("autostart/obsidian-tray.desktop");
    std::fs::create_dir_all(&yay_pkg).unwrap();
    std::fs::create_dir_all(&paru_pkg).unwrap();
    std::fs::create_dir_all(fish_comp.parent().unwrap()).unwrap();
    std::fs::create_dir_all(autostart.parent().unwrap()).unwrap();
    std::fs::write(yay_pkg.join("PKGBUILD"), b"pkg").unwrap();
    std::fs::write(paru_pkg.join("PKGBUILD"), b"pkg").unwrap();
    std::fs::write(&fish_comp, b"complete -c obsidian").unwrap();
    std::fs::write(
        &autostart,
        "[Desktop Entry]\nName=Obsidian Tray\nExec=obsidian --tray\n",
    )
    .unwrap();

    let query = ScanQuery::from_packages("obsidian", &[]);
    let res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
    let found: Vec<&PathBuf> = res.artifacts.iter().map(|a| &a.path).collect();

    assert!(found.contains(&&rc_file));
    assert!(!found.contains(&&noise_rc));
    assert!(found.contains(&&yay_pkg));
    assert!(found.contains(&&paru_pkg));
    assert!(found.contains(&&fish_comp));
    assert!(found.contains(&&autostart));

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, true).unwrap();
    assert!(
        !health
            .orphan_residuals
            .iter()
            .any(|a| a.path.ends_with("yay") || a.path.ends_with("paru"))
    );
}

#[test]
fn generic_rdns_tail_does_not_match_desktop_directories_and_flags_broken_flatpak_with_args() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    std::fs::create_dir_all(paths.data_dir.join("desktop-directories")).unwrap();
    std::fs::write(
        paths.data_dir.join("desktop-directories/apps.directory"),
        b"[Desktop Entry]\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.data_dir.join("TelegramDesktop")).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("telegram")).unwrap();

    let tg_pkg = InstalledPackage {
        manager: "flatpak",
        canonical_id: "org.telegram.desktop".into(),
        display_name: "org.telegram.desktop (Telegram Desktop)".into(),
        extra_identifiers: vec!["org.telegram.desktop".into(), "Telegram Desktop".into()],
        uninstall_cmd: vec![],
        standalone_paths: vec![],
        installed_size_bytes: 0,
    };
    let query = ScanQuery::from_packages("telegram", &[tg_pkg]);
    let res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
    assert!(
        !res.artifacts
            .iter()
            .any(|a| a.path.ends_with("desktop-directories")),
        "generic '.desktop' tail must not match desktop-directories"
    );
    assert!(res.artifacts.iter().any(|a| a.path.ends_with("telegram")));

    // Real flatpak desktop file with --branch/--arch/--command flags + /usr/bin/env launcher
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/real-flatpak.desktop"),
        "[Desktop Entry]\nName=Gone\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=gone com.gone.App @@u %u @@\n",
    )
    .unwrap();
    std::fs::write(
        paths.data_dir.join("applications/env-missing.desktop"),
        "[Desktop Entry]\nName=EnvMissing\nExec=/usr/bin/env FOO=1 missing-env-bin --run\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert!(
        health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("real-flatpak.desktop"))
    );
    assert!(
        health
            .broken_desktops
            .iter()
            .any(|a| a.path.ends_with("env-missing.desktop"))
    );

    // Multi-ExecStart systemd unit matches second ExecStart= binary
    std::fs::create_dir_all(paths.config_dir.join("systemd/user")).unwrap();
    std::fs::write(
        paths.config_dir.join("systemd/user/custom.service"),
        "[Service]\nExecStart=/bin/true\nExecStart=/usr/bin/telegram\n",
    )
    .unwrap();
    let tg_res = scan_package_residuals(&query, &paths, &cfg, &guard, false).unwrap();
    assert!(
        tg_res
            .artifacts
            .iter()
            .any(|a| a.path.ends_with("custom.service"))
    );
}

#[test]
fn scan_query_matches_camelcase_avoids_short_prefix_and_residual_index_matches_uncached() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // CamelCase / collapsed matching ('telegram-desktop' -> 'TelegramDesktop')
    let tg = ScanQuery::from_packages("telegram-desktop", &[]);
    assert!(tg.matches_name("TelegramDesktop"));

    // Short <3-char terms do not match separator-prefixed longer names ('go' -> 'google-chrome')
    let go = ScanQuery::from_packages("go", &[]);
    assert!(go.matches_name("go"));
    assert!(!go.matches_name("google-chrome"));
    assert!(!go.matches_name("go-task"));

    // Nested system .desktop directory + XDG/sandbox/system artifacts via ResidualIndex
    std::fs::create_dir_all(paths.system_usr_share.join("applications/extra")).unwrap();
    std::fs::write(
        paths
            .system_usr_share
            .join("applications/extra/nested-app.desktop"),
        "[Desktop Entry]\nName=NestedApp\nExec=nested-app\n",
    )
    .unwrap();
    let desktop_apps = desktop::list_system_desktop_apps(&paths);
    assert!(
        desktop_apps
            .iter()
            .any(|a| a.exec_bin_lower.as_deref() == Some("nested-app"))
    );

    std::fs::create_dir_all(paths.config_dir.join("telegram-desktop")).unwrap();
    std::fs::write(paths.config_dir.join("telegram-desktop/s.ini"), b"1").unwrap();
    std::fs::create_dir_all(paths.home.join(".var/app/org.telegram.desktop")).unwrap();

    let cancel = AtomicBool::new(false);
    let idx = ResidualIndex::build(&paths, &cfg, false, &cancel);
    let with_idx =
        scan_package_residuals_with_index(&tg, &idx, &paths, &cfg, &guard, false).unwrap();
    let without_idx = scan_package_residuals(&tg, &paths, &cfg, &guard, false).unwrap();
    let paths_a: BTreeSet<_> = with_idx.artifacts.iter().map(|a| &a.path).collect();
    let paths_b: BTreeSet<_> = without_idx.artifacts.iter().map(|a| &a.path).collect();
    assert_eq!(paths_a, paths_b);
    assert!(paths_a.contains(&paths.config_dir.join("telegram-desktop")));
}

#[test]
fn scan_system_health_detects_broken_systemd_units_and_dangling_mimeapps() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);

    // Create a real executable binary in paths.path_dirs[0] and a valid NoDisplay .desktop handler
    std::fs::create_dir_all(&paths.path_dirs[0]).unwrap();
    let valid_bin = paths.path_dirs[0].join("valid-bin");
    std::fs::write(&valid_bin, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&valid_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/valid.desktop"),
        "[Desktop Entry]\nName=Valid\nExec=valid-bin\nNoDisplay=true\n",
    )
    .unwrap();

    // Systemd user units: valid, optional (- prefix), and genuinely broken
    let unit_dir = paths.config_dir.join("systemd/user");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::write(
        unit_dir.join("ok.service"),
        "[Service]\nExecStart=valid-bin --fg\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("opt.service"),
        "[Service]\nExecStart=-/nonexistent/opt-bin\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("dead.service"),
        "[Service]\nExecStart=/nonexistent/dead-daemon --serve\n",
    )
    .unwrap();

    // mimeapps.list with shared line (valid + gone), pure broken line, and Removed Associations
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let mimeapps = paths.config_dir.join("mimeapps.list");
    std::fs::write(
        &mimeapps,
        "[Default Applications]\ntext/plain=valid.desktop;gone.desktop;\nx-scheme-handler/foo=deleted-app.desktop;\n[Removed Associations]\ntext/html=gone.desktop;\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &EmptyRunner, false).unwrap();
    assert_eq!(health.broken_systemd.len(), 1);
    assert!(health.broken_systemd[0].path.ends_with("dead.service"));

    assert_eq!(health.broken_mimeapps.len(), 2);
    assert!(health.broken_mimeapps.iter().all(|r| r.is_mimeapps));
    assert!(
        health
            .broken_mimeapps
            .iter()
            .any(|r| r.line_preview.contains("gone.desktop"))
    );
    assert!(
        health
            .broken_mimeapps
            .iter()
            .any(|r| r.line_preview.contains("deleted-app.desktop"))
    );

    let lines: Vec<usize> = health
        .broken_mimeapps
        .iter()
        .map(|r| r.line_number)
        .collect();
    let known = desktop::collect_known_desktop_ids(&paths);
    let removed =
        references::clean_broken_mimeapps_lines(&mimeapps, &lines, &known, &guard).unwrap();
    assert_eq!(removed, 2);
    let updated = std::fs::read_to_string(&mimeapps).unwrap();
    let default_sec = updated.split("[Removed Associations]").next().unwrap();
    assert!(default_sec.contains("text/plain=valid.desktop;"));
    assert!(!default_sec.contains("gone.desktop"));
    assert!(!updated.contains("deleted-app.desktop"));
    assert!(updated.contains("[Removed Associations]\ntext/html=gone.desktop;"));
}

#[test]
fn failing_flatpak_skips_flatpak_desktop_checks_and_cli_scan_surfaces_warning() {
    use crate::cli::GlobalOpts;
    use crate::commands::AppContext;
    use crate::ui::output::Printer;
    use crate::ui::theme::Palette;
    use std::io::Cursor;

    struct FailingFlatpakRunner;
    impl CommandRunner for FailingFlatpakRunner {
        fn is_available(&self, program: &str) -> bool {
            program == "flatpak"
        }
        fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput> {
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: "flatpak daemon unavailable".into(),
            })
        }
    }

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let cfg = Config::default();
    let guard = SafetyGuard::new(&paths, &cfg);
    std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
    std::fs::write(
        paths.data_dir.join("applications/org.demo.Flat.desktop"),
        "[Desktop Entry]\nName=Demo\nExec=flatpak run org.demo.Flat\n",
    )
    .unwrap();

    let health = scan_system_health(&paths, &cfg, &guard, &FailingFlatpakRunner, false).unwrap();
    assert_eq!(health.failed_managers, vec!["flatpak".to_string()]);
    assert!(health.broken_desktops.is_empty());

    let opts = GlobalOpts::default();
    let mut input = Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    let mut ctx = AppContext {
        paths: &paths,
        config: &cfg,
        opts: &opts,
        guard: &guard,
        runner: &FailingFlatpakRunner,
        printer: Printer::new(&mut output, Palette::new(crate::config::ThemeName::Plain)),
        reader: &mut input,
    };
    crate::commands::scan::execute(false, &mut ctx).unwrap();
    let printed = String::from_utf8(output).unwrap();
    assert!(printed.contains("Package manager query failed for: flatpak"));
}
