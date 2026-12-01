# Development

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

How to build, test and run RaptorCode from source, and where things live in
the workspace. The contribution rules (pull requests, commit subjects, code
standards) are in [`CONTRIBUTING.md`](../CONTRIBUTING.md); the design is in
[`architecture.md`](architecture.md) and [`security.md`](security.md).

## Prerequisites

- Git. The test suite creates temporary repositories and worktrees, so `git`
  must be on `PATH`.
- Rust 1.88 or newer with Cargo. 1.88 is the minimum supported version
  (`rust-version` in `Cargo.toml`); the `msrv` CI job checks the workspace with
  it. The repository pins 1.95.0, with `rustfmt` and `clippy`, in
  `rust-toolchain.toml`, which rustup picks up automatically.
- Optional: `cargo-deny` and `cargo-audit` for the supply-chain checks, and
  `dpkg-deb` (Debian or Ubuntu) to build the `.deb` with
  `scripts/package-deb.sh`.

## Build And Run

```bash
git clone https://github.com/RaptorLabsHQ/raptorcode.git
cd raptorcode
cargo build --workspace
cargo run -p raptor-cli --bin raptor -- --help
```

The Cargo package is `raptor-cli`. It builds two identical binaries, `raptor`
and `raptorcode`. To install your build:

```bash
cargo install --path crates/raptor-cli --force --locked
```

## Checks

Run what CI runs before you open a pull request (the same list as
`CONTRIBUTING.md`):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check      # cargo install cargo-deny
cargo audit           # cargo install cargo-audit
```

CI (`.github/workflows/ci.yml`) also runs the tests on Linux, macOS and
Windows (all three must pass), checks the release profile and the 1.88
toolchain, and builds the `.deb` and checks its contents. `cargo deny check`
runs in `security.yml` when a manifest or `deny.toml` changes, and nightly.

The workspace Clippy lints deny `unwrap()` in production code; tests may use
`unwrap()` and `expect()` (see `clippy.toml`).

## Tests

The tests need no DeepSeek API key and no network access. The CLI tests run
commands against a fake DeepSeek provider, and the agent-loop tests against a
scripted one, inside temporary git repositories. Under test, commands never
build a provider from the key saved in `~/.raptor/.credentials`, and model
selection ignores `RAPTOR_MODEL` and the saved `/model` choice, so your own
setup does not change the results.

## Running Against DeepSeek

Live runs need a DeepSeek API key (https://platform.deepseek.com/api_keys) and
spend tokens on your account. RaptorCode reads `DEEPSEEK_API_KEY`, else the key
saved by `raptor` in `~/.raptor/.credentials`. The REPL asks for a key on
first run, checks it with DeepSeek's free balance endpoint and saves it there
with owner-only permissions.

`raptor chat` only sends a message and prints the answer, so it is safe to try
from the checkout:

```bash
export DEEPSEEK_API_KEY=...     # or run `raptor` once and paste the key
cargo run -p raptor-cli --bin raptor -- chat "Explain the crate layout of this workspace"
```

The agent paths edit files and run commands: the REPL after consent and
`raptor run` work in the directory they start in, and in a git repository the
REPL starts the four-agent swarm there. Try changes to the agent in a scratch
repository, not in your RaptorCode checkout:

```bash
cargo install --path crates/raptor-cli --force --locked
cd /path/to/scratch-repo
raptor                                   # REPL
raptor run "Add a README with build instructions"   # headless
```

Settings read from the environment:

| Variable | Effect |
|---|---|
| `DEEPSEEK_API_KEY` | The API key; used instead of the saved key. |
| `RAPTOR_MODEL` | Model for every command (`deepseek-v4-pro` or `deepseek-flash`); overrides the `/model` choice saved in `~/.raptor/model`. |
| `CI=true` | Plain output; `raptor` prints its startup line instead of opening the REPL, `raptor tui` prints a snapshot, and `raptor swarm run` refuses to start. |
| `NO_COLOR`, `FORCE_COLOR` | Turn colour off, or force a colour depth. |
| `RAPTORCODE_NO_EMOJI` | Use ASCII icons on the startup screen (same as `--no-emoji`). |

Model choice, request settings, retries and the context budget are described
in [`deepseek-api.md`](deepseek-api.md).

## Repository Layout

```text
crates/      the workspace crates (below)
docs/        user and contributor documentation
packaging/   AppStream metadata installed by the .deb
scripts/     release.sh and package-deb.sh
templates/   swarm role templates, compiled into the binary
assets/      banner and icon artwork, and the quotes the REPL and the swarm
             dashboard show while agents work
