# Security Design

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

How RaptorCode limits what its agents can do, and where those limits end. To
report a vulnerability, follow [`SECURITY.md`](../SECURITY.md).

## Threat Model

RaptorCode is local-trust software. It runs on the developer's machine, as the
developer's user, with the developer's own DeepSeek key; nothing is hosted. It
assumes a model can be wrong or manipulated, for example by prompt injection
in repository content, which remains an unsolved problem across the industry.
The controls therefore keep the developer in charge of what agents execute and
of what reaches their branches.

The controls address:

- destructive, privileged or network commands proposed by a model;
- file writes outside the agent's workspace, including through `..` and
  symlinks;
- path traversal through task ids, roles and stored metadata;
- shell injection through RaptorCode's own git and test commands;
- exposure of the DeepSeek key in prompts, logs, terminal output or repository
  files;
- agent output reaching a branch without review.

They do not provide OS-level isolation (namespaces, seccomp, landlock), and
they do not stop a determined attacker who has shell access the developer has
approved. The tool policy is a backstop, not a sandbox.

## Where Agents Execute Tools

| Path | Model-requested tools | Consent |
|---|---|---|
| `raptor` REPL after consent (the live swarm in a git repository, otherwise a single agent), `/swarm` | Executed through the tool policy | The per-session file-system prompt |
| `raptor swarm run "mission"` | Executed through the tool policy | Running the command in an interactive terminal; confirmations on the dashboard |
| `raptor run "task"` | Executed through the tool policy | Running the command; gray-zone actions only with `--yes` |
| `raptor` REPL without consent (chat-only), `raptor chat` | None | Not needed |
| `raptor swarm "description"`, `raptor swarm implement` | None; output is written to Markdown files | Not needed |
| `raptor task`, `review`, `diff`, `test`, `merge`, `tui`, `agent`, `provider`, `doctor`, `init` | No model involved | `merge --execute` and `task cleanup` need a typed phrase |

## Consent

- **REPL.** After the key check, `raptor` asks once per session: "Allow
  RaptorCode to execute shell commands and modify files?" The prompt says
  this grants access to the full file system as the user, which is exactly
  what it does. Declining leaves a chat-only session: no tools and no swarm.
- **`raptor swarm run`.** Running the command is the consent. It refuses to
  start without an interactive terminal or when `CI=true`, because its
  confirmations need the dashboard.
