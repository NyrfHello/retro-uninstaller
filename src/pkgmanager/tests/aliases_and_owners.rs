use super::super::*;
use super::FakeRunner;
use std::collections::BTreeSet;
use tempfile::TempDir;

#[test]
fn finds_path_owners_via_pacman_dpkg_rpm_and_home_symlink_target() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let sys_bin = dir.path().join("usr/bin/ripgrep");
    std::fs::create_dir_all(sys_bin.parent().unwrap()).unwrap();
    std::fs::write(&sys_bin, b"bin").unwrap();

    let home_link = paths.home.join(".local/bin/rg");
    std::fs::create_dir_all(home_link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&sys_bin, &home_link).unwrap();

    let home_plain = paths.home.join(".local/share/untracked");
    std::fs::create_dir_all(&home_plain).unwrap();
    assert!(!should_query_system_owner(&home_plain, &paths));
    assert!(should_query_system_owner(&home_link, &paths));

    let canon_str = std::fs::canonicalize(&sys_bin)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let pac_runner = FakeRunner::new(vec!["pacman"]).with_cmd(
        "pacman",
        &["-Qo", "--", &canon_str],
        0,
        &format!("{canon_str} is owned by ripgrep 14.1.0-1\n"),
    );
    let pac_owners = find_path_owners(&home_link, &pac_runner, &paths);
    assert_eq!(
        pac_owners,
        vec![PathOwner {
            manager: "pacman",
            package: "ripgrep".into(),
            via_path: Some(std::fs::canonicalize(&sys_bin).unwrap()),
        }]
    );
    // Unrelated regular file inside $HOME never invokes external package queries
    assert!(find_path_owners(&home_plain, &pac_runner, &paths).is_empty());

    let sys_str = sys_bin.to_string_lossy().into_owned();
    let dpkg_runner = FakeRunner::new(vec!["dpkg"]).with_cmd(
        "dpkg",
        &["-S", "--", &sys_str],
        0,
        &format!(
            "diversion by custom from: {sys_str}\nlocal diversion from: {sys_str}\nlocal diversion to: {sys_str}.orig\nripgrep, otherpkg: {sys_str}\n"
        ),
    );
    let dpkg_owners = find_path_owners(&sys_bin, &dpkg_runner, &paths);
    assert_eq!(
        dpkg_owners,
        vec![
            PathOwner {
                manager: "dpkg",
                package: "ripgrep".into(),
                via_path: None,
            },
            PathOwner {
                manager: "dpkg",
                package: "otherpkg".into(),
                via_path: None,
            },
        ]
    );

    let rpm_runner = FakeRunner::new(vec!["rpm"]).with_cmd(
        "rpm",
        &["-qf", "--", &sys_str],
        0,
        "ripgrep-14.1.0-1.fc40.x86_64\n",
    );
    let rpm_owners = find_path_owners(&sys_bin, &rpm_runner, &paths);
    assert_eq!(
        rpm_owners,
        vec![PathOwner {
            manager: "rpm",
            package: "ripgrep-14.1.0-1.fc40.x86_64".into(),
            via_path: None,
        }]
    );
}

#[test]
fn dpkg_list_installed_skips_rc_config_files_and_flatpak_handles_generic_rdns_tail() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let runner = FakeRunner::new(vec!["dpkg-query", "apt-get", "flatpak"])
        .with_cmd(
            "dpkg-query",
            &["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
            0,
            "installed\tvlc\nconfig-files\told-removed-app\ninstalled\tbrave-bin\n",
        )
        .with_cmd(
            "flatpak",
            &["list", "--app", "--columns=application,name"],
            0,
            "org.telegram.desktop\tTelegram Desktop\n",
        );

    let ids = collect_installed_identifiers(&runner, &paths);
    assert!(ids.contains("vlc"));
    assert!(!ids.contains("old-removed-app"));
    assert!(ids.contains("brave-bin"));
    assert!(ids.contains("brave"));
    assert!(ids.contains("bravesoftware"));
    assert!(ids.contains("telegram"));
    assert!(!ids.contains("desktop"));

    let tg = find_matching_packages("telegram", &runner, &paths);
    assert_eq!(tg.len(), 1);
    assert_eq!(tg[0].canonical_id, "org.telegram.desktop");
    assert_eq!(
        standalone::normalized_standalone_base("My-App-1.2.3.AppImage"),
        "my-app"
    );
    assert_eq!(parse_human_size("285.42 MiB"), 299_284_562);
    assert_eq!(parse_human_size("1.5 GB"), 1_500_000_000);
    assert_eq!(parse_human_size("512 B"), 512);
    assert_eq!(parse_human_size("?"), 0);
}

