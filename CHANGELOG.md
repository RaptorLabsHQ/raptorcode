# Changelog

Date: 2026-05-19
Author: Bob Vasic
Company: RaptorLabs.dev

All notable RaptorCode changes will be documented in this file.

## Unreleased

### Documentation

- The README links the documentation site, raptorcode.dev/docs: guides, the
  CLI reference and troubleshooting (2026-12-02).
- README opens with a recording of a real `raptor swarm run`; questions, ideas
  and show-and-tell go to GitHub Discussions (`SUPPORT.md`, issue-form links)
  (2026-12-02).

### Fixed

- **The download-mirror sync runs again.** v1.2.0's credential check in
  `release.yml` had a shell quoting error, so its R2 sync job failed before
  uploading anything (the account id was never printed); the v1.2.0 mirror
  update was done by hand (2026-12-02).

### Security

- `Cargo.lock` moves `pin-project-lite` from 0.2.17, which was yanked from
  crates.io, to 0.2.19; the nightly dependency check passes again
  (2026-12-03).

## v1.2.0 - 2026-12-02

### Changed

- **The version line moves to 1.x.** v1.2.0 ships the same agent as v0.7.0
  plus the documentation and release-automation updates below. The step from
  0.7.0 to 1.2.0 is a numbering decision, not a breaking change (2026-12-02).
- **Release logs keep the Cloudflare account id private.** The download-mirror
  job took the account id from a repository variable, which GitHub prints
  unmasked in the public run log. It now reads an optional
  `CLOUDFLARE_ACCOUNT_ID` secret or looks the id up with the API token, and
  masks it before any command runs (2026-12-02).

### Documentation

- README and SECURITY.md point to the GitHub releases, with checksum and
  build-provenance verification; `docs/releases.md` documents the release
  pull request path that cut v0.7.0 (2026-12-02).
- `docs/releases.md` records that the automatic release cut is configured: the
  next functional commit on `main` is released without a pull request, and the
  release pull request is the fallback when the token is missing or expired
  (2026-12-02).

## v0.7.0 - 2026-12-02

### Added

- **DeepSeek V4.1 Flash support under its current API name.** The model
  catalog offers `deepseek-v4-pro` (DeepSeek-V4-Pro-0813, still the default)
  and `deepseek-flash` (DeepSeek-V4.1-Flash-1017). Retired names
  (`deepseek-v4-flash`, `deepseek-v4-flash-vision-exp`, `deepseek-chat`,
  `deepseek-reasoner`) are mapped to `deepseek-flash` before a request is sent
  (2026-12-01).
- **One model choice for every command.** `RAPTOR_MODEL` selects the model;
  otherwise `/model` saves the REPL choice to `~/.raptor/model`, and the REPL,
  `raptor chat`, `raptor run`, `raptor swarm run` and the planning commands all
  use it. The startup banner shows the model the session will actually use
  (2026-12-01).
- **`raptor run "<task>"`: headless, fully autonomous runs for scripts and
  CI.** The single-agent loop runs without a terminal UI: progress goes to
  stderr, the final answer to stdout, and the exit status reports success.
  Actions the REPL would ask about are declined unless `--yes` approves them;
  `--model` and `--effort low|high|max` override the defaults (2026-12-01).
- **Agent tools for precise, cheap edits and fast navigation.**
  `edit_file` replaces an exact, unique string (or every occurrence with
  `replace_all`), including LF edits to CRLF files; `read_file` takes `offset`
  and `limit` and numbers the lines it returns; `search_files` is a
  `.gitignore`-aware regex search; `find_files` matches file globs;
  `update_plan` records a checklist the REPL and the swarm dashboard show as
  progress (2026-12-01).
- **Project instructions.** The first of `RAPTOR.md`, `AGENTS.md` or
  `CLAUDE.md` found in the working directory or the checkout root is added to
  the agent's system prompt (capped at 24 KB), for the REPL agent, swarm
  workers and `raptor run` (2026-12-01).
- **`low` reasoning effort.** `/effort` cycles low → high → max and keeps the
  conversation (2026-12-01).
- **`.raptor/` stays out of git on its own.** Creating a task or swarm lists
  `/.raptor/` in the repository's `.git/info/exclude` (local to the clone; no
  tracked file changes), so worktrees and metadata never show up in
  `git status` or `git add -A` (2026-12-01).
- **Community files**: `CODE_OF_CONDUCT.md` (Contributor Covenant 2.1),
  `SUPPORT.md`, `.github/CODEOWNERS`, issue forms that warn against pasting
  API keys, a pull request template, and a vulnerability scope in
  `SECURITY.md` (2026-12-01).

