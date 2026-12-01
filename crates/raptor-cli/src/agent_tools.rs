use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use raptor_providers::ToolDefinition;

/// Default wall-clock ceiling for one `run_command` tool call.
const RUN_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
/// Largest `timeout_secs` the model may request for one `run_command` call
/// (long builds, dependency installs, full test suites).
const RUN_COMMAND_MAX_TIMEOUT_SECS: u64 = 900;
/// Combined stdout/stderr returned to the model is capped at this many bytes.
/// The cut keeps the head and the tail: build and test tools print their
/// verdict and the last errors at the end.
const RUN_COMMAND_OUTPUT_CAP_BYTES: usize = 30_000;
/// Bytes kept from the start of oversized command output; the rest of the cap
/// goes to the tail.
const RUN_COMMAND_OUTPUT_HEAD_BYTES: usize = 10_000;
/// `read_file` content returned to the model is capped at this many bytes so a
/// large log or generated file cannot flood the context window in one call.
const READ_FILE_OUTPUT_CAP_BYTES: usize = 200_000;
/// Lines returned by a ranged `read_file` call when `limit` is not given.
const READ_FILE_DEFAULT_LINE_LIMIT: usize = 2_000;
/// Files larger than this are skipped by `search_files` and refused by
/// `edit_file` (generated bundles, lock files of monorepos, data dumps).
const MAX_TEXT_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Default and hard ceiling for the number of results `search_files` and
/// `find_files` return.
const SEARCH_DEFAULT_RESULTS: usize = 200;
const SEARCH_MAX_RESULTS: usize = 1_000;
/// A matching line longer than this is shortened in `search_files` output
/// (minified files would otherwise fill the context with one line).
const SEARCH_LINE_PREVIEW_CHARS: usize = 300;

/// Returns the host shell program and the flag that tells it to run a command
/// string: `sh -c` on Unix/macOS, `cmd /C` on Windows. This keeps the agent's
/// `run_command` tool functional across platforms instead of assuming `sh`.
fn platform_shell() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    }
}

pub(crate) fn describe_tool_call(name: &str, args_json: &str) -> String {
    let args =
        serde_json::from_str::<serde_json::Value>(args_json).unwrap_or(serde_json::Value::Null);
    match name {
        "run_command" => describe_shell_command(args["command"].as_str().unwrap_or("")),
        "write_file" => "Writing project file".to_owned(),
        "edit_file" => "Editing project file".to_owned(),
        "read_file" => "Reading project file".to_owned(),
        "search_files" => "Searching file contents".to_owned(),
        "find_files" => "Finding files".to_owned(),
        "update_plan" => describe_plan(args_json),
        "list_directory" => "Inspecting project directory".to_owned(),
        "create_directory" => "Creating project directory".to_owned(),
        "change_directory" => "Changing working directory".to_owned(),
        _ => format!("Running {name}"),
    }
}

fn describe_shell_command(cmd: &str) -> String {
    let cmd = cmd.trim();
    // Skip "cd /path && " prefixes to surface the real command
    let effective = cmd
        .rfind(" && ")
        .map(|i| cmd[i + 4..].trim())
        .unwrap_or(cmd);
    let parts: Vec<&str> = effective.split_whitespace().collect();
    let base = parts.first().copied().unwrap_or("");

    match base {
        "npm" => match parts.get(1).copied().unwrap_or("") {
            "install" | "i" => {
                let pkgs: Vec<&str> = parts[2..]
                    .iter()
                    .filter(|s| !s.starts_with('-'))
                    .copied()
                    .collect();
                if pkgs.is_empty() {
                    "Installing npm dependencies".to_owned()
                } else {
                    format!("Installing: {}", pkgs[..pkgs.len().min(3)].join(", "))
                }
            }
            "run" => format!("Running script: {}", parts.get(2).copied().unwrap_or("...")),
            "create" => format!(
                "Scaffolding: {}",
                parts.get(2).copied().unwrap_or("project")
            ),
            "build" => "Building project (npm)".to_owned(),
            "test" => "Running tests (npm)".to_owned(),
            "start" => "Starting dev server".to_owned(),
            sub => format!("npm {sub}"),
        },
        "npx" => format!("Running: {}", parts.get(1).copied().unwrap_or("npx")),
        "pnpm" | "yarn" | "bun" => {
            let sub = parts.get(1).copied().unwrap_or("");
            let tool = base;
            match sub {
                "install" | "i" | "add" => format!("Installing deps ({tool})"),
                "build" => format!("Building ({tool})"),
                "run" => format!(
                    "Running script ({tool}): {}",
                    parts.get(2).copied().unwrap_or("...")
                ),
                _ => format!("{tool} {sub}"),
            }
        }
        "cargo" => match parts.get(1).copied().unwrap_or("") {
            "build" => "Compiling Rust project".to_owned(),
            "test" => "Running Rust tests".to_owned(),
            "install" => format!(
                "Installing crate: {}",
                parts.get(2).copied().unwrap_or("...")
            ),
            "run" => "Running Rust binary".to_owned(),
            sub => format!("cargo {sub}"),
        },
        "git" => match parts.get(1).copied().unwrap_or("") {
            "clone" => "Cloning repository".to_owned(),
            "add" => "Staging changes".to_owned(),
            "commit" => "Committing changes".to_owned(),
            "push" => "Pushing to remote".to_owned(),
            "pull" => "Pulling latest changes".to_owned(),
            "status" => "Checking git status".to_owned(),
            "init" => "Initializing git repository".to_owned(),
            sub => format!("git {sub}"),
        },
        "mkdir" => format!("Creating directories: {}", parts[1..].join(" ")),
        "cp" => "Copying files".to_owned(),
        "mv" => "Moving files".to_owned(),
        "rm" => "Removing files".to_owned(),
        "touch" => format!("Creating file: {}", parts.get(1).copied().unwrap_or("...")),
        "cat" | "tee" if effective.contains('>') => "Writing file content".to_owned(),
        "cat" => format!("Reading: {}", parts.get(1).copied().unwrap_or("...")),
        "find" => "Searching filesystem".to_owned(),
        "grep" | "rg" => "Searching file contents".to_owned(),
        "ls" => format!("Listing: {}", parts.get(1).copied().unwrap_or(".")),
        "python" | "python3" => match parts.get(1).copied() {
            Some("-m") => format!(
                "Running Python module: {}",
                parts.get(2).copied().unwrap_or("...")
            ),
            other => format!("Running Python: {}", other.unwrap_or("script")),
        },
        "node" => format!(
            "Running Node: {}",
            parts.get(1).copied().unwrap_or("script")
        ),
        "pip" | "pip3" => match parts.get(1).copied().unwrap_or("") {
            "install" => format!(
                "Installing Python pkg: {}",
                parts.get(2).copied().unwrap_or("...")
            ),
            sub => format!("pip {sub}"),
        },
        "chmod" | "chown" => "Setting permissions".to_owned(),
        "echo" | "printf" if effective.contains('>') => "Writing file content".to_owned(),
        _ => {
            let preview: String = effective.chars().take(55).collect();
            if effective.len() > 55 {
                format!("{preview}...")
            } else {
                preview
            }
        }
    }
}

