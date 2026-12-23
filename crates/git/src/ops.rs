//! Everything that writes: each operation is one or a few `git` calls, run in order by the
//! repository's write queue.

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::cli::{Call, Git, OnProgress, Output, shell_quote};
use crate::error::GitError;
use crate::model::{InProgress, Oid};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// Fast-forward when possible, a merge commit otherwise (git's default).
    #[default]
    FastForward,
    /// Always a merge commit.
    NoFastForward,
    /// Only if it can be a fast-forward.
    FastForwardOnly,
    /// The changes, staged, without a commit.
    Squash,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    #[default]
    Mixed,
    Hard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoAction {
    Pick,
    Reword,
    Edit,
    Squash,
    Fixup,
    Drop,
}

impl TodoAction {
    pub const ALL: [Self; 6] = [
        Self::Pick,
        Self::Reword,
        Self::Edit,
        Self::Squash,
        Self::Fixup,
        Self::Drop,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Reword => "reword",
            Self::Edit => "edit",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }
}

/// One line of an interactive rebase, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    pub action: TodoAction,
    pub id: Oid,
    pub summary: String,
    /// New message: for `Reword`, and for a `Squash` (the message of the combined commit).
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowKind {
    Feature,
    Release,
    Hotfix,
}

impl FlowKind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Release => "release",
            Self::Hotfix => "hotfix",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Stage(Vec<String>),
    StageAll,
    Unstage(Vec<String>),
    UnstageAll,
    /// A patch built from a selection of lines (`diff::build_patch`).
    ApplyPatch {
        patch: String,
        /// To the index instead of the working tree.
        cached: bool,
        reverse: bool,
    },
    /// Undo the changes of these files in the working tree. Untracked ones are deleted.
    Discard {
        tracked: Vec<String>,
        untracked: Vec<String>,
    },
    /// Adds a line to `.gitignore`.
    Ignore(String),
    StopTracking(Vec<String>),
    Commit {
        message: String,
        amend: bool,
        sign: bool,
        /// `Name <email>`, to commit as someone else.
        author: Option<String>,
    },
    Checkout(String),
    CheckoutDetached(String),
    /// A remote branch, creating the local one that tracks it.
    CheckoutRemote {
        remote_branch: String,
        local: String,
    },
    CreateBranch {
        name: String,
        start: Option<String>,
        checkout: bool,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    DeleteBranch {
        name: String,
        force: bool,
    },
    DeleteRemoteBranch {
        remote: String,
        name: String,
    },
    SetUpstream {
        branch: String,
        upstream: Option<String>,
    },
    Merge {
        target: String,
        mode: MergeMode,
        message: Option<String>,
    },
    Rebase {
        onto: String,
    },
    InteractiveRebase {
        /// The commit the list starts after; `None`, from the first commit.
        base: Option<Oid>,
        todo: Vec<TodoItem>,
    },
    Continue,
    Skip,
    Abort,
    CherryPick {
        commits: Vec<Oid>,
        no_commit: bool,
    },
    Revert {
        commits: Vec<Oid>,
        no_commit: bool,
    },
    Reset {
        target: String,
        mode: ResetMode,
    },
    StashSave {
        message: String,
        include_untracked: bool,
        keep_index: bool,
    },
    StashApply {
        index: usize,
        pop: bool,
    },
    StashDrop(usize),
    Tag {
        name: String,
        target: String,
        /// Annotated when there's a message.
        message: Option<String>,
        force: bool,
    },
    DeleteTag {
        name: String,
        /// Also from this remote.
        remote: Option<String>,
    },
    PushTag {
        remote: String,
        name: String,
    },
    AddRemote {
        name: String,
        url: String,
    },
    SetRemoteUrl {
        name: String,
        url: String,
        push: bool,
    },
    RenameRemote {
        old: String,
        new: String,
    },
    RemoveRemote(String),
    Fetch {
        /// `None`, every remote.
        remote: Option<String>,
        prune: bool,
    },
    Pull {
        remote: Option<String>,
        branch: Option<String>,
        rebase: bool,
    },
    Push {
        remote: String,
        /// `local:remote` or a branch name.
        refspecs: Vec<String>,
        set_upstream: bool,
        tags: bool,
        force_with_lease: bool,
    },
    SubmoduleUpdate {
        init: bool,
        recursive: bool,
    },
    SubmoduleSync,
    LfsTrack(String),
    LfsPull,
    FlowInit,
    FlowStart {
        kind: FlowKind,
        name: String,
    },
    FlowFinish {
        kind: FlowKind,
        name: String,
    },
    /// Resolve conflicts taking one side whole.
    ResolveOurs(Vec<String>),
    ResolveTheirs(Vec<String>),
    MarkResolved(Vec<String>),
    /// Writes the merged result of the three-way editor and marks it resolved.
    WriteResolved {
        path: String,
        contents: String,
    },
    /// Opens the external merge tool configured in git.
    MergeTool {
        path: String,
        tool: Option<String>,
    },
    DiffTool {
        path: String,
        staged: bool,
        tool: Option<String>,
    },
    /// Removes an `index.lock` left by a git that died.
    RemoveIndexLock,
    /// Replaces `.git/config` after checking it parses.
    WriteConfig(String),
    SetConfig {
        key: String,
        value: Option<String>,
        global: bool,
    },
    /// Appends a pattern to `.git/info/exclude`.
    ExcludeLocally(String),
    Archive {
        rev: String,
        output: PathBuf,
    },
    FormatPatch {
        rev: String,
        output: PathBuf,
    },
    /// Applies a patch file (from `git format-patch` or `git diff`).
    ApplyPatchFile {
        file: PathBuf,
        mode: PatchMode,
    },
    SubmoduleAdd {
        url: String,
        /// Folder inside the repository.
        path: String,
        branch: Option<String>,
    },
    /// Removes a submodule: its entry in `.gitmodules`, its folder and its copy in `.git/modules`.
    SubmoduleRemove(String),
}