### Changed

- **Agent prompts teach the tools and verification.** The REPL and swarm
  prompts tell the model to explore with the search tools, change existing
  files with `edit_file`, read exit codes, re-run failing builds and tests
  until they pass, and leave git history alone unless asked; they also name
  the platform and shell (2026-12-01).
- **`run_command` output the model can act on.** Output is capped at 30 KB
  instead of 4 KB and keeps both its start and its end; a failing command
  ends with `[exit code N]`; `timeout_secs` (up to 900) raises the 120 s limit
  for slow builds; a stopped command still returns what it printed (2026-12-01).
- **Requests set `max_tokens` to 128K.** The API defaults (8K without
  thinking, 64K at `high` effort) could cut a large file write off mid-call
  (2026-12-01).
- **A balance or key failure stops the whole swarm**: when one agent hits HTTP
  402 or 401/403, the others stop instead of each running into it; steps
  DeepSeek interrupts are announced before they are resent (2026-12-01).
- **Planning and proposal prompts are scoped to the user's task** instead of
  RaptorCode's own early "Phase 2" non-goals, and the dashboard drops its
  "v0.1" label (2026-12-01).
- **Swarm workers stream their requests**, so a long max-effort step is no
  longer bound by a 10-minute whole-response wait; non-streamed generations
  may now take up to an hour (2026-12-01).
- **Retries with more patience.** 429 and 503 get 5 attempts, other server
  and transport errors 3, with 1–60 s jittered backoff and `Retry-After`
  honoured up to 120 s; on top of that the agent loop resends a step that
  failed transiently up to 5 more times over about two minutes, shown in the
  REPL and on the dashboard, instead of ending the run (2026-12-01).
- **Context budget matches the real window.** The guard uses DeepSeek's
  1,048,576-token window, warns at 720K, compacts at 786,432 (75%), counts tool
  output the last usage report has not seen yet, and keeps the original task
  (or swarm mission) through compaction (2026-12-01).
- **New keys are checked with the free balance endpoint** instead of a paid
  completion; a valid key on an empty account is saved with a top-up hint
  (2026-12-01).
- The REPL shows a spinner while the model reasons in streaming mode, so long
  max-effort steps no longer look frozen (2026-12-01).
- **The swarm summary says when your uncommitted changes were not visible.**
  Role worktrees start from the last commit; the run summary now notes how
  many changed files in the checkout the agents could not see (2026-12-01).
- `docs/deepseek-api.md` rewritten against DeepSeek's 2026-12-01
  documentation: models, request settings, finish reasons, errors and
  retries, context budget, key handling, and features deliberately not used
  (2026-12-01).

- **README opens with the ASCII banner in colour.** The TUI's block-letter
  RAPTOR CODE art is drawn cell-for-cell as `assets/banner-ascii.svg` —
  RAPTOR in crimson, CODE in red, on black — followed by status badges, quick links, an
  at-a-glance feature grid and a diagram of how a swarm run flows into review,
  diff and test (2026-10-31).
- **CodeQL moved to GitHub's default code-scanning setup.** The advanced
  `codeql.yml` workflow is removed: on the public repository GitHub runs CodeQL
  (Rust and Actions) through default setup on pushes, pull requests and a
  weekly schedule, and an advanced workflow cannot upload results while default
  setup is enabled (2026-10-31).
- **RaptorCode is open source again.** Relicensed under `MIT OR Apache-2.0`
  (© 2026 Bob Vasic; `LICENSE-MIT` and `LICENSE-APACHE` replace the proprietary
  EULA) and development moved to https://github.com/RaptorLabsHQ/raptorcode.
  README, contributor docs, security policy, packaging metadata, the cargo-deny
  license policy and `FUNDING.yml` (GitHub Sponsors) were updated to match
  (2026-10-31).
- **Prompt IP layers removed.** System prompts are plain constants in
  `raptor-cli::prompts`: the confidentiality directive and canary token, the
  `prompt_guard` output redaction (including the streaming redactor) and the
  compile-time XOR obfuscation are gone, and the stale v0.1 wording in the
  swarm planning and proposal prompts was dropped. Model output is rendered
  unmodified (2026-10-31).
- **Release pipeline reads its download-mirror settings from repository
  variables.** `release.yml` skips the mirror sync when they are unset;
  `auto-release.yml` skips the release cut when no `RELEASE_TOKEN` secret is
  configured instead of pushing a half-release with the built-in token
  (2026-10-31).

