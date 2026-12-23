//! What the engine knows about a repository, in plain data the interface can draw.

use std::path::PathBuf;
use std::sync::Arc;

pub use gix::ObjectId as Oid;

/// Where HEAD points.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    /// Current branch, without `refs/heads/`. `None` when detached.
    pub branch: Option<String>,
    pub id: Option<Oid>,
    /// A branch without commits yet (a new repository).
    pub unborn: bool,
}

impl Head {
    pub fn detached(&self) -> bool {
        self.branch.is_none() && self.id.is_some()
    }
}

/// An operation left halfway, usually because of conflicts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InProgress {
    #[default]
    None,
    Merge,
    Rebase {
        interactive: bool,
        step: u32,
        total: u32,
    },
    CherryPick,
    Revert,
    Bisect,
    /// `git am`.
    Apply,
}

impl InProgress {
    pub fn is_some(self) -> bool {
        self != Self::None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub workdir: PathBuf,
    pub git_dir: PathBuf,
    pub head: Head,
    pub state: InProgress,
    /// Upstream of the current branch (`origin/main`).
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub stashes: u32,
    /// An `index.lock` is there: another git may be running, or one died halfway.
    pub index_locked: bool,
    pub shallow: bool,
    /// `user.name` and `user.email` as git sees them here (local, global or system).
    pub user_name: String,
    pub user_email: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// `feature/login`.
    pub name: String,
    pub target: Oid,
    /// `origin/feature/login`.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// The upstream was deleted from the remote.
    pub gone: bool,
    pub is_head: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    /// Without the remote: `feature/login`.
    pub name: String,
    pub target: Oid,
}

impl RemoteBranch {
    /// `origin/feature/login`.
    pub fn full(&self) -> String {
        format!("{}/{}", self.remote, self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    /// The commit it ends up pointing to.
    pub target: Oid,
    pub annotated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    pub index: usize,
    pub id: Oid,
    pub message: String,
    /// When it was made, in seconds since 1970 (UTC).
    pub time: i64,
}

impl Stash {
    pub fn reference(&self) -> String {
        format!("stash@{{{}}}", self.index)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submodule {
    pub name: String,
    pub path: String,
    pub url: String,
    /// `-` not initialized, `+` checked out at another commit, `U` conflicts, ` ` up to date.
    pub state: char,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    pub branches: Vec<Branch>,
    pub remote_branches: Vec<RemoteBranch>,
    pub tags: Vec<Tag>,
    pub remotes: Vec<Remote>,
    pub stashes: Vec<Stash>,
    pub submodules: Vec<Submodule>,
}

/// The kind of a reference, for the badges in the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefKind {
    Head,
    Branch,
    Remote,
    Tag,
    Stash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLabel {
    pub kind: RefKind,
    pub name: String,
}

/// A row of the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRow {
    pub id: Oid,
    pub parents: Vec<Oid>,
    pub author: Arc<str>,
    pub email: Arc<str>,
    /// Seconds since 1970 (UTC).
    pub time: i64,
    /// Offset of the author's time zone, in seconds.
    pub offset: i32,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub email: String,
    pub time: i64,
    pub offset: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    pub fn letter(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::Renamed => 'R',
            Self::Copied => 'C',
            Self::TypeChange => 'T',
            Self::Untracked => '?',
            Self::Conflicted => 'U',
        }
    }

    pub fn from_letter(c: char) -> Option<Self> {
        Some(match c {
            'A' => Self::Added,
            'M' => Self::Modified,
            'D' => Self::Deleted,
            'R' => Self::Renamed,
            'C' => Self::Copied,
            'T' => Self::TypeChange,
            '?' => Self::Untracked,
            'U' => Self::Conflicted,
            _ => return None,
        })
    }
}

/// A file changed by a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: ChangeKind,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitDetails {
    pub id: Oid,
    pub parents: Vec<Oid>,
    pub author: Signature,
    pub committer: Signature,
    pub message: String,
    pub files: Vec<FileChange>,
}