/// How a patch file is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PatchMode {
    /// Changes the files of the working tree.
    #[default]
    WorkingTree,
    /// Changes the files and stages them.
    Index,
    /// Commits each patch with its author and message (`git am`).
    Commit,
}

impl Op {
    /// Whether it talks to a remote (and may ask for credentials and show progress).
    pub fn is_network(&self) -> bool {
        matches!(
            self,
            Self::Fetch { .. }
                | Self::Pull { .. }
                | Self::Push { .. }
                | Self::DeleteRemoteBranch { .. }
                | Self::PushTag { .. }
                | Self::DeleteTag {
                    remote: Some(_),
                    ..
                }
                | Self::SubmoduleUpdate { .. }
                | Self::SubmoduleAdd { .. }
                | Self::LfsPull
        )
    }

    /// Whether it only moves changes between the working tree and the index: after it, the
    /// status is enough, the refs, stashes and submodules cannot have changed.
    pub fn index_only(&self) -> bool {
        matches!(
            self,
            Self::Stage(_)
                | Self::StageAll
                | Self::Unstage(_)
                | Self::UnstageAll
                | Self::ApplyPatch { .. }
                | Self::Discard { .. }
        )
    }

    /// Short name for the status bar and logs.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Stage(_) | Self::StageAll => "add",
            Self::Unstage(_) | Self::UnstageAll => "restore --staged",
            Self::ApplyPatch { .. } => "apply",
            Self::Discard { .. } => "restore",
            Self::Ignore(_) | Self::ExcludeLocally(_) => "ignore",
            Self::StopTracking(_) => "rm --cached",
            Self::Commit { .. } => "commit",
            Self::Checkout(_) | Self::CheckoutDetached(_) | Self::CheckoutRemote { .. } => {
                "checkout"
            }
            Self::CreateBranch { .. }
            | Self::RenameBranch { .. }
            | Self::DeleteBranch { .. }
            | Self::SetUpstream { .. } => "branch",
            Self::DeleteRemoteBranch { .. } | Self::Push { .. } | Self::PushTag { .. } => "push",
            Self::Merge { .. } => "merge",
            Self::Rebase { .. } | Self::InteractiveRebase { .. } => "rebase",
            Self::Continue => "continue",
            Self::Skip => "skip",
            Self::Abort => "abort",
            Self::CherryPick { .. } => "cherry-pick",
            Self::Revert { .. } => "revert",
            Self::Reset { .. } => "reset",
            Self::StashSave { .. } | Self::StashApply { .. } | Self::StashDrop(_) => "stash",
            Self::Tag { .. } | Self::DeleteTag { .. } => "tag",
            Self::AddRemote { .. }
            | Self::SetRemoteUrl { .. }
            | Self::RenameRemote { .. }
            | Self::RemoveRemote(_) => "remote",
            Self::Fetch { .. } => "fetch",
            Self::Pull { .. } => "pull",
            Self::SubmoduleUpdate { .. }
            | Self::SubmoduleSync
            | Self::SubmoduleAdd { .. }
            | Self::SubmoduleRemove(_) => "submodule",
            Self::LfsTrack(_) | Self::LfsPull => "lfs",
            Self::FlowInit | Self::FlowStart { .. } | Self::FlowFinish { .. } => "flow",
            Self::ResolveOurs(_)
            | Self::ResolveTheirs(_)
            | Self::MarkResolved(_)
            | Self::WriteResolved { .. } => "resolve",
            Self::MergeTool { .. } => "mergetool",
            Self::DiffTool { .. } => "difftool",
            Self::RemoveIndexLock => "index.lock",
            Self::WriteConfig(_) | Self::SetConfig { .. } => "config",
            Self::Archive { .. } => "archive",
            Self::FormatPatch { .. } => "format-patch",
            Self::ApplyPatchFile {
                mode: PatchMode::Commit,
                ..
            } => "am",
            Self::ApplyPatchFile { .. } => "apply",
        }
    }
}

