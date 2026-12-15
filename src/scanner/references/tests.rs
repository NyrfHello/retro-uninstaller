use super::*;
use crate::safety::SafetyGuard;
use tempfile::TempDir;

#[test]
fn scans_mimeapps_shell_fish_and_hypr_without_false_positives_or_comments() {
    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    std::fs::create_dir_all(paths.config_dir.join("fish/conf.d")).unwrap();
    std::fs::create_dir_all(paths.config_dir.join("hypr")).unwrap();

    std::fs::write(
        paths.config_dir.join("mimeapps.list"),
        "[Default Applications]\n# x-scheme-handler/discord=discord.desktop\nx-scheme-handler/discord=com.discordapp.Discord.desktop\ntext/plain=kate.desktop;discord.desktop;\n",
    )
    .unwrap();
    std::fs::write(
        paths.home.join(".bashrc"),
        "# export DISCORD_SKIP=1\nalias chat='discord --start-minimized'\nexport PATH=\"$HOME/notdiscordish:$PATH\"\n",
    )
    .unwrap();
    std::fs::write(
        paths.config_dir.join("fish/conf.d/apps.fish"),
        "abbr -a dc discord\n",
    )
    .unwrap();
    std::fs::write(
        paths.config_dir.join("hypr/bindings.conf"),
        "bind = $mainMod, D, exec, discord\n",
    )
    .unwrap();

    let query = ScanQuery::from_packages("discord", &[]);
    let refs = scan_config_references(&query, &paths);
    assert_eq!(refs.len(), 5);
    assert_eq!(refs.iter().filter(|r| r.is_mimeapps).count(), 2);
    assert!(
        refs.iter()
            .any(|r| r.path.ends_with(".bashrc") && r.line_number == 2)
    );
    assert!(refs.iter().any(|r| r.path.ends_with("apps.fish")));
    assert!(refs.iter().any(|r| r.path.ends_with("bindings.conf")));
}

#[test]
fn clean_mimeapps_preserves_other_handlers_and_skips_symlinks() {
    use crate::config::Config;

    let dir = TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let guard = SafetyGuard::new(&paths, &Config::default());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let mimeapps = paths.config_dir.join("mimeapps.list");
    std::fs::write(
        &mimeapps,
        "[Default Applications]\nx-scheme-handler/discord=com.discordapp.Discord.desktop\nx-scheme-handler/discord-custom=other-browser.desktop\ntext/plain=kate.desktop;discord.desktop;\n",
    )
    .unwrap();

    let query = ScanQuery::from_packages("discord", &[]);
    let scanned = scan_config_references(&query, &paths);
    assert_eq!(scanned.iter().filter(|r| r.is_mimeapps).count(), 2);
    assert_eq!(scanned.iter().filter(|r| !r.is_mimeapps).count(), 1);

    let removed = clean_mimeapps_references(&mimeapps, &query, &guard).unwrap();
    assert_eq!(removed, 2);

    let updated = std::fs::read_to_string(&mimeapps).unwrap();
    assert_eq!(
        updated,
        "[Default Applications]\nx-scheme-handler/discord-custom=other-browser.desktop\ntext/plain=kate.desktop;\n"
    );

    let after_clean = scan_config_references(&query, &paths);
    assert_eq!(after_clean.iter().filter(|r| r.is_mimeapps).count(), 0);

    #[cfg(unix)]
    {
        let link = paths.config_dir.join("sym-mimeapps.list");
        std::os::unix::fs::symlink(&mimeapps, &link).unwrap();
        assert!(clean_mimeapps_references(&link, &query, &guard).is_err());

        // Symlinked fish/hypr configs, ~/.local/share/applications/mimeapps.list, and ';' INI comments
        let dotfiles_repo = dir.path().join("dotfiles");
        std::fs::create_dir_all(&dotfiles_repo).unwrap();
        std::fs::write(dotfiles_repo.join("real.fish"), "alias dc discord\n").unwrap();
        std::fs::write(dotfiles_repo.join("real.conf"), "exec-once = discord\n").unwrap();
        std::fs::create_dir_all(paths.config_dir.join("fish/conf.d")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("hypr")).unwrap();
        std::os::unix::fs::symlink(
            dotfiles_repo.join("real.fish"),
            paths.config_dir.join("fish/conf.d/linked.fish"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            dotfiles_repo.join("real.conf"),
            paths.config_dir.join("hypr/linked.conf"),
        )
        .unwrap();
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        let data_mime = paths.data_dir.join("applications/mimeapps.list");
        std::fs::write(
            &data_mime,
            "[Default Applications]\n; text/plain=discord.desktop;\ntext/html=discord.desktop;\n",
        )
        .unwrap();
        let refs = scan_config_references(&query, &paths);
        assert!(refs.iter().any(|r| r.path.ends_with("linked.fish")));
        assert!(refs.iter().any(|r| r.path.ends_with("linked.conf")));
        let data_mime_hits: Vec<_> = refs.iter().filter(|r| r.path == data_mime).collect();
        assert_eq!(data_mime_hits.len(), 1);
        assert_eq!(data_mime_hits[0].line_number, 3);
    }
}
