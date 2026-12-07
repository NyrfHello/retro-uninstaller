use assert_cmd::Command;
use predicates::prelude::*;
use std::path::Path;
use tempfile::TempDir;

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn bin_cmd(home: &Path) -> Command {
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
fn purge_dry_run_and_backup_then_restore_roundtrip() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/fake-home");
    copy_dir_recursive(&fixture, home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/discord"), b"personal note").unwrap();

    // 1. Dry-run leaves all files intact
    bin_cmd(home)
        .args(["purge", "discord", "--dry-run", "--tree"])
        .assert()
        .success()
        .stdout(predicate::str::contains("DRY RUN"))
        .stdout(predicate::str::contains("~/.config/discord"));

    assert!(home.join(".config/discord/settings.json").exists());
    assert!(home.join(".cache/discord/index.dat").exists());

    // 2. Real purge with backup + yes removes residuals, keeps Documents/discord
    bin_cmd(home)
        .args(["purge", "discord", "--backup", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Creating safety rollback point"))
        .stdout(predicate::str::contains("Complete!"));

    assert!(!home.join(".config/discord").exists());
    assert!(!home.join(".cache/discord").exists());
    assert!(
        !home
            .join(".local/share/applications/discord.desktop")
            .exists()
    );
    assert!(home.join("Documents/discord").exists());

    // 3. Dry-run restore verifies archive without touching disk
    let backup_dir = home.join(".cache/retro-uninstaller/backups");
    let archive = std::fs::read_dir(&backup_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("gz"))
        .expect("expected rollback .tar.gz archive");

    bin_cmd(home)
        .args(["restore", archive.to_str().unwrap(), "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("DRY RUN"));
    assert!(!home.join(".config/discord").exists());

    // 4. Real restore brings everything back
    bin_cmd(home)
        .args(["restore", archive.to_str().unwrap(), "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Restored"));

    assert!(home.join(".config/discord/settings.json").exists());
    assert!(home.join(".cache/discord/index.dat").exists());
    assert!(
        home.join(".local/share/applications/discord.desktop")
            .exists()
    );
}

#[test]
fn purge_interactive_select_removes_only_chosen_item() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/fake-home");
    copy_dir_recursive(&fixture, home);
    std::fs::create_dir_all(home.join("bin")).unwrap();

    // Artifact order is sorted by category: Config (1), Cache (2), Desktop (3)
    bin_cmd(home)
        .args(["purge", "discord", "--no-backup"])
        .write_stdin("select\n2\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed ~/.cache/discord"));

    assert!(home.join(".config/discord/settings.json").exists());
    assert!(!home.join(".cache/discord").exists());
    assert!(
        home.join(".local/share/applications/discord.desktop")
            .exists()
    );
}

#[test]
fn purge_backs_up_standalone_appimage_before_removal() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join("Applications")).unwrap();
    let appimage = home.join("Applications/Obsidian-1.7.0.AppImage");
    std::fs::write(&appimage, b"fake-appimage-payload").unwrap();

    bin_cmd(home)
        .args(["purge", "obsidian", "--backup", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Creating safety rollback point"));

    assert!(!appimage.exists());

    let backup_dir = home.join(".cache/retro-uninstaller/backups");
    let archive = std::fs::read_dir(&backup_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("gz"))
        .expect("expected rollback archive for standalone appimage");

    bin_cmd(home)
        .args(["restore", archive.to_str().unwrap(), "--yes"])
        .assert()
        .success();

    assert!(appimage.exists());
    assert_eq!(std::fs::read(&appimage).unwrap(), b"fake-appimage-payload");
}

#[test]
fn purge_rejects_unsafe_queries() {
    let dir = TempDir::new().unwrap();
    bin_cmd(dir.path())
        .args(["purge", "..", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid target"));
}

#[test]
fn purge_covers_six_layers_rc_aur_autostart_mimeapps_and_verify() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join(".config/autostart")).unwrap();
    std::fs::create_dir_all(home.join(".cache/yay/myapp")).unwrap();
    std::fs::create_dir_all(home.join(".cache/fish/generated_completions")).unwrap();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();

    std::fs::write(home.join(".config/myapprc"), b"theme=dark\n").unwrap();
    std::fs::write(
        home.join(".config/autostart/myapp.desktop"),
        "[Desktop Entry]\nName=MyApp\nExec=myapp\n",
    )
    .unwrap();
    std::fs::write(home.join(".cache/yay/myapp/PKGBUILD"), b"pkgname=myapp\n").unwrap();
    std::fs::write(
        home.join(".cache/fish/generated_completions/myapp.fish"),
        b"complete -c myapp\n",
    )
    .unwrap();
    std::fs::write(home.join("Downloads/MyApp-1.2.AppImage"), b"appimage").unwrap();
    std::fs::write(
        home.join(".config/mimeapps.list"),
        "[Default Applications]\nx-scheme-handler/myapp=myapp.desktop\ntext/plain=kate.desktop;myapp.desktop;\n",
    )
    .unwrap();
    std::fs::write(home.join(".bashrc"), "alias ma='myapp --flag'\n").unwrap();

    bin_cmd(home)
        .args(["purge", "myapp", "--yes", "--no-backup"])
        .assert()
        .success()
        .stdout(predicate::str::contains("~/.config/myapprc"))
        .stdout(predicate::str::contains("~/.cache/yay/myapp"))
        .stdout(predicate::str::contains(
            "~/.config/autostart/myapp.desktop",
        ))
        .stdout(predicate::str::contains("Downloads/MyApp-1.2.AppImage"))
        .stdout(predicate::str::contains(".bashrc"))
        .stdout(predicate::str::contains("Verification"));

    assert!(!home.join(".config/myapprc").exists());
    assert!(!home.join(".cache/yay/myapp").exists());
    assert!(
        !home
            .join(".cache/fish/generated_completions/myapp.fish")
            .exists()
    );
    assert!(!home.join(".config/autostart/myapp.desktop").exists());
    assert!(!home.join("Downloads/MyApp-1.2.AppImage").exists());
    let mime = std::fs::read_to_string(home.join(".config/mimeapps.list")).unwrap();
    assert_eq!(mime, "[Default Applications]\ntext/plain=kate.desktop;\n");
    assert!(home.join(".bashrc").exists());
}

#[test]
fn restore_list_filename_lookup_and_backups_prune_roundtrip() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let backup_dir = home.join(".cache/retro-uninstaller/backups");

    for (idx, name) in ["app-a", "app-b", "app-c"].iter().enumerate() {
        let cfg = home.join(format!(".config/{name}"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("data.bin"), vec![idx as u8 + 1; 128]).unwrap();
        bin_cmd(home)
            .args(["purge", name, "--backup", "--yes"])
            .assert()
            .success();
    }

    let mut archives: Vec<std::path::PathBuf> = std::fs::read_dir(&backup_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".tar.gz"))
        .collect();
    archives.sort();
    assert_eq!(archives.len(), 3);

    bin_cmd(home)
        .args(["restore", "--list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("RETRO-UNINSTALLER BACKUPS"))
        .stdout(predicate::str::contains("3 backup archive(s)"))
        .stdout(predicate::str::contains("app-a"));

    // Restore by filename only (without full path)
    let first_name = archives[0]
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    bin_cmd(home)
        .args(["restore", &first_name, "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Restored"));
    assert!(home.join(".config/app-a/data.bin").exists());

    // Dry-run prune leaves all 3 archives intact
    bin_cmd(home)
        .args(["backups", "prune", "--keep", "1", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("DRY RUN"))
        .stdout(predicate::str::contains("2 backup archive(s)"));
    assert_eq!(std::fs::read_dir(&backup_dir).unwrap().count(), 3);

    // Real prune --keep 1 removes 2 oldest archives
    bin_cmd(home)
        .args(["backups", "prune", "--keep", "1", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Pruned old rollback backups"));
    assert_eq!(std::fs::read_dir(&backup_dir).unwrap().count(), 1);
}
