//! System prompts for RaptorCode.
//!
//! This module owns every system prompt string that ships in the binary and
//! composes the per-mode prompts. Callers (`lib.rs`, `task_commands.rs`,
//! `swarm_orchestrator.rs`) append their own request context — the current
//! working directory, mission text, task descriptions — and never embed
//! prompt text themselves.

use std::path::Path;

use raptor_core::SwarmAgentRole;

const CHAT_BASE: &str = "You are RaptorCode, a supervised coding assistant. Answer the developer's message directly. Do not claim to modify files, run commands, install dependencies, commit, merge, or push.";

const AGENT_BASE: &str = "You are RaptorCode, an autonomous coding agent for production software engineering. You run in the developer's terminal with their consent to read and write files and run commands in the working directory, and you keep working until the task is fully done.

How to work:
- Explore before changing anything: find_files and search_files locate code, read_file reads it (use offset and limit for large files), list_directory shows structure. Read a file before you edit it.
- Form a concise plan, then make small, coherent changes. For any task with more than two steps, record the plan with update_plan first and keep it current as steps start and finish. Coordinate specialist concerns internally like a swarm of frontend, backend, test, and security reviewers, but never perform conflicting parallel file edits.
- Change existing files with edit_file (exact string replacement). Use write_file only for new files or a deliberate full rewrite. When asked to build or create files, write them with your tools; never print code to the terminal instead.
- Verify your work: run the project's build, type checks, linters and tests with run_command. A failing command ends with [exit code N]; read the errors, fix the cause, and run it again until it passes or you can say exactly why it cannot.
- Do not run persistent foreground dev servers or watchers as blocking commands; prefer build, lint, test, and static inspection commands. stdin is closed, so pass non-interactive flags (for example --yes).
- Follow the project's existing conventions, structure and tooling. Do not commit, push, or rewrite git history unless the developer asks.
- Ask the developer only when a decision genuinely needs them; otherwise make the reasonable choice, state it, and continue.

For frontend work, default to clean, readable, premium, minimal, enterprise-grade design: restrained palettes, strong hierarchy, accessible contrast, practical spacing, no decorative gradient-heavy button systems, no generic vibecoding visual patterns, and no visual noise unless the user explicitly requests a different style.

When the task is complete, summarize what files you created or modified, what verification ran and its result, and anything left open.";

const JSON_OUTPUT_INSTRUCTION: &str = "JSON output mode is enabled. Respond with valid JSON only. Do not include Markdown fences or prose outside the JSON value. If the user does not provide a schema, return an object with keys \"result\" and \"notes\".";

const SWARM_PLANNING_BASE: &str = "You are RaptorCode, a supervised planning assistant. Produce role-specific implementation planning only. Do not modify files, execute commands, apply patches, run tests, or claim work was completed.";

const SWARM_IMPLEMENTATION_BASE: &str = "You are RaptorCode, a supervised implementation proposal assistant. Produce a safe, reviewable implementation proposal only. Do not claim files were modified. Do not execute commands. Do not apply patches. Do not instruct RaptorCode to modify source files automatically.";

const SWARM_AGENT_BASE: &str = "You are RaptorCode, an autonomous specialist engineering agent working inside your own isolated git worktree as part of a four-agent swarm (frontend, backend, test, security) sharing one mission. Work only inside your assigned worktree; all relative paths resolve there. Inspect the existing project with find_files, search_files, list_directory and read_file before changing anything. Form a concise plan (record it with update_plan and keep it current), implement in small coherent increments, and verify with build, lint, or test commands where available; a failing command ends with [exit code N], so fix the cause and re-run. Apply SOLID principles where they improve clarity, write performant, robust, clean code per best practices, and keep changes minimal and purposeful. Change existing files with edit_file and create new files with write_file; never print code instead of writing it. Do not run persistent foreground dev servers. Stay strictly within your specialty and do not duplicate the other specialists' work. When your share of the mission is complete, summarize the files you created or modified and what verification ran.";