- **One shared agent loop.** The interactive REPL and the live-swarm workers
  run the same `agent_loop` (policy check before every tool execution, tool
  results fed back, context-budget compaction, 100-step limit); only the
  terminal/dashboard adapters differ. Covered by nine scripted-provider tests
  (2026-10-02).
- **Provider trait completed.** `Provider` carries the streaming, agent-step,
  and model-listing operations the product runs on; catalog entries no longer
  pretend to be executors. The CLI holds `&dyn Provider` (2026-10-02).
- **Typed lifecycle.** Swarm and task statuses and agent message roles are
  enums (`SwarmStatus`, `TaskStatus`, `AgentMessageRole`); unknown persisted
  statuses are rejected at read time; the never-written `completed` task
  status is gone (2026-10-02).
- **Shared validators.** Identifier rules and the key/value escape codec live
  once in `raptor-core` instead of six copies across four crates; `raptor-store`
  is split into one module per store; `CliError` converts lower-layer errors
  through `From` impls instead of 79 hand-written closures; `raptor-cli`
  modules use explicit imports and an explicit public API (2026-10-02).

### Security

- **Every `git push` asks first.** The tool policy confirmed only force
  pushes; a plain push now needs the developer's approval too (declined in
  `raptor run` unless `--yes`), matching SECURITY.md's promise of consent for
  pushes. Git's actual subcommand is matched, so `git -C dir push` counts and
  `git log --grep push` does not; a `+refspec` counts as a force push
  (2026-12-01).
- Updated `url` from 2.5.8 to 2.5.9 (RUSTSEC-2026-0592, stack overflow in
  `Url::origin()` on nested `blob:` URLs) with `form_urlencoded` 1.2.3,
  `quinn-udp` from 0.5.15 to 0.5.16 (RUSTSEC-2026-0538; lock file only, never
  compiled) and `rustix` from 1.1.5 to 1.1.6 (RUSTSEC-2026-0486, yanked).
  The nightly `ci` and `security` runs, red since 2026-11-22, pass again
  (2026-12-01).
- Updated `rustls` from 0.23.45 to 0.23.46 (RUSTSEC-2026-0346 to -0349),
  `rustls-webpki` from 0.103.15 to 0.103.16 (RUSTSEC-2026-0382),
  `webpki-roots` from 1.0.9 to 1.0.11 (RUSTSEC-2026-0381), `quinn-proto`
  from 0.11.16 to 0.11.19 (RUSTSEC-2026-0338 to -0342; present in the lock
  file only, never compiled) and `tokio` from 1.52.3 to 1.54.1
  (RUSTSEC-2026-0386, unsound `AsyncFd` constructors). `cargo deny check`
  and `cargo audit` are clean again (2026-10-31).
- **Tool policy: wrapper options, program paths, and `NAME=value` prefixes
  no longer confuse the shell check.** Each wrapper skips its own options
  (and their values) before the inner command is read, programs are matched
  by basename, leading assignments are dropped, `su -c` counts as
  privileged, a shell fed from stdin asks for confirmation, wrapper nesting
  is bounded at 16, and quoted redirect / `dd of=` targets are unquoted
  before the device check. `setsid`, `stdbuf`, `ionice`, `chrt`, `taskset`,
  `unshare`, `flock`, and `busybox` are recognized as wrappers. Comment and
  shebang lines, `bash --version`, and `command -v` stay allowed
  (2026-10-02).
- **Credentials file is tightened before the key is written.** The mode (or
  Windows ACL) is applied on the open handle before `write_all`, so
  rewriting an existing looser file never exposes the new key (2026-10-02).
- **Tool policy: shell wrappers can no longer hide a denied command.**
  `bash -c "rm -rf /"`, `sh -lc '...'`, `nohup`, `timeout`, `env`, `eval`,
  and `exec` were judged by their harmless first token and allowed. The
  policy now evaluates the wrapped command (including `;`/`&&` inside the
  quoted string) and strips unmatched quotes from split words
  (2026-10-02).
- **Credentials file is owner-only from creation.** `~/.raptor/.credentials`
  is opened with mode `0600` instead of written and chmodded afterwards,
  closing a umask-dependent window where the API key was world-readable; an
  existing looser file is tightened (2026-10-02).
- Updated `rustls` from 0.23.43 to 0.23.45 and `rustls-webpki` from 0.103.13
  to 0.103.15 to resolve RUSTSEC-2026-0285 (2026-09-26).

### Fixed