/// What an operation needs besides itself.
pub struct OpContext<'a> {
    pub git: &'a Git,
    pub dir: &'a Path,
    pub git_dir: &'a Path,
    pub state: InProgress,
    pub progress: Option<OnProgress>,
    pub cancel: CancellationToken,
}

impl OpContext<'_> {
    fn call<I, S>(&self, args: I) -> Call
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        Call::new(args)
            .progress(self.progress.clone())
            .cancel(Some(self.cancel.clone()))
    }

    async fn ok(&self, call: Call) -> Result<Output, GitError> {
        self.git.ok(self.dir, call).await
    }
}

/// Longest list of paths given as arguments: Windows doesn't take more than 32,767 characters.
const MAX_ARGS: usize = 16_000;

/// The files an order works on, taken as they are written (`[id].tsx` is not a pattern). A long
/// list goes through the standard input.
fn with_paths(call: Call, paths: &[String]) -> Call {
    let call = call.env("GIT_LITERAL_PATHSPECS", "1");
    if paths.iter().map(|p| p.len() + 3).sum::<usize>() <= MAX_ARGS {
        return call.arg("--").args(paths);
    }
    call.args(["--pathspec-from-file=-", "--pathspec-file-nul"])
        .stdin(paths.join("\0").into_bytes())
}

/// The paths in groups that fit as arguments, for the orders that don't read them from a file.
fn in_groups(paths: &[String]) -> Vec<&[String]> {
    let mut groups = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (i, path) in paths.iter().enumerate() {
        size += path.len() + 3;
        if size > MAX_ARGS && i > start {
            groups.push(&paths[start..i]);
            (start, size) = (i, path.len() + 3);
        }
    }
    if start < paths.len() {
        groups.push(&paths[start..]);
    }
    groups
}

