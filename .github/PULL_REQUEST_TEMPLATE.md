## What and why

<!-- What this change does and the problem it solves. Link the issue it closes, e.g. "Closes #12". -->

## How it was verified

<!-- Tests added or updated, and anything you checked by hand. -->

## Checklist

- [ ] The subject follows conventional commits (`feat:`, `fix:`, `docs:`, ...); `feat`/`fix`/`perf`/`refactor` subjects cut a release once merged.
- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked` pass locally.
- [ ] `CHANGELOG.md` has a line under `Unreleased`, and docs under `docs/` (and `README.md`, if user-facing) are updated.
- [ ] Nothing here lets the agent bypass the consent prompts, the tool policy or the supervised merge path.
- [ ] No secrets, API keys or machine-specific paths are included.