- **`scripts/package-deb.sh` installed the deleted proprietary `LICENSE`
  file** and aborted, which broke the documented `.deb` build and every
  automated release. It now installs `LICENSE-MIT`, `LICENSE-APACHE` and a
  DEP-5 `copyright` file, and CI builds the package on every pull request
  (2026-12-01).
- **The live swarm summary pointed at `raptor merge`**, which only handles
  single-task worktrees; it now says to commit in the role worktree and merge
  its `raptor/<task>/<role>` branch with git (2026-12-01).
- **`continue` after the REPL's step limit no longer fails with HTTP 400.**
  The pause added an assistant message without `reasoning_content`, which
  DeepSeek rejects in thinking mode with tools; nothing is appended now
  (2026-12-01).
- **Finish reasons are honoured.** An answer cut off by the output limit is
  continued, a tool call whose arguments were cut off is not run,
  `insufficient_system_resource`/`aborted` steps are resent instead of being
  taken as final answers, and a `content_filter` stop is flagged (2026-12-01).
- **HTTP 402 explains itself**: an empty DeepSeek balance is reported with the
  top-up link instead of a bare status code (2026-12-01).
- **Errors DeepSeek returns inside an HTTP 200 body or stream chunk** are
  reported (and retried) instead of surfacing as parse failures (2026-12-01).
- `raptor chat` and the swarm planning commands found the API key only in
  `DEEPSEEK_API_KEY`; they now also use the key saved by the REPL, like every
  other command (2026-12-01).
- An unknown tool name from the model is answered with the list of real
  tools, and a streamed tool call without a name no longer fails the whole
  step (2026-12-01).
- Tool-only assistant turns are sent with `"content": null`, as the API
  schema requires, and streamed tool calls without an id get a unique one
  (2026-12-01).
- **`read_file` reads regular files only.** Directories, FIFOs, and device
  files are refused up front instead of being read whole; at most the cap
  is read, binary content is refused, and the cap cuts cleanly through a
  multi-byte character (2026-10-02).
- **`run_command` returns when the shell exits** even if a backgrounded
  child keeps the output pipe open: after a 2-second grace the captured
  output is returned with a note instead of waiting for the execution limit
  (2026-10-02).
- **Compaction with a window made only of tool results** now walks back to
  the assistant turn that issued them instead of keeping the whole history
  (2026-10-02).
- `raptor task cleanup` no longer names the removed `completed` status in
  its error message.
- The startup banner and `raptor tui` reported "DeepSeek API key: missing"
  when the key was saved in `~/.raptor/.credentials` rather than exported as
  `DEEPSEEK_API_KEY`; both now resolve the key the same way the REPL does
  (2026-10-02).
- The post-swarm summary printed each agent's markdown answer with its raw
  newlines, breaking the indented per-agent layout; summaries are now
  flattened to one line (2026-10-02).
- **`run_command` no longer reports a false 120-second timeout on verbose
  commands.** stdout/stderr were not read until the child exited, so any
  output beyond the 64 KiB kernel pipe buffer (a `cargo build`, an
  `npm install`) blocked the child forever. Both pipes are now drained
  concurrently, and stdin is closed so a prompting command fails fast
  instead of hanging (2026-10-02).
- **Agent-history compaction can no longer wedge a session.** When no user
  turn fell inside the retained window, compaction could open the retained
  history on an orphaned `tool` message, which the API rejects on every
  later request. The retained tail now always opens on a user or assistant
  turn (2026-10-02).
- `read_file` tool output is capped at 200,000 bytes with an explicit
  truncation marker so one large file cannot flood the context window.
- The model's narration before a tool call ("Creating the file now…") is
  kept in history and shown in non-streaming agent mode instead of being
  dropped.
- `/api` → "Show current API Key" masked the key by byte offset, a latent
  panic on multi-byte input, and still leaked twelve key characters into
  scrollback. It now reports only whether a key is configured and where it
  is saved, never any part of the key, which also resolves CodeQL's
  cleartext-logging alert (2026-10-02).
- Interactive menus end on an input read error instead of spinning in raw
  mode.

### Dependencies

- Restored ratatui's `layout-cache` feature, which the 0.30 bump's
  `default-features = false` had silently dropped (2026-10-02).
- ratatui 0.26 → 0.30 and crossterm 0.27 → 0.29 (terminal UI unchanged);
  removes the unmaintained `paste` advisory ignore and two duplicate crate
  versions. Workspace `rust-version` raised to 1.88, now built in CI
  (2026-10-02).

### CI

- A `package (deb)` job builds the Debian package and checks that the
  binaries, both license texts and the copyright file are inside it, so a
  packaging regression fails the pull request instead of the next release
  (2026-12-01).
