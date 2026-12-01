//! `raptor run "<task>"`: the single-agent tool loop without a terminal UI,
//! for scripts and CI.
//!
//! Progress (narration, tool calls, policy decisions, retries, token usage)
//! goes to stderr as plain lines; the final answer is the command's output on
//! stdout. The tool policy is the same one the REPL enforces: denied actions
//! stay denied, and the gray-zone actions the REPL would ask about (network
//! egress, writes outside the working directory) are declined unless `--yes`
//! approves them.

use std::path::Path;

use raptor_providers::{
    canonical_deepseek_model_id, AgentMessage, DeepSeekReasoningEffort, DeepSeekRequestOptions,
    ModelId, TokenUsage, DEEPSEEK_API_KEY_ENV, DEEPSEEK_API_KEY_URL,
};

use crate::agent_loop::{self, AgentLoopEnd, AgentLoopEvent, AgentLoopUi, ToolOutcome};
use crate::agent_tools::build_agent_tools;
use crate::context_budget::ContextBudgetState;
use crate::tool_policy::{ConfirmationRequest, ToolPolicy};
use crate::{
    agent_system_message, configured_model_id, deepseek_provider_from_saved_or_env_key,
    format_model_display_name, CliError,
};

/// Parsed `raptor run` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// Approve gray-zone actions instead of declining them.
    pub auto_approve: bool,
    /// Thinking effort; `max` when not given, as in the REPL.
    pub effort: Option<DeepSeekReasoningEffort>,
    /// Model id; the configured model (`RAPTOR_MODEL`, `/model`, default) when
    /// not given.
    pub model: Option<String>,
    pub task: String,
}

/// Parses the words after `raptor run`: options first, then the task.
pub(crate) fn parse_run_args(args: &[String]) -> Result<RunOptions, CliError> {
    let mut options = RunOptions {
        auto_approve: false,
        effort: None,
        model: None,
        task: String::new(),
    };
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--yes" | "-y" => options.auto_approve = true,
            "--model" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| CliError::new("--model needs a model id"))?;
                options.model = Some(value.to_owned());
                index += 1;
            }
            "--effort" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| CliError::new("--effort needs low, high or max"))?;
                options.effort = Some(DeepSeekReasoningEffort::parse(value).ok_or_else(|| {
                    CliError::new(format!("unknown effort {value:?}; use low, high or max"))
                })?);
                index += 1;
            }
            "--" => {
                index += 1;
                break;
            }
            flag if flag.starts_with("--") => {
                return Err(CliError::new(format!(
                    "unknown run option {flag}; options are --yes, --model <id>, --effort <low|high|max>"
                )));
            }
            _ => break,
        }
        index += 1;
    }
    options.task = args[index.min(args.len())..].join(" ").trim().to_owned();
    if options.task.is_empty() {
        return Err(CliError::new(
            "run needs a task, e.g. raptor run \"fix the failing test\"",
        ));
    }
    Ok(options)
}

/// Runs one task to completion and returns the final answer.
pub(crate) fn run_headless(current_dir: &Path, options: &RunOptions) -> Result<String, CliError> {
    let provider = deepseek_provider_from_saved_or_env_key().map_err(|_| {
        CliError::new(format!(
            "DeepSeek API key required. Set {DEEPSEEK_API_KEY_ENV} or run `raptor` once to save a key. Get one: {DEEPSEEK_API_KEY_URL}"
        ))
    })?;
    let model_id = match options.model.as_deref() {
        Some(model) => ModelId::new(canonical_deepseek_model_id(model))?,
        None => configured_model_id(),
    };
    let effort = options.effort.unwrap_or(DeepSeekReasoningEffort::Max);
    let request_options = DeepSeekRequestOptions::default().with_reasoning_effort(effort);
    let workspace = current_dir
        .canonicalize()
        .unwrap_or_else(|_| current_dir.to_path_buf());

    eprintln!(
        "raptor run · {} · {} · {}",
        format_model_display_name(model_id.as_str()),
        effort.label(),
        workspace.display()
    );
    if !options.auto_approve {
        eprintln!("  actions that need approval are declined; pass --yes to approve them");
    }

    let tools = build_agent_tools();
    let mut tool_policy = ToolPolicy::new(workspace.clone());
    let mut working_dir = workspace.clone();
    let mut budget = ContextBudgetState::default();
    let mut history = vec![
        agent_system_message(&workspace, false),
        AgentMessage::user(options.task.clone()),
    ];
    let mut ui = HeadlessUi::new(options.auto_approve);
    let mut context = agent_loop::AgentLoopContext {
        budget: &mut budget,
        model_id: &model_id,
        provider: &provider,
        request_options: &request_options,
        // Streamed requests are bounded by the gap between chunks rather than
        // by the whole response, which matters for long max-effort steps.
        streaming: true,
        tool_policy: &mut tool_policy,
        tools: &tools,
        working_dir: &mut working_dir,
    };

    let end = agent_loop::run(&mut context, &mut history, &mut ui)?;
    eprintln!("{}", ui.usage_summary());
    match end {
        AgentLoopEnd::Answered { content, .. } => Ok(format!("{}\n", content.trim())),
        AgentLoopEnd::StepLimit => Err(CliError::new(format!(
            "stopped at the {}-step limit before the task was finished; the work so far is on disk",
            agent_loop::MAX_STEPS
        ))),
        AgentLoopEnd::Cancelled => Err(CliError::new("run cancelled")),
    }
}