#[test]
fn expanded_rdns_aliases_and_opt_vendor_extraction() {
    assert_eq!(reverse_dns_app_token("im.riot.riot"), Some("riot"));
    assert_eq!(reverse_dns_app_token("tv.plex.plex"), Some("plex"));
    assert_eq!(reverse_dns_app_token("sh.cider.cider"), Some("cider"));

    let mut aliases = BTreeSet::new();
    expand_installed_aliases("hyprland", &mut aliases);
    assert!(aliases.contains("hypr"));
    expand_installed_aliases("neovim", &mut aliases);
    assert!(aliases.contains("nvim"));
    expand_installed_aliases("heroic-games-launcher", &mut aliases);
    assert!(aliases.contains("heroic"));

    let mut ids = BTreeSet::new();
    record_filelist_path("/opt/google/chrome/chrome", &mut ids, None);
    record_filelist_path("/opt/jetbrains/pycharm/bin/pycharm.sh", &mut ids, None);
    record_filelist_path("/opt/discord/Discord", &mut ids, None);
    assert!(ids.contains("chrome"));
    assert!(!ids.contains("google"));
    assert!(ids.contains("pycharm"));
    assert!(!ids.contains("jetbrains"));
    assert!(ids.contains("discord") || ids.contains("Discord"));
}

#[test]
fn browser_aliases_multi_suffix_stripping_and_rpm_filelists() {
    assert_eq!(reverse_dns_app_token("com.brave.browser"), Some("brave"));

    let mut aliases = BTreeSet::new();
    expand_installed_aliases("com.brave.browser", &mut aliases);
    assert!(aliases.contains("brave"));
    assert!(aliases.contains("bravesoftware"));

    let mut multi = BTreeSet::new();
    expand_installed_aliases("zen-browser-bin", &mut multi);
    assert!(multi.contains("zen-browser"));
    assert!(multi.contains("zen"));

    let mut stacked = BTreeSet::new();
    expand_installed_aliases("fooapp-bin-git", &mut stacked);
    assert!(stacked.contains("fooapp-bin"));
    assert!(stacked.contains("fooapp"));

    for (pkg, expected) in [
        ("google-chrome-stable", "google-chrome"),
        ("ungoogled-chromium", "chromium"),
        ("vivaldi-snapshot", "vivaldi"),
        ("microsoft-edge-beta", "microsoft-edge"),
        ("opera-developer", "opera"),
        ("librewolf", "librewolf"),
        ("floorp", "floorp"),
        ("thorium-browser", "thorium"),
        ("waterfox", "waterfox"),
        ("helium-browser", "helium"),
        ("torbrowser-launcher", "torbrowser"),
    ] {
        let mut out = BTreeSet::new();
        expand_installed_aliases(pkg, &mut out);
        assert!(
            out.contains(expected),
            "expected alias '{expected}' for '{pkg}', got: {out:?}"
        );
    }

    let rpm_runner = FakeRunner::new(vec!["rpm"])
        .with_cmd("rpm", &["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"], 0, "google-chrome-stable\t1024\n")
        .with_cmd(
            "rpm",
            &["-qa", "--qf", "[%{=NAME}\\t%{FILENAMES}\\n]"],
            0,
            "google-chrome-stable\t/usr/share/applications/google-chrome.desktop\ngoogle-chrome-stable\t/opt/google/chrome/chrome\n",
        );
    let batch = rpm_list_batch("dnf", &rpm_runner).unwrap();
    assert_eq!(batch.len(), 1);
    assert!(batch[0].desktop_stems.iter().any(|s| s == "google-chrome"));
    assert!(batch[0].extra_identifiers.iter().any(|s| s == "chrome"));
}