- The release workflow packs `LICENSE-MIT`, `LICENSE-APACHE` and
  `THIRD-PARTY-NOTICES.md` into the macOS and Windows archives; the release
  commit and tag are pushed with `RELEASE_TOKEN` only in the final step, with
  no token persisted in the checkout while the tests and build scripts run
  (2026-12-01).
- The `msrv` job sets `RUSTUP_TOOLCHAIN=1.88` so `rust-toolchain.toml`
  (1.95.0) no longer overrides the toolchain under test; the
  `rust-version = "1.88"` claim is now genuinely checked (2026-10-02).
- `--locked` on every CI cargo invocation, an `msrv` job, and every GitHub
  Action pinned to a verified commit SHA (closes the eleven
  `actions/unpinned-tag` code-scanning alerts) (2026-10-02).

## v0.6.5 - 2026-08-17

### Fixed

- The REPL recovers from a rejected API key, at startup and mid-session, by
  offering to re-enter it with the conversation kept, instead of exiting.

## v0.6.4 - 2026-08-17

### Fixed

- Long input stays inside the prompt box: the REPL prompt is a raw-mode line
  editor with horizontal scrolling instead of echoed cooked-mode input.

## v0.6.3 - 2026-08-16

### Fixed

- **Windows: the full task/swarm/merge/cleanup suite passes.** Simplifying the
  repository root in v0.6.2 exposed a second layer of Windows-only failures
  because paths were normalized inconsistently across crates. The
  `simplify_path` helper now lives in `raptor-core` and is applied wherever a
  canonicalized path is shared, compared, or persisted, so the whole workspace
  agrees on one path shape. Test repositories also disable `core.autocrlf` so
  committed content round-trips byte-for-byte instead of gaining `\r\n` on
  checkout. No production behavior change beyond v0.6.2; Unix is unaffected.

## v0.6.2 - 2026-08-16

### Fixed

- **Windows: `git worktree add` no longer fails on canonicalized paths.**
  `Path::canonicalize` returns an extended-length `\\?\` verbatim path on
  Windows, and RaptorCode handed that straight to the `git` CLI, which rewrote
  it to `//?/C:/...` and rejected it with `Invalid argument`. That broke
  worktree creation and therefore every task, swarm, merge, review, diff, and
  test path on Windows. The repository root is now simplified to its ordinary
  (`C:\...`) form before any git invocation; Unix and non-verbatim paths are
  unaffected.

## v0.6.1 - 2026-08-16

### Security

- **Deny-by-default tool policy.** Interactive and swarm tool dispatch now
  refuses any tool without an explicit policy arm instead of allowing unknown
  tools through. Read-only and navigation tools (`read_file`, `list_directory`,
  `change_directory`) are explicitly permitted; anything else — including a tool
  added to `build_agent_tools` before its policy is written — is denied rather
  than executed unpoliced.
- **Network egress confirmation.** `run_command` segments that invoke a network
  tool (`curl`, `wget`, `nc`/`ncat`/`netcat`, `telnet`, `ssh`, `scp`, `sftp`,
  `rsync`, `ftp`) now require explicit developer confirmation, raising the bar on
  the read-a-secret-then-exfiltrate channel. This is a backstop consistent with
  the existing deny-list, not network isolation — an interpreter one-liner can
  still open a socket. Real network confinement remains future `raptor-sandbox`
  work.
- Removed two session-transcript dumps accidentally committed at the repository
  root that contained verbatim internal security notes, and added ignore rules
  so date-stamped transcripts are not tracked again.

## v0.6.0 - 2026-08-05

### Added

- **Resilient DeepSeek transport.** Transient failures (HTTP 429, 5xx, and
  connection errors) are now retried with bounded exponential backoff that
  honors a `Retry-After` header, so one rate-limited or slow step no longer
  fails an entire swarm mission. Request timeouts were split into a 15-second
  connect timeout plus a generous 600-second ceiling (previously a single
  60-second cap that cut off legitimate reasoning-mode turns).
- **Crash-safe local state.** Task, swarm, agent, and config files are written
  atomically (temp file → fsync → rename) so a crash can never leave a torn or
  empty file that wedges an id. Listing now skips an unreadable file instead of
  failing the whole listing.
- **Enforced panic-free convention.** A `[workspace.lints]` entry denies
  `unwrap()` in production code (tests are exempted via `clippy.toml`), a pinned
  `rust-toolchain.toml` makes builds reproducible, and a `cargo audit` CI job
  scans dependencies for security advisories.