/// Truncates `text` to at most `max_bytes`, backing up to the nearest UTF-8
/// character boundary. `String::truncate` panics on a non-boundary index, which
/// arbitrary command output (cargo/npm logs with multi-byte characters) can hit.
fn truncate_on_char_boundary(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// Reads at most the cap from a regular file. Devices, FIFOs, and directories
/// are refused up front: reading one of those whole could block forever or
/// grow without bound, which a cap applied after a full read cannot prevent.
fn read_file_capped(target: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(target).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err(format!("not a regular file: {}", target.display()));
    }
    let total_bytes = metadata.len();
    let mut bytes = Vec::new();
    std::fs::File::open(target)
        .map_err(|error| error.to_string())?
        .take(READ_FILE_OUTPUT_CAP_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let truncated = bytes.len() > READ_FILE_OUTPUT_CAP_BYTES;
    let mut content = match String::from_utf8(bytes) {
        Ok(content) => content,
        Err(error) => {
            // A cut through a multi-byte character at the cap is expected;
            // anything else is a binary file the model should not ingest.
            let valid_up_to = error.utf8_error().valid_up_to();
            let bytes = error.into_bytes();
            if !truncated || bytes.len() - valid_up_to > 3 {
                return Err(format!("not valid UTF-8 text: {}", target.display()));
            }
            String::from_utf8_lossy(&bytes[..valid_up_to]).into_owned()
        }
    };
    if truncated {
        truncate_on_char_boundary(&mut content, READ_FILE_OUTPUT_CAP_BYTES);
        content.push_str(&format!(
            "\n...[truncated: showing the first {READ_FILE_OUTPUT_CAP_BYTES} of {total_bytes} bytes]"
        ));
    }
    Ok(content)
}

/// Runs `cmd` through the platform shell inside `cmd_dir` and returns the tool
/// result the model sees. stdout and stderr are drained on background threads
/// from the moment the child starts: a child that writes more than the kernel
/// pipe buffer (64 KiB on Linux) otherwise blocks on `write()` and can never
/// exit, which the polling loop would misreport as a timeout. stdin is closed
/// so a command that prompts for input fails fast instead of hanging (or, in
/// the live swarm, fighting the dashboard for the terminal).
fn run_shell_command(cmd: &str, cmd_dir: &Path, timeout: Duration) -> String {
    let (shell_program, shell_flag) = platform_shell();
    let mut command = Command::new(shell_program);
    command
        .arg(shell_flag)
        .arg(cmd)
        .current_dir(cmd_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return format!("error: {error}"),
    };
    let stdout = drain_in_background(child.stdout.take());
    let stderr = drain_in_background(child.stderr.take());
    let started_at = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // A grandchild the shell backgrounded (a dev server, say) can
                // keep the pipes open after the shell itself has exited, so
                // the drains are collected with a deadline rather than joined.
                let deadline = Instant::now() + OUTPUT_DRAIN_GRACE;
                let (stdout, stdout_closed) = collect_drained(stdout, deadline);
                let (stderr, stderr_closed) = collect_drained(stderr, deadline);
                let mut result = render_command_output(status, &stdout, &stderr);
                if !(stdout_closed && stderr_closed) {
                    result.push_str(
                        "\n[note] a background process started by this command is still running and holding its output stream open",
                    );
                }
                return result;
            }
            Ok(None) if started_at.elapsed() >= timeout => {
                terminate_process_tree(&mut child);
                // The drain threads end on their own once every process holding
                // the pipes is gone; they are deliberately not joined so a
                // straggler can never hang the agent loop. What they captured
                // so far is still worth showing: it says how far the command got.
                let deadline = Instant::now() + Duration::from_millis(200);
                let (stdout, _) = collect_drained(stdout, deadline);
                let (stderr, _) = collect_drained(stderr, deadline);
                let mut message = format!(
                    "error: command exceeded the {}-second execution limit and was stopped",
                    timeout.as_secs()
                );
                let mut partial = String::from_utf8_lossy(&stdout).trim_end().to_owned();
                let stderr = String::from_utf8_lossy(&stderr);
                if !stderr.trim().is_empty() {
                    if !partial.is_empty() {
                        partial.push('\n');
                    }
                    partial.push_str(&format!("[stderr] {}", stderr.trim_end()));
                }
                if !partial.is_empty() {
                    message.push_str(" (pass a larger timeout_secs if it needs longer). Output before it was stopped:\n");
                    message.push_str(&keep_head_and_tail(partial, RUN_COMMAND_OUTPUT_CAP_BYTES));
                }
                return message;
            }
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(error) => return format!("error: {error}"),
        }
    }
}

/// How long to wait for the output pipes to close after the shell exits before
/// returning what was captured so far.
const OUTPUT_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// A pipe being read on a background thread into a shared buffer, so the
/// bytes captured so far are available even if the pipe never closes.
struct Drain {
    buffer: Arc<Mutex<Vec<u8>>>,
    handle: JoinHandle<()>,
}

fn drain_in_background<R: Read + Send + 'static>(pipe: Option<R>) -> Option<Drain> {
    let mut pipe = pipe?;
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&buffer);
    let handle = thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if let Ok(mut sink) = sink.lock() {
                        sink.extend_from_slice(&chunk[..read]);
                    }
                }
            }
        }
    });
    Some(Drain { buffer, handle })
}

/// Waits until the drain's pipe closes or `deadline` passes, then returns the
/// captured bytes and whether the pipe had closed.
fn collect_drained(drain: Option<Drain>, deadline: Instant) -> (Vec<u8>, bool) {
    let Some(drain) = drain else {
        return (Vec::new(), true);
    };
    while !drain.handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let closed = drain.handle.is_finished();
    let bytes = drain
        .buffer
        .lock()
        .map(|buffer| buffer.clone())
        .unwrap_or_default();
    (bytes, closed)
}

fn render_command_output(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let mut result = String::new();
    if !stdout.is_empty() {
        result.push_str(stdout.trim_end());
    }
    if !stderr.is_empty() {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(&format!("[stderr] {}", stderr.trim_end()));
    }
    let mut result = keep_head_and_tail(result, RUN_COMMAND_OUTPUT_CAP_BYTES);
    if result.is_empty() {
        return if status.success() {
            "ok (no output)".to_owned()
        } else {
            format!("exited with code {}", exit_code_label(status))
        };
    }
    // The exit status of a failing command is part of the answer: without it
    // the model has to guess from the text whether a build or test passed.
    if !status.success() {
        result.push_str(&format!("\n[exit code {}]", exit_code_label(status)));
    }
    result
}

fn exit_code_label(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => code.to_string(),
        None => "none (terminated by a signal)".to_owned(),
    }
}

