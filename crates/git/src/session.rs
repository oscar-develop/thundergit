//! An open repository: a tokio task that receives the window's commands, runs the reads at the
//! same time and the writes one after another, and keeps the window up to date when something
//! changes from outside.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use thundergit_core::link::{Emitter, RequestId, Slots, UiLink, Waker, WorkerLink, link};
use thundergit_core::{Text, UiError};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::blame::{self, BlameLine};
use crate::cli::{Call, Git, OnProgress};
use crate::conflict::{self, ConflictSides};
use crate::diff::{self, DiffOptions, DiffTarget, FileDiff};
use crate::error::GitError;
use crate::log::{self, LogPage, LogQuery, SearchQuery};
use crate::model::{CommitDetails, FileChange, InProgress, Oid, Refs, RepoInfo};
use crate::ops::{self, Op, OpContext};
use crate::progress::Progress;
use crate::read;
use crate::stats::{self, Stats};
use crate::status::{self, Compared, Status};
use crate::watch::{Change, Watcher};

/// How long after one of our operations the changes in `.git` are taken as its own: the watcher
/// waits 300 ms of quiet before it tells.
const OWN_CHANGES: Duration = Duration::from_millis(1500);

/// How many times staging is tried again if the index is locked, and how long it waits: a lock
/// left behind by a git that crashed is still told in about a second.
const LOCK_TRIES: u32 = 10;
const LOCK_WAIT: Duration = Duration::from_millis(100);

pub const OPEN_FAILED: Text = Text::new(
    "No se ha podido abrir el repositorio",
    "No s'ha pogut obrir el repositori",
    "Could not open the repository",
);
pub const READ_FAILED: Text = Text::new(
    "No se ha podido leer el repositorio",
    "No s'ha pogut llegir el repositori",
    "Could not read the repository",
);
pub const DIFF_FAILED: Text = Text::new(
    "No se han podido leer los cambios",
    "No s'han pogut llegir els canvis",
    "Could not read the changes",
);
pub const SEARCH_FAILED: Text = Text::new(
    "La búsqueda ha fallado",
    "La cerca ha fallat",
    "The search failed",
);