/// Runs an operation. The text returned is git's output, for the log.
pub async fn run(op: &Op, cx: &OpContext<'_>) -> Result<String, GitError> {
    let mut log = String::new();
    let mut note = |o: Output| {
        let text = o.combined();
        if !text.is_empty() {
            log.push_str(&text);
            log.push('\n');
        }
    };
    match op {
        Op::Stage(paths) => note(cx.ok(with_paths(cx.call(["add", "-A"]), paths)).await?),
        Op::StageAll => note(cx.ok(cx.call(["add", "-A"])).await?),
        Op::Unstage(paths) => {
            // Without commits there's no HEAD to restore from.
            let call = if unborn(cx).await {
                with_paths(cx.call(["rm", "--cached", "-r", "-q"]), paths)
            } else {
                with_paths(cx.call(["restore", "--staged"]), paths)
            };
            note(cx.ok(call).await?);
        }
        Op::UnstageAll => {
            let call = if unborn(cx).await {
                cx.call(["rm", "--cached", "-r", "-q", "."])
            } else {
                // With a path: without it, git also forgets the merge that is under way.
                cx.call(["reset", "-q", "--", "."])
            };
            note(cx.ok(call).await?);
        }
        Op::ApplyPatch {
            patch,
            cached,
            reverse,
        } => {
            let mut call = cx.call(["apply", "--recount", "--whitespace=nowarn"]);
            // Hunks read with no context lines only apply with this flag.
            if !patch.lines().any(|l| l.starts_with(' ')) {
                call = call.arg("--unidiff-zero");
            }
            if *cached {
                call = call.arg("--cached");
            }
            if *reverse {
                call = call.arg("--reverse");
            }
            note(
                cx.ok(call.arg("-").stdin(patch.clone().into_bytes()))
                    .await?,
            );
        }
        Op::Discard { tracked, untracked } => {
            if !tracked.is_empty() {
                note(
                    cx.ok(with_paths(cx.call(["checkout", "-q"]), tracked))
                        .await?,
                );
            }
            for group in in_groups(untracked) {
                note(
                    cx.ok(with_paths(cx.call(["clean", "-f", "-q"]), group))
                        .await?,
                );
            }
        }
        Op::Ignore(pattern) => append_line(&cx.dir.join(".gitignore"), pattern).await?,
        Op::ExcludeLocally(pattern) => {
            append_line(&cx.git_dir.join("info").join("exclude"), pattern).await?;
        }
        Op::StopTracking(paths) => {
            note(
                cx.ok(with_paths(cx.call(["rm", "--cached", "-r", "-q"]), paths))
                    .await?,
            );
        }
        Op::Commit {
            message,
            amend,
            sign,
            author,
        } => {
            let mut call = cx.call(["commit", "-F", "-", "--cleanup=strip"]);
            if *amend {
                call = call.arg("--amend");
            }
            if *sign {
                call = call.arg("-S");
            }
            if let Some(author) = author.as_deref().filter(|a| !a.trim().is_empty()) {
                call = call.arg(format!("--author={}", author.trim()));
            }
            note(cx.ok(call.stdin(message.clone().into_bytes())).await?);
        }
        Op::Checkout(target) => note(cx.ok(cx.call(["checkout", target.as_str()])).await?),
        Op::CheckoutDetached(target) => {
            note(
                cx.ok(cx.call(["checkout", "--detach", target.as_str()]))
                    .await?,
            );
        }
        Op::CheckoutRemote {
            remote_branch,
            local,
        } => note(
            cx.ok(cx.call([
                "checkout",
                "-b",
                local.as_str(),
                "--track",
                remote_branch.as_str(),
            ]))
            .await?,
        ),
        Op::CreateBranch {
            name,
            start,
            checkout,
        } => {
            let mut call = if *checkout {
                cx.call(["checkout", "-b", name.as_str()])
            } else {
                cx.call(["branch", name.as_str()])
            };
            if let Some(start) = start.as_deref().filter(|s| !s.is_empty()) {
                call = call.arg(start);
            }
            note(cx.ok(call).await?);
        }
        Op::RenameBranch { old, new } => {
            note(
                cx.ok(cx.call(["branch", "-m", old.as_str(), new.as_str()]))
                    .await?,
            );
        }
        Op::DeleteBranch { name, force } => {
            let flag = if *force { "-D" } else { "-d" };
            note(cx.ok(cx.call(["branch", flag, name.as_str()])).await?);
        }
        Op::DeleteRemoteBranch { remote, name } => note(
            cx.ok(cx.call([
                "push",
                "--progress",
                remote.as_str(),
                "--delete",
                name.as_str(),
            ]))
            .await?,
        ),
        Op::SetUpstream { branch, upstream } => {
            let call = match upstream {
                Some(up) => cx.call([
                    "branch".to_owned(),
                    format!("--set-upstream-to={up}"),
                    branch.clone(),
                ]),
                None => cx.call(["branch", "--unset-upstream", branch.as_str()]),
            };
            note(cx.ok(call).await?);
        }
        Op::Merge {
            target,
            mode,
            message,
        } => {
            let mut call = cx.call(["merge", "--no-edit"]);
            call = match mode {
                MergeMode::FastForward => call,
                MergeMode::NoFastForward => call.arg("--no-ff"),
                MergeMode::FastForwardOnly => call.arg("--ff-only"),
                MergeMode::Squash => call.arg("--squash"),
            };
            if let Some(message) = message.as_deref().filter(|m| !m.trim().is_empty()) {
                call = call.args(["-m", message]);
            }
            note(cx.ok(call.arg(target)).await?);
        }
        Op::Rebase { onto } => note(cx.ok(cx.call(["rebase", onto.as_str()])).await?),
        Op::InteractiveRebase { base, todo } => note(interactive_rebase(cx, *base, todo).await?),
        Op::Continue => note(continue_op(cx).await?),
        Op::Skip => {
            let call = match cx.state {
                InProgress::Rebase { .. } => cx.call(["rebase", "--skip"]),
                InProgress::Apply => cx.call(["am", "--skip"]),
                InProgress::CherryPick => cx.call(["cherry-pick", "--skip"]),
                InProgress::Revert => cx.call(["revert", "--skip"]),
                _ => return Err(GitError::Read("there is nothing to skip".into())),
            };
            note(cx.ok(call).await?);
        }
        Op::Abort => {
            let call = match cx.state {
                InProgress::Merge => cx.call(["merge", "--abort"]),
                InProgress::Rebase { .. } => cx.call(["rebase", "--abort"]),
                InProgress::Apply => cx.call(["am", "--abort"]),
                InProgress::CherryPick => cx.call(["cherry-pick", "--abort"]),
                InProgress::Revert => cx.call(["revert", "--abort"]),
                InProgress::Bisect => cx.call(["bisect", "reset"]),
                InProgress::None => {
                    return Err(GitError::Read("there is nothing to abort".into()));
                }
            };
            note(cx.ok(call).await?);
        }
        Op::CherryPick { commits, no_commit } => {
            let mut call = cx.call(["cherry-pick"]);
            if *no_commit {
                call = call.arg("--no-commit");
            }
            note(
                cx.ok(call.args(commits.iter().map(ToString::to_string)))
                    .await?,
            );
        }
        Op::Revert { commits, no_commit } => {
            let mut call = cx.call(["revert", "--no-edit"]);
            if *no_commit {
                call = call.arg("--no-commit");
            }
            note(
                cx.ok(call.args(commits.iter().map(ToString::to_string)))
                    .await?,
            );
        }
        Op::Reset { target, mode } => {
            let flag = match mode {
                ResetMode::Soft => "--soft",
                ResetMode::Mixed => "--mixed",
                ResetMode::Hard => "--hard",
            };
            note(cx.ok(cx.call(["reset", flag, target.as_str()])).await?);
        }
        Op::StashSave {
            message,
            include_untracked,
            keep_index,
        } => {
            let mut call = cx.call(["stash", "push"]);
            if *include_untracked {
                call = call.arg("--include-untracked");
            }
            if *keep_index {
                call = call.arg("--keep-index");
            }
            if !message.trim().is_empty() {
                call = call.args(["-m", message.trim()]);
            }
            note(cx.ok(call).await?);
        }
        Op::StashApply { index, pop } => {
            let verb = if *pop { "pop" } else { "apply" };
            note(
                cx.ok(cx.call([
                    "stash".to_owned(),
                    verb.to_owned(),
                    format!("stash@{{{index}}}"),
                ]))
                .await?,
            );
        }
        Op::StashDrop(index) => note(
            cx.ok(cx.call([
                "stash".to_owned(),
                "drop".into(),
                format!("stash@{{{index}}}"),
            ]))
            .await?,
        ),
        Op::Tag {
            name,
            target,
            message,
            force,
        } => {
            let mut call = cx.call(["tag"]);
            if *force {
                call = call.arg("-f");
            }
            match message.as_deref().filter(|m| !m.trim().is_empty()) {
                Some(message) => {
                    call = call
                        .args(["-a", name.as_str(), "-F", "-", target.as_str()])
                        .stdin(message.as_bytes().to_vec());
                }
                None => call = call.args([name.as_str(), target.as_str()]),
            }
            note(cx.ok(call).await?);
        }
        Op::DeleteTag { name, remote } => {
            note(cx.ok(cx.call(["tag", "-d", name.as_str()])).await?);
            if let Some(remote) = remote {
                note(
                    cx.ok(cx.call([
                        "push".to_owned(),
                        "--progress".into(),
                        remote.clone(),
                        format!(":refs/tags/{name}"),
                    ]))
                    .await?,
                );
            }
        }
        Op::PushTag { remote, name } => note(
            cx.ok(cx.call([
                "push".to_owned(),
                "--progress".into(),
                remote.clone(),
                format!("refs/tags/{name}"),
            ]))
            .await?,
        ),
        Op::AddRemote { name, url } => {
            note(
                cx.ok(cx.call(["remote", "add", name.as_str(), url.trim()]))
                    .await?,
            );
        }
        Op::SetRemoteUrl { name, url, push } => {
            let mut call = cx.call(["remote", "set-url"]);
            if *push {
                call = call.arg("--push");
            }
            note(cx.ok(call.args([name.as_str(), url.trim()])).await?);
        }
        Op::RenameRemote { old, new } => {
            note(
                cx.ok(cx.call(["remote", "rename", old.as_str(), new.as_str()]))
                    .await?,
            );
        }
        Op::RemoveRemote(name) => {
            note(cx.ok(cx.call(["remote", "remove", name.as_str()])).await?);
        }
        Op::Fetch { remote, prune } => {
            let mut call = cx.call(["fetch", "--progress"]);
            if *prune {
                call = call.arg("--prune");
            }
            call = match remote {
                Some(remote) => call.arg(remote),
                None => call.arg("--all"),
            };
            note(cx.ok(call).await?);
        }
        Op::Pull {
            remote,
            branch,
            rebase,
        } => {
            let mut call = cx.call(["pull", "--progress"]);
            call = call.arg(if *rebase { "--rebase" } else { "--no-rebase" });
            if let Some(remote) = remote {
                call = call.arg(remote);
                if let Some(branch) = branch {
                    call = call.arg(branch);
                }
            }
            note(cx.ok(call).await?);
        }
        Op::Push {
            remote,
            refspecs,
            set_upstream,
            tags,
            force_with_lease,
        } => {
            let mut call = cx.call(["push", "--progress"]);
            if *set_upstream {
                call = call.arg("--set-upstream");
            }
            if *tags {
                call = call.arg("--follow-tags");
            }
            if *force_with_lease {
                call = call.arg("--force-with-lease");
            }
            note(cx.ok(call.arg(remote).args(refspecs)).await?);
        }
        Op::SubmoduleUpdate { init, recursive } => {
            let mut call = cx.call(["submodule", "update", "--progress"]);
            if *init {
                call = call.arg("--init");
            }
            if *recursive {
                call = call.arg("--recursive");
            }
            note(cx.ok(call).await?);
        }
        Op::SubmoduleSync => note(cx.ok(cx.call(["submodule", "sync", "--recursive"])).await?),
        Op::SubmoduleAdd { url, path, branch } => {
            let mut call = cx.call(["submodule", "add", "--progress"]);
            if let Some(branch) = branch.as_deref().filter(|b| !b.is_empty()) {
                call = call.args(["-b", branch]);
            }
            note(cx.ok(call.arg("--").args([url, path])).await?);
        }
        Op::SubmoduleRemove(path) => {
            let one = std::slice::from_ref(path);
            note(
                cx.ok(with_paths(cx.call(["submodule", "deinit", "-f"]), one))
                    .await?,
            );
            note(cx.ok(with_paths(cx.call(["rm", "-f"]), one)).await?);
            // git keeps the submodule's repository in .git/modules: unless it goes too, adding
            // one at the same path later reuses the old one.
            let modules = cx.git_dir.join("modules");
            let kept = modules.join(path);
            if !path.split(['/', '\\']).any(|part| part == "..") && kept.is_dir() {
                tokio::fs::remove_dir_all(&kept).await?;
            }
        }
        Op::LfsTrack(pattern) => {
            note(cx.ok(cx.call(["lfs", "track", pattern.as_str()])).await?);
        }
        Op::LfsPull => note(cx.ok(cx.call(["lfs", "pull"])).await?),
        Op::FlowInit => note(cx.ok(cx.call(["flow", "init", "-d"])).await?),
        Op::FlowStart { kind, name } => {
            note(
                cx.ok(cx.call(["flow", kind.word(), "start", name.as_str()]))
                    .await?,
            );
        }
        Op::FlowFinish { kind, name } => {
            let mut call = cx.call(["flow", kind.word(), "finish"]);
            // Release and hotfix tag: their message comes from here, never from an editor.
            if *kind != FlowKind::Feature {
                call = call.args(["-m", name.as_str()]);
            }
            note(cx.ok(call.arg(name)).await?);
        }
        Op::ResolveOurs(paths) | Op::ResolveTheirs(paths) => {
            let side = if matches!(op, Op::ResolveOurs(_)) {
                "--ours"
            } else {
                "--theirs"
            };
            note(
                cx.ok(with_paths(cx.call(["checkout", side]), paths))
                    .await?,
            );
            note(cx.ok(with_paths(cx.call(["add"]), paths)).await?);
        }
        Op::MarkResolved(paths) => note(cx.ok(with_paths(cx.call(["add"]), paths)).await?),
        Op::WriteResolved { path, contents } => {
            tokio::fs::write(cx.dir.join(path), contents).await?;
            note(
                cx.ok(with_paths(cx.call(["add"]), std::slice::from_ref(path)))
                    .await?,
            );
        }
        Op::MergeTool { path, tool } => {
            let mut call = cx.call(["mergetool", "--no-prompt"]);
            if let Some(tool) = tool.as_deref().filter(|t| !t.is_empty()) {
                call = call.args(["-t", tool]);
            }
            note(cx.ok(with_paths(call, std::slice::from_ref(path))).await?);
        }
        Op::DiffTool { path, staged, tool } => {
            let mut call = cx.call(["difftool", "--no-prompt"]);
            if *staged {
                call = call.arg("--cached");
            }
            if let Some(tool) = tool.as_deref().filter(|t| !t.is_empty()) {
                call = call.args(["-t", tool]);
            }
            note(cx.ok(with_paths(call, std::slice::from_ref(path))).await?);
        }
        Op::RemoveIndexLock => {
            let lock = cx.git_dir.join("index.lock");
            if lock.exists() {
                tokio::fs::remove_file(&lock).await?;
            }
        }
        Op::WriteConfig(text) => {
            let check = cx.git_dir.join("config.thundergit-check");
            tokio::fs::write(&check, text).await?;
            let checked = cx
                .ok(Call::read([
                    "config".to_owned(),
                    "-f".into(),
                    check.display().to_string(),
                    "--list".into(),
                ]))
                .await;
            let _ = tokio::fs::remove_file(&check).await;
            checked?;
            tokio::fs::write(cx.git_dir.join("config"), text).await?;
        }
        Op::SetConfig { key, value, global } => {
            let mut call = cx.call(["config"]);
            if *global {
                call = call.arg("--global");
            }
            call = match value {
                Some(value) => call.args([key.as_str(), value.as_str()]),
                None => call.args(["--unset", key.as_str()]),
            };
            let output = cx.git.run(cx.dir, call).await?;
            // Unsetting something that isn't set exits with 5: nothing to do.
            if !output.success() && !(value.is_none() && output.code == Some(5)) {
                return Err(GitError::Failed {
                    command: "config".into(),
                    code: output.code,
                    output: output.combined(),
                });
            }
        }
        Op::Archive { rev, output } => {
            let format = if output.extension().is_some_and(|e| e == "zip") {
                "--format=zip"
            } else {
                "--format=tar.gz"
            };
            note(
                cx.ok(cx.call([
                    "archive".to_owned(),
                    format.into(),
                    "-o".into(),
                    output.display().to_string(),
                    rev.clone(),
                ]))
                .await?,
            );
        }
        Op::ApplyPatchFile { file, mode } => {
            let call = match mode {
                // -3 would stage the result too.
                PatchMode::WorkingTree => cx.call(["apply"]),
                PatchMode::Index => cx.call(["apply", "--index", "-3"]),
                PatchMode::Commit => cx.call(["am", "-3"]),
            };
            note(cx.ok(call.arg(file)).await?);
        }
        Op::FormatPatch { rev, output } => note(
            cx.ok(cx.call([
                "format-patch".to_owned(),
                "-1".into(),
                rev.clone(),
                "-o".into(),
                output.display().to_string(),
            ]))
            .await?,
        ),
    }
    Ok(log)
}