#[test]
fn distro_browser_channel_library_ime_qt_and_app_aliases_protect_active_configs() {
    for (pkg, expected) in [
        ("brave-origin-bin", "bravesoftware"),
        ("brave-beta-bin", "bravesoftware"),
        ("brave-nightly", "bravesoftware"),
        ("fcitx5-mozc", "mozc"),
        ("ibus-anthy", "anthy"),
        ("libqalculate", "qalculate"),
        ("qt6-virtualkeyboard", "qtvirtualkeyboard"),
        ("qt6-base", "qtproject"),
        ("unityhub", "unity3d"),
        ("unityhub", "unity-hub"),
        ("cachyos-hello", "cachyos"),
        ("cachyos-kernel-manager", "cachyos-km"),
        ("agy", "antigravity"),
        ("mysql", "mysqldb"),
        ("mariadb", "mysqldb"),
    ] {
        let mut out = BTreeSet::new();
        expand_installed_aliases(pkg, &mut out);
        assert!(
            out.contains(expected),
            "expected alias '{expected}' for '{pkg}', got: {out:?}"
        );
    }

    // Guard against over-broad prefix stripping (never emit short/generic toolkit tokens)
    let mut guard_out = BTreeSet::new();
    expand_installed_aliases("fcitx5-qt", &mut guard_out);
    assert!(!guard_out.contains("qt"));
    expand_installed_aliases("libmicrodns", &mut guard_out);
    assert!(!guard_out.contains("micro"));

    // Native packages bundling executables under /opt/<bundle>/bin/<exec> expose exec names
    let mut opt_ids = BTreeSet::new();
    record_filelist_path("/opt/brave-origin-bin/bin/brave", &mut opt_ids, None);
    assert!(opt_ids.contains("brave"));
}

#[test]
fn remove_paths_with_sudo_checks_guardrails_and_runs_rm_rf() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &crate::config::Config::default());
    let target = paths.system_opt.join("manual-app");
    let target_str = target.to_str().unwrap().to_string();

    // Guardrail blocks protected paths before touching runner
    let empty_runner = FakeRunner::new(vec!["sudo"]);
    let blocked = remove_paths_with_sudo(&[PathBuf::from("/usr/bin")], &guard, &empty_runner);
    assert!(blocked.is_err());

    // Validated target executes sudo rm -rf -- <target>
    let runner =
        FakeRunner::new(vec!["sudo"]).with_cmd("sudo", &["rm", "-rf", "--", &target_str], 0, "");
    remove_paths_with_sudo(std::slice::from_ref(&target), &guard, &runner).unwrap();
    assert_eq!(
        format_sudo_rm_preview(&[
            target.clone(),
            PathBuf::from("/etc/a"),
            PathBuf::from("/etc/b")
        ]),
        format!("sudo rm -rf -- {target_str} /etc/a (+1 more)")
    );
}

#[test]
fn structural_aliases_cover_separators_runtime_prefixes_and_variant_suffixes() {
    assert_eq!(collapse_alnum("Sublime Text"), Some("sublimetext".into()));
    assert_eq!(collapse_alnum("Code - OSS"), Some("codeoss".into()));
    assert_eq!(collapse_alnum("qt"), None);
    assert_eq!(collapse_alnum("wine"), None);

    for (pkg, expected) in [
        ("sublime-text", "sublimetext"),
        ("telegram-desktop", "telegramdesktop"),
        ("python-yt-dlp", "yt-dlp"),
        ("python-yt-dlp", "ytdlp"),
        ("python3-streamlink", "streamlink"),
        ("nodejs-prettier", "prettier"),
        ("ruby-jekyll", "jekyll"),
        ("lua-luacheck", "luacheck"),
        ("libreoffice-fresh", "libreoffice"),
        ("libreoffice-still", "libreoffice"),
        ("transmission-gtk", "transmission"),
        ("virtualbox-qt", "virtualbox"),
        ("code-oss", "code"),
        ("vscodium", "vscode-oss"),
        ("spotify-launcher", "spotify"),
        ("anki", "anki2"),
        ("zed-editor", "zed"),
        ("teamspeak3", "ts3client"),
    ] {
        let mut out = BTreeSet::new();
        expand_installed_aliases(pkg, &mut out);
        assert!(
            out.contains(expected),
            "expected alias '{expected}' for '{pkg}', got: {out:?}"
        );
    }

    let mut guard_out = BTreeSet::new();
    expand_installed_aliases("python-qt", &mut guard_out);
    expand_installed_aliases("ruby-doc", &mut guard_out);
    expand_installed_aliases("nodejs-bin", &mut guard_out);
    expand_installed_aliases("gtk-bin", &mut guard_out);
    for blocked in ["qt", "doc", "bin", "gtk"] {
        assert!(
            !guard_out.contains(blocked),
            "blocked generic token '{blocked}' leaked into {guard_out:?}"
        );
    }
}