/// Largest file shown as an image or in the three-way editor.
pub const MAX_BLOB: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub enum RepoCmd {
    /// Reads the status, HEAD and the refs again.
    Refresh,
    Log(LogQuery),
    CancelLog,
    Search(SearchQuery),
    /// Who committed and when, in every branch or only in the current one.
    Stats {
        all: bool,
    },
    /// A commit (or a stash) with its changed files.
    Details(Oid),
    /// Files changed between two revisions, or a revision and the working tree.
    Compare {
        from: String,
        to: Option<String>,
    },
    Diff {
        target: DiffTarget,
        options: DiffOptions,
    },
    /// A file's contents: `rev` `None` is the working tree; `Some("")`, the index.
    Blob {
        rev: Option<String>,
        path: String,
    },
    Blame {
        path: String,
        rev: Option<String>,
    },
    Conflict(String),
    /// The text of `.git/config`.
    ReadConfig,
    Run(Op),
    /// Cancels the operation that is running.
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpFailure {
    pub op: &'static str,
    pub output: String,
    pub cancelled: bool,
    /// Another git holds `index.lock`: the window offers to remove it.
    pub index_locked: bool,
}

#[derive(Debug)]
pub enum RepoEvt {
    Info(RepoInfo),
    Status(Status),
    Refs(Refs),
    Log(LogPage),
    Search(LogPage),
    Stats(Stats),
    Details(CommitDetails),
    Compare(Vec<FileChange>),
    Diff(DiffTarget, Box<FileDiff>),
    Blob {
        rev: Option<String>,
        path: String,
        data: Option<Vec<u8>>,
    },
    Blame(String, Vec<BlameLine>),
    Conflict(ConflictSides),
    Config(String),
    OpStarted(&'static str),
    OpProgress(Progress),
    OpDone(Result<String, OpFailure>),
    Failed(UiError),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Log,
    Search,
    Stats,
    Details,
    Diff,
    /// The diff of the file status, apart from the history's: neither cancels the other.
    UncommittedDiff,
    Blame,
}

struct Shared {
    path: PathBuf,
    git: Arc<Git>,
    emitter: Emitter<RepoEvt>,
    refresh: Notify,
    state: Mutex<InProgress>,
    git_dir: Mutex<PathBuf>,
    op_cancel: Mutex<Option<CancellationToken>>,
    /// Whether one of our operations is running, and when the last one ended: the changes it
    /// makes inside `.git` are already refreshed by the write queue, so the watcher skips them.
    own_write: Mutex<(bool, Option<Instant>)>,
    /// How the files of `.git` were when our last operation ended: if they are others, somebody
    /// else wrote them.
    left: Mutex<GitFiles>,
    /// How many of our operations have ended. What was read before the last one is old.
    ended: AtomicU64,
    /// Taken while the state is sent, so that an old one never arrives after a newer one.
    sending: tokio::sync::Mutex<()>,
    /// Whether some status has been sent.
    status_sent: AtomicBool,
    /// Taken by whoever writes in the index: an operation, or `read_status` if nobody has it.
    index: tokio::sync::Mutex<Compared>,
}

/// Size and date of the files of `.git` that change with every operation.
type GitFiles = [Option<(u64, SystemTime)>; 3];

fn git_files(git_dir: &Path) -> GitFiles {
    ["index", "HEAD", "logs/HEAD"].map(|name| {
        let meta = std::fs::metadata(git_dir.join(name)).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    })
}

impl Shared {
    async fn emit(&self, id: RequestId, evt: RepoEvt) {
        let _ = self.emitter.send(id, evt).await;
    }

    /// Marks the start or the end of one of our operations.
    fn writing(&self, running: bool) {
        let mut own = self
            .own_write
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        own.0 = running;
        own.1 = Some(Instant::now());
    }

    /// Whether a change seen by the watcher comes from our own operation and needs no refresh.
    fn own_change(&self, change: Change) -> bool {
        if change.worktree {
            return false;
        }
        let own = self
            .own_write
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let recent = own.1.is_some_and(|end| end.elapsed() < OWN_CHANGES);
        own.0
            || (recent
                && *self.left.lock().unwrap_or_else(PoisonError::into_inner)
                    == git_files(&self.git_dir()))
    }

    /// One of our operations has just changed the repository.
    fn operation_ended(&self) {
        *self.left.lock().unwrap_or_else(PoisonError::into_inner) = git_files(&self.git_dir());
        self.ended.fetch_add(1, Ordering::SeqCst);
    }

    fn git_dir(&self) -> PathBuf {
        self.git_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The window's side of an open repository. Dropping it stops everything it was doing.
pub struct RepoSession {
    pub link: UiLink<RepoCmd, RepoEvt>,
    pub path: PathBuf,
    stop: CancellationToken,
}

impl Drop for RepoSession {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl RepoSession {
    pub fn start(
        path: PathBuf,
        git: Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: Waker,
    ) -> Self {
        let (ui, worker) = link(512, waker);
        let stop = CancellationToken::new();
        let shared = Arc::new(Shared {
            path: path.clone(),
            git,
            emitter: worker.emitter(),
            refresh: Notify::new(),
            state: Mutex::new(InProgress::None),
            git_dir: Mutex::new(path.join(".git")),
            op_cancel: Mutex::new(None),
            own_write: Mutex::new((false, None)),
            left: Mutex::default(),
            ended: AtomicU64::new(0),
            sending: tokio::sync::Mutex::new(()),
            status_sent: AtomicBool::new(false),
            index: tokio::sync::Mutex::default(),
        });
        runtime.spawn(run(worker, shared, stop.clone()));
        Self {
            link: ui,
            path,
            stop,
        }
    }
}

async fn run(
    mut worker: WorkerLink<RepoCmd, RepoEvt>,
    shared: Arc<Shared>,
    stop: CancellationToken,
) {
    let opened = {
        let path = shared.path.clone();
        tokio::task::spawn_blocking(move || {
            let repo = read::open(&path)?.to_thread_local();
            Ok::<_, GitError>((
                repo.workdir().map(Path::to_owned),
                repo.git_dir().to_owned(),
            ))
        })
        .await
    };
    let (workdir, git_dir) = match opened {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => {
            shared
                .emit(RequestId::UNSOLICITED, RepoEvt::Failed(e.ui(OPEN_FAILED)))
                .await;
            return;
        }
        Err(e) => {
            shared
                .emit(
                    RequestId::UNSOLICITED,
                    RepoEvt::Failed(UiError::new(OPEN_FAILED, e)),
                )
                .await;
            return;
        }
    };
    *shared
        .git_dir
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = git_dir.clone();
    let workdir = workdir.unwrap_or_else(|| shared.path.clone());

    // Outside changes ask for a refresh; many in a row become one.
    let watcher = {
        let shared = Arc::clone(&shared);
        Watcher::start(&workdir, &git_dir, move |change| {
            if !shared.own_change(change) {
                shared.refresh.notify_one();
            }
        })
    };
    let _watcher = watcher
        .inspect_err(|e| ::log::warn!("the folder cannot be watched: {e}"))
        .ok();

    {
        let shared = Arc::clone(&shared);
        let stop = stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shared.refresh.notified() => refresh(&shared).await,
                    () = stop.cancelled() => break,
                }
            }
        });
    }
    shared.refresh.notify_one();

    let (writes_tx, writes_rx) = mpsc::unbounded_channel::<(RequestId, Op)>();
    tokio::spawn(writer(Arc::clone(&shared), writes_rx, stop.clone()));

    let mut slots: Slots<Slot> = Slots::default();
    loop {
        let request = tokio::select! {
            request = worker.recv() => request,
            () = stop.cancelled() => None,
        };
        let Some(request) = request else { break };
        let id = request.id;
        let shared = Arc::clone(&shared);
        match request.cmd {
            RepoCmd::Refresh => shared.refresh.notify_one(),
            RepoCmd::Log(query) => {
                let cancel = slots.begin(Slot::Log);
                tokio::task::spawn_blocking(move || walk_log(&shared, id, &query, &cancel));
            }
            RepoCmd::CancelLog => slots.cancel(&Slot::Log),
            RepoCmd::Search(query) => {
                let cancel = slots.begin(Slot::Search);
                tokio::spawn(async move {
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    let forward = {
                        let shared = Arc::clone(&shared);
                        tokio::spawn(async move {
                            while let Some(page) = rx.recv().await {
                                shared.emit(id, RepoEvt::Search(page)).await;
                            }
                        })
                    };
                    let result = log::search(&shared.git, &shared.path, &query, &cancel, |page| {
                        let _ = tx.send(page);
                    })
                    .await;
                    drop(tx);
                    let _ = forward.await;
                    match result {
                        Ok(_) => {}
                        Err(GitError::Cancelled) => {}
                        Err(e) => {
                            shared.emit(id, RepoEvt::Failed(e.ui(SEARCH_FAILED))).await;
                            let done = LogPage {
                                done: true,
                                ..LogPage::default()
                            };
                            shared.emit(id, RepoEvt::Search(done)).await;
                        }
                    }
                });
            }
            RepoCmd::Stats { all } => {
                let cancel = slots.begin(Slot::Stats);
                tokio::task::spawn_blocking(move || {
                    let read = read::open(&shared.path).and_then(|repo| {
                        let mut repo = repo.to_thread_local();
                        repo.object_cache_size_if_unset(64 * 1024 * 1024);
                        stats::read(&repo, all, &cancel)
                    });
                    let event = match read {
                        Ok(stats) => RepoEvt::Stats(stats),
                        Err(GitError::Cancelled) => return,
                        Err(e) => RepoEvt::Failed(e.ui(READ_FAILED)),
                    };
                    let _ = shared.emitter.blocking_send(id, event);
                });
            }
            RepoCmd::Details(oid) => {
                let cancel = slots.begin(Slot::Details);
                tokio::spawn(async move {
                    tokio::select! {
                        () = details(&shared, id, oid) => {}
                        () = cancel.cancelled() => {}
                    }
                });
            }
            RepoCmd::Compare { from, to } => {
                tokio::spawn(async move {
                    match read::changed_between(&shared.git, &shared.path, &from, to.as_deref())
                        .await
                    {
                        Ok(files) => shared.emit(id, RepoEvt::Compare(files)).await,
                        Err(e) => shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await,
                    }
                });
            }
            RepoCmd::Diff { target, options } => {
                let cancel = slots.begin(if target.uncommitted() {
                    Slot::UncommittedDiff
                } else {
                    Slot::Diff
                });
                tokio::spawn(async move {
                    let work = diff::read(&shared.git, &shared.path, &target, options);
                    tokio::select! {
                        result = work => match result {
                            Ok(d) => shared.emit(id, RepoEvt::Diff(target, Box::new(d))).await,
                            Err(e) => {
                                shared.emit(id, RepoEvt::Failed(e.ui(DIFF_FAILED))).await;
                                shared.emit(id, RepoEvt::Diff(target, Box::default())).await;
                            }
                        },
                        () = cancel.cancelled() => {}
                    }
                });
            }
            RepoCmd::Blob { rev, path } => {
                tokio::spawn(async move {
                    let data = blob(&shared, rev.as_deref(), &path).await;
                    shared.emit(id, RepoEvt::Blob { rev, path, data }).await;
                });
            }
            RepoCmd::Blame { path, rev } => {
                let cancel = slots.begin(Slot::Blame);
                tokio::spawn(async move {
                    let work = blame::read(&shared.git, &shared.path, &path, rev.as_deref());
                    tokio::select! {
                        result = work => match result {
                            Ok(lines) => shared.emit(id, RepoEvt::Blame(path, lines)).await,
                            Err(e) => shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await,
                        },
                        () = cancel.cancelled() => {}
                    }
                });
            }
            RepoCmd::Conflict(path) => {
                tokio::spawn(async move {
                    match conflict::read(&shared.git, &shared.path, &path).await {
                        Ok(sides) => shared.emit(id, RepoEvt::Conflict(sides)).await,
                        Err(e) => shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await,
                    }
                });
            }
            RepoCmd::ReadConfig => {
                tokio::spawn(async move {
                    let file = shared.git_dir().join("config");
                    match tokio::fs::read_to_string(&file).await {
                        Ok(text) => shared.emit(id, RepoEvt::Config(text)).await,
                        Err(e) => {
                            let e = UiError::new(READ_FAILED, format!("{}: {e}", file.display()));
                            shared.emit(id, RepoEvt::Failed(e)).await;
                        }
                    }
                });
            }
            RepoCmd::Run(op) => {
                let _ = writes_tx.send((id, op));
            }
            RepoCmd::Cancel => {
                if let Some(token) = shared
                    .op_cancel
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                {
                    token.cancel();
                }
            }
        }
    }
    stop.cancel();
}

/// The status, without the files that git gives as changed and aren't (`status::settle`).
async fn read_status(shared: &Shared) -> Result<Status, GitError> {
    let status = status::read(&shared.git, &shared.path).await?;
    // Never in the way of an operation, ours or from outside.
    let Ok(mut compared) = shared.index.try_lock() else {
        return Ok(status);
    };
    let git_dir = shared.git_dir();
    let busy = ["index.lock", "rebase-merge", "rebase-apply", "sequencer"];
    if busy.iter().any(|name| git_dir.join(name).exists()) {
        return Ok(status);
    }
    match status::settle(&shared.git, &shared.path, &status, &mut compared).await {
        Ok(false) => Ok(status),
        Ok(true) => {
            *shared.left.lock().unwrap_or_else(PoisonError::into_inner) = git_files(&git_dir);
            status::read(&shared.git, &shared.path).await
        }
        Err(e) => {
            ::log::warn!("files changed only in their line endings: {e}");
            Ok(status)
        }
    }
}

/// Reads everything the window shows about the repository's state.
async fn refresh(shared: &Arc<Shared>) {
    let id = RequestId::UNSOLICITED;
    let ended = shared.ended.load(Ordering::SeqCst);
    let status = match read_status(shared).await {
        Ok(status) => Some(status),
        Err(e) => {
            shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await;
            // What is on screen stays: an empty list would say that there are no changes.
            (!shared.status_sent.load(Ordering::SeqCst)).then(Status::default)
        }
    };
    let path = shared.path.clone();
    let status_for_info = status.clone().unwrap_or_default();
    let read = tokio::task::spawn_blocking(move || {
        let repo = read::open(&path)?.to_thread_local();
        let info = read::info(&repo, &status_for_info);
        let refs = read::refs(&repo)?;
        Ok::<_, GitError>((info, refs))
    })
    .await;
    let (info, mut refs) = match read {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => {
            shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await;
            return;
        }
        Err(e) => {
            shared
                .emit(id, RepoEvt::Failed(UiError::new(READ_FAILED, e)))
                .await;
            return;
        }
    };
    if let Err(e) = read::tracking(&shared.git, &shared.path, &mut refs).await {
        ::log::warn!("tracking information: {e}");
    }
    match read::stashes(&shared.git, &shared.path).await {
        Ok(stashes) => refs.stashes = stashes,
        Err(e) => ::log::warn!("stash list: {e}"),
    }
    match read::submodules(&shared.git, &shared.path).await {
        Ok(submodules) => refs.submodules = submodules,
        Err(e) => ::log::warn!("submodules: {e}"),
    }
    let _sending = shared.sending.lock().await;
    if shared.ended.load(Ordering::SeqCst) != ended {
        // An operation ended meanwhile, and it has sent (or will send) something newer.
        shared.refresh.notify_one();
        return;
    }
    *shared.state.lock().unwrap_or_else(PoisonError::into_inner) = info.state;
    // Without a status, neither what comes from it.
    if let Some(status) = status {
        shared.status_sent.store(true, Ordering::SeqCst);
        shared.emit(id, RepoEvt::Status(status)).await;
        shared.emit(id, RepoEvt::Info(info)).await;
    }
    shared.emit(id, RepoEvt::Refs(refs)).await;
}

/// Reads only the status and what depends on it, after an operation that only touched the index.
async fn refresh_status(shared: &Arc<Shared>) {
    let id = RequestId::UNSOLICITED;
    let status = match read_status(shared).await {
        Ok(status) => status,
        Err(e) => {
            shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await;
            return;
        }
    };
    let path = shared.path.clone();
    let status_for_info = status.clone();
    let info = tokio::task::spawn_blocking(move || {
        let repo = read::open(&path)?.to_thread_local();
        Ok::<_, GitError>(read::info(&repo, &status_for_info))
    })
    .await;
    let _sending = shared.sending.lock().await;
    shared.status_sent.store(true, Ordering::SeqCst);
    shared.emit(id, RepoEvt::Status(status)).await;
    if let Ok(Ok(info)) = info {
        *shared.state.lock().unwrap_or_else(PoisonError::into_inner) = info.state;
        shared.emit(id, RepoEvt::Info(info)).await;
    }
}

fn walk_log(shared: &Shared, id: RequestId, query: &LogQuery, cancel: &CancellationToken) {
    let emitter = &shared.emitter;
    let repo = match read::open(&shared.path) {
        Ok(repo) => {
            let mut repo = repo.to_thread_local();
            repo.object_cache_size_if_unset(64 * 1024 * 1024);
            repo
        }
        Err(e) => {
            let _ = emitter.blocking_send(id, RepoEvt::Failed(e.ui(READ_FAILED)));
            return;
        }
    };
    let result = log::walk(&repo, query, cancel, |page| {
        !cancel.is_cancelled() && emitter.blocking_send(id, RepoEvt::Log(page)).is_ok()
    });
    match result {
        Ok(_) | Err(GitError::Cancelled) => {}
        Err(e) => {
            let _ = emitter.blocking_send(id, RepoEvt::Failed(e.ui(READ_FAILED)));
            let done = LogPage {
                done: true,
                ..LogPage::default()
            };
            let _ = emitter.blocking_send(id, RepoEvt::Log(done));
        }
    }
}

async fn details(shared: &Arc<Shared>, id: RequestId, oid: Oid) {
    let path = shared.path.clone();
    let commit = tokio::task::spawn_blocking(move || {
        let repo = read::open(&path)?.to_thread_local();
        read::commit(&repo, oid)
    })
    .await;
    let mut commit = match commit {
        Ok(Ok(commit)) => commit,
        Ok(Err(e)) => return shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await,
        Err(e) => {
            return shared
                .emit(id, RepoEvt::Failed(UiError::new(READ_FAILED, e)))
                .await;
        }
    };
    let parent = commit.parents.first().copied();
    match read::changed_files(&shared.git, &shared.path, oid, parent).await {
        Ok(files) => commit.files = files,
        Err(e) => shared.emit(id, RepoEvt::Failed(e.ui(READ_FAILED))).await,
    }
    shared.emit(id, RepoEvt::Details(commit)).await;
}

async fn blob(shared: &Arc<Shared>, rev: Option<&str>, path: &str) -> Option<Vec<u8>> {
    match rev {
        None => {
            let file = shared.path.join(path);
            let size = tokio::fs::metadata(&file).await.ok()?.len();
            if size > MAX_BLOB as u64 {
                return None;
            }
            tokio::fs::read(file).await.ok()
        }
        Some(rev) => {
            let spec = format!("{rev}:{path}");
            let output = shared
                .git
                .run(
                    &shared.path,
                    Call::read(["cat-file", "blob", spec.as_str()]),
                )
                .await
                .ok()?;
            (output.success() && output.stdout.len() <= MAX_BLOB).then_some(output.stdout)
        }
    }
}

async fn writer(
    shared: Arc<Shared>,
    mut queue: mpsc::UnboundedReceiver<(RequestId, Op)>,
    stop: CancellationToken,
) {
    loop {
        let next = tokio::select! {
            next = queue.recv() => next,
            () = stop.cancelled() => None,
        };
        let Some((id, op)) = next else { break };
        let cancel = stop.child_token();
        *shared
            .op_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(cancel.clone());
        shared.writing(true);
        shared.emit(id, RepoEvt::OpStarted(op.name())).await;
        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel::<Progress>();
        let progress: OnProgress = Arc::new(move |p| {
            let _ = progress_tx.send(p);
        });
        let git_dir = shared.git_dir();
        let state = *shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        let cx = OpContext {
            git: &shared.git,
            dir: &shared.path,
            git_dir: &git_dir,
            state,
            progress: Some(progress),
            cancel: cancel.clone(),
        };
        let index = shared.index.lock().await;
        let work = async {
            let mut tries = 0;
            loop {
                let result = ops::run(&op, &cx).await;
                // Another program (an editor, a terminal) had the index for an instant. Git
                // locks it before doing anything, so these can be repeated.
                let locked = result.as_ref().is_err_and(GitError::index_locked);
                if !locked || !op.index_only() || tries == LOCK_TRIES {
                    break result;
                }
                tries += 1;
                tokio::time::sleep(LOCK_WAIT).await;
            }
        };
        tokio::pin!(work);
        let result = loop {
            tokio::select! {
                result = &mut work => break result,
                Some(p) = progress_rx.recv() => {
                    shared.emit(id, RepoEvt::OpProgress(p)).await;
                }
            }
        };
        shared.operation_ended();
        drop(index);
        *shared
            .op_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        // The window gets the new state before the result, so what it shows is never stale.
        // Staging and the like only need the status, which is much quicker than everything.
        if op.index_only() && result.is_ok() {
            refresh_status(&shared).await;
        } else {
            refresh(&shared).await;
        }
        shared.writing(false);
        let result = result.map_err(|e| OpFailure {
            op: op.name(),
            cancelled: matches!(e, GitError::Cancelled),
            index_locked: e.index_locked(),
            output: e.output(),
        });
        if result.is_ok() {
            let rebase_dir = git_dir.join("thundergit-rebase");
            let rebasing = matches!(
                *shared.state.lock().unwrap_or_else(PoisonError::into_inner),
                InProgress::Rebase { .. }
            );
            if !rebasing && rebase_dir.exists() {
                let _ = tokio::fs::remove_dir_all(rebase_dir).await;
            }
        }
        shared.emit(id, RepoEvt::OpDone(result)).await;
    }
}
