## What and why

<!-- What this change does and the problem it solves. Link the issue it closes, e.g. "Closes #12". -->

## How it was verified

<!-- Tests added or updated, and anything you checked by hand. -->

## Checklist

- [ ] The PR title is a Conventional Commit subject (`feat:`, `fix:`, `docs:`, ...): squash merge uses it as the commit subject, and `feat`/`fix`/`perf`/`refactor` cut a release.
- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` and `cargo deny check` pass locally.
- [ ] `CHANGELOG.md` has a line under `Unreleased`, and docs under `docs/` (and `README.md`, if user-facing) are updated.
- [ ] Nothing here lets the agent bypass the consent prompts, the tool policy or the supervised merge path.
- [ ] No secrets, API keys or machine-specific paths are included.