- Crate-level `//!` documentation for all nine workspace crates.

### Changed

- The permission-policy display now states it is the declared default for stored
  agent records, distinct from a live session's workspace-scoped enforcement, so
  it can no longer be read as claiming the running agent denies all writes/shell.

### Fixed

- **Robust swarm teardown.** Every worker is always joined and the final status
  is always persisted, so a worker panic or dashboard error can no longer leak
  running threads or leave a mission wedged at `running`.
- **Deny-list hardening (backstop).** Shell commands are split on newlines and
  surrounding quotes are stripped before analysis, so `echo x⏎rm -rf /` and
  `rm -rf "/"` are no longer allowed. The write boundary canonicalizes paths
  through symlinks, closing a workspace escape via a symlinked directory.
- Shell-tool output is truncated on a UTF-8 character boundary instead of with
  `String::truncate`, which panics when a multi-byte character (common in
  cargo/npm logs) straddles the limit.
- A streaming response cut off before completion now returns an error instead of
  being recorded as a complete assistant turn.

### Security

- Updated `reqwest` (0.11 → 0.12), which pulls a patched `rustls-webpki` and
  resolves three TLS advisories the new `cargo audit` gate surfaced: two
  certificate name-constraint bypasses and a reachable panic in
  certificate-revocation-list parsing. No source changes were required — the
  blocking + JSON + rustls usage is unchanged.

## v0.5.0 - 2026-08-05

### Added

- **Continuous integration workflow (`.github/workflows/ci.yml`).** Every push
  and pull request now runs `cargo fmt --check`, `cargo clippy -D warnings`,
  and the full `cargo test --workspace` suite on native Linux, macOS, and
  Windows runners. Previously the only automated gate was the release script's
  test run, and Windows/macOS code paths were exercised only at release time.
  Dependabot now files weekly grouped updates for cargo and GitHub Actions
  dependencies.

- **Swarm dashboard panel focus is now visible.** Keys `1`-`4` already
  toggled a focused agent, but no renderer consumed the state. The focused
  specialist's panel now leads with a crimson `▸` marker and tints the role
  name red. The live dashboard palette also moved into the shared
  `raptor-tui::theme` module (rendered values unchanged), and the two
  identical wide/stacked startup-banner wrappers were collapsed into the
  single premium renderer they both called.

### Fixed

- **Non-streamed chat responses now surface `reasoning_content`.** The
  buffered chat-completions parser dropped the thinking-mode reasoning text
  that the streaming and agent paths already preserved; it is now parsed into
  `CompletionResponse.reasoning_content`.
- **Endpoint overrides now cover the models and balance calls.** The `/models`
  and `/user/balance` URLs were hardcoded even when the chat endpoint was
  overridden (tests, proxies); they are now derived from the configured
  endpoint's base when it follows the official `.../chat/completions` shape.
  The unused `parse_deepseek_stream_chunk` helper (superseded by the shared
  SSE reader) was removed.
- **`raptor task cleanup` now prunes the git worktree registration.** Cleanup
  previously deleted only the worktree directory, leaving a stale prunable
  entry under `.git/worktrees` that git kept listing and that blocked re-adding
  a worktree at the same path. `execute_task_worktree_cleanup` now runs
  `git worktree prune` in the repository root after deleting the directory.
  Branch retention, metadata retention, and remote behavior are unchanged.

## v0.4.0 - 2026-06-28

### Changed

- **Split `lib.rs` into focused modules: `repl`, `render`, and `task_commands`.**
  The crate root previously mixed CLI parsing/dispatch, the interactive terminal,
  the task/swarm command handlers, and all presentation. Those concerns now live
  in dedicated sibling modules — `repl` (the interactive read-eval-print loop,
  agent loop, spinner, prompt input, credential storage), `render` (all `render_*`
  result formatters and shared number/path/diff helpers), and `task_commands`
  (the `raptor task`/`raptor swarm`/review/diff/merge handlers). `lib.rs` is now a
  thin root (~940 lines of production code) holding the CLI types, `parse_args`,
  the `run` dispatch, and module wiring. Handlers are re-exported (`pub use`) so
  dispatch and tests call them unqualified; no behavior change.
- **Extracted the task & swarm command layer into `task_commands.rs`.** The
  `raptor task`/`raptor swarm`/review/diff/test/merge command handlers and their
  `render_*` presentation helpers (~1.5k lines) moved out of `lib.rs` into a
  dedicated module, shrinking `lib.rs` from ~7.0k to ~5.5k lines (-22%). Generic
  display utilities stay in `lib.rs`, shared via `pub(crate)`. The handlers are
  re-exported (`pub use task_commands::*`) so dispatch and tests keep calling
  them unqualified. No behavior change.
