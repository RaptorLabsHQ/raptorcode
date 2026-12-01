# Architecture

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

RaptorCode is a local Rust command-line program. It runs coding agents on the
developer's machine against the DeepSeek API, with the developer's own key,
and keeps swarm work in git worktrees until the developer reviews and merges
it. There is no server component.

This document describes how the pieces fit together. The crate and module map
is in [`development.md`](development.md), the security controls in
[`security.md`](security.md), the user-facing workflows in
[`task-workflow.md`](task-workflow.md), and the DeepSeek integration in
[`deepseek-api.md`](deepseek-api.md).

## Principles

- The developer stays in control. Agents execute tools only after consent
  (the REPL's file-system prompt, or running `raptor run` or
  `raptor swarm run`), gray-zone actions ask for confirmation, and merging a
  task worktree needs a typed confirmation.
- Every tool call goes through one policy, in one agent loop that every path
  running an agent shares.
- Swarm agents work in isolated git worktrees; their changes stay uncommitted
  until the developer keeps them.
- Model output, repository content and stored metadata are untrusted input.
- A Cargo workspace of small crates with one-way dependencies; no services.

## Workspace Layers

- `raptor-core`, `raptor-tools` and `raptor-tui` depend on no other workspace
  crate.
- `raptor-agent`, `raptor-git` and `raptor-providers` depend on `raptor-core`.
- `raptor-store` depends on `raptor-core` and `raptor-agent`.
- `raptor-cli` depends on all of the above.
- Nothing depends on `raptor-sandbox`.

`raptor-cli` sits on top and owns everything that runs: argument parsing, the
commands, the REPL, the live swarm, the agent loop, the tools and the tool
policy. The crates below it own one concern each: provider I/O
(`raptor-providers`), local state (`raptor-store`), git (`raptor-git`), test
commands (`raptor-tools`), terminal UI (`raptor-tui`), swarm role templates
and the frozen agent-session model (`raptor-agent`), and shared types and
validators (`raptor-core`). `raptor-sandbox` is an empty placeholder.

## Execution Paths

### Interactive REPL (`raptor`)

With no arguments, in an interactive terminal and without `CI=true`, `raptor`
shows the startup screen and opens the REPL (`repl.rs`):

1. It finds the DeepSeek key (`DEEPSEEK_API_KEY`, else
   `~/.raptor/.credentials`). A found key is checked with a free model
   listing; a rejected one can be replaced on the spot. Without a key it asks
   for one, checks it with the free balance endpoint and saves it.
2. It asks once per session for file-system consent. If the developer
   declines, the session is chat-only: plain completions, no tools, no swarm.
3. After consent, each request typed in a git repository launches the live
   four-agent swarm (below) with the request as the mission. Outside a git
   repository, or when the swarm cannot start (for example because a run for
   the same mission text already exists), a single agent answers in the
   current directory through the shared agent loop, keeping its conversation
   across requests.

Slash commands (`slash_command.rs`) change the session: `/help` (`?`),
`/swarm <mission>`, `/model` (saved to `~/.raptor/model`), `/effort` (cycles
low, high, max), `/thinking`, `/stream`, `/json`, `/balance`, `/api`,
`/clear`, `/exit` (`/quit`).

### Live Swarm (`raptor swarm run`, `/swarm`, the REPL default)

`swarm_orchestrator.rs` runs one mission with four specialists:

1. The task id is derived from the mission text (a slug plus a stable hash).
   The run is refused if task or swarm metadata already exists for that id.
2. `raptor-git` creates the branches `raptor/<task-id>/<role>` and the
   worktrees `.raptor/worktrees/<task-id>/<role>` for `frontend-agent`,
   `backend-agent`, `test-agent` and `security-agent`. The worktrees start
   from the last commit; the run summary says how many uncommitted files in
   the checkout the agents could not see.
3. Swarm metadata is written to `.raptor/swarms/<task-id>.toml` with the
   status `live_implementation_running`.
4. One worker thread per role starts, 300 ms apart. Each has its own DeepSeek
   client, a tool policy rooted at its canonicalized worktree, its own context
   budget, a system prompt made of the role prompt and the project
   instructions, and the mission as its first message.
5. Workers send events (status lines, steps, files written, token usage,
   confirmations, results) over an `mpsc` channel to the ratatui dashboard
   (`raptor-tui::swarm_dashboard`), which runs on the calling thread. A
   confirmation travels with a reply channel and appears as a modal; `q` or
   `Esc` denies pending confirmations and asks every worker to stop at its
   next step or tool call. A rejected key or an exhausted balance on one
   worker stops the others.
6. When all workers are done, each role's outcome
   (`live_implementation_completed`, `live_implementation_aborted` or
   `live_implementation_failed`) and the overall status are written to the
   swarm metadata, and a summary lists each role's files, steps, worktree and
   final message.

Changes stay uncommitted in the role worktrees. The developer inspects them
with `raptor review`, `raptor diff` and `raptor test`, commits what they keep
inside a role worktree, and merges that role's branch with git.

### Headless Runs (`raptor run`)

`headless.rs` runs the single-agent loop without a terminal UI, in the current
directory, with a tool policy rooted there. Confirmations are answered
automatically: declined by default, approved with `--yes`. Progress goes to
stderr and the final answer to stdout; a run that stops at the step limit or
fails exits non-zero. `--model` and `--effort` override the configured model
and the default `max` effort.

### Planning, Proposals And Chat