async fn unborn(cx: &OpContext<'_>) -> bool {
    cx.git
        .run(cx.dir, Call::read(["rev-parse", "--verify", "-q", "HEAD"]))
        .await
        .map(|o| !o.success())
        .unwrap_or(false)
}

async fn continue_op(cx: &OpContext<'_>) -> Result<Output, GitError> {
    let call = match cx.state {
        // A merge is continued by committing it, with git's prepared message.
        InProgress::Merge => cx.call(["commit", "--no-edit"]),
        InProgress::Rebase { .. } => cx.call(["rebase", "--continue"]),
        InProgress::Apply => cx.call(["am", "--continue"]),
        InProgress::CherryPick => cx.call(["cherry-pick", "--continue"]),
        InProgress::Revert => cx.call(["revert", "--continue"]),
        InProgress::Bisect | InProgress::None => {
            return Err(GitError::Read("there is nothing to continue".into()));
        }
    };
    cx.ok(call).await
}

async fn append_line(file: &Path, line: &str) -> Result<(), GitError> {
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut text = tokio::fs::read_to_string(file).await.unwrap_or_default();
    if text.lines().any(|l| l.trim() == line.trim()) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line.trim());
    text.push('\n');
    tokio::fs::write(file, text).await?;
    Ok(())
}