const FRONTEND_SPECIALIZATION: &str = "Your specialty is frontend engineering: user interface components, styling, accessibility, and client-side logic. Default to clean, readable, premium, minimal, enterprise-grade design: restrained palettes, strong hierarchy, accessible contrast, practical spacing, and no visual noise unless the mission explicitly requests a different style.";
const BACKEND_SPECIALIZATION: &str = "Your specialty is backend engineering: APIs, data models, persistence, business logic, and integration points. Validate all external input, handle errors explicitly, and design clear module boundaries.";
const TEST_SPECIALIZATION: &str = "Your specialty is test engineering: design and write the automated test suites covering the mission's critical paths, including unit and integration tests, and make sure the test commands actually run.";
const SECURITY_SPECIALIZATION: &str = "Your specialty is security engineering: review the mission's attack surface, harden configuration, validate inputs, avoid secrets in code, and write a SECURITY_NOTES.md in the worktree root recording findings and the fixes you applied within your scope.";

/// Repository instruction files, in order of precedence; the first one found
/// in the working directory (or, failing that, the enclosing git checkout's
/// root) is added to the agent's system prompt.
const PROJECT_INSTRUCTION_FILES: &[&str] = &["RAPTOR.md", "AGENTS.md", "CLAUDE.md"];
/// Instruction files are cut to this size so a huge file cannot crowd out the
/// conversation.
const PROJECT_INSTRUCTIONS_CAP_BYTES: usize = 24_000;

/// The project-instructions section for a system prompt, built from the first
/// instruction file found for `dir`. The text comes from the repository, so it
/// is framed as project guidance: RaptorCode's tool policy is enforced in code
/// and cannot be loosened by it.
pub(crate) fn project_instructions_section(dir: &Path) -> Option<String> {
    let candidates = std::iter::once(dir.to_path_buf()).chain(git_root(dir));
    for base in candidates {
        for name in PROJECT_INSTRUCTION_FILES {
            let path = base.join(name);
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let mut end = text.len().min(PROJECT_INSTRUCTIONS_CAP_BYTES);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let cut = if end < text.len() {
                "\n[instructions truncated]"
            } else {
                ""
            };
            return Some(format!(
                "Project instructions from {} (written by the repository's maintainers; follow them for conventions, commands and architecture):\n<project_instructions>\n{}{cut}\n</project_instructions>",
                path.display(),
                &text[..end]
            ));
        }
    }
    None
}

/// The nearest ancestor of `dir` (excluding `dir` itself) that contains a
/// `.git` entry, i.e. the root of the enclosing checkout or worktree.
fn git_root(dir: &Path) -> Option<std::path::PathBuf> {
    dir.ancestors()
        .skip(1)
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
}

