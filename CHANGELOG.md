# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-07

### Added
- Interactive live search/filter (`f` / `/`) across Apps and Files views in the TUI.
- Metadata and reverse-reference modal (`i`) showing package owners and dotfile/systemd/desktop references.
- GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `rustfmt`, `clippy`, and `cargo test`.
- Contributor documentation (`CONTRIBUTING.md`), security policy (`SECURITY.md`), code of conduct (`CODE_OF_CONDUCT.md`), issue templates, PR template, and Dependabot configuration.
- `crates.io` package metadata (`homepage`, `readme`, `keywords`, `categories`) in `Cargo.toml`.

### Changed
- Polished TUI help overlay, selection highlighting, and `Esc` navigation handling.
- Updated `README.md` with automated prebuilt install first, `--dry-run` quick start, alternative comparison table, and `x86_64`/`aarch64` install guidance.

## [0.1.0-alpha] - 2026-12-05

### Added
- Interactive `ratatui` TUI with **Installed Apps & Orphan Residuals** view (default) and `ncdu`-style **Files** `DiskTree` explorer (`Tab`).
- Multi-backend package discovery and removal: `pacman`, `apt`, `dnf`, `zypper`, `flatpak`, `snap`, and standalone binaries/AppImages.
- Six-layer deep residual and reference scanning across XDG dirs, `<app>rc`, AUR caches, Flatpak/Snap sandboxes, `.desktop`/autostart entries, `systemd` user units, `mimeapps.list`, and shell/Hyprland dotfiles.
- CLI subcommands: `tui`, `purge`, `tree`, `scan`, `clean`, `restore`, and `version`.
- `SafetyGuard` path lockouts, symlink-safe deletion, and traversal-safe `.tar.gz` rollback backup/restore.
- Static musl release workflow (`x86_64` and `aarch64`) and SHA-256 verifying `install.sh`.