```

## Crate Map

| Crate | What it holds |
|---|---|
| `raptor-cli` | The `raptor` and `raptorcode` binaries: argument parsing, every command, the REPL, the live swarm, the agent loop, the agent tools and the tool policy. |
| `raptor-providers` | The `Provider` trait, provider and model ids, request and response types, the DeepSeek client, and the built-in provider catalog (DeepSeek, plus metadata-only entries for other providers). |
| `raptor-store` | Local state under `.raptor/`: task, swarm and agent-session metadata in a small TOML subset with atomic writes, and the `raptor.toml` config. |
| `raptor-git` | Git through structured arguments: repository detection, task and swarm worktrees, review and diff inspection, merge preflight and execution, worktree cleanup, and the `.git/info/exclude` entry for `.raptor/`. |
| `raptor-tools` | Test-command detection, validation and execution for `raptor test`, and the tool version checks `raptor doctor` prints. |
| `raptor-tui` | The startup screen, the read-only `raptor tui` dashboard and the live swarm dashboard (ratatui and crossterm). |
| `raptor-core` | Shared types: task ids, `TaskStatus` and `SwarmStatus`, swarm roles, metadata structs, identifier validators and the key/value codec. |
| `raptor-agent` | The swarm role templates and planning prompt used by `raptor swarm`, and the persisted agent-session and permission-policy model behind `raptor agent`. That model is frozen: nothing executes it, and the policy the agents actually run under is `raptor-cli`'s tool policy. |
| `raptor-sandbox` | Empty and reserved for OS-level isolation. No crate depends on it. |

Inside `crates/raptor-cli/src`:

| Module | Responsibility |
|---|---|
| `lib.rs` | Argument parsing, command dispatch, model selection, `raptor chat`. |
| `repl.rs` | The interactive REPL: key onboarding and storage, the consent prompt, and routing each request to the live swarm or a single agent. |
| `slash_command.rs` | The REPL's slash commands. |
| `headless.rs` | `raptor run`. |
| `swarm_orchestrator.rs` | The live swarm: role worktrees, one worker thread per role, dashboard events, swarm metadata. |
| `agent_loop.rs` | The policy-gated tool loop shared by the REPL, the swarm workers and `raptor run`. |
| `agent_tools.rs` | Tool definitions and execution. |
| `tool_policy.rs` | The policy evaluated before every tool call. |
| `prompts.rs` | Every system prompt, and the project-instructions section. |
| `context_budget.rs` | Context-size warnings and history compaction. |
| `task_commands.rs` | `raptor task`, swarm planning and proposals, review, diff, test, merge and cleanup. |
| `render.rs` | Output formatting and `raptor doctor`. |
| `tests.rs` | CLI tests. |

## Dependencies

The dependency list is kept short: `reqwest` (blocking client, rustls) with
`serde` and `serde_json` for the DeepSeek API, `ratatui` and `crossterm` for
the terminal UI, and `regex`, `ignore` and `globset` for the `search_files` and
`find_files` tools. The code is synchronous: provider requests use the
blocking client, and the live swarm runs each agent on its own thread.

A new dependency needs a clear reason, a permissive license that
`cargo deny check` accepts, and an entry in `THIRD-PARTY-NOTICES.md` (see
`CONTRIBUTING.md`).