- **`raptor run`.** Running the command is the consent. Nobody is there to
  answer confirmations, so they are declined unless `--yes` is given (see
  [Headless Runs](#headless-runs-raptor-run)).

## Tool Policy

`raptor-cli::tool_policy` evaluates every tool call before it runs, in the one
agent loop shared by the REPL, the swarm workers and `raptor run`. A decision
is allow, deny (reported to the model as a policy error) or confirm (put to the
developer; a refusal is reported to the model, which then has to find another
way).

### Deny By Default

Only the ten known tools have a policy arm; any other name is denied. A unit
test fails if a tool is added to `build_agent_tools` without one.

- `read_file`, `search_files`, `find_files`, `list_directory`,
  `change_directory` and `update_plan` are allowed. Reads are not limited to
  the workspace: they reach any file the user can read.
- `write_file`, `edit_file` and `create_directory` go through the write
  boundary.
- `run_command` goes through the shell policy.

### Write Boundary

The workspace root is the canonicalized directory the agent started in: the
launch directory for the REPL and `raptor run`, the role worktree for a swarm
agent. For each write, the target is resolved against the agent's current
working directory, `.` and `..` are normalized, and the deepest existing
ancestor is resolved through symlinks before the rest of the path is
re-attached. A symlinked directory inside the workspace that points outside it
therefore resolves outside, and the write is treated as an outside write.

Writes inside the workspace are allowed. The first write outside it asks the
developer. Approval covers outside writes for the rest of the session (for a
swarm agent, the rest of its run); refusal returns a policy error.

### Shell Policy

`run_command` hands a command string to `sh -c` (`cmd /C` on Windows). The
policy reads that string first.

Always denied, even with `--yes`:

- recursive deletion of the filesystem root (`rm -rf /` or `/*`, and any
  `--no-preserve-root`);
- `mkfs*`;
- `dd` writing to a `/dev/` path, and output redirection (`>`, `>>`) onto a
  block device;
- recursive `chmod` or `chown` on `/`;
- fork-bomb patterns;
- wrapper chains nested more than 16 levels deep.

Asks for confirmation (the gray zone):

- privileged commands: `sudo`, `doas`, `su`;
- recursive force deletes of absolute paths, `~` or `$HOME`;
- every `git push` (git's own subcommand is matched, so `git -C dir push`
  counts and `git log --grep push` does not); a force push (`--force`, `-f`,
  `--force-with-lease` or a `+refspec`) is named as one in the prompt;
- `shutdown`, `reboot`, `poweroff`, `halt`;
- network tools: `curl`, `wget`, `nc`, `ncat`, `netcat`, `telnet`, `ssh`,
  `scp`, `sftp`, `rsync`, `ftp`;
- a shell that would read its commands from stdin (`sh`, `bash -i`, `sh -s`),
  which the policy cannot see.

How a command is read:

- It is split into segments at `;`, `|`, `&` and line breaks; each segment is
  judged, and the most severe decision wins.
- Wrappers are unwrapped, and the command they launch is judged as a whole:
  `sh`, `bash`, `zsh`, `dash` and `ksh` with `-c`, `env` (including `-S`),
  `timeout`, `nice`, `ionice`, `nohup`, `setsid`, `stdbuf`, `time`, `chrt`,
  `taskset`, `flock`, `unshare`, `eval`, `exec`, `command` and `busybox`, each
  with its own options skipped. A privileged command is also judged without
  its `sudo`, `doas` or `su` prefix, so a hard denial cannot hide behind it.
- Programs are matched by basename (`/bin/rm` is `rm`), leading `NAME=value`
  assignments are ignored, surrounding quotes are stripped from words, and
  comment lines are skipped.

The policy is lexical. It does not see inside command substitution (`$(...)`,
backticks), `xargs`, `find -delete` or `-exec`, interpreter one-liners
(`python -c`, `node -e`), `/dev/tcp` redirects, or what a started program does:
a script the agent wrote, a build tool, or another agent run such as
`raptor run --yes`. The splitter is not quote-aware, so a search pattern whose
last alternative is a gated word (`rg "reqwest|curl" src`) asks for
confirmation.

### What The Policy Does Not Cover

- Shell commands are not held to the write boundary. `run_command` may run in
  any directory (its `working_dir` argument is not checked), and a command can
  write wherever the user can. The shell policy stops only the patterns above.
- Reads are unrestricted, and everything an agent reads goes to DeepSeek as a
  tool result.
- A plain `git commit` is not gated (it changes only the local repository, and
  the agent prompts tell the model not to commit unless the developer asks,
  which is an instruction, not a control). Pushes are gated, as listed above.

## Command Execution Limits

`run_command`:

- closes stdin, so a command that prompts fails at once instead of waiting,
  and swarm workers never read the dashboard's keyboard input;
- stops a command after 120 seconds by default; a call may ask for up to 900
  (`timeout_secs`);
- on timeout, stops the whole process group on Unix (`SIGTERM`, then
  `SIGKILL`) or the process tree on Windows (`taskkill /T /F`), and returns the
  output captured so far;
- reads stdout and stderr on background threads, so large output cannot block
  the command, and returns 2 seconds after the shell exits even when a
  background child keeps the pipes open, with a note saying so;
- returns at most 30 KB of output, keeping the start and the end, and ends the
  output of a failed command with `[exit code N]`.

`read_file` reads regular UTF-8 files only and returns at most about 200 KB
per call.

## Live Swarm

- It starts only after the REPL consent (as the REPL's default for each
  request in a git repository, or through `/swarm`) or through
  `raptor swarm run` in an interactive terminal.
- It refuses to start when task or swarm metadata already exists for the task
  id derived from the mission.
- Each role works in its own worktree, created through the validated path
  `.raptor/worktrees/<task-id>/<role>`.
- Each worker has its own tool policy rooted at its canonicalized worktree:
  writes outside it ask for confirmation, and the hard denials and gray-zone
  rules apply unchanged.
- Confirmations appear on the dashboard and are answered with `y` or `n`.
  `q` or `Esc` denies every pending confirmation and stops the agents at their
  next step or tool call.
- An agent's prompt holds its role prompt, a platform line, the project
  instructions, the mission, and its own conversation and tool results. The
  API key is never part of it.
- A rejected key or an exhausted balance on one worker stops the others.
- Each agent is limited to 100 steps. A worker that panics is recorded as
  failed without taking the others down.
- Outcomes are recorded in `.raptor/swarms/<task-id>.toml`.
- All changes stay uncommitted in the role worktrees until the developer
  reviews them, commits what they keep and merges it with git.

## Headless Runs (`raptor run`)

`raptor run "<task>"` runs the single-agent loop without a terminal UI, for
scripts and CI.

- Running the command is the consent. The agent works in the current directory
  with the same tools as the REPL agent, under a tool policy rooted at the
  canonicalized current directory.
- Hard denials stay denied with or without flags.
- Every decision that would ask in the REPL (privileged, force-push, network
  and power commands, shells reading stdin, force deletes outside the
  workspace, the first write outside the directory) is declined and reported
  to the model, which then has to find another way. `--yes` approves those
  decisions instead. Each automatic approval or refusal is logged on stderr.
- Progress, tool calls, policy decisions and retries go to stderr; only the
  final answer goes to stdout. A run that stops at the step limit or fails
  exits with a non-zero status.
- `--yes` gives the agent everything the user running it can do, except the
  hard denials. Use it in disposable environments.

## Project Instruction Files

The REPL agent, every swarm worker and `raptor run` add the first of
`RAPTOR.md`, `AGENTS.md` or `CLAUDE.md` found in the agent's working directory
(or, failing that, in the nearest parent directory that contains `.git`) to
their system prompt, capped at 24,000 bytes. The text is framed as guidance
from the repository's maintainers.

These files are repository content, and so an input channel for prompt
injection. They cannot change the tool policy, which is enforced in code, but
they can steer what the model asks for. In an untrusted repository, read them,
and the rest of the code the agent will act on, before granting consent or
passing `--yes`.

## Key Handling

- Every command finds the key the same way: `DEEPSEEK_API_KEY`, else the key
  saved by `raptor` in `~/.raptor/.credentials`.
- The REPL saves a key only when the developer enters one (on first run, with
  `/api`, or after a rejected key), and only after checking it with DeepSeek's
  free balance endpoint. A key from the environment is never written to disk.
- The credentials file is owner-only from the moment it is created. On Unix
  and macOS it is created with mode `0600`, and an existing file is tightened
  on the open handle before the key is written. On Windows the ACL is
  restricted with `icacls /inheritance:r /grant:r <user>:F` before the key is
  written.
- The key is never printed or logged. `/api` reports only whether a key is
  configured and where keys are saved.
- The key is never stored in `raptor.toml`, under `.raptor/`, or in a prompt.
  RaptorCode does not read `.env` files itself; an agent can, because reads
  are unrestricted.

## Model Output Handling

- The planning path (`raptor swarm`) and the proposal path
  (`raptor swarm implement`) never execute model output. They write
  `RAPTOR_PLAN.md` or `RAPTOR_IMPLEMENTATION_PROPOSAL.md`, refusing to
  overwrite an existing file, and update metadata. Applying a proposal is up
  to the developer.
- The live paths (the REPL after consent, `/swarm`, `raptor swarm run`,
  `raptor run`) execute model-requested tools only after consent (or, for the
  gray zone of `raptor run`, with `--yes`) and always through the tool policy.
- Secrets never enter prompts. A system prompt is fixed text plus, depending
  on the path, the working directory, a platform line and the project
  instructions; beyond that, the conversation holds the mission or task, the
  developer's messages and the tool results the agent asks for.
- Merges stay supervised. RaptorCode never merges agent work on its own:
  `raptor merge --execute` needs the typed phrase from an interactive terminal
  (a command started by an agent has no terminal on stdin, so it aborts), and
  swarm output is merged by the developer with git.

## Planning And Proposal Paths

`raptor swarm "description"`:

- requires a non-empty description and a git repository, and refuses when task
  or swarm metadata already exists for the derived id;
- creates only the four role worktrees under `.raptor/worktrees/<task-id>/`;
- sends DeepSeek only the task id and description and the role template, never
  repository contents, `.env` files, metadata or secrets;
- writes only `RAPTOR_PLAN.md` in each role worktree, with create-new writes;
- without a key, keeps the worktrees and metadata, records
  `blocked_missing_deepseek_api_key` and prints where to get a key.

`raptor swarm implement <task-id> <role>`:

- accepts only `frontend-agent`, `backend-agent`, `test-agent` or
  `security-agent`, loads only validated swarm metadata, and checks the role's
  stored worktree path;
- reads only that role's `RAPTOR_PLAN.md`, and sends DeepSeek only the task
  description, the role and that plan;
- writes only `RAPTOR_IMPLEMENTATION_PROPOSAL.md` in the role worktree, with a
  create-new write;
- without a key, records the blocked status and writes nothing.

## Review, Test, Merge And Cleanup

### Identifiers And Stored Paths

- Task ids, roles, agent ids, provider ids and model ids are untrusted input
  and are validated before use. Task ids derived from descriptions use safe
  lowercase characters plus a hash.
- Stored worktree paths must match the expected location
  (`.raptor/worktrees/<task-id>` or `.raptor/worktrees/<task-id>/<role>`)
  before any git command or file operation; traversal and unsafe names are
  rejected.
- Existing worktrees, branches and task or swarm metadata are never
  overwritten.
- Git runs with structured arguments, never through a shell.
- `raptor review` and `raptor diff` only read: `git status --short`,
  `git diff` and `git diff --cached`.

### `raptor test`

- Calls no model and sends nothing to one.
- Detects `cargo test` (`Cargo.toml`), `npm test` (`package.json` with
  `scripts.test`) or `make test` (`Makefile` with a `test` target), or takes an
  explicit command after `--`. Explicit commands are limited to the test
  subcommands of `cargo`, `npm`, `pnpm`, `yarn`, `bun`, `make` and `go`, and to
  `pytest`, `python -m pytest` and `uv run pytest`; absolute paths and `..` in
  arguments are refused.
- Runs the command with structured arguments, without a shell, inside each
  validated worktree, and does not install dependencies itself.
- Running tests executes the code under test, including code an agent wrote,
  with the developer's permissions and outside the tool policy. Read the diff
  first when that matters.

### `raptor merge` (single-task worktrees)

- `raptor merge <task-id>` is a dry run. It validates the task and its stored
  worktree path, refuses a dirty main checkout (RaptorCode's own `.raptor/`
  state aside), unresolved conflicts, or a task without changes, and prints a
  summary.
- `raptor merge <task-id> --execute` repeats those checks, also refuses
  undetectable or identical branches and uncommitted changes in the task
  worktree, prints the phrase `MERGE <task-id>`, and reads it from an
  interactive terminal only. Empty or mismatched input, or no terminal, aborts.
  The phrase never comes from metadata, environment variables, files or model
  output.
- It runs `git merge --no-edit` from the main checkout, records `merged` or
  `merge_conflict`, and leaves conflicts for the developer. It never pushes,
  never resolves conflicts, and never deletes the worktree or the branch.

### `raptor task cleanup`

- Works only on tasks whose status is `merged` or `abandoned`.
- Prints the plan, then needs the typed phrase `CLEANUP <task-id>` from an
  interactive terminal.
- Deletes only the validated worktree directory, with filesystem calls rather
  than `rm`, then runs `git worktree prune`. Task metadata and the branch are
  kept.

## Local State

- Task, swarm and agent metadata live under `.raptor/` in the repository and
  are written atomically. Reads accept only validated ids and paths and reject
  unknown statuses.
- Creating a task or swarm adds `/.raptor/` to the repository's
  `.git/info/exclude` when no entry exists, so worktrees and metadata are not
  committed by accident. That file is local to the clone; no tracked file
  changes.
- `raptor.toml` holds provider enablement only: no keys, tokens or endpoints.
- `raptor tui`, `raptor provider list`, `raptor agent list`,
  `raptor agent show` and `raptor agent policy` only read;
  `raptor agent create` writes agent metadata only. The deny-by-default
  permission policy that `raptor agent policy` displays belongs to the frozen
  agent-session model. It is not what the agent loop enforces; the tool policy
  above is.

## Prompts

RaptorCode is open source, so its system prompts are plain string constants in
`raptor-cli::prompts` and ship in the binary as they are, and model output is
shown unmodified. Earlier proprietary releases had an anti-disclosure
directive, a canary token, output redaction and prompt obfuscation; they were
removed on 2026-10-31. The controls that matter are the ones around tool
execution (consent, the tool policy, worktree isolation and supervised
merges), not secrecy of the prompt text.

## Build And Supply Chain

- Release builds strip symbols and use LTO with one codegen unit. The panic
  strategy stays `unwind`, so a panicking swarm worker is contained to its own
  thread.
- `cargo deny check` enforces the RUSTSEC advisories, a permissive license
  allow-list and known registry sources (`deny.toml`); `cargo audit` runs on
  pushes to `main`, on pull requests and nightly. GitHub Actions are pinned to
  commit SHAs.
- Release artifacts ship with SHA-256 files and build-provenance attestations;
  see [Verify A Release](releases.md#verify-a-release).

## Residual Risks

- The tool policy is a backstop, not a sandbox. After consent, an agent's
  shell commands have the user's access, and the policy stops only the listed
  patterns.
- Reads are unrestricted, and an approved network command, an interpreter
  one-liner or a `/dev/tcp` redirect can send what was read off the machine.
  The network confirmation raises the cost of exfiltration; it does not close
  the channel.
- Prompt injection through anything the agent reads (source files, READMEs,
  instruction files, command output) can steer it toward actions the consent
  already covers.
- Approving a confirmation, or passing `--yes`, authorizes the action.
  RaptorCode cannot tell a legitimate request from a manipulated one.
- If metadata cannot be written after a worktree was created, the worktree may
  need manual removal (`git worktree remove`), because cleanup is driven by
  metadata.
