# Contributing to `smfl`

Thanks for checking out `smfl`! Pull requests of any size (new package backends, residual scanners, packaging scripts, bug fixes, tests, or documentation improvements) are very welcome.

## Development Setup

Requirements: Linux (`x86_64` or `aarch64`) and Rust `1.88+` (matching `rust-toolchain.toml`).

```bash
git clone https://github.com/NyrfHello/smfl-linux.git
cd smfl-linux

make test   # run unit + integration tests
make lint   # run cargo fmt --check and cargo clippy --all-targets -- -D warnings
make build  # build target/release/smfl
```

## Project Layout

| Path | Purpose |
| :--- | :--- |
| `src/pkgmanager.rs`, `src/pkgmanager/` | `PackageManager` trait, mockable `CommandRunner`, and distro/sandbox backends (`pacman`, `apt`, `dnf`, `zypper`, `flatpak`, `snap`, `standalone`) |
| `src/scanner.rs`, `src/scanner/` | Residual and health scanners (`xdg`, `sandbox`, `system`, `desktop`, `systemd`, `references`, `reverse`) |
| `src/safety.rs`, `src/safety/` | `SafetyGuard` path validation, root/subtree lockouts, symlink-safe deletion, and atomic/canonical fs helpers |
| `src/backup.rs`, `src/backup/` | `.tar.gz` rollback archive creation, listing/pruning (`backups`), and Zip-Slip-safe restoration |
| `src/trash.rs`, `src/trash/` | FreeDesktop Trash 1.0 backend (`move_to_trash`, `list_trash`, `restore_trash_item`, delete/empty) |
| `src/disktree.rs`, `src/disktree/` | Disk usage tree builder, cache rules, size formatting, and ASCII tree renderer |
| `src/commands/` | CLI subcommands (`tui`, `purge`, `tree`, `scan`, `clean`, `restore`, `backups`, `version`) |
| `src/ui/tui.rs`, `src/ui/tui/` | Interactive `ratatui` TUI (`model/`, `render/`, `actions/`, `scanner_bg/` for background scanning) |
| `tests/cli.rs`, `tests/purge.rs` | End-to-end integration tests with isolated temp `$HOME` fixtures |

## Adding a Package Manager Backend

You **do not** need to run a target distribution to implement or test a new backend (`xbps`, `apk`, `nix`, `emerge`, etc.):

1. Create `src/pkgmanager/<name>.rs` and implement `PackageManager` (`src/pkgmanager.rs`); see `src/pkgmanager/zypper.rs` for a compact ~55-line example.
2. All external process checks and executions go through `&dyn CommandRunner`, so your backend stays unit-testable with a mock `CommandRunner`.
3. Register the module and add it to `all_managers()` in `src/pkgmanager.rs`.
4. Add unit tests covering `is_available`, `find_package`, `list_installed_names`, `list_orphans` (if supported), `installed_size_bytes` (where exposed), and `uninstall` (including `dry_run = true`).

## Adding a Residual Scanner

1. Add or extend a module under `src/scanner/` and wire it into `scan_package_residuals()` / `scan_package_residuals_with_index()` (or `scan_system_health()`) in `src/scanner.rs`.
2. Push discovered paths through `ScanCollector::push(...)` with the matching `ArtifactCategory` and a clear reason string. `ScanCollector` handles deduplication and enforces `SafetyGuard::check_deletable`.
3. Never delete or modify files directly inside scanners or `--dry-run` paths.
4. Add targeted tests in `src/scanner/tests/` (unit tests) or `tests/purge.rs` using `tempfile::TempDir`.

## Pull Request Checklist

- [ ] Changes respect `SafetyGuard` and preserve `--dry-run` behavior (no disk mutations).
- [ ] New behavior includes unit or integration tests in isolated temp directories.
- [ ] `make lint` and `make test` pass cleanly.
- [ ] Commits have clear, descriptive messages (and `README.md` is updated if CLI flags or keybindings changed).

Not sure where to start? Look for open issues labeled `good first issue` or `help wanted` on GitHub.
