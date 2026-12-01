# Task Workflow

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

How work gets from a request to your branch: where agents run, where their
changes land, and how you review, test and merge them. The security side of
each step is in [`security.md`](security.md).

## Paths At A Glance

| Command | What runs | Where changes land | How they reach your branch |
|---|---|---|---|
| `raptor`, after consent, in a git repository | The live four-agent swarm, one run per request | Role worktrees `.raptor/worktrees/<task-id>/<role>` | You commit in a role worktree and `git merge` its branch |
| `raptor`, after consent, outside a git repository (or when the swarm cannot start) | One agent | The current directory | Directly; there is no worktree |
| `raptor swarm run "mission"`, `/swarm <mission>` | The live four-agent swarm | Role worktrees | You commit and `git merge` |
| `raptor run "task"` | One agent, headless | The current directory | Directly |
| `raptor task "description"` | Nothing; it prepares a worktree for you | `.raptor/worktrees/<task-id>` on branch `raptor-task-<task-id>` | `raptor merge <task-id> --execute` |
| `raptor swarm "description"` | Planning only | `RAPTOR_PLAN.md` in each role worktree | Nothing to merge |
| `raptor swarm implement <task-id> <role>` | A proposal only | `RAPTOR_IMPLEMENTATION_PROPOSAL.md` in that role worktree | You apply it by hand |

Which paths execute model output: the planning path (`raptor swarm`) and the
proposal path (`raptor swarm implement`) never do; they write Markdown files.
The live paths (the REPL after consent, `/swarm`, `raptor swarm run` and
`raptor run`) run agents that execute tools, editing files and running
commands, under the tool policy.

## The Live Swarm

A swarm run starts in one of three ways:

- typing a request in the REPL after granting file-system consent, inside a
  git repository (each request is a new run, with the request as its
  mission);
- `/swarm <mission>` in the REPL (also needs consent);
- `raptor swarm run "mission"`, which needs an interactive terminal and is
  refused when `CI=true`.

What happens:

1. The task id is derived from the mission text (a slug plus a hash). If a
   task or swarm with that id already exists, the run is refused: for a
   request typed in the REPL a single agent answers instead, while `/swarm`
   and `raptor swarm run` report the error. Reword the mission to start a new
   run.
2. Four branches, `raptor/<task-id>/<role>` for the roles `frontend-agent`,
   `backend-agent`, `test-agent` and `security-agent`, are created with a
   worktree each under `.raptor/worktrees/<task-id>/`. The worktrees start
   from your last commit: uncommitted changes in your checkout are not visible
   to the agents, and the run summary says how many files that affected.
   Commit first if the mission depends on them.
3. The four agents work in parallel behind a live dashboard. Answer a
   confirmation with `y` or `n`; press `1` to `4` to focus an agent's panel;
   `q` or `Esc` stops the run at the agents' next step or tool call. Each
   agent has at most 100 steps.
4. The summary lists each role's outcome, files written, steps, worktree and
   final message. The run is recorded in `.raptor/swarms/<task-id>.toml`.

All changes stay uncommitted in the role worktrees. Inspect them:

```bash
raptor review <task-id> [role]     # status and changed files per role
raptor diff <task-id> [role]       # unstaged and staged diffs per role
raptor test <task-id>              # the detected test command in every role worktree
```

To keep a role's work, commit inside its worktree, then merge its branch from
your checkout:

```bash
git -C .raptor/worktrees/<task-id>/backend-agent add -A
git -C .raptor/worktrees/<task-id>/backend-agent commit -m "Backend for <mission>"
git merge raptor/<task-id>/backend-agent
```

Repeat for each role you keep. The roles start from the same commit, so their
branches can conflict where they touched the same files; resolve that as with
any merge. `raptor merge` does not handle swarm runs: it reads single-task
metadata only.

There is no cleanup command for swarm runs yet. When you are done with one,
remove its worktrees with `git worktree remove .raptor/worktrees/<task-id>/<role>`
(add `--force` to discard uncommitted changes), delete branches you no longer
need with `git branch -D raptor/<task-id>/<role>`, and delete
`.raptor/swarms/<task-id>.toml`.

## Single-Agent Runs

In the REPL outside a git repository, and with `raptor run`, one agent works
directly in the current directory. Its edits are ordinary changes to your
files; in a git repository, check them with `git status` and `git diff` as
usual.

The REPL agent keeps its conversation across requests; when it reaches the
100-step limit, typing `continue` resumes it. `raptor run` ends at the step
limit with a non-zero exit status and leaves the work done so far on disk.

To give a single agent an isolated branch, create a task worktree (below) and
start `raptor run` from inside it.

## Single-Task Worktrees

`raptor task "description"`, run inside a git repository:

- requires a non-empty description and derives the task id from it;
- creates the branch `raptor-task-<task-id>` and the worktree
  `.raptor/worktrees/<task-id>`;
- writes `.raptor/tasks/<task-id>.toml` with the status `planned`;
- refuses when the metadata, the branch or the worktree path already exists.

Nothing runs in the worktree until you do: work there by hand, or start
`raptor run` from inside it, and commit on the task branch. Then, from your
main checkout:

```bash
raptor review <task-id>
raptor diff <task-id>
raptor test <task-id>
raptor merge <task-id>             # dry run
raptor merge <task-id> --execute   # supervised merge
```

Other task commands:

```bash
raptor task list                   # id, status, created, worktree, description
raptor task show <task-id>
raptor task abandon <task-id>
raptor task cleanup <task-id>
```

## Planning And Proposals