/// Shortens `text` to about `max_bytes` by cutting out its middle, keeping
/// [`RUN_COMMAND_OUTPUT_HEAD_BYTES`] of the start and the rest of the budget
/// from the end, with a marker saying how much was dropped. Cuts land on
/// UTF-8 character boundaries.
fn keep_head_and_tail(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let head_bytes = RUN_COMMAND_OUTPUT_HEAD_BYTES.min(max_bytes / 2);
    let tail_bytes = max_bytes - head_bytes;
    let mut head_end = head_bytes;
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len() - tail_bytes;
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let omitted = tail_start - head_end;
    format!(
        "{}\n...[truncated: {omitted} bytes omitted from the middle]...\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// Stops the shell and everything it spawned: the Unix process group (the
/// child was started as its own group leader) or the Windows process tree
/// (`cmd /C` children such as a dev server survive killing cmd.exe alone).
fn terminate_process_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let process_group = format!("-{}", child.id());
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(&process_group)
            .status();
        thread::sleep(Duration::from_millis(500));
        let _ = Command::new("kill")
            .arg("-KILL")
            .arg(&process_group)
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID"])
            .arg(child.id().to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Reads a whole text file for editing: regular files only, at most
/// [`MAX_TEXT_FILE_BYTES`], valid UTF-8.
fn read_text_file(target: &Path) -> Result<String, String> {
    let metadata =
        std::fs::metadata(target).map_err(|error| format!("{}: {error}", target.display()))?;
    if !metadata.is_file() {
        return Err(format!("not a regular file: {}", target.display()));
    }
    if metadata.len() > MAX_TEXT_FILE_BYTES {
        return Err(format!(
            "{} is {} bytes, larger than the {MAX_TEXT_FILE_BYTES}-byte limit for text tools",
            target.display(),
            metadata.len()
        ));
    }
    let bytes = std::fs::read(target).map_err(|error| format!("{}: {error}", target.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("not valid UTF-8 text: {}", target.display()))
}

/// Returns lines `offset..offset + limit` (1-based) of a text file, each
/// prefixed with its line number and a tab, plus a header naming the range.
fn read_file_lines(
    target: &Path,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Result<String, String> {
    let content = read_text_file(target)?;
    let total_lines = content.lines().count();
    let first = usize::try_from(offset.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
    let count = limit
        .and_then(|limit| usize::try_from(limit).ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(READ_FILE_DEFAULT_LINE_LIMIT);
    if total_lines == 0 {
        return Ok(format!("{} is empty", target.display()));
    }
    if first > total_lines {
        return Err(format!(
            "offset {first} is past the end of {} ({total_lines} lines)",
            target.display()
        ));
    }
    let width = total_lines.to_string().len();
    let mut out = String::new();
    let mut last = first;
    for (index, line) in content.lines().enumerate().skip(first - 1).take(count) {
        let number = index + 1;
        last = number;
        out.push_str(&format!("{number:>width$}\t{line}\n"));
        if out.len() > READ_FILE_OUTPUT_CAP_BYTES {
            out.push_str("...[truncated: output cap reached; read a smaller range]\n");
            break;
        }
    }
    let more = if last < total_lines {
        format!("; continue with offset {}", last + 1)
    } else {
        String::new()
    };
    Ok(format!(
        "{} (lines {first}-{last} of {total_lines}{more})\n{out}",
        target.display()
    ))
}

/// Replaces `old_string` with `new_string` in a text file. Exactly one match
/// is required unless `replace_all` is set. When the file uses CRLF line
/// endings and the strings use LF (as models write them), the match is retried
/// with CRLF so Windows files can be edited too.
fn edit_file(
    target: &Path,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<String, String> {
    if old_string.is_empty() {
        return Err(
            "old_string is empty; use write_file to create a file or replace its whole content"
                .to_owned(),
        );
    }
    if old_string == new_string {
        return Err("old_string and new_string are identical; nothing to change".to_owned());
    }
    let content = read_text_file(target)?;
    let (old_text, new_text) = if !content.contains(old_string)
        && content.contains("\r\n")
        && old_string.contains('\n')
        && !old_string.contains("\r\n")
    {
        (
            old_string.replace('\n', "\r\n"),
            new_string.replace('\n', "\r\n"),
        )
    } else {
        (old_string.to_owned(), new_string.to_owned())
    };
    let occurrences = content.matches(old_text.as_str()).count();
    if occurrences == 0 {
        return Err(format!(
            "old_string was not found in {}. Read the file again and copy the exact current text (whitespace and indentation included, without line-number prefixes)",
            target.display()
        ));
    }
    if occurrences > 1 && !replace_all {
        return Err(format!(
            "old_string occurs {occurrences} times in {}; include more surrounding lines to make it unique, or set replace_all to true",
            target.display()
        ));
    }
    let first_line = content
        .find(old_text.as_str())
        .map(|byte| content[..byte].matches('\n').count() + 1)
        .unwrap_or(1);
    let updated = if replace_all {
        content.replace(old_text.as_str(), &new_text)
    } else {
        content.replacen(old_text.as_str(), &new_text, 1)
    };
    std::fs::write(target, &updated).map_err(|error| format!("{}: {error}", target.display()))?;
    let replaced = if replace_all { occurrences } else { 1 };
    let noun = if replaced == 1 {
        "occurrence"
    } else {
        "occurrences"
    };
    Ok(format!(
        "edited {}: replaced {replaced} {noun} (first at line {first_line})",
        target.display()
    ))
}

/// One `update_plan` item.
struct PlanItem<'a> {
    step: &'a str,
    status: &'a str,
}

fn plan_items(args: &serde_json::Value) -> Result<Vec<PlanItem<'_>>, String> {
    let items = args["items"]
        .as_array()
        .ok_or("items must be an array of {step, status}")?;
    if items.is_empty() {
        return Err("items is empty; send every step of the plan".to_owned());
    }
    items
        .iter()
        .map(|item| {
            let step = item["step"]
                .as_str()
                .map(str::trim)
                .filter(|step| !step.is_empty())
                .ok_or("every item needs a non-empty step")?;
            let status = item["status"].as_str().unwrap_or("pending");
            if !matches!(status, "pending" | "in_progress" | "completed") {
                return Err(format!(
                    "unknown status {status:?}; use pending, in_progress or completed"
                ));
            }
            Ok(PlanItem { step, status })
        })
        .collect()
}

/// The checklist an `update_plan` call records, e.g.
/// `Plan (1/3 done)` followed by `[x]`, `[>]` and `[ ]` lines.
pub(crate) fn render_plan(args: &serde_json::Value) -> Result<String, String> {
    let items = plan_items(args)?;
    let done = items
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let mut out = format!("Plan ({done}/{} done)", items.len());
    for item in &items {
        let mark = match item.status {
            "completed" => "[x]",
            "in_progress" => "[>]",
            _ => "[ ]",
        };
        out.push_str(&format!("\n{mark} {}", item.step));
    }
    Ok(out)
}

/// One-line progress for status lines: `Plan 1/3 · next: write tests`.
fn describe_plan(args_json: &str) -> String {
    let Ok(args) = serde_json::from_str::<serde_json::Value>(args_json) else {
        return "Updating plan".to_owned();
    };
    let Ok(items) = plan_items(&args) else {
        return "Updating plan".to_owned();
    };
    let done = items
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let current = items
        .iter()
        .find(|item| item.status == "in_progress")
        .or_else(|| items.iter().find(|item| item.status == "pending"));
    match current {
        Some(item) => {
            let step: String = item.step.chars().take(60).collect();
            format!("Plan {done}/{} · {step}", items.len())
        }
        None => format!("Plan {done}/{} · all steps done", items.len()),
    }
}

struct SearchOptions<'a> {
    case_insensitive: bool,
    glob: Option<&'a str>,
    max_results: usize,
}

/// The `max_results` argument, defaulted and clamped.
fn result_limit(args: &serde_json::Value) -> usize {
    args["max_results"]
        .as_u64()
        .and_then(|limit| usize::try_from(limit).ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(SEARCH_DEFAULT_RESULTS)
        .min(SEARCH_MAX_RESULTS)
}

/// Builds a matcher for a file glob. A pattern without a `/` matches the file
/// name at any depth (`*.rs`); one with a `/` matches the path relative to
/// the search root (`src/**/*.rs`).
struct FileGlob {
    matcher: globset::GlobMatcher,
    name_only: bool,
}

impl FileGlob {
    fn new(pattern: &str) -> Result<Self, String> {
        let pattern = pattern.trim().trim_start_matches("./");
        let glob = globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| format!("invalid glob {pattern:?}: {error}"))?;
        Ok(Self {
            matcher: glob.compile_matcher(),
            name_only: !pattern.contains('/'),
        })
    }

    fn matches(&self, relative: &Path) -> bool {
        if self.name_only {
            relative
                .file_name()
                .is_some_and(|name| self.matcher.is_match(Path::new(name)))
        } else {
            self.matcher.is_match(relative)
        }
    }
}

/// Files under `root` (or `root` itself when it is a file), honouring
/// .gitignore, .ignore and git exclude files and skipping hidden entries, in
/// path order.
fn walk_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let metadata =
        std::fs::metadata(root).map_err(|error| format!("{}: {error}", root.display()))?;
    if metadata.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut files: Vec<PathBuf> = ignore::WalkBuilder::new(root)
        // Respect .gitignore even outside a git checkout (a fresh scaffold).
        .require_git(false)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(ignore::DirEntry::into_path)
        .collect();
    files.sort();
    Ok(files)
}

fn display_relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let shown = if relative.as_os_str().is_empty() {
        path
    } else {
        relative
    };
    shown.display().to_string().replace('\\', "/")
}

fn search_files(root: &Path, pattern: &str, options: &SearchOptions<'_>) -> Result<String, String> {
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(options.case_insensitive)
        .size_limit(32 * 1024 * 1024)
        .build()
        .map_err(|error| format!("invalid regular expression: {error}"))?;
    let glob = options.glob.map(FileGlob::new).transpose()?;
    let root_is_dir = root.is_dir();
    let mut matches = Vec::new();
    let mut files_with_matches = 0usize;
    let mut truncated = false;
    'files: for path in walk_files(root)? {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if root_is_dir && glob.as_ref().is_some_and(|glob| !glob.matches(relative)) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > MAX_TEXT_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(8_192).any(|byte| *byte == 0) {
            continue; // binary
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut file_matched = false;
        for (index, line) in text.lines().enumerate() {
            if !regex.is_match(line) {
                continue;
            }
            if matches.len() >= options.max_results {
                truncated = true;
                break 'files;
            }
            file_matched = true;
            let preview: String = line
                .trim_end()
                .chars()
                .take(SEARCH_LINE_PREVIEW_CHARS)
                .collect();
            let ellipsis = if line.chars().count() > SEARCH_LINE_PREVIEW_CHARS {
                "…"
            } else {
                ""
            };
            matches.push(format!(
                "{}:{}:{preview}{ellipsis}",
                display_relative(root, &path),
                index + 1
            ));
        }
        if file_matched {
            files_with_matches += 1;
        }
    }
    if matches.is_empty() {
        return Ok(format!(
            "no matches for {pattern:?} under {}",
            root.display()
        ));
    }
    let mut out = matches.join("\n");
    if truncated {
        out.push_str(&format!(
            "\n...[stopped at {} matches; narrow the pattern, path or glob, or raise max_results]",
            options.max_results
        ));
    } else {
        out.push_str(&format!(
            "\n[{} matches in {files_with_matches} files]",
            matches.len()
        ));
    }
    Ok(out)
}

fn find_files(root: &Path, pattern: &str, max_results: usize) -> Result<String, String> {
    let glob = FileGlob::new(pattern)?;
    let mut found = Vec::new();
    let mut truncated = false;
    for path in walk_files(root)? {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if !glob.matches(relative) {
            continue;
        }
        if found.len() >= max_results {
            truncated = true;
            break;
        }
        found.push(display_relative(root, &path));
    }
    if found.is_empty() {
        return Ok(format!(
            "no files match {pattern:?} under {}",
            root.display()
        ));
    }
    let count = found.len();
    let mut out = found.join("\n");
    if truncated {
        out.push_str(&format!(
            "\n...[stopped at {max_results} files; narrow the pattern or raise max_results]"
        ));
    } else {
        out.push_str(&format!("\n[{count} files]"));
    }
    Ok(out)
}

/// Whether a tool result reports a failure: an `error:` result from any
/// tool, or a `run_command` whose command exited non-zero.
pub(crate) fn tool_result_failed(name: &str, result: &str) -> bool {
    result.starts_with("error:")
        || (name == "run_command"
            && (result.starts_with("exited with code ")
                || result
                    .rsplit_once('\n')
                    .map_or(result, |(_, last)| last)
                    .starts_with("[exit code ")))
}

pub(crate) fn resolve_tool_path(working_dir: &Path, path_str: &str) -> PathBuf {
    let path = Path::new(path_str);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        working_dir.join(path)
    }
}

pub(crate) fn build_agent_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "read_file".to_owned(),
            description: "Read a text file. Without offset/limit it returns the whole file (up to 200 KB). With offset and/or limit it returns that range of lines, each prefixed with its line number and a tab, e.g. \"  42\\tfn main() {\"; the numbers are not part of the file, so never copy them into edit_file. Use ranges for large files and to look around a search_files hit.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the file (absolute or relative to the working directory)" },
                    "offset": { "type": "integer", "description": "1-based line number to start reading from" },
                    "limit": { "type": "integer", "description": "Maximum number of lines to return (default 2000 when offset is given)" }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "edit_file".to_owned(),
            description: "Change an existing file by replacing an exact string. old_string must match the current file text exactly, including indentation and line breaks, and must occur exactly once unless replace_all is true; include a few surrounding lines to make it unique. Prefer this over write_file for every change to an existing file: it is faster, cheaper and cannot drop unrelated code. Read the file first so old_string is current.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the file to change" },
                    "old_string": { "type": "string", "description": "Exact text to replace (without read_file line-number prefixes)" },
                    "new_string": { "type": "string", "description": "Replacement text" },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence instead of requiring exactly one (default false)" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolDefinition {
            name: "write_file".to_owned(),
            description: "Create a new file, or replace a file's entire content. Creates missing parent directories. Use edit_file instead to change part of an existing file.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the file (absolute or relative to the working directory)" },
                    "content": { "type": "string", "description": "Complete file content to write" }
                },
                "required": ["path", "content"]
            }),
        },
        ToolDefinition {
            name: "search_files".to_owned(),
            description: "Search file contents with a regular expression (Rust regex syntax, like ripgrep). Skips files ignored by .gitignore, hidden files, binary files and files over 4 MB. Returns matches as path:line:text, sorted by path. Use it to find definitions, usages and error messages before reading files.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression to search for, e.g. \"fn\\s+parse_config\" or \"TODO|FIXME\"" },
                    "path": { "type": "string", "description": "File or directory to search (default: the working directory)" },
                    "glob": { "type": "string", "description": "Only search files matching this glob, e.g. \"*.rs\" or \"src/**/*.ts\"" },
                    "case_insensitive": { "type": "boolean", "description": "Match case-insensitively (default false)" },
                    "max_results": { "type": "integer", "description": "Maximum matching lines to return (default 200, at most 1000)" }
                },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "find_files".to_owned(),
            description: "Find files by name or path glob, e.g. \"*.rs\", \"**/test_*.py\" or \"src/**/index.ts\". A pattern without a slash matches file names at any depth. Skips .gitignore'd and hidden files. Returns paths relative to the search directory, sorted.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob to match" },
                    "path": { "type": "string", "description": "Directory to search (default: the working directory)" },
                    "max_results": { "type": "integer", "description": "Maximum paths to return (default 200, at most 1000)" }
                },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "update_plan".to_owned(),
            description: "Record your plan as a checklist and keep it current. Call it before starting any task with more than two steps, and again whenever a step starts or finishes; send the whole list every time, with exactly one step in_progress while you work. The developer sees it as your progress.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "description": "Every step of the plan, in order",
                        "items": {
                            "type": "object",
                            "properties": {
                                "step": { "type": "string", "description": "Short description of the step" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                            },
                            "required": ["step", "status"]
                        }
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDefinition {
            name: "list_directory".to_owned(),
            description: "List the files and directories directly inside a directory (directories end with /). Supports absolute paths, relative paths and .. traversal.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to list (default: the working directory)" }
                },
                "required": []
            }),
        },
        ToolDefinition {
            name: "create_directory".to_owned(),
            description: "Create a directory and any missing parent directories.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the directory to create" }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "change_directory".to_owned(),
            description: "Change the working directory for all later tool calls. Supports absolute paths and .. traversal.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory to change to (absolute or relative)" }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "run_command".to_owned(),
            description: "Run a shell command (sh -c on Linux/macOS, cmd /C on Windows) and return its combined output; a failing command ends with [exit code N]. Use it to build, test, lint, run git and project scripts. stdin is closed, so interactive prompts fail: pass flags such as --yes. Output over 30 KB keeps its start and end. Do not start long-running servers or watchers in the foreground.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command to run" },
                    "working_dir": { "type": "string", "description": "Directory to run the command in (default: the working directory)" },
                    "timeout_secs": { "type": "integer", "description": "Seconds before the command is stopped (default 120, at most 900); raise it for slow builds, installs and full test suites" }
                },
                "required": ["command"]
            }),
        },
    ]
}

