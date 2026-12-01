# RaptorCode Roadmap

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

RaptorCode is an open-source, Rust-native multi-agent coding terminal that runs AI coding agents in isolated git worktrees with developer supervision. It is local-first: the developer runs it on their own machine and supplies their own model API key.

For the detailed, per-release history see [`CHANGELOG.md`](CHANGELOG.md). This file tracks the current state and forward direction only.

## Current status

The last tagged release is v0.6.5 (2026-08-17, published under the earlier
proprietary license). Everything since — the move to `MIT OR Apache-2.0`, the
DeepSeek V4.1 Flash support and the harness work below — is on `main` and in
the `Unreleased` section of the changelog. The release pipeline will cut the
next version from `main` once its release token is configured. Linux, macOS, and Windows are all blocking CI gates.

Shipped and stable (see the changelog for specifics):

- `raptor` / `raptorcode` CLI: `init`, `doctor`, `chat`, `run`, `task`, `swarm`, `review`, `diff`, `test`, `merge`, `agent`, `provider`, `tui`.
- The interactive agentic REPL with per-session file-system consent, and `raptor run` for headless runs in scripts and CI.
- Ten agent tools: `read_file` (with line ranges), `edit_file` (exact-match replacement), `write_file`, `search_files` (`.gitignore`-aware regex), `find_files` (globs), `update_plan`, `list_directory`, `create_directory`, `change_directory`, and `run_command` (exit codes, head-and-tail output, per-call timeouts).
- Project instructions from `RAPTOR.md`, `AGENTS.md` or `CLAUDE.md`.
- The **live multi-agent swarm**: four specialist agents (frontend, backend, test, security), each in its own git worktree, driven behind a ratatui dashboard.
- DeepSeek provider execution: `deepseek-v4-pro` (default) and `deepseek-flash` (V4.1 Flash), thinking mode with tool calls, a 128K output budget, finish-reason handling, layered retries, and a context guard sized to the 1M-token window.
- Crash-safe atomic local state under `.raptor/`; conservative argv-based git; supervised merge preflight/execution.
- Security posture: deny-by-default tool policy, network-egress confirmation, symlink-safe write boundary, and a hardened shell deny-list backstop (see [`docs/security.md`](docs/security.md)).
- Automated versioning and multi-platform release CD; `cargo fmt` / `clippy -D warnings` / `cargo test` / `cargo audit` / `cargo deny` CI gates.

## Product posture

- **Local-trust, no hosting.** The agent runs on the developer's own machine under explicit consent, with the developer's own API key. OS-level isolation (namespaces/seccomp/landlock in the `raptor-sandbox` crate) is intentionally **out of scope** at this posture; the userspace tool policy is a proportionate backstop.
- **DeepSeek-first.** DeepSeek V4 Pro is the default model and DeepSeek V4.1 Flash is fully supported.

## Forward direction (candidates, not commitments)

Near-term engineering (good places to contribute):

- Resume a swarm run whose agents reached the step limit, from their saved histories, instead of starting over.
- An opt-in to carry uncommitted changes into the swarm's role worktrees (today the run summary only notes how many changed files the agents could not see).
- Per-role model choice for the swarm (for example Flash for the test agent).
- A session cost estimate from DeepSeek's published peak and off-peak prices.
- DeepSeek's strict tool-call mode (beta) as an opt-in.
- Ctrl+C that interrupts the current agent turn (and its running command) without quitting the REPL.
- Packaging: Homebrew, AUR, Nix, Scoop, winget.
- Continue hardening the tool policy backstops and keep the cross-platform test suite green as features land.

Exploratory (optional):

- **Additional providers** — accept keys for Anthropic, OpenAI, Google Gemini, and Grok/xAI. The `Provider` trait and `ProviderCatalog` already scaffold this; the work is implementing the trait per provider, removing the hard-coded DeepSeek gates, and parameterizing the DeepSeek-specific assumptions (reasoning-content echo, the context-window constant).
- Persisted/restorable agent sessions.

## Non-goals

- Full terminal-emulator replacement.
- Hosted / multi-tenant execution.
- Enterprise policy engine, plugin marketplace, or team control plane (not before the above lands).

## Release process

Versioning and releases are automated: functional (`feat`/`fix`/`perf`/`refactor`) pushes to `main` cut a semver bump, tag, and multi-platform GitHub release. Never hand-roll versions or tags. See `scripts/release.sh` and the `auto-release.yml` / `release.yml` workflows.