/// Plain-line progress on stderr, automatic answers to confirmations, and a
/// running token tally.
struct HeadlessUi {
    auto_approve: bool,
    /// Text streamed in the current step; printed as narration when the step
    /// turns out to call tools (a final answer goes to stdout instead).
    pending_text: String,
    steps: u32,
    tool_calls: u32,
    prompt_tokens: u64,
    cached_tokens: u64,
    completion_tokens: u64,
}

impl HeadlessUi {
    fn new(auto_approve: bool) -> Self {
        Self {
            auto_approve,
            pending_text: String::new(),
            steps: 0,
            tool_calls: 0,
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
        }
    }

    fn record_usage(&mut self, usage: &TokenUsage) {
        self.prompt_tokens += u64::from(usage.prompt_tokens.unwrap_or(0));
        self.cached_tokens += u64::from(usage.prompt_cache_hit_tokens.unwrap_or(0));
        self.completion_tokens += u64::from(usage.completion_tokens.unwrap_or(0));
    }

    fn usage_summary(&self) -> String {
        let cached_percent = (self.cached_tokens * 100)
            .checked_div(self.prompt_tokens)
            .unwrap_or(0);
        format!(
            "done · {} steps · {} tool calls · input {} tokens ({cached_percent}% cached) · output {} tokens",
            self.steps, self.tool_calls, self.prompt_tokens, self.completion_tokens
        )
    }

    fn flush_narration(&mut self) {
        let text = self.pending_text.trim();
        if !text.is_empty() {
            eprintln!("{text}");
        }
        self.pending_text.clear();
    }
}

impl AgentLoopUi for HeadlessUi {
    fn on_event(&mut self, event: AgentLoopEvent) {
        match event {
            AgentLoopEvent::StepStarted { step } => {
                self.steps = step;
                self.pending_text.clear();
            }
            AgentLoopEvent::ContentDelta(text) => self.pending_text.push_str(&text),
            AgentLoopEvent::Narration(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    eprintln!("{text}");
                }
            }
            AgentLoopEvent::Usage(usage) => self.record_usage(&usage),
            AgentLoopEvent::ToolStarted { action, call } => {
                self.flush_narration();
                self.tool_calls += 1;
                eprintln!("→ {action}  [{}]", call.name);
            }
            AgentLoopEvent::ToolFinished { outcome } => match outcome {
                ToolOutcome::Succeeded => eprintln!("  ✓"),
                ToolOutcome::Failed => eprintln!("  ✗ failed (reported to the model)"),
                ToolOutcome::DeniedByPolicy { reason } => {
                    eprintln!("  ✗ blocked by policy: {reason}")
                }
                ToolOutcome::DeclinedByDeveloper { .. } => eprintln!("  ✗ declined"),
            },
            AgentLoopEvent::BudgetNotice(notice) => eprintln!("context: {notice:?}"),
            AgentLoopEvent::Retrying {
                attempt,
                max_attempts,
                reason,
                wait,
            } => {
                self.pending_text.clear();
                eprintln!(
                    "⟳ {reason} — retry {attempt}/{max_attempts} in {}s",
                    wait.as_secs()
                );
            }
            AgentLoopEvent::StepFinished
            | AgentLoopEvent::ToolExecuting { .. }
            | AgentLoopEvent::RoundFinished => {}
        }
    }

    fn confirm(&mut self, request: &ConfirmationRequest) -> bool {
        if self.auto_approve {
            eprintln!("  approved (--yes): {}", request.message);
        } else {
            eprintln!(
                "  declined (run with --yes to approve): {}",
                request.message
            );
        }
        self.auto_approve
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn run_args_take_options_then_the_task() {
        let options = parse_run_args(&words(&[
            "--yes",
            "--model",
            "deepseek-flash",
            "--effort",
            "high",
            "fix",
            "the",
            "tests",
        ]))
        .unwrap();
        assert!(options.auto_approve);
        assert_eq!(options.model.as_deref(), Some("deepseek-flash"));
        assert_eq!(options.effort, Some(DeepSeekReasoningEffort::High));
        assert_eq!(options.task, "fix the tests");

        let plain = parse_run_args(&words(&["add", "a", "README"])).unwrap();
        assert!(!plain.auto_approve);
        assert_eq!(plain.model, None);
        assert_eq!(plain.task, "add a README");

        // Words after the task are part of it, even if they look like flags.
        let dashed = parse_run_args(&words(&["--", "--explain", "this"])).unwrap();
        assert_eq!(dashed.task, "--explain this");
    }

    #[test]
    fn run_args_reject_bad_input() {
        assert!(parse_run_args(&words(&[])).is_err());
        assert!(parse_run_args(&words(&["--yes"])).is_err());
        assert!(parse_run_args(&words(&["--effort", "extreme", "task"])).is_err());
        assert!(parse_run_args(&words(&["--model"])).is_err());
        assert!(parse_run_args(&words(&["--verbose", "task"])).is_err());
    }

    #[test]
    fn confirmations_follow_the_approval_flag() {
        let request = ConfirmationRequest {
            kind: crate::tool_policy::ConfirmationKind::ShellCommand,
            message: "curl example.com".to_owned(),
        };
        assert!(!HeadlessUi::new(false).confirm(&request));
        assert!(HeadlessUi::new(true).confirm(&request));
    }
}
