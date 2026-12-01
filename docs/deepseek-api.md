# DeepSeek API Integration

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

## Summary

RaptorCode talks to the official DeepSeek API directly, through the Rust
provider boundary in `crates/raptor-providers`, using the OpenAI-format
endpoints:

- `POST https://api.deepseek.com/chat/completions` (chat, streaming chat and agent tool turns)
- `GET https://api.deepseek.com/models` (the `/model` picker and the startup key check)
- `GET https://api.deepseek.com/user/balance` (`/balance` and the first-run key check)

The facts below were checked against DeepSeek's documentation on 2026-12-01.

## Models

| API name | Model DeepSeek serves | Notes |
|---|---|---|
| `deepseek-v4-pro` | DeepSeek-V4-Pro-0813 | Default. Text only. |
| `deepseek-flash` | DeepSeek-V4.1-Flash-1017 | Faster and cheaper; DeepSeek publishes higher agentic benchmark scores for it than for V4 Pro. Accepts images. |

Both have a 1,048,576-token context window (prompt plus output), a maximum
output of 393,216 tokens (384K), tool calls, JSON output and thinking mode with
`low`, `high` and `max` effort.

Retired names are mapped to current ones before a request is sent:
`deepseek-v4-flash` and `deepseek-v4-flash-vision-exp` (which DeepSeek still
routes to V4.1 Flash), and `deepseek-chat` and `deepseek-reasoner`
(discontinued 2026-07-24), all become `deepseek-flash`. Any other id is sent
unchanged, so a model DeepSeek adds later works without a RaptorCode release.

The model in use is chosen in this order:

1. `raptor run --model <id>` for that run.
2. The `RAPTOR_MODEL` environment variable.
3. The last choice made with `/model` in the REPL, saved in `~/.raptor/model`.
4. `deepseek-v4-pro`.

The REPL, `raptor chat`, `raptor run`, `raptor swarm run` and the swarm
planning commands all use the same order. A live swarm runs on the session's
model.

## Request Settings

- **Thinking mode** is on by default: `{"thinking": {"type": "enabled"}}`.
  `/thinking` switches it off and back on.
- **Reasoning effort** is `max` in the interactive REPL, the live swarm and
  `raptor run` (which takes `--effort low|high|max`), and `high` for
  `raptor chat` and the swarm planning commands. `/effort` cycles
  low → high → max without resetting the conversation.
- **Output budget**: every generation sends `max_tokens: 131072` (128K). The API
  defaults are 8K without thinking and 64K at `high` effort, which can cut a
  large `write_file` call off in the middle of its arguments. Output is billed
  as generated, so the larger budget costs nothing by itself.
- **Streaming** is on by default in the REPL, and always on for swarm workers
  and `raptor run`: a streamed response is bounded by the gap between chunks
  rather than by the whole response, which matters for long max-effort steps.
  Streamed requests send `stream_options: {"include_usage": true}`.
- **JSON output** (`/json`) sends `response_format: {"type": "json_object"}` and
  adds a system instruction asking for JSON only, as DeepSeek requires.
- `temperature`, `top_p` and penalties are not sent: thinking mode ignores
  them, and DeepSeek's defaults are what its own agent evaluations use.

## Thinking Mode And Tool Calls

When a request carries `tools`, DeepSeek requires the `reasoning_content` of
every earlier assistant turn to be sent back, or it answers HTTP 400.
RaptorCode keeps `reasoning_content` on every assistant message it records and
replays it, and never appends an assistant message of its own making: when the
REPL's single-agent loop pauses at its step limit, the history simply ends
with the last completed tool round, so typing `continue` works.

Assistant turns that only call tools are sent with `"content": null`, as the
schema requires. Tool results are returned as `role = "tool"` messages with the
matching `tool_call_id`; streamed tool calls are assembled by index, and a call
that arrives without an id gets a process-unique one.

## Finish Reasons

| `finish_reason` | What the agent loop does |
|---|---|
| `stop`, `tool_calls` | Normal end of a step. |
| `length` with text | The answer is kept and the model is asked to continue where it stopped (up to 3 times in a row). |
| `length` with tool calls | Complete calls run; a call whose arguments were cut off is not run, and the model is told to send smaller pieces. |
| `insufficient_system_resource`, `aborted` | Nothing is recorded and the same request is sent again (up to 2 times), then the run reports the interruption. |
| `content_filter` | The answer is returned with a note that DeepSeek's content filter stopped it. |

## Errors And Retries

| Status | Handling |
|---|---|
| 400, 422 | Not retried; DeepSeek's message is shown. |
| 401, 403 | Not retried; the REPL offers to re-enter the key without losing history. |
| 402 | Not retried; the message names the top-up page, https://platform.deepseek.com/top_up. |
| 429, 503 | Retried up to 5 attempts with exponential backoff (1 s base, 60 s cap, 25% jitter); a `Retry-After` header is honoured up to 120 s. |
| 500, 502, 504, transport errors | Retried up to 3 attempts with the same backoff. |
| 200 with an `error` object | Reported as a generation failure and retried by the agent loop. |

Beyond the provider's own retries, the agent loop resends a step that failed
for a transient reason (network, rate limit, overload, a dropped stream, an
error inside a 200 body) up to 5 more times over about two minutes, showing
each retry in the REPL and on the swarm dashboard. Nothing from a failed
attempt enters the history.

The HTTP client allows 15 s to connect. For streamed requests the 600 s client
timeout bounds the wait for headers and for each read, not the whole stream,
and DeepSeek's `: keep-alive` comments keep a long-thinking stream alive. A
non-streamed generation may take up to an hour.

## Context Budget

DeepSeek's `/chat/completions` is stateless, so RaptorCode keeps the history
locally and sends it with every request. After each tool round it estimates
the next prompt as the reported `usage.total_tokens` plus the tool output
appended since (about 3 bytes per token):

- at 720K tokens it warns once;
- at 786,432 tokens (75% of the window, the auto-compact point DeepSeek
  suggests for coding agents) it compacts, keeping the system prompt, the
  first user message (the task, or the swarm mission), a marker saying how many
  messages were dropped, and the most recent messages. The cut never separates
  a tool result from the assistant turn that requested it.

That leaves room for the 128K output budget plus a round of tool results inside
the 1,048,576-token window.

## Context Caching

DeepSeek caches prompt prefixes automatically. The system prompt and history
are only ever appended to (compaction aside), so later requests reuse the
cached prefix. When usage is returned, the REPL shows the context size and the
cache-hit share (`prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`), and
`raptor run` prints input, cached and output token totals at the end.

## Key Handling

The key comes from `DEEPSEEK_API_KEY`, or from `~/.raptor/.credentials`
(created owner-only) where the REPL saves it on first run. Every command finds
it the same way. A new key is checked with the free `/user/balance` call, so no
tokens are spent; a valid key on an account without balance is still saved,
with a top-up hint. The key is never printed or logged.

## Not Used, And Why

- **Strict tool mode (beta)** needs the `https://api.deepseek.com/beta` base
  URL and schemas with every property required. It may be added as an opt-in.
- **Server-side web tools** (`deepseek_web_search`, `deepseek_read_url`) work
  with `deepseek-flash` only and run outside the local tool policy, so the
  agent loop does not declare them.
- **`user_id`** is supported by the provider options but not set: it exists for
  services with many end users, and RaptorCode is a single-user local tool.
- **Chat prefix completion and FIM (beta)** are not used.
