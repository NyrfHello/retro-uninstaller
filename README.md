# retro-uninstaller

**Find forgotten, space-hogging apps across Linux (`pacman`, `apt`, `dnf`, `zypper`, `flatpak`, `snap`, AppImages) and remove them cleanly with `.tar.gz` rollback.**

[![CI](https://github.com/NyrfHello/retro-uninstaller/actions/workflows/ci.yml/badge.svg)](https://github.com/NyrfHello/retro-uninstaller/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg)](https://github.com/NyrfHello/retro-uninstaller)
[![Rust: 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](Cargo.toml)

<img width="1213" height="297" alt="retro-uninstaller TUI preview" src="https://github.com/user-attachments/assets/19fd003b-1ed9-4d1b-b4e5-a939230f89e4" />

<details>
<summary>RETRO-UNINSTALLER ASCII Banner</summary>

```text
 ______     ______     ______   ______     ______
/\  == \   /\  ___\   /\__  _\ /\  == \   /\  __ \
\ \  __<   \ \  __\   \/_/\ \/ \ \  __<   \ \ \/\ \
 \ \_\ \_\  \ \_____\    \ \_\  \ \_\ \_\  \ \_____\
  \/_/ /_/   \/_____/     \/_/   \/_/ /_/   \/_____/
 __  __     __   __     __     __   __     ______     ______   ______     __         __         ______     ______
/\ \/\ \   /\ "-.\ \   /\ \   /\ "-.\ \   /\  ___\   /\__  _\ /\  __ \   /\ \       /\ \       /\  ___\   /\  == \
\ \ \_\ \  \ \ \-.  \  \ \ \  \ \ \-.  \  \ \___  \  \/_/\ \/ \ \  __ \  \ \ \____  \ \ \____  \ \  __\   \ \  __<
 \ \_____\  \ \_\\"\_\  \ \_\  \ \_\\"\_\  \/\_____\    \ \_\  \ \_\ \_\  \ \_____\  \ \_____\  \ \_____\  \ \_\ \_\
  \/_____/   \/_/ \/_/   \/_/   \/_/ \/_/   \/_____/     \/_/   \/_/\/_/   \/_____/   \/_____/   \/_____/   \/_/ /_/
```

</details>

---

## Overview

Over time, Linux systems accumulate old AppImages in `~/Downloads`, forgotten Flatpaks/Snaps, unused native packages, and gigabytes of leftover configs and caches across `$HOME` even after running `pacman -Rns` or `apt remove`.

`retro-uninstaller` pairs two workflows in a single lightweight Rust binary, backed by [`SafetyGuard`](src/safety.rs) path protections and `.tar.gz` rollback archives:

1. **Locate Forgotten Apps & Leftovers (Interactive TUI):** Launches directly into an **Installed Apps & Orphan Residuals** list sorted largest-to-smallest across native packages, Flatpaks, Snaps, standalone binaries/AppImages, and orphan `$HOME` folders so you can spot what you forgot you installed and clear it out. Press `Tab` anytime for an `ncdu`-style disk explorer with live progress, hardlink deduplication, and cache trimming.
2. **Scriptable CLI (`purge`, `tree`, `scan`, `clean`, `restore`):** Removes packages via your system package manager, tracks down leftover files across XDG/sandbox/system locations, flags broken `.desktop` launchers and dead symlinks, renders ASCII disk trees, and backs up deletions to `.tar.gz` rollback archives.

Want to test it risk-free first? `--dry-run` never modifies disk:

```bash
retro-uninstaller scan                         # find orphaned app dirs, broken launchers & dead links
retro-uninstaller purge discord --dry-run -t   # preview exact residual tree before deleting anything
```

---

## Why `retro-uninstaller`?

| Capability | `retro-uninstaller` | `ncdu` / `dust` | `pacman -Rns` / `apt purge` | `BleachBit` |
| :--- | :--- | :--- | :--- | :--- |
| Inventory installed apps + orphans by footprint | Yes (native, Flatpak, Snap, AppImage, `$HOME`) | Directories/files only | Native system packages only | Predefined cleaner list |
| Interactive disk explorer TUI | Yes (`Tab` view) | Yes | No | No |
| Clean `$HOME` configs, caches, `.desktop` & `systemd` units | Yes | Manual `rm` only | No (leaves `$HOME` untouched) | Caches/logs (not an app uninstaller) |
| Automatic `.tar.gz` rollback (`restore`) | Yes | No | No `$HOME` rollback | No |

---

## Terminal Preview

### Deep Residual Purge (`retro-uninstaller purge discord`)

```text
[RETRO-UNINSTALLER v0.1.0]
-------------------------------------------------------------------------
Target: discord (Detected via flatpak, pacman)
-------------------------------------------------------------------------

[*] Phase 1: Native Uninstallation
    -> Executed flatpak uninstall -y com.discordapp.Discord ... [DONE]

[*] Phase 2: Deep Scanning Residual Artifacts...
[!] Found 5 leftover path(s) related to 'discord':
    TYPE     SIZE       PATH
    ---------------------------------------------------------------------
    CONFIG   4.2 MB     ~/.config/discord
    DATA     148.6 MB   ~/.local/share/discord
    CACHE    842.1 MB   ~/.cache/discord
    SANDBOX  1.10 GB    ~/.var/app/com.discordapp.Discord
    DESKTOP  1.2 KB     ~/.local/share/applications/discord.desktop
    ---------------------------------------------------------------------
    Total Reclaimable Space: 2.09 GB

[?] Reclaim 2.09 GB by safely purging these paths? [y/N/select]: y
[+] Creating safety rollback point in ~/.cache/retro-uninstaller/backups/discord-1796244612.tar.gz
[+] Purging artifacts...
    ✓ Removed ~/.config/discord
    ✓ Removed ~/.local/share/discord
    ✓ Removed ~/.cache/discord
    ✓ Removed ~/.var/app/com.discordapp.Discord
    ✓ Removed ~/.local/share/applications/discord.desktop

[★] Complete! Reclaimed 2.09 GB of disk space. System is clean.
```

---

## Key Features

- **Installed Apps & Orphan Residuals Default View:** Launching `retro-uninstaller` opens directly on the **Apps** tab sorted by total footprint so you can inspect or purge installed apps and orphans right away (`p` defaults to files-only removal; press `m` in the confirmation modal to also run the package manager and `k` to stop running processes first), or press `Tab` to jump into the disk explorer.
- **Interactive Disk Explorer:** Non-blocking background scan with live progress modal, largest-first default ordering, percentage/bar graphs, hardlink inode deduplication, and single-key navigation.
<img width="1213" height="297" alt="image" src="https://github.com/user-attachments/assets/2da81d7e-f41e-45ba-a033-8b029c82ece7" />

- **Multi-Backend Package Detection:** Integrates with `pacman` (`-Qi`, `-Qlq`, `-Qs`, `-Rsp` preview, `sudo pacman -Rns`), `apt`, `dnf`, `zypper`, `flatpak` (`uninstall --delete-data`), `snap`, `$PATH` executables (`which -a`), and standalone binaries/AppImages in `~/.local/bin`, `~/Applications`, `~/Downloads/*.AppImage`, `/opt`, and `/usr/local/bin`.
- **Six-Layer Deep Residual & Reference Cleanup:** Stops running processes (`pgrep` / `SIGTERM`), previews dependencies, removes `$XDG_CONFIG_HOME`, `<app>rc`, `$XDG_DATA_HOME`, `$XDG_CACHE_HOME` (including AUR `~/.cache/yay` / `~/.cache/paru/clone` and Fish completions), `$XDG_STATE_HOME`, `~/.var/app`, `~/snap`, `.desktop` launchers and `~/.config/autostart` entries, icons, `systemd` user units, audits `~/.config/mimeapps.list` and shell/Hyprland dotfile references, and runs a post-purge verification pass.
- **System Health Diagnostics (`scan`):** Detects orphaned app directories, broken launchers in `~/.local/share/applications` and `~/.config/autostart` (including uninstalled Flatpak launchers and quoted `Exec=` paths), dead symlinks, and package-manager orphan dependencies (`pacman -Qdtq`, `apt-get --dry-run autoremove`, `dnf repoquery --unneeded`).
- **Safety & Rollback Engine:** Locks critical OS roots (`/`, `/etc`, `/var`, `/usr`, `/home`, etc.), core `/etc` & `/var/lib/*` subtrees, and custom `[safelist].protected` entries while leaving `/home` containers unprotected by default, prevents accidental cache-trim or self-backup loops on `~/.cache/retro-uninstaller`, and creates `.tar.gz` rollback archives restorable via `retro-uninstaller restore <archive>`.

---

## Supported Distributions

| Family / Layer | Package Backend | Example Distributions | Scope |
| :--- | :--- | :--- | :--- |
| **Arch Linux** | `pacman` | Arch Linux, CachyOS, EndeavourOS, Manjaro, Garuda, Artix | Full uninstall (`pacman -Rns`), `-Rsp` preview & `Required By`, `-Qs` hints, `-Qdtq` orphans, `yay`/`paru` caches |
| **Debian / Ubuntu** | `apt-get`, `dpkg-query` | Debian, Ubuntu, Linux Mint, Pop!_OS, Kali, Zorin OS, MX Linux | Native uninstall (`apt-get remove -y`) and `--dry-run autoremove` orphan listing |
| **Fedora / Enterprise Linux** | `dnf`, `rpm` | Fedora, Nobara, RHEL, CentOS Stream, Rocky Linux, AlmaLinux | Native uninstall (`dnf remove -y`) and `dnf repoquery --unneeded` orphan listing |
| **SUSE** | `zypper`, `rpm` | openSUSE Tumbleweed, openSUSE Leap, SLES | Native uninstall (`zypper remove -y`) |
| **Universal Sandboxes** | `flatpak`, `snap` | Any Linux distro with Flatpak or Snap | `flatpak uninstall -y --delete-data` and `snap remove` |
| **Standalone & XDG** | Direct / `$PATH` | Any standard Linux distribution | `ncdu` TUI, `~/Downloads` & `~/Applications` AppImages, `$PATH` scripts, XDG/dotfile/autostart audit, `.tar.gz` backup/restore |

> **Other distributions (`apk`, `xbps`, `emerge`, `nix`, immutable spins):** Interactive TUI disk exploration, XDG residual cleanup, Flatpak/Snap removal, standalone binary/AppImage removal, and `.tar.gz` backups work out of the box; native OS-package uninstallation requires one of the backends above.

---

## Installation

### Prerequisites

- Linux (`x86_64` or `aarch64`)
- Rust `1.85+` and `cargo` (only needed when building from source or when no prebuilt release tarball matches)

### Build and Install with Cargo (Recommended if you have Rust)

```bash
cargo install --git https://github.com/NyrfHello/retro-uninstaller
```

Or from a local clone:

```bash
git clone https://github.com/NyrfHello/retro-uninstaller.git
cd retro-uninstaller
cargo install --path .
```

This installs the binary to `~/.cargo/bin/retro-uninstaller`. To uninstall later:

```bash
cargo uninstall retro-uninstaller
```

### Prebuilt Binary / Automated Install Script

Downloads the SHA-256 verified static Linux binary (`x86_64` / `aarch64`) from the latest GitHub Release (or builds from source if no release tarball matches). Installs to `/usr/local/bin` when run as root (or when writable), otherwise `~/.local/bin`:

```bash
curl -fsSL https://raw.githubusercontent.com/NyrfHello/retro-uninstaller/main/install.sh -o install.sh
less install.sh   # inspect before running
bash install.sh
```

* **Update:** Re-run `install.sh` outside a local git checkout.
* **Pin a version / force source build:** Set `RETRO_VERSION=v0.1.0` or `RETRO_INSTALL_MODE=source`.
* **Uninstall:** Delete the installed binary (and optionally `~/.config/retro-uninstaller` and `~/.cache/retro-uninstaller`):
  ```bash
  rm -f ~/.local/bin/retro-uninstaller   # or: sudo rm -f /usr/local/bin/retro-uninstaller
  ```

### Using Make

```bash
make build          # builds target/release/retro-uninstaller
sudo make install   # installs to /usr/local/bin/retro-uninstaller
make test           # runs unit + integration tests
make lint           # runs rustfmt --check and clippy -D warnings
```

---

## Quick Start

```bash
# Launch the interactive TUI (opens on the Installed Apps & Residuals list; press Tab for Files explorer)
retro-uninstaller

# Inspect a package or directory in TUI (or static ASCII with --ascii)
retro-uninstaller tree lutris
retro-uninstaller tree ~/.cache --ascii

# Preview what purging a package would remove without deleting anything
retro-uninstaller purge discord --dry-run --tree

# Uninstall a package and purge residuals with a rollback backup
retro-uninstaller purge discord --backup

# Scan for orphaned app folders, broken .desktop files, and dead symlinks
retro-uninstaller scan
retro-uninstaller scan --orphans

# Clean user application caches (retro-uninstaller backups are always preserved)
retro-uninstaller clean

# Restore files from a rollback archive
retro-uninstaller restore ~/.cache/retro-uninstaller/backups/discord-1796244612.tar.gz

```

---

## TUI Keybindings

### Navigation

| Key | Action |
| :--- | :--- |
| `Up` / `k`, `Down` / `j` | Move cursor up or down |
| `PgUp` / `Ctrl+u`, `PgDn` / `Ctrl+d` | Page up or down (10 rows) |
| `Home` / `^`, `End` / `G` | Jump to top or bottom |
| `Enter` / `Right` / `l` | Open directory or inspect app residuals |
| `Left` / `h` / `Backspace` / `Esc` / `<` | Go up to parent directory / app list |
| `~` | Jump to `$HOME` and scan |
| `f` / `/` | Open `[Find: ] [f]` live search (`Enter` locks, `Esc` clears) |
| `Tab` / `u` | Switch between **Apps** and **Files** (`ncdu` DiskTree) views |

### Sorting & Display

| Key | Action |
| :--- | :--- |
| `s` | Sort by size (default: descending; press again to flip) |
| `n` | Sort by name |
| `C` | Sort by descendant item count |
| `M` | Sort by modification time |
| `t` | Toggle grouping directories before files |
| `a` | Toggle disk usage (`blocks * 512`) vs. apparent size |
| `c` | Toggle item count column |
| `m` | Toggle modification time column |
| `g` | Cycle usage bar / percentage display |
| `e` | Toggle hidden dotfiles visibility |

### Actions & Safety

| Key | Action |
| :--- | :--- |
| `Space` | Mark or unmark item for batch deletion |
| `d` | Delete selected or marked items (safety-checked confirmation) |
| `T` | Trim cache directories under current view |
| `p` | Open app purge modal (`m` toggles pkg manager, `k` stops running processes, `b` toggles backup) |
| `z` | Open Settings menu (backups, theme, CLI prompt defaults, display toggles, auto-saves to `config.toml`) |
| `B` | Toggle automatic `.tar.gz` rollback backup before deletion |
| `r` | Rescan current directory or app list |
| `i` | Show metadata and safelist status modal |
| `b` | Spawn `$SHELL` in the current directory |
| `?` | Open keybinding help overlay |
| `Esc` / `q` / `Ctrl+c` | Abort scan (`Esc`), close modal, go up (`Esc`), or quit (`q`) |

---

## Command-Line Reference

```text
Usage: retro-uninstaller [OPTIONS] [COMMAND]

Commands:
  tui [target]      Launch interactive ncdu-style TUI (default if no command given)
  purge <pkg>       Uninstall software and purge lingering data, config, and cache
  tree <pkg|path>   Render an interactive DiskTree (TUI in TTY, ASCII with --ascii/--dry-run)
  scan              Scan system for orphaned residuals, broken launchers, and dead links
  clean [target]    Clean user application cache directories
  restore <file>    Restore purged files from a .tar.gz rollback archive
  version           Print version, platform, and detected package backends

Options:
  -d, --deep              Enable deep heuristic scanning (home dotfiles & custom_scan_dirs)
  -n, --dry-run           Simulate operations without modifying disk (CLI commands)
  -b, --backup            Create a .tar.gz rollback archive before deletion
      --no-backup         Skip automatic rollback backup creation
  -y, --yes               Skip confirmation prompts (CLI scripting mode)
  -t, --tree              Display DiskTree hierarchy before confirmation
  -v, --verbose           Show detailed scan logs and matched reasons
  -c, --color <COLOR>     Theme: 'retro-green', 'amber', 'cyber' ('cyan'), or 'plain'
      --config <CONFIG>   Path to custom config.toml
  -h, --help              Print help
  -V, --version           Print version

Command-Specific Flags:
  purge --skip-native     Skip system package manager removal and scan residuals only
  tree  --ascii           Force static ASCII output with text prompt instead of TUI
  scan  --orphans         Limit output to orphaned residuals and unused package dependencies
```

---

## Configuration

`retro-uninstaller` works out of the box without configuration. To customize defaults, create `$XDG_CONFIG_HOME/retro-uninstaller/config.toml` (typically `~/.config/retro-uninstaller/config.toml`):

```toml
[general]
theme = "retro-green"         # retro-green, amber, cyber (or cyan), plain
confirm_prompt = true         # prompt before CLI deletions
auto_backup = true            # create rollback archives before purge/TUI deletions

[paths]
custom_scan_dirs = [
    "~/.wine/drive_c/Program Files",
    "~/Applications",
]

[safelist]
protected = [
    "/etc/fstab",
    "/etc/passwd",
    # Paths under /home are unprotected by default; add personal or credential paths here to lock them:
    # "~/.ssh",
    # "~/.gnupg",
    # "~/Documents",
]
```

---

## Safety Model

Deletion and restoration paths are validated by `SafetyGuard` before any filesystem write or unlink:

- **Critical Root Lockout:** System roots (`/`, `/etc`, `/var`, `/opt`, `/usr`, `/usr/local`, `/home`, `/root`, `/tmp`) cannot be deleted directly.
- **Protected Subtrees:** Core OS directories (`/bin`, `/sbin`, `/boot`, `/dev`, `/lib*`, `/proc`, `/sys`, `/run`, `/usr/bin`, `/usr/sbin`, `/usr/lib*`), critical `/etc` entries (`fstab`, `passwd`, `shadow`, `group`, `gshadow`, `sudoers*`, `pam.d`, `ssh`, `systemd`, `pacman.*`, `apt`, `dnf`, `zypp`, `ssl`, `ca-certificates`, `ld.so.preload`, `cron.d`, `default`, `NetworkManager`), `/var/lib/{pacman,dpkg,apt,rpm,systemd,flatpak,snapd}`, and any user-configured `[safelist].protected` entries are blocked from deletion and restore overwrites. Everything inside `/home` (`$HOME`, `~/.config`, `~/.local`, `~/.cache`, `~/.var`, `~/snap`, dotfiles, user folders) is unprotected by default unless listed in `[safelist].protected`; note that because rollback archives live under `~/.cache/retro-uninstaller/backups`, deleting `~/.cache` itself also removes those stored backups.
- **Symlink & Traversal Protection:** Deletion uses `symlink_metadata` so unlinking a symlink never deletes its target directory, ancestor symlink escapes are resolved, `..` traversal and glob queries (`*`, `?`, `/`) are rejected, and `restore` verifies `.retro-manifest.json` and archive entries against Zip-Slip and intra-archive symlink traversal before writing (including in `--dry-run`).

See [SECURITY.md](SECURITY.md) for vulnerability reporting and supported versions.

---

## Roadmap

- [x] Multi-package-manager detection (`pacman`, `apt`, `dnf`, `zypper`, `flatpak`, `snap`, standalone)
- [x] Deep residual, orphan, `.desktop`, and `systemd` user-unit scanner
- [x] Interactive `ncdu`-style TUI (`ratatui`) with live scanning and keybindings
- [x] ASCII `DiskTree` visualizer and interactive CLI prompts
- [x] `.tar.gz` rollback backup and traversal-safe restore
- [ ] Docker and Podman dangling container/volume cleanup module
- [ ] Wine / Proton prefix residual auto-detection
- [ ] Community-maintained package cleanup definitions database
- [ ] Native packaging (AUR `PKGBUILD`, `.deb`, `.rpm`)

---

## Contributing

Contributions are welcome, especially new [`PackageManager`](src/pkgmanager.rs) backends (`xbps`, `apk`, `nix`), residual scanners, distro packaging (`PKGBUILD`, `.deb`, `.rpm`), and tests!

See [CONTRIBUTING.md](CONTRIBUTING.md) for the codebase guide and how to add & unit-test a backend without needing that distro installed. Before opening a pull request:

```bash
make lint
make test
```

Browse open [`good first issue`](https://github.com/NyrfHello/retro-uninstaller/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) tickets or open an issue at [NyrfHello/retro-uninstaller](https://github.com/NyrfHello/retro-uninstaller/issues).

---

## License

Distributed under the MIT License. See [LICENSE](LICENSE) for details, and [CHANGELOG.md](CHANGELOG.md) for release history.

Inspired by [ncdu](https://dev.yorhel.nl/ncdu) and [Revo Uninstaller](https://www.revouninstaller.com/).
