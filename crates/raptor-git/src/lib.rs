//! Git worktree lifecycle and merge orchestration, driven through structured
//! `git` argv invocations rather than a shell string.

use std::error::Error;
use std::fmt::{Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use raptor_core::{is_safe_hyphen_name, simplify_path, SwarmAgentRole, TaskId, WorktreeInfo};

const RAPTOR_STATE_DIR: &str = ".raptor";
const WORKTREES_DIR: &str = "worktrees";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryDiagnostic {
    pub branch: Option<String>,
    pub current_dir: PathBuf,
    pub git_dir: Option<String>,
    pub inside_work_tree: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRoot {
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreePlan {
    pub branch_name: String,
    pub path: PathBuf,
    pub repository_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmWorktreePlan {
    pub agents: Vec<SwarmAgentWorktreePlan>,
    pub repository_root: PathBuf,
    pub task_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmAgentWorktreePlan {
    pub branch_name: String,
    pub path: PathBuf,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeReview {
    pub changed_files: Vec<String>,
    pub status_lines: Vec<String>,
    pub worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeDiff {
    pub changed_files: Vec<String>,
    pub staged: String,
    pub status_lines: Vec<String>,
    pub unstaged: String,
    pub worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCleanupPlan {
    repository_root: PathBuf,
    worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePreflight {
    pub changed_files: Vec<String>,
    pub status_lines: Vec<String>,
    pub target_branch: Option<String>,
    pub target_repository_path: PathBuf,
    pub worktree_branch: Option<String>,
    pub worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeExecution {
    pub changed_files: Vec<String>,
    pub final_status_lines: Vec<String>,
    pub merge_stderr: String,
    pub merge_stdout: String,
    pub source_branch: String,
    pub target_branch: String,
    pub target_repository_path: PathBuf,
    pub worktree_path: PathBuf,
}

#[derive(Debug)]
pub enum GitError {
    BranchExists(String),
    CommandFailed {
        args: Vec<String>,
        stderr: String,
    },
    DirtyRepository(PathBuf),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    MergeConflict {
        path: PathBuf,
        files: Vec<String>,
        stderr: String,
    },
    MissingBranch {
        path: PathBuf,
        role: &'static str,
    },
    MissingWorktree(PathBuf),
    NotRepository(PathBuf),
    NoTaskChanges(PathBuf),
    SameBranch(String),
    UncommittedTaskChanges(PathBuf),
    UnresolvedConflicts {
        path: PathBuf,
        files: Vec<String>,
    },
    UnsafeName(String),
    UnsafePath(PathBuf),
    WorktreeExists(PathBuf),
}

pub fn inspect_repository(current_dir: &Path) -> RepositoryDiagnostic {
    RepositoryDiagnostic {
        branch: git_output_line(current_dir, &["branch", "--show-current"]),
        current_dir: current_dir.to_path_buf(),
        git_dir: git_output_line(current_dir, &["rev-parse", "--git-dir"]),
        inside_work_tree: git_output_line(current_dir, &["rev-parse", "--is-inside-work-tree"])
            .is_some_and(|value| value == "true"),
    }
}

pub fn inspect_repository_root(current_dir: &Path) -> Result<RepositoryRoot, GitError> {
    let metadata = fs::metadata(current_dir).map_err(|source| GitError::Io {
        path: current_dir.to_path_buf(),
        source,
    })?;

    if !metadata.is_dir() {
        return Err(GitError::UnsafePath(current_dir.to_path_buf()));
    }

    let root = git_output_line(current_dir, &["rev-parse", "--show-toplevel"])
        .ok_or_else(|| GitError::NotRepository(current_dir.to_path_buf()))?;
    let root_path = PathBuf::from(root);
    let canonical_root =
        simplify_path(&root_path.canonicalize().map_err(|source| GitError::Io {
            path: root_path.clone(),
            source,
        })?);

    validate_safe_existing_path(&canonical_root)?;

    Ok(RepositoryRoot {
        path: canonical_root,
    })
}

pub fn create_task_worktree(
    repository_root: &RepositoryRoot,
    task_id: &TaskId,
) -> Result<WorktreeInfo, GitError> {
    let plan = plan_task_worktree(repository_root, task_id)?;

    if branch_exists(repository_root.path(), &plan.branch_name)? {
        return Err(GitError::BranchExists(plan.branch_name));
    }
    exclude_raptor_state_dir(repository_root);

    let parent = plan
        .path
        .parent()
        .ok_or_else(|| GitError::UnsafePath(plan.path.clone()))?;

    fs::create_dir_all(parent).map_err(|source| GitError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let output = Command::new("git")
        .arg("worktree")
        .arg("add")
        .arg("-b")
        .arg(&plan.branch_name)
        .arg(&plan.path)
        .current_dir(repository_root.path())
        .output()
        .map_err(|source| GitError::Io {
            path: repository_root.path().to_path_buf(),
            source,
        })?;

    if !output.status.success() {
        return Err(GitError::CommandFailed {
            args: vec![
                "worktree".to_owned(),
                "add".to_owned(),
                "-b".to_owned(),
                plan.branch_name,
                plan.path.display().to_string(),
            ],
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    Ok(WorktreeInfo {
        branch_name: plan.branch_name,
        path: plan.path,
        repository_root: plan.repository_root,
    })
}

pub fn create_swarm_worktrees(
    repository_root: &RepositoryRoot,
    task_id: &TaskId,
) -> Result<SwarmWorktreePlan, GitError> {
    let plan = plan_swarm_worktrees(repository_root, task_id)?;

    for agent in &plan.agents {
        if branch_exists(repository_root.path(), &agent.branch_name)? {
            return Err(GitError::BranchExists(agent.branch_name.clone()));
        }
    }
    exclude_raptor_state_dir(repository_root);

    let swarm_root = repository_root
        .path()
        .join(RAPTOR_STATE_DIR)
        .join(WORKTREES_DIR)
        .join(task_id.as_str());

    fs::create_dir_all(&swarm_root).map_err(|source| GitError::Io {
        path: swarm_root.clone(),
        source,
    })?;

    for agent in &plan.agents {
        let output = Command::new("git")
            .arg("worktree")
            .arg("add")
            .arg("-b")
            .arg(&agent.branch_name)
            .arg(&agent.path)
            .current_dir(repository_root.path())
            .output()
            .map_err(|source| GitError::Io {
                path: repository_root.path().to_path_buf(),
                source,
            })?;

        if !output.status.success() {
            return Err(GitError::CommandFailed {
                args: vec![
                    "worktree".to_owned(),
                    "add".to_owned(),
                    "-b".to_owned(),
                    agent.branch_name.clone(),
                    agent.path.display().to_string(),
                ],
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }
    }

    Ok(plan)
}

pub fn plan_task_worktree(
    repository_root: &RepositoryRoot,
    task_id: &TaskId,
) -> Result<WorktreePlan, GitError> {
    validate_worktree_name(task_id.as_str())?;

    let branch_name = format!("raptor-task-{}", task_id.as_str());
    validate_branch_name(&branch_name)?;

    let path = repository_root
        .path()
        .join(RAPTOR_STATE_DIR)
        .join(WORKTREES_DIR)
        .join(task_id.as_str());

    validate_path_inside(repository_root.path(), &path)?;

    if path.exists() {
        return Err(GitError::WorktreeExists(path));
    }

    Ok(WorktreePlan {
        branch_name,
        path,
        repository_root: repository_root.path().to_path_buf(),
    })
}

pub fn plan_swarm_worktrees(
    repository_root: &RepositoryRoot,
    task_id: &TaskId,
) -> Result<SwarmWorktreePlan, GitError> {
    validate_worktree_name(task_id.as_str())?;

    let swarm_root = repository_root
        .path()
        .join(RAPTOR_STATE_DIR)
        .join(WORKTREES_DIR)
        .join(task_id.as_str());

    validate_path_inside(repository_root.path(), &swarm_root)?;

    if swarm_root.exists() {
        return Err(GitError::WorktreeExists(swarm_root));
    }

    let mut agents = Vec::new();

    for role in SwarmAgentRole::ALL {
        let role_name = role.as_str();
        validate_worktree_name(role_name)?;

        let branch_name = format!("raptor/{}/{}", task_id.as_str(), role_name);
        validate_swarm_branch_name(repository_root.path(), &branch_name)?;

        let path = swarm_root.join(role_name);
        validate_path_inside(repository_root.path(), &path)?;

        if path.exists() {
            return Err(GitError::WorktreeExists(path));
        }

        agents.push(SwarmAgentWorktreePlan {
            branch_name,
            path,
            role: role_name.to_owned(),
        });
    }

    Ok(SwarmWorktreePlan {
        agents,
        repository_root: repository_root.path().to_path_buf(),
        task_id: task_id.as_str().to_owned(),
    })
}

pub fn validate_branch_name(name: &str) -> Result<(), GitError> {
    validate_safe_name(name)
}

pub fn validate_worktree_name(name: &str) -> Result<(), GitError> {
    validate_safe_name(name)
}

pub fn inspect_task_worktree(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<WorktreeReview, GitError> {
    let worktree_path =
        validate_task_worktree_path(repository_root, task_id, stored_worktree_path)?;
    let status_lines = status_lines(&worktree_path)?;
    let changed_files = status_lines
        .iter()
        .filter_map(|line| changed_file_from_status_line(line))
        .collect::<Vec<_>>();

    Ok(WorktreeReview {
        changed_files,
        status_lines,
        worktree_path,
    })
}

pub fn inspect_swarm_role_worktree(
    repository_root: &RepositoryRoot,
    swarm_id: &str,
    role: &str,
    stored_worktree_path: &Path,
) -> Result<WorktreeReview, GitError> {
    let worktree_path =
        validate_swarm_role_worktree_path(repository_root, swarm_id, role, stored_worktree_path)?;
    let status_lines = status_lines(&worktree_path)?;
    let changed_files = status_lines
        .iter()
        .filter_map(|line| changed_file_from_status_line(line))
        .collect::<Vec<_>>();

    Ok(WorktreeReview {
        changed_files,
        status_lines,
        worktree_path,
    })
}

pub fn diff_task_worktree(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<WorktreeDiff, GitError> {
    let worktree_path =
        validate_task_worktree_path(repository_root, task_id, stored_worktree_path)?;
    let status_lines = status_lines(&worktree_path)?;
    let changed_files = status_lines
        .iter()
        .filter_map(|line| changed_file_from_status_line(line))
        .collect::<Vec<_>>();
    let unstaged = git_output_text(&worktree_path, &["diff"])?;
    let staged = git_output_text(&worktree_path, &["diff", "--cached"])?;

    Ok(WorktreeDiff {
        changed_files,
        staged,
        status_lines,
        unstaged,
        worktree_path,
    })
}

pub fn diff_swarm_role_worktree(
    repository_root: &RepositoryRoot,
    swarm_id: &str,
    role: &str,
    stored_worktree_path: &Path,
) -> Result<WorktreeDiff, GitError> {
    let worktree_path =
        validate_swarm_role_worktree_path(repository_root, swarm_id, role, stored_worktree_path)?;
    let status_lines = status_lines(&worktree_path)?;
    let changed_files = status_lines
        .iter()
        .filter_map(|line| changed_file_from_status_line(line))
        .collect::<Vec<_>>();
    let unstaged = git_output_text(&worktree_path, &["diff"])?;
    let staged = git_output_text(&worktree_path, &["diff", "--cached"])?;

    Ok(WorktreeDiff {
        changed_files,
        staged,
        status_lines,
        unstaged,
        worktree_path,
    })
}

pub fn validated_task_worktree_path(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<PathBuf, GitError> {
    validate_task_worktree_path(repository_root, task_id, stored_worktree_path)
}

pub fn validated_swarm_role_worktree_path(
    repository_root: &RepositoryRoot,
    swarm_id: &str,
    role: &str,
    stored_worktree_path: &Path,
) -> Result<PathBuf, GitError> {
    validate_swarm_role_worktree_path(repository_root, swarm_id, role, stored_worktree_path)
}

pub fn plan_task_worktree_cleanup(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<WorktreeCleanupPlan, GitError> {
    let worktree_path =
        validate_task_worktree_path(repository_root, task_id, stored_worktree_path)?;

    Ok(WorktreeCleanupPlan {
        repository_root: repository_root.path().to_path_buf(),
        worktree_path,
    })
}

pub fn execute_task_worktree_cleanup(plan: &WorktreeCleanupPlan) -> Result<PathBuf, GitError> {
    ensure_existing_directory(&plan.worktree_path, &plan.worktree_path)?;
    fs::remove_dir_all(&plan.worktree_path).map_err(|source| GitError::Io {
        path: plan.worktree_path.clone(),
        source,
    })?;
    // Deleting the directory alone leaves a stale registration under
    // .git/worktrees, which git keeps listing as prunable and which blocks
    // re-adding a worktree at the same path.
    git_output_text(&plan.repository_root, &["worktree", "prune"])?;

    Ok(plan.worktree_path.clone())
}

pub fn preflight_task_merge(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<MergePreflight, GitError> {
    let worktree_path =
        validate_task_worktree_path(repository_root, task_id, stored_worktree_path)?;
    let target_conflicts = unresolved_conflict_files(repository_root.path())?;

    if !target_conflicts.is_empty() {
        return Err(GitError::UnresolvedConflicts {
            path: repository_root.path().to_path_buf(),
            files: target_conflicts,
        });
    }

    if !repository_clean_for_merge(repository_root.path())? {
        return Err(GitError::DirtyRepository(
            repository_root.path().to_path_buf(),
        ));
    }

    let worktree_conflicts = unresolved_conflict_files(&worktree_path)?;

    if !worktree_conflicts.is_empty() {
        return Err(GitError::UnresolvedConflicts {
            path: worktree_path,
            files: worktree_conflicts,
        });
    }

    let status_lines = status_lines(&worktree_path)?;
    let target_branch = git_output_line(repository_root.path(), &["branch", "--show-current"]);
    let worktree_branch = git_output_line(&worktree_path, &["branch", "--show-current"]);
    let mut changed_files = status_lines
        .iter()
        .filter_map(|line| changed_file_from_status_line(line))
        .collect::<Vec<_>>();

    if let (Some(target_branch), Some(worktree_branch)) =
        (target_branch.as_deref(), worktree_branch.as_deref())
    {
        validate_detected_branch_name(repository_root.path(), target_branch)?;
        validate_detected_branch_name(repository_root.path(), worktree_branch)?;

        if target_branch != worktree_branch {
            for file in
                branch_changed_files(repository_root.path(), target_branch, worktree_branch)?
            {
                push_unique_changed_file(&mut changed_files, file);
            }
        }
    }

    if changed_files.is_empty() {
        return Err(GitError::NoTaskChanges(worktree_path));
    }

    Ok(MergePreflight {
        changed_files,
        status_lines,
        target_branch,
        target_repository_path: repository_root.path().to_path_buf(),
        worktree_branch,
        worktree_path,
    })
}

pub fn execute_task_merge(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<MergeExecution, GitError> {
    let preflight = preflight_task_merge(repository_root, task_id, stored_worktree_path)?;
    let target_branch = preflight
        .target_branch
        .clone()
        .ok_or_else(|| GitError::MissingBranch {
            path: repository_root.path().to_path_buf(),
            role: "target branch",
        })?;
    let source_branch =
        preflight
            .worktree_branch
            .clone()
            .ok_or_else(|| GitError::MissingBranch {
                path: preflight.worktree_path.clone(),
                role: "source branch",
            })?;

    validate_detected_branch_name(repository_root.path(), &target_branch)?;
    validate_detected_branch_name(repository_root.path(), &source_branch)?;

    if source_branch == target_branch {
        return Err(GitError::SameBranch(source_branch));
    }

    if !preflight.status_lines.is_empty() {
        return Err(GitError::UncommittedTaskChanges(preflight.worktree_path));
    }

    let changed_files =
        branch_changed_files(repository_root.path(), &target_branch, &source_branch)?;

    if changed_files.is_empty() {
        return Err(GitError::NoTaskChanges(preflight.worktree_path));
    }

    let source_ref = branch_ref(&source_branch);
    let output = Command::new("git")
        .arg("merge")
        .arg("--no-edit")
        .arg(&source_ref)
        .current_dir(repository_root.path())
        .output()
        .map_err(|source| GitError::Io {
            path: repository_root.path().to_path_buf(),
            source,
        })?;

    let merge_stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let merge_stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    if !output.status.success() {
        let conflicts = unresolved_conflict_files(repository_root.path())?;

        if !conflicts.is_empty() {
            return Err(GitError::MergeConflict {
                path: repository_root.path().to_path_buf(),
                files: conflicts,
                stderr: merge_command_detail(&merge_stdout, &merge_stderr),
            });
        }

        return Err(GitError::CommandFailed {
            args: vec!["merge".to_owned(), "--no-edit".to_owned(), source_ref],
            stderr: merge_command_detail(&merge_stdout, &merge_stderr),
        });
    }

    Ok(MergeExecution {
        changed_files,
        final_status_lines: status_lines(repository_root.path())?,
        merge_stderr,
        merge_stdout,
        source_branch,
        target_branch,
        target_repository_path: repository_root.path().to_path_buf(),
        worktree_path: preflight.worktree_path,
    })
}

impl RepositoryRoot {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl WorktreeCleanupPlan {
    pub fn worktree_path(&self) -> &Path {
        &self.worktree_path
    }
}

impl Display for GitError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BranchExists(branch) => {
                write!(formatter, "git branch already exists: {branch}")
            }
            Self::CommandFailed { args, stderr } => {
                write!(
                    formatter,
                    "git {} failed: {}",
                    args.join(" "),
                    if stderr.is_empty() {
                        "no stderr output"
                    } else {
                        stderr
                    }
                )
            }
            Self::DirtyRepository(_) => {
                formatter.write_str(
                    "target repository has uncommitted changes; commit, stash, or discard changes before merge preflight",
                )
            }
            Self::Io { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
            Self::MergeConflict { files, stderr, .. } => {
                if files.is_empty() {
                    write!(
                        formatter,
                        "merge conflicts detected; no automatic resolution attempted{}",
                        display_command_detail(stderr)
                    )
                } else {
                    write!(
                        formatter,
                        "merge conflicts detected; no automatic resolution attempted: {}{}",
                        files.join(", "),
                        display_command_detail(stderr)
                    )
                }
            }
            Self::MissingBranch { role, .. } => {
                write!(formatter, "{role} could not be detected; merge execution requires a named branch")
            }
            Self::MissingWorktree(path) => {
                write!(formatter, "worktree not found: {}", path.display())
            }
            Self::NotRepository(path) => {
                write!(
                    formatter,
                    "{} is not inside a git repository",
                    path.display()
                )
            }
            Self::NoTaskChanges(_) => {
                formatter.write_str("task worktree has no changes to merge")
            }
            Self::SameBranch(branch) => {
                write!(
                    formatter,
                    "source branch and target branch are the same: {branch}"
                )
            }
            Self::UncommittedTaskChanges(_) => {
                formatter.write_str(
                    "task worktree has uncommitted changes; commit or discard them before merge execution",
                )
            }
            Self::UnresolvedConflicts { files, .. } => {
                if files.is_empty() {
                    formatter.write_str("unresolved conflicts detected")
                } else {
                    write!(formatter, "unresolved conflicts detected: {}", files.join(", "))
                }
            }
            Self::UnsafeName(name) => {
                write!(formatter, "{name} is not a safe git name")
            }
            Self::UnsafePath(path) => {
                write!(
                    formatter,
                    "{} is not a safe repository path",
                    path.display()
                )
            }
            Self::WorktreeExists(path) => {
                write!(
                    formatter,
                    "worktree path already exists: {}",
                    path.display()
                )
            }
        }
    }
}

impl Error for GitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::BranchExists(_)
            | Self::CommandFailed { .. }
            | Self::DirtyRepository(_)
            | Self::MergeConflict { .. }
            | Self::MissingBranch { .. }
            | Self::MissingWorktree(_)
            | Self::NotRepository(_)
            | Self::NoTaskChanges(_)
            | Self::SameBranch(_)
            | Self::UncommittedTaskChanges(_)
            | Self::UnresolvedConflicts { .. }
            | Self::UnsafeName(_)
            | Self::UnsafePath(_)
            | Self::WorktreeExists(_) => None,
        }
    }
}

/// Keeps RaptorCode's local state (`.raptor/`: worktrees and task metadata)
/// out of `git status` and `git add -A` by listing it in the repository's
/// `info/exclude`, which is local to the clone and never committed. No
/// tracked file is touched, and an existing entry is left alone. Best effort:
/// a failure here never blocks creating a task or swarm.
pub fn exclude_raptor_state_dir(repository_root: &RepositoryRoot) {
    let _ = try_exclude_raptor_state_dir(repository_root);
}

fn try_exclude_raptor_state_dir(repository_root: &RepositoryRoot) -> Result<(), GitError> {
    let common_dir = git_output_text(repository_root.path(), &["rev-parse", "--git-common-dir"])?;
    let common_dir = PathBuf::from(common_dir.trim());
    let common_dir = if common_dir.is_absolute() {
        common_dir
    } else {
        repository_root.path().join(common_dir)
    };
    let info_dir = common_dir.join("info");
    let exclude_path = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    let already_excluded = existing.lines().map(str::trim).any(|line| {
        matches!(
            line,
            "/.raptor/" | "/.raptor" | ".raptor/" | ".raptor" | "/.raptor/*" | ".raptor/*"
        )
    });
    if already_excluded {
        return Ok(());
    }
    fs::create_dir_all(&info_dir).map_err(|source| GitError::Io {
        path: info_dir.clone(),
        source,
    })?;
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&format!(
        "# RaptorCode local state (task metadata and agent worktrees)\n/{RAPTOR_STATE_DIR}/\n"
    ));
    fs::write(&exclude_path, updated).map_err(|source| GitError::Io {
        path: exclude_path,
        source,
    })
}

/// Paths with uncommitted changes (modified, staged, deleted or untracked
/// and not ignored) in the repository's working tree, excluding RaptorCode's
/// own `.raptor/` state. Swarm worktrees start from the last commit, so these
/// changes are invisible to swarm agents.
pub fn uncommitted_changes(repository_root: &RepositoryRoot) -> Result<Vec<String>, GitError> {
    let status = git_output_text(
        repository_root.path(),
        &["status", "--porcelain", "--untracked-files=normal"],
    )?;
    Ok(status
        .lines()
        .filter_map(|line| line.get(3..))
        .map(|path| path.trim().trim_matches('"').to_owned())
        .filter(|path| !path.is_empty() && !path.starts_with(".raptor/") && path != ".raptor")
        .collect())
}

fn git_output_line(current_dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(current_dir)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    first_non_empty_line(&output.stdout)
}

fn git_output_text(current_dir: &Path, args: &[&str]) -> Result<String, GitError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(current_dir)
        .output()
        .map_err(|source| GitError::Io {
            path: current_dir.to_path_buf(),
            source,
        })?;

    if !output.status.success() {
        return Err(GitError::CommandFailed {
            args: args.iter().map(|argument| (*argument).to_owned()).collect(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn first_non_empty_line(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

fn branch_exists(repository_root: &Path, branch_name: &str) -> Result<bool, GitError> {
    let ref_name = format!("refs/heads/{branch_name}");
    let output = Command::new("git")
        .arg("show-ref")
        .arg("--verify")
        .arg("--quiet")
        .arg(ref_name)
        .current_dir(repository_root)
        .output()
        .map_err(|source| GitError::Io {
            path: repository_root.to_path_buf(),
            source,
        })?;

    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(GitError::CommandFailed {
            args: vec![
                "show-ref".to_owned(),
                "--verify".to_owned(),
                "--quiet".to_owned(),
                format!("refs/heads/{branch_name}"),
            ],
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }),
    }
}

fn branch_changed_files(
    repository_root: &Path,
    target_branch: &str,
    source_branch: &str,
) -> Result<Vec<String>, GitError> {
    let range = format!(
        "{}...{}",
        branch_ref(target_branch),
        branch_ref(source_branch)
    );
    let diff = git_output_text(repository_root, &["diff", "--name-only", range.as_str()])?;

    Ok(diff
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn branch_ref(branch_name: &str) -> String {
    format!("refs/heads/{branch_name}")
}

fn validate_detected_branch_name(
    repository_root: &Path,
    branch_name: &str,
) -> Result<(), GitError> {
    if branch_name.is_empty() || branch_name.starts_with('-') || branch_name.contains('\0') {
        return Err(GitError::UnsafeName(branch_name.to_owned()));
    }

    let output = Command::new("git")
        .arg("check-ref-format")
        .arg("--branch")
        .arg(branch_name)
        .current_dir(repository_root)
        .output()
        .map_err(|source| GitError::Io {
            path: repository_root.to_path_buf(),
            source,
        })?;

    if output.status.success() {
        Ok(())
    } else {
        Err(GitError::UnsafeName(branch_name.to_owned()))
    }
}

fn validate_swarm_branch_name(repository_root: &Path, branch_name: &str) -> Result<(), GitError> {
    let valid = !branch_name.is_empty()
        && !branch_name.starts_with('-')
        && !branch_name.starts_with('/')
        && !branch_name.ends_with('/')
        && !branch_name.contains('\0')
        && !branch_name.contains("..")
        && branch_name
            .split('/')
            .all(|segment| validate_safe_name(segment).is_ok());

    if !valid {
        return Err(GitError::UnsafeName(branch_name.to_owned()));
    }

    validate_detected_branch_name(repository_root, branch_name)
}

fn status_lines(path: &Path) -> Result<Vec<String>, GitError> {
    let status = git_output_text(path, &["status", "--short"])?;

    Ok(status
        .lines()
        .map(|line| line.trim_end().to_owned())
        .filter(|line| !line.is_empty())
        .collect())
}

fn repository_clean_for_merge(repository_root: &Path) -> Result<bool, GitError> {
    let dirty_lines = status_lines(repository_root)?
        .into_iter()
        .filter(|line| {
            changed_file_from_status_line(line)
                .map(|path| !path_is_raptor_state(&path))
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();

    Ok(dirty_lines.is_empty())
}

fn unresolved_conflict_files(path: &Path) -> Result<Vec<String>, GitError> {
    Ok(status_lines(path)?
        .into_iter()
        .filter(|line| status_line_is_unresolved_conflict(line))
        .filter_map(|line| changed_file_from_status_line(&line))
        .collect())
}

fn validate_safe_existing_path(path: &Path) -> Result<(), GitError> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(GitError::UnsafePath(path.to_path_buf()));
    }

    Ok(())
}

fn validate_path_inside(root: &Path, candidate: &Path) -> Result<(), GitError> {
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(GitError::UnsafePath(candidate.to_path_buf()));
    }

    if !candidate.starts_with(root) {
        return Err(GitError::UnsafePath(candidate.to_path_buf()));
    }

    Ok(())
}

fn validate_task_worktree_path(
    repository_root: &RepositoryRoot,
    task_id: &str,
    stored_worktree_path: &Path,
) -> Result<PathBuf, GitError> {
    validate_worktree_name(task_id)?;

    if stored_worktree_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(GitError::UnsafePath(stored_worktree_path.to_path_buf()));
    }

    let state_dir = repository_root.path().join(RAPTOR_STATE_DIR);
    let worktrees_dir = state_dir.join(WORKTREES_DIR);
    let expected_path = worktrees_dir.join(task_id);

    validate_path_inside(repository_root.path(), &expected_path)?;

    if stored_worktree_path != expected_path {
        return Err(GitError::UnsafePath(stored_worktree_path.to_path_buf()));
    }

    ensure_existing_directory(&state_dir, &expected_path)?;
    ensure_existing_directory(&worktrees_dir, &expected_path)?;
    ensure_existing_directory(&expected_path, &expected_path)?;

    Ok(expected_path)
}

fn validate_swarm_role_worktree_path(
    repository_root: &RepositoryRoot,
    swarm_id: &str,
    role: &str,
    stored_worktree_path: &Path,
) -> Result<PathBuf, GitError> {
    validate_worktree_name(swarm_id)?;
    validate_worktree_name(role)?;

    if stored_worktree_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(GitError::UnsafePath(stored_worktree_path.to_path_buf()));
    }

    let state_dir = repository_root.path().join(RAPTOR_STATE_DIR);
    let worktrees_dir = state_dir.join(WORKTREES_DIR);
    let swarm_root = worktrees_dir.join(swarm_id);
    let expected_path = swarm_root.join(role);

    validate_path_inside(repository_root.path(), &expected_path)?;

    if stored_worktree_path != expected_path {
        return Err(GitError::UnsafePath(stored_worktree_path.to_path_buf()));
    }

    ensure_existing_directory(&state_dir, &expected_path)?;
    ensure_existing_directory(&worktrees_dir, &expected_path)?;
    ensure_existing_directory(&swarm_root, &expected_path)?;
    ensure_existing_directory(&expected_path, &expected_path)?;

    Ok(expected_path)
}

fn ensure_existing_directory(path: &Path, missing_worktree_path: &Path) -> Result<(), GitError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(GitError::UnsafePath(path.to_path_buf())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            GitError::MissingWorktree(missing_worktree_path.to_path_buf()),
        ),
        Err(source) => Err(GitError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn validate_safe_name(name: &str) -> Result<(), GitError> {
    if is_safe_hyphen_name(name) {
        Ok(())
    } else {
        Err(GitError::UnsafeName(name.to_owned()))
    }
}

fn changed_file_from_status_line(line: &str) -> Option<String> {
    if line.len() < 4 {
        return None;
    }

    Some(line.chars().skip(3).collect())
}

fn status_line_is_unresolved_conflict(line: &str) -> bool {
    let mut characters = line.chars();
    let left = characters.next();
    let right = characters.next();

    matches!(
        (left, right),
        (Some('D'), Some('D'))
            | (Some('A'), Some('U'))
            | (Some('U'), Some('D'))
            | (Some('U'), Some('A'))
            | (Some('D'), Some('U'))
            | (Some('A'), Some('A'))
            | (Some('U'), Some('U'))
    )
}

fn push_unique_changed_file(files: &mut Vec<String>, file: String) {
    if !files.iter().any(|existing| existing == &file) {
        files.push(file);
    }
}

fn merge_command_detail(stdout: &str, stderr: &str) -> String {
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "no stdout or stderr output".to_owned(),
        (false, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

fn display_command_detail(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(" ({detail})")
    }
}

fn path_is_raptor_state(path: &str) -> bool {
    path == RAPTOR_STATE_DIR || path.starts_with(".raptor/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use raptor_core::TaskId;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn create(name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("raptor-git-{name}-{}-{nonce}", std::process::id()));

            fs::create_dir_all(&path).unwrap();

            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn uncommitted_changes_lists_work_the_swarm_cannot_see_but_not_raptor_state() {
        let test_dir = TestDir::create("uncommitted");
        git(&test_dir.path, &["init", "-q"]);
        git(
            &test_dir.path,
            &["config", "user.email", "test@example.com"],
        );
        git(&test_dir.path, &["config", "user.name", "Test"]);
        git(&test_dir.path, &["config", "core.autocrlf", "false"]);
        fs::write(test_dir.path.join("tracked.txt"), "one\n").unwrap();
        git(&test_dir.path, &["add", "tracked.txt"]);
        git(&test_dir.path, &["commit", "-q", "-m", "init"]);
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        assert!(uncommitted_changes(&root).unwrap().is_empty());

        fs::write(test_dir.path.join("tracked.txt"), "two\n").unwrap();
        fs::write(test_dir.path.join("new.txt"), "new\n").unwrap();
        fs::create_dir_all(test_dir.path.join(".raptor").join("tasks")).unwrap();
        fs::write(test_dir.path.join(".raptor/tasks/t.toml"), "x").unwrap();

        let mut changes = uncommitted_changes(&root).unwrap();
        changes.sort();
        assert_eq!(
            changes,
            vec!["new.txt".to_owned(), "tracked.txt".to_owned()]
        );
    }

    #[test]
    fn raptor_state_dir_is_excluded_once_without_touching_tracked_files() {
        let test_dir = TestDir::create("exclude");
        git(&test_dir.path, &["init", "-q"]);
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let exclude = test_dir.path.join(".git").join("info").join("exclude");

        exclude_raptor_state_dir(&root);
        exclude_raptor_state_dir(&root);

        let text = fs::read_to_string(&exclude).unwrap();
        assert_eq!(text.matches("/.raptor/").count(), 1, "{text}");
        assert!(!test_dir.path.join(".gitignore").exists());

        fs::create_dir_all(test_dir.path.join(".raptor").join("tasks")).unwrap();
        fs::write(test_dir.path.join(".raptor/tasks/t.toml"), "x").unwrap();
        let status = git_output_text(&test_dir.path, &["status", "--porcelain"]).unwrap();
        assert!(!status.contains(".raptor"), "{status}");
    }

    #[test]
    fn reads_first_non_empty_line() {
        assert_eq!(
            first_non_empty_line(b"\n\nmain\nsecondary\n"),
            Some("main".to_owned())
        );
    }

    #[test]
    fn validates_safe_branch_and_worktree_names() {
        assert!(validate_branch_name("raptor-task-example-123").is_ok());
        assert!(validate_worktree_name("example-123").is_ok());
        assert!(validate_branch_name("../main").is_err());
        assert!(validate_worktree_name("bad/name").is_err());
    }

    #[test]
    fn plans_deterministic_task_worktree_path() {
        let test_dir = TestDir::create("plan");
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let task_id = TaskId::from_description("Add router tests").unwrap();

        let first = plan_task_worktree(&root, &task_id).unwrap();
        let second = plan_task_worktree(&root, &task_id).unwrap();

        assert_eq!(first, second);
        assert!(first.path.starts_with(&test_dir.path));
        assert_eq!(
            first.branch_name,
            format!("raptor-task-{}", task_id.as_str())
        );
    }

    #[test]
    fn plans_swarm_role_worktrees_under_task_directory() {
        let test_dir = TestDir::create("swarm-plan");
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let task_id = TaskId::from_description("Plan swarm worktrees").unwrap();

        let plan = plan_swarm_worktrees(&root, &task_id).unwrap();

        assert_eq!(plan.task_id, task_id.as_str());
        assert_eq!(plan.agents.len(), 4);

        for agent in plan.agents {
            assert!(agent
                .path
                .starts_with(test_dir.path.join(".raptor").join("worktrees")));
            assert_eq!(
                agent.path,
                test_dir
                    .path
                    .join(".raptor")
                    .join("worktrees")
                    .join(task_id.as_str())
                    .join(&agent.role)
            );
            assert_eq!(
                agent.branch_name,
                format!("raptor/{}/{}", task_id.as_str(), agent.role)
            );
        }
    }

    #[test]
    fn rejects_existing_swarm_worktree_root() {
        let test_dir = TestDir::create("swarm-exists");
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let task_id = TaskId::from_description("Existing swarm").unwrap();
        fs::create_dir_all(
            test_dir
                .path
                .join(".raptor")
                .join("worktrees")
                .join(task_id.as_str()),
        )
        .unwrap();

        let error = plan_swarm_worktrees(&root, &task_id).unwrap_err();

        assert!(matches!(error, GitError::WorktreeExists(_)));
    }

    #[test]
    fn refuses_existing_worktree_path() {
        let test_dir = TestDir::create("exists");
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let task_id = TaskId::from_description("Existing path").unwrap();
        let existing_path = test_dir
            .path
            .join(".raptor")
            .join("worktrees")
            .join(task_id.as_str());
        fs::create_dir_all(existing_path).unwrap();

        let error = plan_task_worktree(&root, &task_id).unwrap_err();

        assert!(matches!(error, GitError::WorktreeExists(_)));
    }

    #[test]
    fn rejects_task_worktree_path_outside_expected_directory() {
        let test_dir = TestDir::create("unsafe-worktree");
        let root = RepositoryRoot {
            path: test_dir.path.clone(),
        };
        let task_id = TaskId::from_description("Unsafe worktree").unwrap();
        let unsafe_path = test_dir.path.join("outside").join(task_id.as_str());

        let error = validate_task_worktree_path(&root, task_id.as_str(), &unsafe_path).unwrap_err();

        assert!(matches!(error, GitError::UnsafePath(_)));
    }
}