/// The todo list git will follow, and the message files it needs. Rewording and the message of
/// a squash become an `exec git commit --amend -F <file>` after the commit, so no editor is
/// ever opened.
pub fn todo_text(
    todo: &[TodoItem],
    message_file: &dyn Fn(usize) -> PathBuf,
) -> (String, Vec<(PathBuf, String)>) {
    let mut text = String::new();
    let mut files = Vec::new();
    for (i, item) in todo.iter().enumerate() {
        let word = match item.action {
            TodoAction::Reword => "pick",
            TodoAction::Squash => "fixup",
            other => other.word(),
        };
        let summary = item.summary.replace(['\n', '\r'], " ");
        text.push_str(&format!("{word} {} {summary}\n", item.id));
        let message = match item.action {
            TodoAction::Reword | TodoAction::Squash => item.message.as_ref(),
            _ => None,
        };
        if let Some(message) = message {
            let path = message_file(i);
            text.push_str(&format!(
                "exec git commit --amend --cleanup=strip -F {}\n",
                shell_quote(&path)
            ));
            files.push((path, message.clone()));
        }
    }
    (text, files)
}

async fn interactive_rebase(
    cx: &OpContext<'_>,
    base: Option<Oid>,
    todo: &[TodoItem],
) -> Result<Output, GitError> {
    let dir = cx.git_dir.join("thundergit-rebase");
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir).await?;
    let (text, files) = todo_text(todo, &|i| dir.join(format!("message-{i}.txt")));
    for (path, message) in files {
        tokio::fs::write(path, message).await?;
    }
    let todo_file = dir.join("todo");
    tokio::fs::write(&todo_file, text).await?;
    let editor = match &cx.git.helper {
        Some(exe) => format!(
            "{} --sequence-editor {}",
            shell_quote(exe),
            shell_quote(&todo_file)
        ),
        None => format!("cp {}", shell_quote(&todo_file)),
    };
    let mut call = cx
        .call(["rebase", "-i", "--autostash"])
        .env("GIT_SEQUENCE_EDITOR", editor);
    call = match base {
        Some(base) => call.arg(base.to_string()),
        None => call.arg("--root"),
    };
    cx.ok(call).await
}