pub(crate) fn execute_tool_call(working_dir: &mut PathBuf, name: &str, arguments: &str) -> String {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(e) => return format!("error: bad tool arguments: {e}"),
    };

    match name {
        "write_file" => {
            let Some(path_str) = args["path"].as_str() else {
                return "error: missing path argument".to_owned();
            };
            let Some(content) = args["content"].as_str() else {
                return "error: missing content argument".to_owned();
            };
            let target = resolve_tool_path(working_dir, path_str);
            if let Some(parent) = target.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return format!("error: failed to create directories: {e}");
                }
            }
            match std::fs::write(&target, content) {
                Ok(()) => format!("wrote {} bytes to {}", content.len(), target.display()),
                Err(e) => format!("error: {e}"),
            }
        }
        "read_file" => {
            let Some(path_str) = args["path"].as_str() else {
                return "error: missing path argument".to_owned();
            };
            let target = resolve_tool_path(working_dir, path_str);
            let offset = args["offset"].as_u64();
            let limit = args["limit"].as_u64();
            if offset.is_some() || limit.is_some() {
                return read_file_lines(&target, offset, limit)
                    .unwrap_or_else(|error| format!("error: {error}"));
            }
            match read_file_capped(&target) {
                Ok(content) => content,
                Err(e) => format!("error: {e}"),
            }
        }
        "edit_file" => {
            let Some(path_str) = args["path"].as_str() else {
                return "error: missing path argument".to_owned();
            };
            let Some(old_string) = args["old_string"].as_str() else {
                return "error: missing old_string argument".to_owned();
            };
            let Some(new_string) = args["new_string"].as_str() else {
                return "error: missing new_string argument".to_owned();
            };
            let replace_all = args["replace_all"].as_bool().unwrap_or(false);
            let target = resolve_tool_path(working_dir, path_str);
            edit_file(&target, old_string, new_string, replace_all)
                .unwrap_or_else(|error| format!("error: {error}"))
        }
        "search_files" => {
            let Some(pattern) = args["pattern"].as_str() else {
                return "error: missing pattern argument".to_owned();
            };
            let root = resolve_tool_path(working_dir, args["path"].as_str().unwrap_or("."));
            let options = SearchOptions {
                case_insensitive: args["case_insensitive"].as_bool().unwrap_or(false),
                glob: args["glob"].as_str().filter(|glob| !glob.trim().is_empty()),
                max_results: result_limit(&args),
            };
            search_files(&root, pattern, &options).unwrap_or_else(|error| format!("error: {error}"))
        }
        "update_plan" => render_plan(&args).unwrap_or_else(|error| format!("error: {error}")),
        "find_files" => {
            let Some(pattern) = args["pattern"].as_str() else {
                return "error: missing pattern argument".to_owned();
            };
            let root = resolve_tool_path(working_dir, args["path"].as_str().unwrap_or("."));
            find_files(&root, pattern, result_limit(&args))
                .unwrap_or_else(|error| format!("error: {error}"))
        }
        "list_directory" => {
            let path_str = args["path"].as_str().unwrap_or(".");
            let target = resolve_tool_path(working_dir, path_str);
            match std::fs::read_dir(&target) {
                Ok(entries) => {
                    let mut names: Vec<String> = entries
                        .filter_map(|e| e.ok())
                        .map(|e| {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if e.path().is_dir() {
                                format!("{name}/")
                            } else {
                                name
                            }
                        })
                        .collect();
                    names.sort();
                    if names.is_empty() {
                        format!("(empty) — {}", target.display())
                    } else {
                        format!("{}\n---\n{}", target.display(), names.join("\n"))
                    }
                }
                Err(e) => format!("error: {e}"),
            }
        }
        "create_directory" => {
            let Some(path_str) = args["path"].as_str() else {
                return "error: missing path argument".to_owned();
            };
            let target = resolve_tool_path(working_dir, path_str);
            match std::fs::create_dir_all(&target) {
                Ok(()) => format!("created {}", target.display()),
                Err(e) => format!("error: {e}"),
            }
        }
        "change_directory" => {
            let Some(path_str) = args["path"].as_str() else {
                return "error: missing path argument".to_owned();
            };
            let target = resolve_tool_path(working_dir, path_str);
            match target.canonicalize() {
                Ok(canonical) if canonical.is_dir() => {
                    *working_dir = canonical;
                    format!("cwd: {}", working_dir.display())
                }
                Ok(_) => format!("error: not a directory: {path_str}"),
                Err(e) => format!("error: {e}"),
            }
        }
        "run_command" => {
            let Some(cmd) = args["command"].as_str() else {
                return "error: missing command argument".to_owned();
            };
            let cmd_dir = if let Some(dir_str) = args["working_dir"].as_str() {
                resolve_tool_path(working_dir, dir_str)
            } else {
                working_dir.clone()
            };
            let timeout = args["timeout_secs"]
                .as_u64()
                .filter(|seconds| *seconds > 0)
                .map(|seconds| Duration::from_secs(seconds.min(RUN_COMMAND_MAX_TIMEOUT_SECS)))
                .unwrap_or(RUN_COMMAND_TIMEOUT);
            run_shell_command(cmd, &cmd_dir, timeout)
        }
        unknown => format!("error: unknown tool: {unknown}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn truncate_on_char_boundary_never_splits_a_codepoint() {
        // A 2-byte 'é' straddling the limit must not panic; truncation backs up
        // to the boundary before it.
        let mut text = format!("{}é tail", "a".repeat(9));
        truncate_on_char_boundary(&mut text, 10);
        assert_eq!(text, "a".repeat(9));

        let mut ascii = "abcdef".to_owned();
        truncate_on_char_boundary(&mut ascii, 3);
        assert_eq!(ascii, "abc");

        let mut short = "hi".to_owned();
        truncate_on_char_boundary(&mut short, 10);
        assert_eq!(short, "hi");
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn create(name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "raptor-agent-tools-{name}-{}-{nonce}",
                std::process::id()
            ));

            fs::create_dir_all(&path).unwrap();

            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn platform_shell_matches_the_host_os() {
        let (program, flag) = platform_shell();
        if cfg!(windows) {
            assert_eq!((program, flag), ("cmd", "/C"));
        } else {
            assert_eq!((program, flag), ("sh", "-c"));
        }
    }

    #[test]
    fn agent_tools_expose_expected_tool_names() {
        let names: Vec<String> = build_agent_tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect();

        assert_eq!(
            names,
            vec![
                "read_file",
                "edit_file",
                "write_file",
                "search_files",
                "find_files",
                "update_plan",
                "list_directory",
                "create_directory",
                "change_directory",
                "run_command",
            ]
        );
    }

    #[test]
    fn every_agent_tool_has_an_explicit_policy_arm() {
        // Deny-by-default would silently refuse a new tool whose policy arm was
        // forgotten; make that a test failure instead.
        let policy = crate::tool_policy::ToolPolicy::new(std::env::temp_dir());
        for tool in build_agent_tools() {
            let arguments = r#"{"path":"x","command":"true","pattern":"x","old_string":"a","new_string":"b","content":""}"#;
            let decision = policy.evaluate(&std::env::temp_dir(), &tool.name, arguments);
            assert!(
                !matches!(
                    decision,
                    crate::tool_policy::PolicyDecision::Deny { ref reason } if reason.contains("not permitted by policy")
                ),
                "{} has no policy arm",
                tool.name
            );
        }
    }

    fn call(working_dir: &Path, name: &str, arguments: serde_json::Value) -> String {
        let mut working_dir = working_dir.to_path_buf();
        execute_tool_call(&mut working_dir, name, &arguments.to_string())
    }

    #[test]
    fn edit_file_replaces_one_unique_occurrence() {
        let test_dir = TestDir::create("edit-unique");
        fs::write(test_dir.path.join("lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();

        let result = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "lib.rs", "old_string": "fn b() {}", "new_string": "fn b() -> u8 { 1 }"}),
        );

        assert!(result.starts_with("edited "), "{result}");
        assert!(result.contains("first at line 2"), "{result}");
        assert_eq!(
            fs::read_to_string(test_dir.path.join("lib.rs")).unwrap(),
            "fn a() {}\nfn b() -> u8 { 1 }\n"
        );
    }

    #[test]
    fn edit_file_refuses_missing_ambiguous_and_no_op_edits() {
        let test_dir = TestDir::create("edit-refusals");
        let file = test_dir.path.join("notes.txt");
        fs::write(&file, "x = 1\nx = 1\n").unwrap();

        let missing = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "notes.txt", "old_string": "y = 2", "new_string": "y = 3"}),
        );
        assert!(
            missing.starts_with("error: old_string was not found"),
            "{missing}"
        );

        let ambiguous = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "notes.txt", "old_string": "x = 1", "new_string": "x = 2"}),
        );
        assert!(ambiguous.contains("occurs 2 times"), "{ambiguous}");

        let no_op = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "notes.txt", "old_string": "x = 1", "new_string": "x = 1"}),
        );
        assert!(no_op.starts_with("error:"), "{no_op}");

        let empty = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "notes.txt", "old_string": "", "new_string": "z"}),
        );
        assert!(empty.contains("use write_file"), "{empty}");

        assert_eq!(fs::read_to_string(&file).unwrap(), "x = 1\nx = 1\n");
    }

    #[test]
    fn edit_file_replace_all_and_crlf_files() {
        let test_dir = TestDir::create("edit-all-crlf");
        fs::write(test_dir.path.join("a.txt"), "old old old").unwrap();
        let all = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "a.txt", "old_string": "old", "new_string": "new", "replace_all": true}),
        );
        assert!(all.contains("replaced 3 occurrences"), "{all}");
        assert_eq!(
            fs::read_to_string(test_dir.path.join("a.txt")).unwrap(),
            "new new new"
        );

        // A Windows file edited with the LF strings models write.
        fs::write(test_dir.path.join("win.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let crlf = call(
            &test_dir.path,
            "edit_file",
            serde_json::json!({"path": "win.txt", "old_string": "one\ntwo", "new_string": "one\n2"}),
        );
        assert!(crlf.starts_with("edited "), "{crlf}");
        assert_eq!(
            fs::read_to_string(test_dir.path.join("win.txt")).unwrap(),
            "one\r\n2\r\nthree\r\n"
        );
    }

    #[test]
    fn read_file_ranges_are_numbered_and_bounded() {
        let test_dir = TestDir::create("read-range");
        let text: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        fs::write(test_dir.path.join("ten.txt"), text).unwrap();

        let middle = call(
            &test_dir.path,
            "read_file",
            serde_json::json!({"path": "ten.txt", "offset": 4, "limit": 3}),
        );
        assert!(
            middle.contains("(lines 4-6 of 10; continue with offset 7)"),
            "{middle}"
        );
        assert!(
            middle.contains(" 4\tline 4\n 5\tline 5\n 6\tline 6\n"),
            "{middle}"
        );
        assert!(!middle.contains("line 7"), "{middle}");

        let tail = call(
            &test_dir.path,
            "read_file",
            serde_json::json!({"path": "ten.txt", "offset": 9}),
        );
        assert!(tail.contains("(lines 9-10 of 10)"), "{tail}");

        let past_end = call(
            &test_dir.path,
            "read_file",
            serde_json::json!({"path": "ten.txt", "offset": 11}),
        );
        assert!(
            past_end.starts_with("error: offset 11 is past the end"),
            "{past_end}"
        );

        // Without a range the whole file comes back unnumbered, as before.
        let whole = call(
            &test_dir.path,
            "read_file",
            serde_json::json!({"path": "ten.txt"}),
        );
        assert!(whole.starts_with("line 1\n"), "{whole}");
    }

    #[test]
    fn search_files_honours_gitignore_globs_case_and_limits() {
        let test_dir = TestDir::create("search");
        fs::create_dir_all(test_dir.path.join("src")).unwrap();
        fs::create_dir_all(test_dir.path.join("target")).unwrap();
        fs::write(test_dir.path.join(".gitignore"), "target/\n").unwrap();
        fs::write(
            test_dir.path.join("src/main.rs"),
            "fn main() {\n    parse_config();\n}\n",
        )
        .unwrap();
        fs::write(
            test_dir.path.join("src/notes.md"),
            "Parse_Config is documented here\n",
        )
        .unwrap();
        fs::write(test_dir.path.join("target/gen.rs"), "parse_config();\n").unwrap();
        fs::write(test_dir.path.join("src/blob.bin"), b"parse_config\0\0").unwrap();

        let all = call(
            &test_dir.path,
            "search_files",
            serde_json::json!({"pattern": "parse_config"}),
        );
        assert!(all.contains("src/main.rs:2:    parse_config();"), "{all}");
        assert!(
            !all.contains("target/"),
            "ignored directory searched: {all}"
        );
        assert!(!all.contains("blob.bin"), "binary file searched: {all}");
        assert!(
            !all.contains("notes.md"),
            "case-sensitive by default: {all}"
        );

        let insensitive = call(
            &test_dir.path,
            "search_files",
            serde_json::json!({"pattern": "parse_config", "case_insensitive": true, "glob": "*.md"}),
        );
        assert!(insensitive.contains("src/notes.md:1:"), "{insensitive}");
        assert!(!insensitive.contains("main.rs"), "{insensitive}");

        let limited = call(
            &test_dir.path,
            "search_files",
            serde_json::json!({"pattern": ".", "max_results": 1}),
        );
        assert!(limited.contains("[stopped at 1 matches"), "{limited}");

        let invalid = call(
            &test_dir.path,
            "search_files",
            serde_json::json!({"pattern": "("}),
        );
        assert!(
            invalid.starts_with("error: invalid regular expression"),
            "{invalid}"
        );

        let none = call(
            &test_dir.path,
            "search_files",
            serde_json::json!({"pattern": "zzz_nothing"}),
        );
        assert!(none.starts_with("no matches"), "{none}");
    }

    #[test]
    fn find_files_matches_names_anywhere_and_paths_from_the_root() {
        let test_dir = TestDir::create("find");
        fs::create_dir_all(test_dir.path.join("src/nested")).unwrap();
        fs::create_dir_all(test_dir.path.join("node_modules/pkg")).unwrap();
        fs::write(test_dir.path.join(".gitignore"), "node_modules/\n").unwrap();
        fs::write(test_dir.path.join("src/lib.rs"), "").unwrap();
        fs::write(test_dir.path.join("src/nested/deep.rs"), "").unwrap();
        fs::write(test_dir.path.join("node_modules/pkg/index.rs"), "").unwrap();
        fs::write(test_dir.path.join("README.md"), "").unwrap();

        let by_name = call(
            &test_dir.path,
            "find_files",
            serde_json::json!({"pattern": "*.rs"}),
        );
        assert!(
            by_name.contains("src/lib.rs\nsrc/nested/deep.rs"),
            "{by_name}"
        );
        assert!(!by_name.contains("node_modules"), "{by_name}");
        assert!(by_name.ends_with("[2 files]"), "{by_name}");

        let by_path = call(
            &test_dir.path,
            "find_files",
            serde_json::json!({"pattern": "src/*.rs"}),
        );
        assert!(by_path.contains("src/lib.rs"), "{by_path}");
        assert!(
            !by_path.contains("deep.rs"),
            "a single * must not cross directories: {by_path}"
        );

        let recursive = call(
            &test_dir.path,
            "find_files",
            serde_json::json!({"pattern": "src/**/*.rs"}),
        );
        assert!(recursive.contains("src/nested/deep.rs"), "{recursive}");

        let none = call(
            &test_dir.path,
            "find_files",
            serde_json::json!({"pattern": "*.py"}),
        );
        assert!(none.starts_with("no files match"), "{none}");
    }

    #[test]
    fn update_plan_renders_a_checklist_and_a_status_line() {
        let args = serde_json::json!({"items": [
            {"step": "read the parser", "status": "completed"},
            {"step": "fix the off-by-one", "status": "in_progress"},
            {"step": "run the tests", "status": "pending"}
        ]});
        let rendered = call(Path::new("."), "update_plan", args.clone());
        assert_eq!(
            rendered,
            "Plan (1/3 done)\n[x] read the parser\n[>] fix the off-by-one\n[ ] run the tests"
        );
        assert_eq!(
            describe_tool_call("update_plan", &args.to_string()),
            "Plan 1/3 · fix the off-by-one"
        );

        let bad = call(
            Path::new("."),
            "update_plan",
            serde_json::json!({"items": [{"step": "x", "status": "done"}]}),
        );
        assert!(bad.starts_with("error: unknown status"), "{bad}");
        let empty = call(
            Path::new("."),
            "update_plan",
            serde_json::json!({"items": []}),
        );
        assert!(empty.starts_with("error:"), "{empty}");
    }

    #[test]
    fn keep_head_and_tail_preserves_both_ends_on_char_boundaries() {
        let text = format!(
            "{}{}{}",
            "a".repeat(15_000),
            "é".repeat(10_000),
            "z".repeat(15_000)
        );
        let kept = keep_head_and_tail(text, RUN_COMMAND_OUTPUT_CAP_BYTES);
        assert!(kept.starts_with(&"a".repeat(1_000)));
        assert!(kept.ends_with(&"z".repeat(1_000)));
        assert!(kept.contains("bytes omitted from the middle"));
        assert!(kept.len() < RUN_COMMAND_OUTPUT_CAP_BYTES + 100);
        assert_eq!(keep_head_and_tail("short".to_owned(), 100), "short");
    }

    #[test]
    fn resolve_tool_path_joins_relative_and_keeps_absolute_paths() {
        let working_dir = Path::new("/work/project");

        assert_eq!(
            resolve_tool_path(working_dir, "src/main.rs"),
            PathBuf::from("/work/project/src/main.rs")
        );
        assert_eq!(
            resolve_tool_path(working_dir, "/etc/hosts"),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn describe_tool_call_surfaces_effective_shell_command() {
        assert_eq!(
            describe_tool_call("run_command", "{\"command\":\"cd /tmp && cargo test\"}"),
            "Running Rust tests"
        );
        assert_eq!(
            describe_tool_call("write_file", "{\"path\":\"a\",\"content\":\"b\"}"),
            "Writing project file"
        );
    }

    #[test]
    fn execute_tool_call_writes_and_reads_files_relative_to_working_dir() {
        let test_dir = TestDir::create("write-read");
        let mut working_dir = test_dir.path.clone();

        let write_result = execute_tool_call(
            &mut working_dir,
            "write_file",
            "{\"path\":\"nested/note.txt\",\"content\":\"raptor\"}",
        );
        assert!(write_result.starts_with("wrote 6 bytes"), "{write_result}");

        let read_result = execute_tool_call(
            &mut working_dir,
            "read_file",
            "{\"path\":\"nested/note.txt\"}",
        );
        assert_eq!(read_result, "raptor");
    }

    #[test]
    fn execute_tool_call_change_directory_updates_working_dir() {
        let test_dir = TestDir::create("chdir");
        fs::create_dir_all(test_dir.path.join("inner")).unwrap();
        let mut working_dir = test_dir.path.clone();

        let result =
            execute_tool_call(&mut working_dir, "change_directory", "{\"path\":\"inner\"}");

        assert!(result.starts_with("cwd: "), "{result}");
        assert_eq!(
            working_dir,
            test_dir.path.join("inner").canonicalize().unwrap()
        );
    }

    #[test]
    fn execute_tool_call_rejects_unknown_tools_and_bad_arguments() {
        let mut working_dir = std::env::temp_dir();

        assert_eq!(
            execute_tool_call(&mut working_dir, "delete_everything", "{}"),
            "error: unknown tool: delete_everything"
        );
        assert!(
            execute_tool_call(&mut working_dir, "write_file", "not json")
                .starts_with("error: bad tool arguments")
        );
        assert_eq!(
            execute_tool_call(&mut working_dir, "write_file", "{\"content\":\"x\"}"),
            "error: missing path argument"
        );
    }

    #[test]
    fn read_file_output_is_capped_with_a_truncation_marker() {
        let test_dir = TestDir::create("read-cap");
        let mut working_dir = test_dir.path.clone();
        fs::write(
            test_dir.path.join("big.log"),
            "x".repeat(READ_FILE_OUTPUT_CAP_BYTES + 5_000),
        )
        .unwrap();

        let result = execute_tool_call(&mut working_dir, "read_file", "{\"path\":\"big.log\"}");

        assert!(
            result.ends_with("...[truncated: showing the first 200000 of 205000 bytes]"),
            "{}",
            &result[result.len().saturating_sub(80)..]
        );
        assert!(result.len() < READ_FILE_OUTPUT_CAP_BYTES + 200);
    }

    #[test]
    fn read_file_refuses_anything_but_a_regular_file() {
        let test_dir = TestDir::create("read-dir");
        let mut working_dir = test_dir.path.clone();
        fs::create_dir(test_dir.path.join("src")).unwrap();

        let result = execute_tool_call(&mut working_dir, "read_file", "{\"path\":\"src\"}");

        assert!(
            result.starts_with("error: not a regular file: "),
            "{result}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_file_refuses_device_files_instead_of_reading_them_forever() {
        let mut working_dir = std::env::temp_dir();

        // `/dev/zero` never reaches EOF; reading it whole would never return.
        let result = execute_tool_call(&mut working_dir, "read_file", "{\"path\":\"/dev/zero\"}");

        assert!(
            result.starts_with("error: not a regular file: "),
            "{result}"
        );
    }

    #[test]
    fn read_file_rejects_binary_content() {
        let test_dir = TestDir::create("read-binary");
        let mut working_dir = test_dir.path.clone();
        fs::write(test_dir.path.join("blob.bin"), [0xff, 0xfe, 0x00, b'A']).unwrap();

        let result = execute_tool_call(&mut working_dir, "read_file", "{\"path\":\"blob.bin\"}");

        assert!(
            result.starts_with("error: not valid UTF-8 text: "),
            "{result}"
        );
    }

    #[test]
    fn read_file_cap_cuts_cleanly_through_a_multibyte_character() {
        let test_dir = TestDir::create("read-multibyte");
        let mut working_dir = test_dir.path.clone();
        // Two bytes per character, so the cap lands between the bytes of one.
        fs::write(
            test_dir.path.join("accents.txt"),
            "\u{e9}".repeat(READ_FILE_OUTPUT_CAP_BYTES / 2 + 1),
        )
        .unwrap();

        let result = execute_tool_call(&mut working_dir, "read_file", "{\"path\":\"accents.txt\"}");

        assert!(
            result.ends_with("...[truncated: showing the first 200000 of 200002 bytes]"),
            "{}",
            &result[result.len().saturating_sub(80)..]
        );
        assert!(
            !result.contains('\u{fffd}'),
            "a cut through a character must not leave a replacement character"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_command_returns_when_a_background_process_keeps_the_pipe_open() {
        let test_dir = TestDir::create("background");

        // The shell exits at once; the backgrounded sleep inherits stdout and
        // holds the pipe open well past the drain grace period.
        let started = Instant::now();
        let result = run_shell_command(
            "sleep 5 & echo started",
            &test_dir.path,
            Duration::from_secs(30),
        );

        assert!(started.elapsed() < Duration::from_secs(5), "{result}");
        assert!(result.starts_with("started"), "{result}");
        assert!(
            result.contains("[note] a background process started by this command is still running"),
            "{result}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_command_drains_output_larger_than_the_pipe_buffer() {
        let test_dir = TestDir::create("big-output");

        // 300 KiB is far past the 64 KiB kernel pipe buffer. Before stdout was
        // drained concurrently, the child blocked on write() forever and the
        // call surfaced as a bogus execution-limit error.
        let result = run_shell_command(
            "head -c 300000 /dev/zero | tr '\\0' a",
            &test_dir.path,
            Duration::from_secs(10),
        );

        assert!(!result.starts_with("error:"), "{result}");
        assert!(result.contains("bytes omitted from the middle"), "{result}");
        assert!(
            result.len() < RUN_COMMAND_OUTPUT_CAP_BYTES + 100,
            "{}",
            result.len()
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_command_reports_the_exit_code_of_a_failing_command() {
        let test_dir = TestDir::create("exit-code");
        let result = run_shell_command(
            "echo broken; exit 3",
            &test_dir.path,
            Duration::from_secs(10),
        );
        assert_eq!(result, "broken\n[exit code 3]");
    }

    #[test]
    fn python_module_runs_are_described_by_module() {
        assert_eq!(
            describe_shell_command("python3 -m unittest -v"),
            "Running Python module: unittest"
        );
        assert_eq!(
            describe_shell_command("python app.py"),
            "Running Python: app.py"
        );
    }

    #[test]
    fn tool_result_failed_reads_errors_and_exit_codes() {
        assert!(tool_result_failed("read_file", "error: missing"));
        assert!(tool_result_failed("run_command", "boom\n[exit code 2]"));
        assert!(tool_result_failed("run_command", "[exit code 1]"));
        assert!(tool_result_failed("run_command", "exited with code 1"));
        assert!(!tool_result_failed("run_command", "all 12 tests passed"));
        assert!(!tool_result_failed(
            "read_file",
            "line mentions [exit code 3]"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_timed_out_command_still_reports_what_it_printed() {
        let test_dir = TestDir::create("timeout-partial");
        let result = run_shell_command(
            "echo compiling; sleep 5",
            &test_dir.path,
            Duration::from_secs(1),
        );
        assert!(
            result.starts_with("error: command exceeded the 1-second execution limit"),
            "{result}"
        );
        assert!(result.ends_with("compiling"), "{result}");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_honours_a_requested_timeout() {
        let test_dir = TestDir::create("timeout-arg");
        let result = call(
            &test_dir.path,
            "run_command",
            serde_json::json!({"command": "sleep 5", "timeout_secs": 1}),
        );
        assert_eq!(
            result,
            "error: command exceeded the 1-second execution limit and was stopped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_command_reports_the_execution_limit_on_timeout() {
        let test_dir = TestDir::create("timeout");

        let result = run_shell_command("sleep 5", &test_dir.path, Duration::from_secs(1));

        assert_eq!(
            result,
            "error: command exceeded the 1-second execution limit and was stopped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_command_closes_stdin_so_prompting_commands_fail_fast() {
        let test_dir = TestDir::create("stdin");

        // `cat` with an open terminal stdin would wait for input until the
        // execution limit; with stdin closed it sees EOF and exits at once.
        let result = run_shell_command("cat", &test_dir.path, Duration::from_secs(5));

        assert_eq!(result, "ok (no output)");
    }

    #[cfg(unix)]
    #[test]
    fn execute_tool_call_run_command_captures_output() {
        let test_dir = TestDir::create("run");
        let mut working_dir = test_dir.path.clone();

        let result = execute_tool_call(
            &mut working_dir,
            "run_command",
            "{\"command\":\"echo raptor-ok\"}",
        );

        assert_eq!(result, "raptor-ok");
    }
}