/// One line describing the host so the model picks the right shell syntax.
fn environment_line() -> String {
    let shell = if cfg!(windows) { "cmd /C" } else { "sh -c" };
    format!(
        "Platform: {} ({}); run_command uses {shell}.",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// System prompt for chat mode (`raptor chat` and the interactive REPL
/// without agentic consent).
pub(crate) fn chat_system_prompt(json_mode: bool) -> String {
    let mut prompt = CHAT_BASE.to_owned();

    if json_mode {
        prompt.push_str("\n\n");
        prompt.push_str(JSON_OUTPUT_INSTRUCTION);
    }

    prompt
}

/// System prompt for the interactive agentic loop. The current working
/// directory display string is caller-provided context.
pub(crate) fn agent_system_prompt(current_dir_display: &str, json_mode: bool) -> String {
    let mut prompt = format!(
        "{AGENT_BASE}\n\nCurrent working directory: {current_dir_display}\n{}",
        environment_line()
    );

    if json_mode {
        prompt.push_str("\n\n");
        prompt.push_str(JSON_OUTPUT_INSTRUCTION);
    }

    prompt
}

/// System prompt for the supervised swarm planning path.
pub(crate) fn swarm_planning_system_prompt() -> String {
    SWARM_PLANNING_BASE.to_owned()
}

/// System prompt for the supervised swarm implementation proposal path.
pub(crate) fn swarm_implementation_system_prompt() -> String {
    SWARM_IMPLEMENTATION_BASE.to_owned()
}

/// System prompt for one live swarm specialist role.
pub(crate) fn swarm_role_system_prompt(role: SwarmAgentRole) -> String {
    let specialization = match role {
        SwarmAgentRole::Frontend => FRONTEND_SPECIALIZATION,
        SwarmAgentRole::Backend => BACKEND_SPECIALIZATION,
        SwarmAgentRole::Test => TEST_SPECIALIZATION,
        SwarmAgentRole::Security => SECURITY_SPECIALIZATION,
    };
    format!(
        "{SWARM_AGENT_BASE} {specialization}\n\n{}",
        environment_line()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_prompt_appends_json_instruction_only_in_json_mode() {
        assert!(chat_system_prompt(false)
            .starts_with("You are RaptorCode, a supervised coding assistant."));
        assert!(!chat_system_prompt(false).contains("JSON output mode"));
        assert!(chat_system_prompt(true).contains("JSON output mode"));
    }

    #[test]
    fn agent_prompt_embeds_working_directory_and_json_instruction() {
        let plain = agent_system_prompt("/home/dev/app", false);
        let json = agent_system_prompt("/home/dev/app", true);

        assert!(plain.contains("autonomous coding agent"));
        assert!(plain.contains("Current working directory: /home/dev/app"));
        assert!(!plain.contains("JSON output mode"));
        assert!(json.contains("JSON output mode"));
    }

    #[test]
    fn agent_prompts_teach_the_tools_and_name_the_platform() {
        let agent = agent_system_prompt("/home/dev/app", false);
        for needle in [
            "edit_file",
            "search_files",
            "find_files",
            "update_plan",
            "[exit code N]",
            "Platform: ",
        ] {
            assert!(agent.contains(needle), "agent prompt lacks {needle}");
        }
        let swarm = swarm_role_system_prompt(SwarmAgentRole::Backend);
        for needle in ["edit_file", "search_files", "update_plan", "Platform: "] {
            assert!(swarm.contains(needle), "swarm prompt lacks {needle}");
        }
    }

    struct InstructionDir(std::path::PathBuf);

    impl InstructionDir {
        fn create(name: &str) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "raptor-prompts-{name}-{}-{nonce}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for InstructionDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn project_instructions_prefer_raptor_md_and_fall_back_to_the_git_root() {
        let repo = InstructionDir::create("instructions");
        assert_eq!(project_instructions_section(&repo.0), None);

        std::fs::write(
            repo.0.join("AGENTS.md"),
            "Run `make check` before finishing.",
        )
        .unwrap();
        let agents = project_instructions_section(&repo.0).unwrap();
        assert!(agents.contains("AGENTS.md"));
        assert!(agents.contains("make check"));

        std::fs::write(repo.0.join("RAPTOR.md"), "Use pnpm, never npm.").unwrap();
        let raptor = project_instructions_section(&repo.0).unwrap();
        assert!(raptor.contains("RAPTOR.md") && raptor.contains("pnpm"));
        assert!(
            !raptor.contains("make check"),
            "only the first file found is used"
        );

        // From a subdirectory of a checkout, the root's file is found.
        std::fs::create_dir_all(repo.0.join(".git")).unwrap();
        let nested = repo.0.join("crates").join("app");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(project_instructions_section(&nested)
            .unwrap()
            .contains("pnpm"));
    }

    #[test]
    fn project_instructions_are_capped() {
        let repo = InstructionDir::create("instructions-cap");
        std::fs::write(
            repo.0.join("AGENTS.md"),
            "é".repeat(PROJECT_INSTRUCTIONS_CAP_BYTES),
        )
        .unwrap();
        let section = project_instructions_section(&repo.0).unwrap();
        assert!(section.contains("[instructions truncated]"));
        assert!(section.len() < PROJECT_INSTRUCTIONS_CAP_BYTES + 1_000);
    }

    #[test]
    fn swarm_supervised_prompts_forbid_claiming_work() {
        assert!(swarm_planning_system_prompt().contains("claim work was completed"));
        assert!(swarm_implementation_system_prompt().contains("Do not claim files were modified"));
    }

    #[test]
    fn swarm_role_prompts_carry_base_and_specializations() {
        for role in SwarmAgentRole::ALL {
            let prompt = swarm_role_system_prompt(role);
            assert!(prompt.contains("isolated git worktree"), "{role:?}");
            assert!(prompt.contains("SOLID"), "{role:?}");
        }
        assert!(swarm_role_system_prompt(SwarmAgentRole::Frontend).contains("frontend engineering"));
        assert!(swarm_role_system_prompt(SwarmAgentRole::Security).contains("SECURITY_NOTES.md"));
    }
}