`raptor swarm "description"` creates the same four role branches and
worktrees, then asks DeepSeek once per role for a plan and writes it to
`RAPTOR_PLAN.md` in that worktree. `raptor swarm implement <task-id> <role>`
sends one role's plan back and writes the answer to
`RAPTOR_IMPLEMENTATION_PROPOSAL.md`. `raptor chat "message"` sends a fixed
system prompt and the message and prints the answer. These paths send plain
completion requests without tools and never execute model output.

### Single-Task Worktrees And Inspection

`raptor task`, `raptor review`, `raptor diff`, `raptor test`, `raptor merge`,
`raptor task abandon` and `raptor task cleanup` involve no model. They create,
inspect, test, merge and remove worktrees through `raptor-git` and
`raptor-tools`, with metadata in `raptor-store`. `raptor tui` renders a
read-only dashboard from the stored task and swarm metadata.

## The Agent Loop

`agent_loop.rs` is the only place a model's tool calls are executed. Each
step:

1. Sends the history and the tool definitions to the provider, streamed or
   not. A step that fails for a transient reason (network, rate limit,
   overload, a dropped stream) is sent again after a pause, up to 5 times;
   nothing from a failed attempt enters the history.
2. Returns when the model answers with text. An answer cut off by the output
   limit is continued (up to 3 times in a row).
3. Otherwise handles each tool call in order: an unknown tool name or
   arguments cut off by the output limit are reported back without running
   anything; every other call is evaluated by `ToolPolicy` and is allowed,
   denied, or put to the developer as a confirmation; allowed calls run in
   `agent_tools.rs`; every result goes back to the model as a `tool` message.
4. Applies the context budget (`context_budget.rs`), which warns and then
   compacts the history while keeping the system prompt and the first user
   message (the task or mission).

The loop stops after 100 steps (`MAX_STEPS`). Callers differ only in an
`AgentLoopUi` implementation: `ReplAgentUi` prints to the terminal and asks
on stdin, `SwarmAgentUi` sends dashboard events and waits on a reply channel
(and supports cancellation), and `HeadlessUi` logs to stderr and answers
confirmations from the `--yes` flag. The loop takes `&dyn Provider`, so the
tests drive it with a scripted provider.

## Tools, Policy And Prompts

The ten tools (`read_file`, `edit_file`, `write_file`, `search_files`,
`find_files`, `update_plan`, `list_directory`, `create_directory`,
`change_directory`, `run_command`) are defined and executed in
`agent_tools.rs`. `tool_policy.rs` evaluates every call first: deny by
default, a write boundary for the file-writing tools, and a shell policy for
`run_command`. The details and limits are in [`security.md`](security.md).

`prompts.rs` holds every system prompt as a plain constant. Callers add only
context: a platform line, the working directory (REPL and `raptor run`) and
the project instructions; the task or mission is sent as the first user
message. The project instructions are the first of `RAPTOR.md`, `AGENTS.md`
or `CLAUDE.md` found in the agent's working directory or else in the
enclosing checkout root, capped at 24,000 bytes. Earlier proprietary
releases obfuscated the prompts and passed output through a redactor; both
were removed when RaptorCode became open source on 2026-10-31.

## Provider Boundary

`raptor-providers` defines the `Provider` trait (`complete`,
`complete_streaming`, `complete_agent_step`, `complete_agent_step_streaming`,
`list_models`) and implements it for DeepSeek over its HTTPS API. The built-in
catalog lists DeepSeek first; its other entries are metadata for
`raptor provider list` and do not execute. Provider and model ids are
validated before use. Every command builds its client from the same key
lookup: `DEEPSEEK_API_KEY`, else the key saved by `raptor` in
`~/.raptor/.credentials`. Adding a provider means implementing `Provider` and
lifting the DeepSeek-specific checks and assumptions in `raptor-cli` (see
[`ROADMAP.md`](../ROADMAP.md)).

## Local State

```text
<repository>/.raptor/
  tasks/<task-id>.toml          single-task metadata
  swarms/<task-id>.toml         swarm metadata, one entry per role
  agents/<agent-id>.toml        records written by `raptor agent create`
  worktrees/<task-id>/          a single-task worktree
  worktrees/<task-id>/<role>/   a swarm role worktree
<repository>/raptor.toml        written by `raptor init` at the repository root;
                                provider enablement only, never keys
~/.raptor/.credentials          the saved DeepSeek key (owner-only)
~/.raptor/model                 the model chosen with /model
```

`raptor-store` writes metadata atomically (temporary file, sync, rename) and
rejects unknown statuses when reading: task statuses are `planned`, `merged`,
`merge_conflict` and `abandoned`; swarm statuses cover planning, proposals and
live runs. Creating a task or swarm also adds `/.raptor/` to the repository's
`.git/info/exclude` when no entry exists, so this state stays out of
`git status` and `git add -A` without changing any tracked file.

## Git Boundary

`raptor-git` runs git with structured arguments, never through a shell. It
validates task ids, branch names and stored worktree paths against the
expected locations before any git command or file operation. Merges run
`git merge --no-edit` from the main checkout after preflight checks, and
cleanup deletes a validated task worktree with filesystem calls and then runs
`git worktree prune`.

## Boundaries To Keep

- `raptor-cli` owns commands and terminal orchestration; pure decisions
  (policy, context budget, slash-command parsing) stay in small modules with
  their own tests.
- Provider request and response handling stays in `raptor-providers`,
  persisted state in `raptor-store`, git in `raptor-git`, test-command
  validation in `raptor-tools`, rendering in `raptor-tui`.
- Tool calls execute only through `agent_loop` and `ToolPolicy`.
- New dependencies need a clear reason; see [`development.md`](development.md).

## Open Question

Open question: wire up or remove the frozen raptor-agent session model and the
empty raptor-sandbox crate.
