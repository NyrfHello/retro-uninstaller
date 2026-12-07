## Summary

Describe what this PR changes and why.

Related issue (if any): Closes #

## Verification

- [ ] `make lint` (`cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`) passes
- [ ] `make test` passes (and new behavior is covered by unit/integration tests in isolated temp dirs)
- [ ] Safety checks (`SafetyGuard`) and `--dry-run` behavior (no disk writes) are preserved
- [ ] `README.md` / `CONTRIBUTING.md` updated if CLI flags, keybindings, or extension points changed