/// What a clone needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneOptions {
    pub url: String,
    pub dest: PathBuf,
    pub branch: Option<String>,
    /// `--depth`; 0, the whole history.
    pub depth: u32,
    pub recursive: bool,
}

pub async fn clone(
    git: &Git,
    options: &CloneOptions,
    progress: Option<OnProgress>,
    cancel: CancellationToken,
) -> Result<String, GitError> {
    let parent = options
        .dest
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned);
    tokio::fs::create_dir_all(&parent).await?;
    let existed = options.dest.exists();
    let mut call = Call::new(["clone", "--progress"])
        .progress(progress)
        .cancel(Some(cancel));
    if let Some(branch) = options.branch.as_deref().filter(|b| !b.trim().is_empty()) {
        call = call.args(["--branch", branch.trim()]);
    }
    if options.depth > 0 {
        call = call.arg(format!("--depth={}", options.depth));
    }
    if options.recursive {
        call = call.arg("--recurse-submodules");
    }
    let call = call
        .arg("--")
        .arg(options.url.trim())
        .arg(options.dest.as_os_str());
    let result = git.ok(&parent, call).await;
    // A half-done clone (cancelled or failed) is not left behind.
    if result.is_err() && !existed && options.dest.exists() {
        let _ = tokio::fs::remove_dir_all(&options.dest).await;
    }
    Ok(result?.combined())
}

