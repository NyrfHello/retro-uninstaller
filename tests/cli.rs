use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn bin_cmd(home: &std::path::Path) -> Command {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("retro-uninstaller");
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("PATH", home.join("bin"))
        .env("NO_COLOR", "1");
    cmd
}

#[test]
fn help_and_version_commands_succeed() {
    let dir = TempDir::new().unwrap();
    bin_cmd(dir.path())
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("purge"))
        .stdout(predicate::str::contains("tree"))
        .stdout(predicate::str::contains("scan"))
        .stdout(predicate::str::contains("clean"))
        .stdout(predicate::str::contains("restore"));

    bin_cmd(dir.path())
        .arg("version")
        .assert()
        .success()
        .stdout(predicate::str::contains("RETRO-UNINSTALLER"));
}

#[test]
fn tree_command_renders_directory_and_supports_navigation_and_trim_cache() {
    let dir = TempDir::new().unwrap();
    let app_dir = dir.path().join("workspace/lutris");
    let cache_sub = app_dir.join("cache");
    std::fs::create_dir_all(app_dir.join("runners")).unwrap();
    std::fs::create_dir_all(&cache_sub).unwrap();
    std::fs::write(app_dir.join("runners/wine.bin"), vec![1u8; 2048]).unwrap();
    std::fs::write(cache_sub.join("temp.iso"), vec![2u8; 512]).unwrap();

    bin_cmd(dir.path())
        .args(["tree", app_dir.to_str().unwrap(), "--no-backup"])
        .write_stdin("1\n..\nt\ny\ne\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("RETRO-UNINSTALLER DISKTREE"))
        .stdout(predicate::str::contains("runners"))
        .stdout(predicate::str::contains("wine.bin"))
        .stdout(predicate::str::contains("Trimmed"));

    assert!(!cache_sub.exists());
    assert!(app_dir.join("runners/wine.bin").exists());
}

#[test]
fn tree_package_mode_and_safety_refusal_on_protected_dir() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join(".config/lutris")).unwrap();
    std::fs::create_dir_all(home.join(".cache/lutris")).unwrap();
    std::fs::write(home.join(".config/lutris/lutris.conf"), b"x=1").unwrap();
    std::fs::write(home.join(".cache/lutris/dl.bin"), b"12345").unwrap();

    bin_cmd(home)
        .args(["tree", "lutris", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("lutris"))
        .stdout(predicate::str::contains("~/.cache/lutris"))
        .stdout(predicate::str::contains("DRY RUN"));

    std::fs::create_dir_all(home.join(".config/retro-uninstaller")).unwrap();
    std::fs::write(
        home.join(".config/retro-uninstaller/config.toml"),
        "[safelist]\nprotected = [\"~/.ssh\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), vec![b'k'; 4096]).unwrap();

    bin_cmd(home)
        .args(["tree", home.to_str().unwrap()])
        .write_stdin("d 1\ne\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("Safety guardrail blocked"));

    assert!(home.join(".ssh/id_ed25519").exists());
}

#[test]
fn scan_and_clean_report_orphans_and_preserve_backups() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join(".config/orphan-app")).unwrap();
    std::fs::write(home.join(".config/orphan-app/cfg.toml"), b"abc").unwrap();
    std::fs::create_dir_all(home.join(".cache/old-app")).unwrap();
    std::fs::write(home.join(".cache/old-app/blob"), b"123456").unwrap();
    std::fs::create_dir_all(home.join(".cache/retro-uninstaller/backups")).unwrap();
    std::fs::write(
        home.join(".cache/retro-uninstaller/backups/safe.tar.gz"),
        b"keep",
    )
    .unwrap();

    bin_cmd(home)
        .args(["scan", "--orphans"])
        .assert()
        .success()
        .stdout(predicate::str::contains("orphan-app"));

    bin_cmd(home)
        .args(["clean", "--yes", "--no-backup"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Complete!"));

    assert!(!home.join(".cache/old-app").exists());
    assert!(
        home.join(".cache/retro-uninstaller/backups/safe.tar.gz")
            .exists()
    );
}

#[test]
fn tree_stays_in_current_subdir_after_delete_changes_sort_order() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().join("workspace/proj");
    let sub_a = workspace.join("alpha");
    let sub_b = workspace.join("beta");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::create_dir_all(&sub_b).unwrap();
    // Initially alpha (1500B) is #1 and beta (1000B) is #2.
    // Inside alpha: big.dat (1200B) is #1 and keep.dat (300B) is #2.
    std::fs::write(sub_a.join("big.dat"), vec![1u8; 1200]).unwrap();
    std::fs::write(sub_a.join("keep.dat"), vec![2u8; 300]).unwrap();
    std::fs::write(sub_b.join("other.dat"), vec![3u8; 1000]).unwrap();

    // Enter #1 (alpha), delete #1 (big.dat) -> alpha shrinks to 300B < beta (1000B).
    // Next view MUST still be inside alpha (showing keep.dat), NOT teleported to beta (other.dat).
    let out = bin_cmd(dir.path())
        .args(["tree", workspace.to_str().unwrap(), "--no-backup"])
        .write_stdin("1\nd 1\ny\ne\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let text = String::from_utf8(out).unwrap();
    let after_removed = text.split("Removed").nth(1).unwrap_or("");
    assert!(
        after_removed.contains("keep.dat"),
        "expected view to stay in alpha showing keep.dat, got:\n{after_removed}"
    );
    assert!(
        !after_removed.contains("other.dat"),
        "teleported into sibling beta! got:\n{after_removed}"
    );
    assert!(!sub_a.join("big.dat").exists());
    assert!(sub_a.join("keep.dat").exists());
}

#[test]
fn tui_requires_tty_and_tree_ascii_renders_in_pipe() {
    let dir = TempDir::new().unwrap();
    let app_dir = dir.path().join("workspace/demo");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("file.bin"), vec![1u8; 256]).unwrap();

    bin_cmd(dir.path())
        .arg("tui")
        .assert()
        .failure()
        .stderr(predicate::str::contains("interactive terminal"));

    bin_cmd(dir.path())
        .args(["tui", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--dry-run is not supported"));

    bin_cmd(dir.path())
        .args(["tree", app_dir.to_str().unwrap(), "--ascii"])
        .write_stdin("e\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("file.bin"));
}

#[test]
fn tree_reports_reverse_desktop_systemd_and_dotfile_references() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let share_app = home.join(".local/share/widget");
    let apps_dir = home.join(".local/share/applications");
    let sysd_dir = home.join(".config/systemd/user");
    let fish_dir = home.join(".config/fish");
    for d in [&share_app, &apps_dir, &sysd_dir, &fish_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(share_app.join("sub")).unwrap();
    std::fs::write(share_app.join("sub/data.bin"), vec![1u8; 4096]).unwrap();
    std::fs::write(
        apps_dir.join("widget.desktop"),
        format!(
            "[Desktop Entry]\nName=Widget\nExec={}/run.sh\n",
            share_app.display()
        ),
    )
    .unwrap();
    std::fs::write(
        sysd_dir.join("widget.service"),
        format!("[Service]\nExecStart={}/daemon\n", share_app.display()),
    )
    .unwrap();
    std::fs::write(
        fish_dir.join("config.fish"),
        format!("fish_add_path {}\n", share_app.display()),
    )
    .unwrap();

    // Non-interactive `--dry-run` on directory shows reverse references
    bin_cmd(home)
        .args(["tree", share_app.to_str().unwrap(), "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Package owner"))
        .stdout(predicate::str::contains("[.desktop]"))
        .stdout(predicate::str::contains("widget.desktop"))
        .stdout(predicate::str::contains("[systemd]"))
        .stdout(predicate::str::contains("widget.service"))
        .stdout(predicate::str::contains("[dotfile]"));

    // Interactive `tree` inspecting child entry via `i 1` shows reverse references for parent share_app
    let share_root = home.join(".local/share");
    bin_cmd(home)
        .args(["tree", share_root.to_str().unwrap(), "--ascii"])
        .write_stdin("i 1\ne\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("widget.desktop"))
        .stdout(predicate::str::contains("widget.service"));
}

#[test]
fn scan_fix_dry_run_and_interactive_sweep_with_backup() {
    let temp = TempDir::new().unwrap();
    let home = temp.path();

    let apps_dir = home.join(".local/share/applications");
    let bin_dir = home.join(".local/bin");
    let broken_cache = home.join(".cache/stale-junk");
    std::fs::create_dir_all(&apps_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&broken_cache).unwrap();

    let broken_desktop = apps_dir.join("missing-app.desktop");
    std::fs::write(
        &broken_desktop,
        "[Desktop Entry]\nName=Missing\nExec=nonexistent-retro-binary-xyz\n",
    )
    .unwrap();
    let dead_link = bin_dir.join("dead-tool");
    std::os::unix::fs::symlink(home.join("does-not-exist"), &dead_link).unwrap();
    std::fs::write(broken_cache.join("tmp.dat"), vec![9u8; 256]).unwrap();

    // Dry-run sweep lists findings and touches nothing
    let dry_out = bin_cmd(home)
        .args(["--dry-run", "scan", "--fix"])
        .output()
        .unwrap();
    assert!(dry_out.status.success());
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    assert!(dry_stdout.contains("missing-app.desktop"), "{dry_stdout}");
    assert!(dry_stdout.contains("dead-tool"), "{dry_stdout}");
    assert!(dry_stdout.contains("DRY RUN"), "{dry_stdout}");
    assert!(broken_desktop.exists());
    assert!(dead_link.symlink_metadata().is_ok());

    let idx_for = |needle: &str| -> usize {
        dry_stdout
            .lines()
            .find(|line| line.contains(needle))
            .and_then(|line| {
                let open = line.find('[')?;
                let close = line[open + 1..].find(']')?;
                line[open + 1..open + 1 + close].parse::<usize>().ok()
            })
            .unwrap_or_else(|| panic!("expected numbered item for {needle} in:\n{dry_stdout}"))
    };
    let desktop_idx = idx_for("missing-app.desktop");
    let link_idx = idx_for("dead-tool");

    // Interactive fix choosing those two indices removes broken desktop + dead link with backup, leaving cache untouched
    bin_cmd(home)
        .args(["scan", "--fix"])
        .write_stdin(format!("s\n{desktop_idx},{link_idx}\n"))
        .assert()
        .success()
        .stdout(predicate::str::contains("Health sweep complete"))
        .stdout(predicate::str::contains("rollback point"));

    assert!(!broken_desktop.exists());
    assert!(dead_link.symlink_metadata().is_err());
    assert!(broken_cache.exists());
}