- **De-duplicated the DeepSeek SSE streaming readers.** The chat and agent
  streaming response readers each carried their own copy of the Server-Sent
  Events framing loop (line iteration, blank/`:`-comment skipping, `data:`
  stripping, `[DONE]` termination). That framing now lives in one
  `for_each_sse_data_line` helper that both readers share, and the chat reader's
  per-chunk assembly moved into a tested `apply_deepseek_chat_stream_data`
  mirroring the agent path. New unit test covers chat-stream content/reasoning/
  model/usage accumulation, which previously had no direct coverage. No behavior
  change.
- **Extracted interactive slash-command handling into `slash_command.rs`.** The
  REPL's `/swarm`, `/exit`, `/help`, `/clear`, `/thinking`, `/effort`, `/stream`,
  `/json`, `/balance`, `/api`, and `/model` commands moved out of the ~7.2k-line
  `lib.rs` REPL loop into a dedicated module: a pure `parse()` classifier (now
  unit-tested for case sensitivity, the `/swarm` word boundary, and aliases) plus
  a `dispatch()` that runs each handler against a borrowed `SlashSession`. The
  main loop now just constructs the session and acts on the returned
  `ReplControl`. Behavior is unchanged.

### Added

- **Live swarm dashboard footer quote now rotates during the run.** Previously a
  single quote was chosen once and frozen for the whole run; the dashboard now
  cycles through the embedded quote pool every 8 seconds. The orchestrator passes
  the full pool (rotated to a pseudo-random start), and `raptor-tui` advances it
  on a timer inside the render loop, keeping the crate free of the quote asset.

### Changed

- **Windows hardening for the credentials file and command timeout.** The saved
  DeepSeek API key now gets a `0600`-equivalent ACL on Windows: after writing
  `~/.raptor/.credentials`, `icacls /inheritance:r /grant:r <user>:F` strips
  inherited ACEs and grants full control to the current user only (hard-fails
  like the Unix `chmod`, so a key is never left readable by other principals).
  The credentials directory now also resolves on Windows via `%USERPROFILE%`
  (falling back from `$HOME`), which previously left the path unresolved. The
  `run_command` 120-second timeout now terminates the whole process tree on
  Windows with `taskkill /T /F /PID` (mirroring the Unix process-group kill)
  instead of `child.kill()`, which only killed `cmd.exe` and orphaned any
  child dev servers it spawned.

## v0.3.0 - 2026-06-25

### Changed

- **Relicensed to proprietary, closed-source.** RaptorCode is no longer open
  source. `LICENSE` is now the RaptorLabs Proprietary EULA (reverse engineering,
  decompilation, redistribution, and derivative works prohibited; trade-secret
  and confidentiality protection asserted over source and system prompts).
  `Cargo.toml` and the AppStream metainfo carry a proprietary license id, and
  `publish = false` is set workspace-wide. Releases up to and including v0.2.0
  remain validly `MIT OR Apache-2.0` for their recipients; the proprietary terms
  apply to all releases after v0.2.0.
- Reframed README and all docs from open-source to proprietary, closed-source,
  binary-distribution framing. Official distribution is signed binaries for
  Linux, macOS, and Windows from https://raptorlabs.dev; source builds are
  restricted to authorized RaptorLabs developers.

### Added

- `THIRD-PARTY-NOTICES.md` documenting attribution obligations for the bundled
  permissive open-source dependencies and how to regenerate the full manifest.
- Release-profile hardening in `Cargo.toml` (`strip = "symbols"`, `lto = true`,
  `codegen-units = 1`) to raise reverse-engineering cost; panic strategy left as
  `unwind` to preserve live-swarm thread isolation.
- `docs/security.md` Closed-Source Intellectual Property Protection section
  documenting the legal and technical IP controls and their honest limits.
- Rotating saved quotes on a reserved line beneath the input box while the
  developer types and submits a prompt, for interactivity. Rendered as a single
  atomic frame write so it never displaces typed input.
- Cross-platform support for the agent `run_command` tool: the host shell is now
  selected per platform (`sh -c` on Unix/macOS, `cmd /C` on Windows), making the
  tool functional on Windows. Closes the last Windows runtime port gap.

### Changed