`raptor swarm "description"` creates the four role branches and worktrees and
`.raptor/swarms/<task-id>.toml`, then asks DeepSeek once per role for a plan,
sending only the task id and description and that role's template (from
`templates/`, compiled into the binary). Each plan is written to
`RAPTOR_PLAN.md` in the role worktree, with the provider and model recorded in
the metadata. An existing plan file is never overwritten. Without a DeepSeek
key the worktrees and metadata are kept, the run is recorded as
`blocked_missing_deepseek_api_key`, and the command prints where to get a key.

`raptor swarm implement <task-id> <role>` reads that role's `RAPTOR_PLAN.md`,
sends DeepSeek the task description, the role and the plan, and writes the
answer to `RAPTOR_IMPLEMENTATION_PROPOSAL.md` in the role worktree. Without a
key it records the blocked status and writes nothing. Patch-like content in
the proposal stays text; applying it is up to you.

## Review, Diff And Test

`raptor review` and `raptor diff` take a task id and, for swarm runs, an
optional role:

- An id is looked up as a single task first, then as a swarm run.
- For a swarm run, they cover all four roles unless one is named
  (`frontend-agent`, `backend-agent`, `test-agent` or `security-agent`).
  Naming a role for a single task is an error.
- `review` prints the status summary and changed files; `diff` adds the
  unstaged and staged diffs. Untracked files are listed by name, without their
  contents.
- Both show uncommitted changes only. After you commit in a worktree, compare
  branches with git instead, for example
  `git diff HEAD...raptor/<task-id>/<role>` from your checkout.
- Neither writes files or metadata, stages, commits or merges.

`raptor test <task-id>` runs a test command in the task worktree, or in every
role worktree of a swarm run:

- Without a command it detects one: `cargo test` when there is a `Cargo.toml`,
  `npm test` when `package.json` has `scripts.test`, `make test` when the
  `Makefile` has a `test` target.
- An explicit command goes after `--`, for example
  `raptor test <task-id> -- cargo test -p my-crate`. Only test commands are
  accepted: the test subcommands of `cargo`, `npm`, `pnpm`, `yarn`, `bun`,
  `make` and `go`, and `pytest`, `python -m pytest` and `uv run pytest`.
- Commands run with structured arguments, without a shell. The output, exit
  code and pass or fail are shown per worktree, and the command fails if any
  run fails.
- It calls no model and changes no metadata. The tests themselves run the
  code in the worktree, including code an agent wrote, with your permissions.

## Merging A Single Task

`raptor merge <task-id>` is a dry run. It validates the task id and its stored
worktree path, then requires:

- a clean main checkout (RaptorCode's own `.raptor/` state aside);
- no unresolved conflicts in the main checkout or the task worktree;
- changes in the task, either uncommitted in its worktree or committed on its
  branch.

It prints the task, the target repository and branch, the task branch, the
worktree and the changed files, and states that nothing was merged.

`raptor merge <task-id> --execute` runs the same checks and also requires:

- detectable target and task branches that differ;
- no uncommitted changes in the task worktree (commit them on the task branch
  first; only committed work is merged);
- the typed confirmation `MERGE <task-id>`, read from an interactive terminal.
  Empty or mismatched input, or no terminal, aborts.

It then runs `git merge --no-edit` in your checkout with the branch checked out
in the task worktree (normally `raptor-task-<task-id>`) and records the task as
`merged`, or as `merge_conflict` when git stops on a conflict, which it leaves
for you to resolve. It never pushes, never resolves conflicts, and never
deletes the worktree or the branch.

## Task Lifecycle

| Status | Meaning |
|---|---|
| `planned` | Created by `raptor task`; not merged or abandoned. |
| `merged` | `raptor merge --execute` succeeded. |
| `merge_conflict` | `raptor merge --execute` stopped on a conflict. |
| `abandoned` | Marked by `raptor task abandon`. |

There is no `completed` status. Task metadata also records `created_at`,
`updated_at`, `merged_at`, `conflict_at` and `abandoned_at` (Unix seconds).

- `raptor task abandon <task-id>` marks a task that is not merged as
  `abandoned`. The metadata, worktree and branch stay.
- `raptor task cleanup <task-id>` works only on `merged` or `abandoned` tasks.
  It prints what it will delete, needs the typed confirmation
  `CLEANUP <task-id>` from an interactive terminal, deletes only the validated
  worktree directory and runs `git worktree prune`. The metadata, as the local
  record of the task, and the branch are kept.

## Local State

```text
.raptor/
  tasks/
    <task-id>.toml
  swarms/
    <task-id>.toml
  agents/
    <agent-id>.toml
  worktrees/
    <single-task-id>/
    <swarm-task-id>/
      frontend-agent/
      backend-agent/
      test-agent/
      security-agent/
```

Creating a task or swarm adds `/.raptor/` to the repository's
`.git/info/exclude` when no entry exists. That file is local to your clone, so
no tracked file changes, and the worktrees and metadata stay out of
`git status` and `git add -A`.

## Safety Rules

- Task descriptions are validated before a task id is derived; ids use
  lowercase ASCII letters, digits and hyphens.
- Branch and worktree names are validated; swarm branches use
  `raptor/<task-id>/<role>`.
- Parent-directory traversal is rejected, and worktree paths must stay inside
  the repository under `.raptor/worktrees/`.
- Existing worktree paths, task metadata and swarm metadata are never
  overwritten.
- Git and test commands run with structured process arguments.
- Review, diff, test, merge and cleanup check the stored worktree path against
  the expected location before touching it.
- The task, review, test, merge and cleanup commands never execute commands
  taken from task descriptions, generated files or metadata.
