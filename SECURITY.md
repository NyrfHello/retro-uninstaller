# Security Policy

`retro-uninstaller` removes packages, deletes user-space residual files, and restores `.tar.gz` rollback archives. We treat path safety, symlink handling, archive validation, and command execution bugs as high-priority security issues.

## Supported Versions

| Version | Supported | Notes |
| :--- | :--- | :--- |
| `0.1.x` (`main` / latest `v0.1.x` release) | Yes | Actively patched for security and safety fixes |
| `alpha` / untagged snapshots | No | Please upgrade to `main` or the latest tagged release |

## Reporting a Vulnerability

**Please do not report security vulnerabilities in public GitHub issues, pull requests, or discussions.**

Report suspected vulnerabilities privately using GitHub Private Vulnerability Reporting:

- **Report privately:** <https://github.com/NyrfHello/retro-uninstaller/security/advisories/new>

When reporting, please include as much of the following as possible:

1. Version/commit (`retro-uninstaller version`) and Linux distribution.
2. Affected workflow or command (`tui`, `purge`, `tree`, `scan`, `clean`, `restore`, `install.sh`).
3. Minimal reproduction steps (prefer `--dry-run` or an isolated temporary directory rather than live system paths).
4. Expected vs. actual behavior and potential impact (e.g., deletion outside target scope, symlink escape, Zip-Slip on `restore`, or argument/command injection).

### Disclosure & Response Targets

- **Initial acknowledgment:** within 72 hours.
- **Triage & remediation plan:** within 7 days for confirmed issues.
- **Coordinated disclosure:** we aim to ship a patched release and advisory before public details are shared, and will credit reporters unless anonymity is requested.

## Built-In Safety Boundaries

The following controls are designed as security/safety boundaries and **are in scope** for vulnerability reports if bypassed:

- **Protected Roots & Subtrees (`src/safety.rs`):** `SafetyGuard` blocks direct deletion or restore overwrites against critical OS roots (`/`, `/etc`, `/var`, `/opt`, `/usr`, `/usr/local`, `/home`, `/root`, `/tmp`), core system trees (`/bin`, `/sbin`, `/boot`, `/dev`, `/lib*`, `/proc`, `/sys`, `/run`, `/usr/bin`, `/usr/sbin`, `/usr/lib*`), critical `/etc` and `/var/lib/*` state, and entries in `[safelist].protected`.
- **Query & Symlink Safety (`src/safety.rs`):** `SafetyGuard::validate_package_query` rejects empty targets, leading-dash flags (`-V`, `-rf`), `.`/`..`, path separators, null bytes, and glob characters; file removal inspects `symlink_metadata` so unlinking a symlink does not recurse into its target; `normalize_lexical` and `check_symlink_target` resolve rooted and over-escaped relative symlink targets against both protected roots and subtrees (failing closed if a target cannot be normalized).
- **Archive & Restore Validation (`src/backup.rs`):** `restore` bounds `.retro-manifest.json` size (`10 MiB`), validates archive entries and symlink targets via `SafetyGuard::check_restorable` and `check_symlink_target` before extraction (including in `--dry-run`), blocks silent overwrites via `RestoreConflictPolicy::ErrorOnCollision` and `detect_restore_collisions`, and prevents self-backup/self-deletion loops on `~/.cache/retro-uninstaller`.
- **FreeDesktop Trash Guardrails (`src/trash.rs`):** `check_trashable` enforces `SafetyGuard::check_deletable` and blocks moving `$XDG_DATA_HOME/Trash` or `~/.cache/retro-uninstaller/backups` into Trash; cross-device (`EXDEV`) moves preserve symlinks without following external targets, and `restore_trash_item` validates destination paths with `SafetyGuard::check_restorable` without overwriting existing files.
- **Release Checksum Verification (`install.sh`):** Prebuilt release tarballs downloaded by `install.sh` are verified against `SHA256SUMS.txt` before binary installation.

## Out of Scope / User Responsibilities

- **Unprotected `$HOME` Paths by Default:** Files and directories under `$HOME` (`~/.config`, `~/.local`, `~/.cache`, `~/.var`, `~/snap`, dotfiles, user folders) are intentionally deletable unless explicitly listed under `[safelist].protected` in `config.toml`. Always preview unfamiliar targets with `--dry-run` first.
- **Native Package Manager Behavior:** When invoked without `--skip-native` (or with native removal toggled on in TUI), `retro-uninstaller` delegates package removal to the host package manager (`pacman`, `apt-get`, `dnf`, `zypper`, `flatpak`, `snap`), which may invoke `sudo` per distro convention.
- **Local User-Privilege Operations:** Running as the current user grants access to user-owned files, `pgrep`/`SIGTERM` process termination, and spawning `$SHELL` (`b` in TUI). Running `retro-uninstaller` as `root` expands blast radius accordingly and should be avoided except when strictly needed.