- Interactive status no longer names the model provider: the streaming line reads
  "Streaming agent response..." and per-step token telemetry is shown as a
  friendly "Context: N tokens · X% cached" line instead of raw
  prompt/completion/cache-hit/cache-miss counts. Prefix-cache "misses" are simply
  the new tokens added each turn, not failures.

## v0.2.0 - 2026-06-16

### Added

- Interactive `raptor` REPL with chat and consent-gated agentic mode: DeepSeek streaming, thinking mode, reasoning effort, JSON mode, model selection, balance, usage telemetry, context compaction, and six local tools with a 120-second shell timeout.
- Interactive tool policy hooks: workspace-scoped file writes with a per-session override prompt, a hard deny-list for catastrophic shell commands, and confirm-on-prompt handling for gray-zone commands.
- Ultrathink session defaults: thinking mode enabled and maximum reasoning effort from session start in chat and agentic mode.
- Live swarm TUI dashboard with four specialist panels, live status one-liners, an activity feed, aggregated token usage, and policy confirmation modals.
- Live swarm orchestrator: `raptor swarm run "mission"` and interactive `/swarm <mission>` spawn four live specialist agents (frontend, backend, test, security) in parallel isolated worktrees with worktree-scoped tool policy; outcomes are recorded in swarm metadata and all changes are left uncommitted for review.
- Prompt IP defense layers: anti-disclosure confidentiality directives with an embedded canary token in every system prompt, a canary and verbatim-fragment leak guard that redacts system-prompt leakage from chat, agent, swarm artifact, and swarm summary output (including streamed responses), and compile-time XOR obfuscation of prompt strings at rest in the binary.
- Automated versioned release pipeline (`scripts/release.sh`): derives the next semantic version from Conventional Commit history since the last tag, synchronizes that version across `Cargo.toml`, the AppStream metainfo, `CHANGELOG.md`, and `README.md`, builds the Debian installer, then commits, tags `vX.Y.Z`, pushes, and publishes the GitHub Release with the `.deb` attached. This makes the package version impossible to drift from the source.

### Safety Notes

- Live swarm agents and interactive agentic mode execute model-requested tools only after explicit developer consent and under the interactive tool policy; the planning and proposal swarm paths remain non-executing.
- Prompt obfuscation and output redaction raise extraction cost but are not cryptographic protection. (Both layers were removed when RaptorCode became open source.)

## v0.1.0 - 2026-05-21

v0.1.0 is the first open-source MVP release for RaptorCode.

### Added

- Rust workspace with the `raptor` CLI binary.
- Premium Raptor Labs / Raptor Code startup screen.
- Simple read-only Ratatui dashboard through `raptor tui`.
- Safe `raptor init` project configuration creation.
- `raptor doctor` local diagnostics.
- DeepSeek-first `raptor chat` command using `DEEPSEEK_API_KEY`.
- `raptor provider list` metadata inspection.
- Local agent metadata commands: `agent list`, `agent show`, `agent create`, and `agent policy`.
- Single-task worktree foundation through `raptor task`.
- Task metadata inspection, abandonment, and safe cleanup.
- Multi-role swarm worktree creation through `raptor swarm`.
- DeepSeek planning artifacts written as `RAPTOR_PLAN.md` per swarm role.
- Supervised implementation proposal generation through `raptor swarm implement`.
- Proposal artifacts written as `RAPTOR_IMPLEMENTATION_PROPOSAL.md`.
- Role-aware `raptor review` and `raptor diff`.
- Supervised `raptor test` execution inside validated task or role worktrees.
- Merge dry-run and explicit supervised local merge execution.

### Safety Notes

- DeepSeek is the only implemented execution provider in v0.1.
- API keys are read only from `DEEPSEEK_API_KEY`.
- API keys are not printed, stored, committed, or read from `.env` files.
- Model output is treated as untrusted text.
- Model output is not executed.
- Patches are not applied automatically.
- Source files are not automatically modified by model output.
- Work happens inside validated local git worktrees.
- The TUI dashboard is read-only and performs no model calls or file writes.
- Policy enforcement hooks are not implemented in v0.1.

### Known Limitations

- v0.1 is a local-first supervised MVP, not a full terminal emulator replacement.
- No OpenAI, OpenRouter, Gemini, Ollama, or LM Studio execution providers are implemented.
- No MCP, plugin system, cloud sync, desktop UI, team features, or marketplace exists.
- No enterprise policy engine or compliance certification exists.
- Persisted agent sessions and permission policy modeling are early local foundations and are frozen until after v0.1.
- DeepSeek-dependent commands require a configured `DEEPSEEK_API_KEY`.
- Implementation proposals are generated for developer review; they are not automatically applied.