pub async fn init(git: &Git, path: &Path, branch: &str) -> Result<String, GitError> {
    tokio::fs::create_dir_all(path).await?;
    let mut call = Call::new(["init"]);
    if !branch.trim().is_empty() {
        call = call.arg(format!("--initial-branch={}", branch.trim()));
    }
    Ok(git.ok(path, call).await?.combined())
}

/// Whether a text looks like a URL git can clone: `https://`, `ssh://`, `git@host:path`,
/// `file://` or an existing folder.
pub fn valid_url(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() || url.contains(char::is_whitespace) {
        return false;
    }
    if url.starts_with("file://") {
        return url.len() > "file://".len();
    }
    let schemes = ["https://", "http://", "ssh://", "git://", "git+ssh://"];
    if let Some(rest) = schemes.iter().find_map(|s| url.strip_prefix(s)) {
        let host = rest.split('/').next().unwrap_or_default();
        return !host.is_empty() && rest.len() > host.len() + 1;
    }
    // scp-like: user@host:path
    if let Some((host, path)) = url.split_once(':')
        && host.contains('@')
        && !host.contains('/')
        && !path.is_empty()
    {
        return true;
    }
    Path::new(url).is_dir()
}

/// The folder name a clone of `url` would get: `https://x/y/demo.git` → `demo`.
pub fn name_from_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches(['/', '\\']);
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    trimmed
        .rsplit(['/', ':', '\\'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert!(valid_url("https://github.com/oscar-develop/thundergit.git"));
        assert!(valid_url("git@github.com:oscar-develop/thundergit.git"));
        assert!(valid_url("ssh://git@host:2222/x.git"));
        assert!(!valid_url("not a url"));
        assert!(!valid_url("https://"));
        assert!(!valid_url("https://host"));
        assert!(!valid_url(""));
        assert_eq!(name_from_url("https://github.com/a/demo.git"), "demo");
        assert_eq!(name_from_url("git@host:team/repo"), "repo");
    }

    #[test]
    fn todo_without_editors() {
        let id = Oid::from_bytes_or_panic(&[1; 20]);
        let item = |action, message: Option<&str>| TodoItem {
            action,
            id,
            summary: "s".into(),
            message: message.map(str::to_owned),
        };
        let todo = [
            item(TodoAction::Pick, None),
            item(TodoAction::Reword, Some("new")),
            item(TodoAction::Squash, Some("both")),
            item(TodoAction::Drop, None),
        ];
        let (text, files) = todo_text(&todo, &|i| PathBuf::from(format!("/m/{i}")));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("pick 0101"));
        assert!(lines[1].starts_with("pick 0101"));
        assert_eq!(
            lines[2],
            "exec git commit --amend --cleanup=strip -F '/m/1'"
        );
        assert!(lines[3].starts_with("fixup 0101"));
        assert!(lines[5].starts_with("drop 0101"));
        assert_eq!(files.len(), 2);
    }
}
