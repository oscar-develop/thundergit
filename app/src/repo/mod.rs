//! One open repository: its tab, with the toolbar, the sidebar, the three views (file status,
//! history and search) and the dialogs of every operation.
//!
//! Everything git does happens in the engine's session; here the events are read within a time
//! budget and turned into state. The views never wait: they send a command and draw what they
//! have until the answer comes.

pub mod blame;
pub mod conflict;
pub mod dialogs;
pub mod diff_view;
pub mod history;
pub mod search;
pub mod sidebar;
pub mod stats;
pub mod status;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CentralPanel, Context, Frame, Key, Layout, Margin, Modifiers, Panel, RichText, Ui,
    vec2,
};
use thundergit_core::UiError;
use thundergit_core::link::{Poll, RequestId, Waker};
use thundergit_core::settings::Settings;
use thundergit_git::detect::Tools;
use thundergit_git::model::{InProgress, RefLabel, Refs, RepoInfo};
use thundergit_git::ops::{self, FlowKind, Op};
use thundergit_git::progress::Progress;
use thundergit_git::session::OpFailure;
use thundergit_git::status::Status;
use thundergit_git::{Git, Oid, RepoCmd, RepoEvt, RepoSession, read};
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::chooser::Answer;
use crate::i18n::{self, tr};
use crate::theme::{self, dialog, palette};
use crate::widgets::confirm::Confirm;
use crate::widgets::controls;
use crate::widgets::icons::{self, Icon};
use crate::{hosting, integrations, system};

/// The views of the workspace section of the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Status,
    History,
    Search,
    Stats,
}

impl View {
    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::History => "history",
            Self::Search => "search",
            Self::Stats => "stats",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "status" => Some(Self::Status),
            "history" => Some(Self::History),
            "search" => Some(Self::Search),
            "stats" => Some(Self::Stats),
            _ => None,
        }
    }
}

/// Views that cover the workspace for a while and go back with "Back".
enum Overlay {
    Blame(Box<blame::Blame>),
    FileLog(Box<blame::FileLog>),
    Conflict(Box<conflict::Editor>),
}

/// What the views ask the tab to do.
#[derive(Debug)]
pub enum Action {
    Run(Op),
    /// Runs `op` once the user confirms. With `twice`, the button has to be clicked a second time.
    Ask {
        title: String,
        body: String,
        button: String,
        op: Op,
        twice: bool,
    },
    /// Like `Ask`, with a box that runs `forced` instead, which asks for a second click.
    AskForce {
        title: String,
        body: String,
        button: String,
        op: Op,
        label: String,
        warning: String,
        forced: Op,
    },
    Dialog(dialogs::Dialog),
    View(View),
    Blame(String),
    FileLog(String),
    Conflict(String),
    /// Selects a commit in the history.
    ShowCommit(Oid),
    /// Shows a commit or a stash in the search view's panel, without touching the history.
    Inspect(Oid),
    OpenFile(String),
    /// Asks Windows which program opens the file.
    OpenWith(String),
    Reveal(String),
    Copy(String),
    OpenSubmodule(String),
    SaveArchive(String),
    SavePatch(String),
    /// Asks for a patch file, then how to apply it.
    PickPatch,
    OpenUrl(String),
    /// Opens the page of a new pull request (merge request) from this branch.
    PullRequest(String),
    /// Runs the user's action number `index`, for a commit and a file when there are.
    Custom {
        index: usize,
        sha: Option<String>,
        file: Option<String>,
    },
    Refresh,
    Notice(UiError),
}

/// What the tab asks the window to do.
#[derive(Debug)]
pub enum Out {
    Error(UiError),
    /// A short confirmation that goes away by itself.
    Toast(String, bool),
    OpenUrl(String),
    OpenRepo(PathBuf),
    /// A commit message to remember for this repository.
    Remember(String),
}

/// What happens when an operation finishes well.
#[derive(Clone, Debug)]
enum After {
    PushCurrent,
}

pub struct Running {
    pub id: RequestId,
    pub name: &'static str,
    pub progress: Option<Progress>,
    pub started: Instant,
}

enum Picked {
    Archive(String),
    Patch(String),
    PatchToApply,
}

/// Read-only data of the repository, lent to the views.
pub struct Data<'a> {
    pub path: &'a Path,
    pub info: Option<&'a RepoInfo>,
    pub status: &'a Status,
    pub refs: &'a Refs,
    pub labels: &'a HashMap<Oid, Vec<RefLabel>>,
    pub tools: Option<&'a Tools>,
}

/// What the window lends a tab each frame.
pub struct RepoCx<'a> {
    pub runtime: &'a tokio::runtime::Handle,
    pub waker: &'a Waker,
    pub settings: &'a mut Settings,
    /// Recent commit messages of this repository.
    pub messages: &'a [String],
    pub tools: Option<&'a Tools>,
}

macro_rules! data {
    ($s:expr, $tools:expr) => {
        Data {
            path: &$s.path,
            info: $s.info.as_ref(),
            status: &$s.status,
            refs: &$s.refs,
            labels: &$s.labels,
            tools: $tools,
        }
    };
}

pub struct RepoTab {
    pub path: PathBuf,
    pub name: String,
    session: RepoSession,
    pub info: Option<RepoInfo>,
    pub status: Status,
    pub refs: Refs,
    pub labels: HashMap<Oid, Vec<RefLabel>>,
    /// The first status has arrived.
    pub loaded: bool,
    pub view: View,
    overlay: Option<Overlay>,
    pub history: history::History,
    pub files: status::FileStatus,
    pub search: search::Search,
    pub stats: stats::StatsView,
    sidebar: sidebar::Sidebar,
    pub running: Option<Running>,
    queued: HashSet<RequestId>,
    pub dialog: Option<dialogs::Dialog>,
    /// A confirmation, with what it runs, and what it runs when forced.
    confirm: Option<(Confirm, Op, Option<Op>)>,
    pub failure: Option<OpFailure>,
    pub out: Vec<Out>,
    /// F5 was pressed: the next references read are confirmed with a toast.
    refresh_asked: bool,
    pub last_fetch: Instant,
    /// Operations whose failure is not shown (automatic fetch).
    quiet: HashSet<RequestId>,
    after: HashMap<RequestId, After>,
    picking: Option<(Picked, oneshot::Receiver<Answer>)>,
    pub open_error: Option<UiError>,
    /// The last operation that finished, with when, for the status bar.
    pub last_result: Option<(String, bool, Instant)>,
    /// Whether the refs have arrived once.
    refs_seen: bool,
    /// A custom action running, with its name.
    action_run: Option<(String, oneshot::Receiver<Result<String, String>>)>,
    /// What the last custom action wrote, shown in a dialog.
    action_output: Option<(String, Result<String, String>)>,
}

impl RepoTab {
    pub fn start(
        path: PathBuf,
        git: Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: Waker,
        view: View,
    ) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let session = RepoSession::start(path.clone(), git, runtime, waker);
        let mut tab = Self {
            path,
            name,
            session,
            info: None,
            status: Status::default(),
            refs: Refs::default(),
            labels: HashMap::new(),
            loaded: false,
            view,
            overlay: None,
            history: history::History::new(),
            files: status::FileStatus::default(),
            search: search::Search::default(),
            stats: stats::StatsView::default(),
            sidebar: sidebar::Sidebar::default(),
            running: None,
            queued: HashSet::new(),
            dialog: None,
            confirm: None,
            failure: None,
            out: Vec::new(),
            last_fetch: Instant::now(),
            quiet: HashSet::new(),
            after: HashMap::new(),
            picking: None,
            action_run: None,
            action_output: None,
            open_error: None,
            last_result: None,
            refresh_asked: false,
            refs_seen: false,
        };
        tab.history.reload(&tab.session.link);
        tab
    }

    /// Whether an operation is running or waiting.
    /// Opens the conflict editor of a file, as a double click on it does.
    #[cfg(test)]
    pub fn open_conflict(&mut self, path: &str) {
        self.view = View::Status;
        self.overlay = Some(Overlay::Conflict(Box::new(conflict::Editor::open(
            &self.session.link,
            path.to_owned(),
        ))));
    }

    #[cfg(test)]
    pub fn open_changed(&mut self, path: &str) {
        self.files.open_changed(path, &self.session.link);
    }

    /// Runs an operation as the buttons of the file status do.
    #[cfg(test)]
    pub fn act(&mut self, op: Op) -> RequestId {
        let id = self.run(op.clone());
        self.files.expect(id, &op, &self.session.link);
        id
    }

    #[cfg(test)]
    pub fn open_in(&mut self, side: status::Side, path: &str) {
        self.files.open_in(side, path, &self.session.link);
    }

    #[cfg(test)]
    pub fn show_commit(&mut self, id: Oid) {
        self.history.select(id, &self.session.link);
    }

    #[cfg(test)]
    pub fn only_current_branch(&mut self) {
        self.history.only_current_branch(&self.session.link);
    }

    pub fn busy(&self) -> bool {
        self.running.is_some() || !self.queued.is_empty()
    }

    pub fn run(&mut self, op: Op) -> RequestId {
        let id = self.session.link.send(RepoCmd::Run(op));
        self.queued.insert(id);
        id
    }

    /// Reads the state again, in case something changed without the folder's watcher telling
    /// (network drives and WSL folders don't).
    pub fn refresh(&self) {
        self.session.link.send(RepoCmd::Refresh);
    }

    /// A fetch that doesn't bother the user if it fails (no network, no remote…).
    pub fn auto_fetch(&mut self) {
        self.last_fetch = Instant::now();
        if self.busy() || self.refs.remotes.is_empty() || self.info.is_none() {
            return;
        }
        let id = self.run(Op::Fetch {
            remote: None,
            prune: false,
        });
        self.quiet.insert(id);
    }

    /// Reads the answers of the engine. `true` if some are left for the next frame.
    pub fn poll(
        &mut self,
        budget: Duration,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
    ) -> bool {
        let mut events = Vec::new();
        let state = self
            .session
            .link
            .poll(budget, |e| events.push((e.id, e.body)));
        for (id, event) in events {
            self.event(id, event, runtime, waker);
        }
        if let Some((picked, rx)) = &mut self.picking {
            match rx.try_recv() {
                Ok(answer) => {
                    if answer.is_err() {
                        self.out.push(Out::Error(system::no_chooser()));
                    }
                    let op = answer.ok().flatten().and_then(|output| match picked {
                        Picked::Archive(rev) => Some(Op::Archive {
                            rev: rev.clone(),
                            output,
                        }),
                        Picked::Patch(rev) => Some(Op::FormatPatch {
                            rev: rev.clone(),
                            output,
                        }),
                        Picked::PatchToApply => {
                            self.dialog = Some(dialogs::Dialog::ApplyPatch {
                                file: output,
                                mode: ops::PatchMode::default(),
                            });
                            None
                        }
                    });
                    self.picking = None;
                    if let Some(op) = op {
                        self.run(op);
                    }
                }
                Err(TryRecvError::Closed) => self.picking = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some((name, rx)) = &mut self.action_run {
            match rx.try_recv() {
                Ok(result) => {
                    self.action_output = Some((name.clone(), result));
                    self.action_run = None;
                    self.session.link.send(RepoCmd::Refresh);
                }
                Err(TryRecvError::Closed) => self.action_run = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        match state {
            Poll::More => true,
            Poll::Idle => false,
            Poll::Closed => {
                if self.open_error.is_none() {
                    self.open_error = Some(UiError::new(
                        thundergit_git::session::OPEN_FAILED,
                        self.path.display().to_string(),
                    ));
                }
                false
            }
        }
    }

    fn event(
        &mut self,
        id: RequestId,
        event: RepoEvt,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
    ) {
        let link = &self.session.link;
        match event {
            RepoEvt::Info(info) => {
                let head_changed = self.info.as_ref().is_some_and(|i| i.head != info.head);
                self.info = Some(info);
                self.labels = read::labels(
                    &self.refs,
                    &self
                        .info
                        .as_ref()
                        .map(|i| i.head.clone())
                        .unwrap_or_default(),
                );
                if head_changed && self.loaded {
                    self.history.reload(link);
                    self.stats.outdated();
                }
                return;
            }
            RepoEvt::Status(status) => {
                self.status = status;
                self.loaded = true;
                self.files.update(&self.status, link);
                return;
            }
            RepoEvt::Refs(refs) => {
                if std::mem::take(&mut self.refresh_asked) {
                    self.out
                        .push(Out::Toast(tr(i18n::REFRESHED).to_owned(), true));
                }
                let changed = refs.branches != self.refs.branches
                    || refs.remote_branches != self.refs.remote_branches
                    || refs.tags != self.refs.tags
                    || refs
                        .stashes
                        .iter()
                        .map(|s| s.id)
                        .ne(self.refs.stashes.iter().map(|s| s.id));
                // The first refs are not a change: the history was asked for at the start.
                let first = !self.refs_seen;
                self.refs_seen = true;
                self.refs = refs;
                let head = self
                    .info
                    .as_ref()
                    .map(|i| i.head.clone())
                    .unwrap_or_default();
                self.labels = read::labels(&self.refs, &head);
                if changed && !first {
                    self.history.reload(link);
                    self.stats.outdated();
                }
                return;
            }
            RepoEvt::OpStarted(name) => {
                self.queued.remove(&id);
                self.running = Some(Running {
                    id,
                    name,
                    progress: None,
                    started: Instant::now(),
                });
                return;
            }
            RepoEvt::OpProgress(progress) => {
                if let Some(running) = &mut self.running
                    && running.id == id
                {
                    running.progress = Some(progress);
                }
                return;
            }
            RepoEvt::OpDone(result) => {
                self.op_done(id, result);
                return;
            }
            RepoEvt::Config(text) => {
                if let Some(dialogs::Dialog::Settings(settings)) = &mut self.dialog {
                    settings.config_loaded(text);
                }
                return;
            }
            _ => {}
        }
        let mut event = Some(event);
        let handled = self.history.event(id, &mut event, runtime, waker, link)
            || self.search.event(id, &mut event, runtime, waker, link)
            || self.stats.event(id, &mut event)
            || self.files.event(id, &mut event, runtime, waker, link)
            || match &mut self.overlay {
                Some(Overlay::Blame(blame)) => blame.event(id, &mut event),
                Some(Overlay::FileLog(log)) => log.event(id, &mut event, runtime, waker, link),
                Some(Overlay::Conflict(editor)) => editor.event(id, &mut event),
                None => false,
            };
        if handled {
            return;
        }
        if let Some(RepoEvt::Failed(error)) = event {
            self.refresh_asked = false;
            if self.loaded || self.info.is_some() {
                self.out.push(Out::Error(error));
            } else {
                self.open_error = Some(error);
            }
        }
    }

    fn op_done(&mut self, id: RequestId, result: Result<String, OpFailure>) {
        self.queued.remove(&id);
        self.files.op_finished(id, &self.session.link);
        let name = self
            .running
            .take()
            .filter(|r| r.id == id)
            .map_or("git", |r| r.name);
        let quiet = self.quiet.remove(&id);
        let after = self.after.remove(&id);
        match result {
            Ok(output) => {
                log::info!("{} finished in {}", name, self.path.display());
                self.last_result = Some((name.to_owned(), true, Instant::now()));
                if !output.trim().is_empty() {
                    log::debug!("{}", output.trim());
                }
                if let Some(After::PushCurrent) = after
                    && let Some(op) = self.push_current()
                {
                    self.run(op);
                }
                self.files.op_succeeded(name);
                if !quiet {
                    self.out.push(Out::Toast(
                        format!("{}: git {name}", tr(i18n::OP_DONE)),
                        true,
                    ));
                }
            }
            Err(failure) => {
                self.last_result = Some((name.to_owned(), false, Instant::now()));
                log::warn!(
                    "{} failed in {}: {}",
                    failure.op,
                    self.path.display(),
                    failure.output.trim()
                );
                if quiet || failure.cancelled {
                    return;
                }
                // Stopping on conflicts is not an error: the banner offers to resolve, continue
                // or abort, and the file status shows the files in conflict.
                if stopped_on_conflicts(&failure) {
                    self.overlay = None;
                    self.view = View::Status;
                    return;
                }
                self.failure = Some(failure);
            }
        }
    }

    /// The remote a branch belongs to: its upstream's, `origin`, or the only one.
    fn remote_of(&self, branch: &str) -> Option<&thundergit_git::model::Remote> {
        let upstream_remote = self
            .refs
            .branches
            .iter()
            .find(|b| b.name == branch)
            .and_then(|b| b.upstream.as_deref())
            .and_then(|u| u.split_once('/'))
            .map(|(remote, _)| remote.to_owned());
        let remotes = &self.refs.remotes;
        upstream_remote
            .and_then(|name| remotes.iter().find(|r| r.name == name))
            .or_else(|| remotes.iter().find(|r| r.name == "origin"))
            .or_else(|| remotes.first())
    }

    /// The web page of the repository's remote (the current branch's).
    fn web_repo(&self) -> Option<hosting::WebRepo> {
        let branch = self.info.as_ref().and_then(|i| i.head.branch.clone());
        let remote = match branch {
            Some(b) => self.remote_of(&b),
            None => self.refs.remotes.first(),
        }?;
        hosting::WebRepo::from_remote(&remote.fetch_url)
    }

    /// The page that opens a pull request from `branch`.
    fn pull_request_url(&self, branch: &str, settings: &Settings) -> Option<String> {
        let web = hosting::WebRepo::from_remote(&self.remote_of(branch)?.fetch_url)?;
        let kind = hosting::HostKind::guess(&web.host, &settings.accounts);
        Some(web.pull_request(kind, branch))
    }

    /// Push of the current branch to its upstream, or to `origin` with `-u`.
    fn push_current(&self) -> Option<Op> {
        let info = self.info.as_ref()?;
        let branch = info.head.branch.clone()?;
        let (remote, set_upstream) = match &info.upstream {
            Some(upstream) => (
                upstream.split('/').next().unwrap_or("origin").to_owned(),
                false,
            ),
            None => (
                self.refs
                    .remotes
                    .first()
                    .map_or_else(|| "origin".to_owned(), |r| r.name.clone()),
                true,
            ),
        };
        Some(Op::Push {
            remote,
            refspecs: vec![branch],
            set_upstream,
            tags: false,
            force_with_lease: false,
        })
    }

    pub fn data(&self) -> Data<'_> {
        Data {
            path: &self.path,
            info: self.info.as_ref(),
            status: &self.status,
            refs: &self.refs,
            labels: &self.labels,
            tools: None,
        }
    }

    /// Whether closing the tab would lose something.
    pub fn close_guard(&self) -> Option<String> {
        self.running
            .as_ref()
            .map(|r| format!("{}: {}", tr(i18n::OPERATION_RUNNING), r.name))
    }

    pub fn ui(&mut self, ui: &mut Ui, cx: &mut RepoCx<'_>) {
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        if let Some(error) = &self.open_error {
            open_failed(ui, &self.path, error);
            return;
        }
        self.shortcuts(&ctx, cx, &mut acts);
        let p = palette(ui);
        Panel::top("repo-toolbar")
            .frame(
                Frame::new()
                    .fill(p.panel)
                    .inner_margin(Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| self.toolbar(ui, cx, &mut acts));
        self.banners(ui, &mut acts);
        let width = ui.available_width();
        Panel::left("repo-sidebar")
            .resizable(true)
            .default_size(236.0)
            .size_range(170.0..=(width * 0.45).max(170.0))
            .frame(
                Frame::new()
                    .fill(p.panel)
                    .inner_margin(Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| {
                let data = data!(self, cx.tools);
                self.sidebar.ui(ui, &data, self.view, &mut acts);
            });
        CentralPanel::no_frame().show(ui, |ui| {
            ui.painter().rect_filled(ui.max_rect(), 0.0, p.bg);
            if !self.loaded && self.info.is_none() {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }
            let data = Data {
                path: &self.path,
                info: self.info.as_ref(),
                status: &self.status,
                refs: &self.refs,
                labels: &self.labels,
                tools: cx.tools,
            };
            let link = &self.session.link;
            let mut back = false;
            match &mut self.overlay {
                Some(Overlay::Blame(blame)) => back = blame.ui(ui, link, &mut acts),
                Some(Overlay::FileLog(log)) => {
                    back = log.ui(ui, &data, cx.settings, link, &mut acts);
                }
                Some(Overlay::Conflict(editor)) => back = editor.ui(ui, link, &mut acts),
                None => match self.view {
                    View::Status => self.files.ui(ui, &data, cx, link, &mut acts),
                    View::History => self.history.ui(ui, &data, cx.settings, link, &mut acts),
                    View::Search => self.search.ui(ui, &data, cx.settings, link, &mut acts),
                    View::Stats => self.stats.ui(ui, link),
                },
            }
            if back {
                self.overlay = None;
            }
        });
        self.dialogs(&ctx, cx, &mut acts);
        for act in acts {
            self.apply(act, cx);
        }
    }

    fn shortcuts(&mut self, ctx: &Context, cx: &RepoCx<'_>, acts: &mut Vec<Action>) {
        if self.dialog.is_some() || self.confirm.is_some() || self.failure.is_some() {
            return;
        }
        let (refresh, status, history, search, stats, commit, pull, push, fetch, branch, stash) =
            ctx.input_mut(|i| {
                let shift = Modifiers::COMMAND | Modifiers::SHIFT;
                (
                    i.consume_key(Modifiers::NONE, Key::F5),
                    i.consume_key(Modifiers::COMMAND, Key::Num1),
                    i.consume_key(Modifiers::COMMAND, Key::Num2),
                    i.consume_key(Modifiers::COMMAND, Key::Num3),
                    i.consume_key(Modifiers::COMMAND, Key::Num4),
                    i.consume_key(shift, Key::C),
                    i.consume_key(shift, Key::L),
                    i.consume_key(shift, Key::P),
                    i.consume_key(shift, Key::F),
                    i.consume_key(shift, Key::B),
                    i.consume_key(shift, Key::S),
                )
            });
        if refresh {
            self.refresh_asked = true;
            acts.push(Action::Refresh);
        }
        if status || commit {
            self.overlay = None;
            acts.push(Action::View(View::Status));
            if commit {
                self.files.focus_message = true;
            }
        }
        if history {
            self.overlay = None;
            acts.push(Action::View(View::History));
        }
        if search {
            self.overlay = None;
            acts.push(Action::View(View::Search));
        }
        if stats {
            self.overlay = None;
            acts.push(Action::View(View::Stats));
        }
        let data = self.data();
        if pull {
            acts.push(Action::Dialog(dialogs::Dialog::pull(&data, cx.settings)));
        }
        if push {
            acts.push(Action::Dialog(dialogs::Dialog::push(&data)));
        }
        if fetch {
            acts.push(Action::Dialog(dialogs::Dialog::fetch()));
        }
        if branch {
            acts.push(Action::Dialog(dialogs::Dialog::branch(&data, None)));
        }
        if stash {
            acts.push(Action::Dialog(dialogs::Dialog::stash()));
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, cx: &RepoCx<'_>, acts: &mut Vec<Action>) {
        let web = self.web_repo();
        let current = self.info.as_ref().and_then(|i| i.head.branch.clone());
        let data = data!(self, cx.tools);
        let changes = self.status.entries.len();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let staged = self.status.staged().count();
            let staged = u32::try_from(staged).unwrap_or(u32::MAX);
            if tool_count(
                ui,
                &icons::COMMIT,
                tr(i18n::COMMIT),
                tr(i18n::COMMIT_HELP),
                staged,
            )
            .clicked()
            {
                self.overlay = None;
                self.files.focus_message = true;
                acts.push(Action::View(View::Status));
            }
            separator(ui);
            let behind = self.info.as_ref().map_or(0, |i| i.behind);
            let ahead = self.info.as_ref().map_or(0, |i| i.ahead);
            if tool_count(
                ui,
                &icons::PULL,
                tr(i18n::PULL),
                tr(i18n::PULL_HELP),
                behind,
            )
            .clicked()
            {
                acts.push(Action::Dialog(dialogs::Dialog::pull(&data, cx.settings)));
            }
            if tool_count(ui, &icons::PUSH, tr(i18n::PUSH), tr(i18n::PUSH_HELP), ahead).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::push(&data)));
            }
            if tool(ui, &icons::FETCH, tr(i18n::FETCH), tr(i18n::FETCH_HELP)).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::fetch()));
            }
            separator(ui);
            if tool(ui, &icons::BRANCH, tr(i18n::BRANCH), tr(i18n::BRANCH_HELP)).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::branch(&data, None)));
            }
            if tool(ui, &icons::MERGE, tr(i18n::MERGE), tr(i18n::MERGE_HELP)).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::merge(&data, None)));
            }
            if tool(ui, &icons::STASH, tr(i18n::STASH), tr(i18n::STASH_HELP)).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::stash()));
            }
            let discard = ui.add_enabled_ui(changes > 0, |ui| {
                tool(
                    ui,
                    &icons::DISCARD,
                    tr(i18n::DISCARD),
                    tr(i18n::DISCARD_HELP),
                )
            });
            if discard.inner.clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::discard(&self.status)));
            }
            if tool(ui, &icons::TAG, tr(i18n::TAG), tr(i18n::TAG_HELP)).clicked() {
                acts.push(Action::Dialog(dialogs::Dialog::tag("HEAD".into())));
            }
            separator(ui);
            let menu = tool_menu(ui, &icons::BOLT, tr(i18n::ACTIONS_MENU));
            controls::menu_of(&menu, |ui| {
                if ui.button(tr(i18n::APPLY_PATCH)).clicked() {
                    acts.push(Action::PickPatch);
                    ui.close();
                }
                if ui.button(tr(i18n::ADD_SUBMODULE)).clicked() {
                    acts.push(Action::Dialog(dialogs::Dialog::AddSubmodule {
                        url: String::new(),
                        path: String::new(),
                        branch: String::new(),
                    }));
                    ui.close();
                }
                if let Some(web) = &web {
                    ui.separator();
                    if let Some(branch) = &current
                        && ui.button(tr(i18n::CREATE_PULL_REQUEST)).clicked()
                    {
                        acts.push(Action::PullRequest(branch.clone()));
                        ui.close();
                    }
                    if ui.button(tr(i18n::OPEN_IN_BROWSER)).clicked() {
                        acts.push(Action::OpenUrl(web.page()));
                        ui.close();
                    }
                }
                if !cx.settings.custom_actions.is_empty() {
                    ui.separator();
                    for (index, action) in cx.settings.custom_actions.iter().enumerate() {
                        if ui.button(&action.name).clicked() {
                            acts.push(Action::Custom {
                                index,
                                sha: None,
                                file: None,
                            });
                            ui.close();
                        }
                    }
                }
            });
            if let Some(tools) = cx.tools {
                if tools.flow {
                    let menu = tool_menu(ui, &icons::FLOW, tr(i18n::GIT_FLOW));
                    controls::menu_of(&menu, |ui| {
                        if ui.button(tr(i18n::FLOW_INIT)).clicked() {
                            acts.push(Action::Run(Op::FlowInit));
                            ui.close();
                        }
                        for kind in [FlowKind::Feature, FlowKind::Release, FlowKind::Hotfix] {
                            if ui
                                .button(format!("{} {}", tr(i18n::FLOW_START), kind.word()))
                                .clicked()
                            {
                                acts.push(Action::Dialog(dialogs::Dialog::flow(kind, true)));
                                ui.close();
                            }
                            if ui
                                .button(format!("{} {}", tr(i18n::FLOW_FINISH), kind.word()))
                                .clicked()
                            {
                                acts.push(Action::Dialog(dialogs::Dialog::flow(kind, false)));
                                ui.close();
                            }
                        }
                    });
                }
                if tools.lfs {
                    let menu = tool_menu(ui, &icons::ARCHIVE, "LFS");
                    controls::menu_of(&menu, |ui| {
                        if ui.button(tr(i18n::LFS_PULL)).clicked() {
                            acts.push(Action::Run(Op::LfsPull));
                            ui.close();
                        }
                        if ui.button(tr(i18n::LFS_TRACK)).clicked() {
                            acts.push(Action::Dialog(dialogs::Dialog::lfs_track()));
                            ui.close();
                        }
                    });
                }
            }
            if tool(
                ui,
                &icons::TERMINAL,
                tr(i18n::TERMINAL),
                tr(i18n::TERMINAL_HELP),
            )
            .clicked()
                && let Err(e) = system::open_terminal(
                    cx.settings,
                    &thundergit_git::detect::locate(&cx.settings.git_path),
                    &self.path,
                )
            {
                acts.push(Action::Notice(UiError::new(
                    i18n::TERMINAL_FAILED,
                    e.to_string(),
                )));
            }
            if tool(
                ui,
                &icons::FOLDER,
                tr(i18n::EXPLORER),
                tr(i18n::EXPLORER_HELP),
            )
            .clicked()
                && let Err(e) = system::open_folder(&self.path)
            {
                acts.push(Action::Notice(UiError::new(
                    i18n::EXPLORER_FAILED,
                    e.to_string(),
                )));
            }
            if tool(
                ui,
                &icons::SLIDERS,
                tr(i18n::REPO_SETTINGS),
                tr(i18n::REPO_SETTINGS_HELP),
            )
            .clicked()
            {
                acts.push(Action::Dialog(dialogs::Dialog::settings(&data)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(running) = &self.running {
                    if ui.button(tr(i18n::CANCEL)).clicked() {
                        self.session.link.send(RepoCmd::Cancel);
                    }
                    let p = palette(ui);
                    let text = match &running.progress {
                        Some(progress) => match progress.fraction {
                            Some(f) => format!("{} {:.0} %", progress.phase, f * 100.0),
                            None => progress.phase.clone(),
                        },
                        None => running.name.to_owned(),
                    };
                    // Only the room left by the buttons, cut with an ellipsis: a long message
                    // must never be drawn over them.
                    let room = (ui.available_width() - 30.0).clamp(0.0, 320.0);
                    if room > 40.0 {
                        ui.scope(|ui| {
                            ui.set_max_width(room);
                            ui.add(
                                egui::Label::new(RichText::new(&text).small().color(p.muted))
                                    .truncate(),
                            )
                            .on_hover_text(&text);
                        });
                    }
                    ui.spinner();
                } else if !self.queued.is_empty() {
                    ui.spinner();
                }
            });
        });
    }

    fn banners(&mut self, ui: &mut Ui, acts: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(info) = &self.info else { return };
        let conflicts = self.status.conflicts().count();
        let state = info.state;
        let locked = info.index_locked && self.running.is_none();
        if !state.is_some() && conflicts == 0 && !locked {
            return;
        }
        Panel::top("repo-banner")
            .frame(
                Frame::new()
                    .fill(p.selection)
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                if locked {
                    ui.horizontal(|ui| {
                        icons::paint(
                            ui.painter(),
                            egui::Rect::from_min_size(ui.cursor().min, vec2(16.0, 16.0)),
                            &icons::WARNING,
                            p.accent_ink,
                        );
                        ui.add_space(20.0);
                        ui.label(tr(i18n::INDEX_LOCKED));
                        if ui.button(tr(i18n::REMOVE_LOCK)).clicked() {
                            acts.push(Action::Ask {
                                title: tr(i18n::REMOVE_LOCK).to_owned(),
                                body: tr(i18n::REMOVE_LOCK_BODY).to_owned(),
                                button: tr(i18n::REMOVE_LOCK).to_owned(),
                                op: Op::RemoveIndexLock,
                                twice: false,
                            });
                        }
                    });
                }
                if state.is_some() || conflicts > 0 {
                    ui.horizontal(|ui| {
                        let what = match state {
                            InProgress::None => String::new(),
                            InProgress::Merge => tr(i18n::MERGE_IN_PROGRESS).to_owned(),
                            InProgress::Rebase { step, total, .. } if total > 0 => {
                                format!("{} ({step}/{total})", tr(i18n::REBASE_IN_PROGRESS))
                            }
                            InProgress::Rebase { .. } => tr(i18n::REBASE_IN_PROGRESS).to_owned(),
                            InProgress::CherryPick => tr(i18n::CHERRY_PICK_IN_PROGRESS).to_owned(),
                            InProgress::Revert => tr(i18n::REVERT_IN_PROGRESS).to_owned(),
                            InProgress::Bisect => tr(i18n::BISECT_IN_PROGRESS).to_owned(),
                            InProgress::Apply => tr(i18n::APPLY_IN_PROGRESS).to_owned(),
                        };
                        if !what.is_empty() {
                            ui.label(RichText::new(what).strong());
                        }
                        if conflicts > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{}: {conflicts}",
                                    tr(i18n::CONFLICTED_FILES)
                                ))
                                .color(p.error),
                            );
                            if self.view != View::Status && ui.button(tr(i18n::RESOLVE)).clicked() {
                                self.overlay = None;
                                acts.push(Action::View(View::Status));
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if state.is_some() && state != InProgress::Bisect {
                                if ui.button(tr(i18n::ABORT)).clicked() {
                                    acts.push(Action::Ask {
                                        title: tr(i18n::ABORT).to_owned(),
                                        body: tr(i18n::ABORT_BODY).to_owned(),
                                        button: tr(i18n::ABORT).to_owned(),
                                        op: Op::Abort,
                                        twice: false,
                                    });
                                }
                                if !matches!(state, InProgress::Merge)
                                    && ui.button(tr(i18n::SKIP)).clicked()
                                {
                                    acts.push(Action::Run(Op::Skip));
                                }
                                let can_continue = conflicts == 0;
                                if ui
                                    .add_enabled(
                                        can_continue,
                                        theme::primary_button(ui, tr(i18n::CONTINUE)),
                                    )
                                    .on_disabled_hover_text(tr(i18n::RESOLVE_FIRST))
                                    .clicked()
                                {
                                    acts.push(Action::Run(Op::Continue));
                                }
                            } else if state == InProgress::Bisect
                                && ui.button(tr(i18n::ABORT)).clicked()
                            {
                                acts.push(Action::Run(Op::Abort));
                            }
                        });
                    });
                }
            });
    }

    fn dialogs(&mut self, ctx: &Context, cx: &mut RepoCx<'_>, acts: &mut Vec<Action>) {
        if let Some(dialog) = &mut self.dialog {
            let data = Data {
                path: &self.path,
                info: self.info.as_ref(),
                status: &self.status,
                refs: &self.refs,
                labels: &self.labels,
                tools: cx.tools,
            };
            if !dialogs::show(ctx, dialog, &data, cx.settings, &self.session.link, acts) {
                self.dialog = None;
            }
        }
        if let Some((confirm, _, _)) = &mut self.confirm
            && let Some(accepted) = confirm.show(ctx)
            && let Some((confirm, op, forced)) = self.confirm.take()
            && accepted
        {
            let op = match forced {
                Some(forced) if confirm.forced => forced,
                _ => op,
            };
            acts.push(Action::Run(op));
        }
        if let Some((name, result)) = &self.action_output {
            let (ok, text) = match result {
                Ok(t) => (true, t.trim().to_owned()),
                Err(t) => (false, t.trim().to_owned()),
            };
            let mut close = false;
            let modal = dialog(ctx, "action-output").show(ctx, |ui| {
                ui.set_width(620.0);
                let p = palette(ui);
                let title = if ok {
                    tr(i18n::ACTION_OUTPUT)
                } else {
                    tr(i18n::ACTION_FAILED)
                };
                ui.heading(format!("{title}: {name}"));
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        let mut shown = text.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .font(theme::mono())
                                .desired_width(f32::INFINITY)
                                .text_color(if ok { p.ink } else { p.error }),
                        );
                    });
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add(theme::primary_button(ui, tr(i18n::CLOSE))).clicked();
                });
            });
            if close || modal.should_close() {
                self.action_output = None;
            }
        }
        if let Some(failure) = &self.failure {
            let mut close = false;
            let mut unlock = false;
            let output = failure.output.trim().to_owned();
            let modal = dialog(ctx, "op-failure").show(ctx, |ui| {
                ui.set_width(620.0);
                let p = palette(ui);
                ui.heading(format!("{}: git {}", tr(i18n::GIT_FAILED), failure.op));
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        let mut text = output.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(theme::mono())
                                .desired_width(f32::INFINITY)
                                .text_color(p.ink),
                        );
                    });
                if failure.index_locked {
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(i18n::INDEX_LOCKED)).color(p.accent_ink));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(tr(i18n::COPY_ERROR)).clicked() {
                        ui.ctx().copy_text(output.clone());
                    }
                    if failure.index_locked && ui.button(tr(i18n::REMOVE_LOCK)).clicked() {
                        unlock = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(theme::primary_button(ui, tr(i18n::CLOSE))).clicked() {
                            close = true;
                        }
                    });
                });
            });
            if unlock {
                self.failure = None;
                acts.push(Action::Ask {
                    title: tr(i18n::REMOVE_LOCK).to_owned(),
                    body: tr(i18n::REMOVE_LOCK_BODY).to_owned(),
                    button: tr(i18n::REMOVE_LOCK).to_owned(),
                    op: Op::RemoveIndexLock,
                    twice: false,
                });
            } else if close || modal.should_close() {
                self.failure = None;
            }
        }
    }

    pub fn apply(&mut self, act: Action, cx: &mut RepoCx<'_>) {
        let link = &self.session.link;
        match act {
            Action::Run(op) => {
                if let Op::Commit { message, .. } = &op {
                    self.out.push(Out::Remember(message.clone()));
                }
                let push_after = matches!(op, Op::Commit { .. })
                    && cx.settings.push_after_commit
                    && !self.refs.remotes.is_empty();
                let predicted =
                    (op.index_only() || matches!(op, Op::Commit { .. })).then(|| op.clone());
                let id = self.run(op);
                if let Some(op) = predicted {
                    self.files.expect(id, &op, &self.session.link);
                }
                if push_after {
                    self.after.insert(id, After::PushCurrent);
                }
            }
            Action::Ask {
                title,
                body,
                button,
                op,
                twice,
            } => {
                let mut confirm = Confirm::new(title, body, button);
                if twice {
                    confirm = confirm.twice();
                }
                self.confirm = Some((confirm, op, None));
            }
            Action::AskForce {
                title,
                body,
                button,
                op,
                label,
                warning,
                forced,
            } => {
                let confirm = Confirm::new(title, body, button).with_force(label, warning);
                self.confirm = Some((confirm, op, Some(forced)));
            }
            Action::Dialog(dialog) => {
                if let dialogs::Dialog::Settings(_) = &dialog {
                    link.send(RepoCmd::ReadConfig);
                }
                self.dialog = Some(dialog);
            }
            Action::View(view) => {
                self.overlay = None;
                self.view = view;
                if view == View::History && self.history.rows.is_empty() {
                    self.history.reload(link);
                }
            }
            Action::Blame(path) => {
                self.overlay = Some(Overlay::Blame(Box::new(blame::Blame::open(
                    link, path, None,
                ))));
            }
            Action::FileLog(path) => {
                self.overlay = Some(Overlay::FileLog(Box::new(blame::FileLog::open(link, path))));
            }
            Action::Conflict(path) => {
                self.overlay = Some(Overlay::Conflict(Box::new(conflict::Editor::open(
                    link, path,
                ))));
            }
            Action::Inspect(id) => {
                self.overlay = None;
                self.view = View::Search;
                self.search.panel.show_commit(link, id);
            }
            Action::ShowCommit(id) => {
                self.overlay = None;
                self.view = View::History;
                self.history.select(id, link);
            }
            Action::OpenFile(path) => {
                if let Err(e) =
                    system::open_file(&cx.settings.editor, &self.path.join(&path), &self.path)
                {
                    self.out
                        .push(Out::Error(UiError::new(i18n::EDITOR_FAILED, e.to_string())));
                }
            }
            Action::OpenWith(path) => {
                if let Err(e) = system::open_with(&self.path.join(&path)) {
                    self.out
                        .push(Out::Error(UiError::new(i18n::EDITOR_FAILED, e.to_string())));
                }
            }
            Action::Reveal(path) => {
                if let Err(e) = system::reveal(&self.path.join(&path)) {
                    self.out.push(Out::Error(UiError::new(
                        i18n::EXPLORER_FAILED,
                        e.to_string(),
                    )));
                }
            }
            Action::Copy(text) => self.files.copy = Some(text),
            Action::OpenSubmodule(path) => self.out.push(Out::OpenRepo(self.path.join(path))),
            // One at a time: only the answer of the last one would be heard.
            Action::SaveArchive(_) | Action::SavePatch(_) | Action::PickPatch
                if self.picking.is_some() =>
            {
                self.out
                    .push(Out::Toast(tr(i18n::CHOOSER_OPEN).to_owned(), false));
            }
            Action::SaveArchive(rev) => {
                let name = format!("{}-{}.zip", self.name, short(&rev));
                let rx = system::save_file(cx.runtime, Arc::clone(cx.waker), name, "zip");
                self.picking = Some((Picked::Archive(rev), rx));
            }
            Action::SavePatch(rev) => {
                let name = format!("{}.patch", short(&rev));
                let rx = system::save_file(cx.runtime, Arc::clone(cx.waker), name, "patch");
                self.picking = Some((Picked::Patch(rev), rx));
            }
            Action::PickPatch => {
                let rx = system::pick_file(cx.runtime, Arc::clone(cx.waker), &["patch", "diff"]);
                self.picking = Some((Picked::PatchToApply, rx));
            }
            Action::OpenUrl(url) => self.out.push(Out::OpenUrl(url)),
            Action::PullRequest(branch) => match self.pull_request_url(&branch, cx.settings) {
                Some(url) => self.out.push(Out::OpenUrl(url)),
                None => self
                    .out
                    .push(Out::Error(UiError::new(i18n::NO_WEB_PAGE, String::new()))),
            },
            Action::Custom { index, sha, file } => {
                let Some(action) = cx.settings.custom_actions.get(index).cloned() else {
                    return;
                };
                let head = self.info.as_ref();
                let vars = integrations::ActionVars {
                    repo: self.path.clone(),
                    sha: sha
                        .or_else(|| head.and_then(|i| i.head.id.map(|id| id.to_string())))
                        .unwrap_or_default(),
                    file: file.unwrap_or_default(),
                    branch: head.and_then(|i| i.head.branch.clone()).unwrap_or_default(),
                };
                if let Some(rx) = integrations::run_action(cx.runtime, cx.waker, &action, &vars) {
                    self.action_run = Some((action.name.clone(), rx));
                }
            }
            Action::Refresh => {
                link.send(RepoCmd::Refresh);
                self.history.reload(link);
                self.stats.outdated();
            }
            Action::Notice(error) => self.out.push(Out::Error(error)),
        }
    }
}

/// Whether a merge, rebase, cherry-pick, revert, stash or patch stopped because of conflicts,
/// leaving them to be resolved.
fn stopped_on_conflicts(failure: &OpFailure) -> bool {
    matches!(
        failure.op,
        "merge" | "rebase" | "cherry-pick" | "revert" | "pull" | "stash" | "am" | "continue"
    ) && failure
        .output
        .lines()
        .any(|l| l.starts_with("CONFLICT (") || l.contains("could not apply"))
}

/// The first characters of a hash; any other revision stays as it is.
pub fn short(rev: &str) -> &str {
    if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        &rev[..8]
    } else {
        rev
    }
}

/// Below this width of the window the toolbar shows only its icons.
const COMPACT: f32 = 1010.0;

/// A toolbar button: icon above, label below.
fn tool(ui: &mut Ui, icon: &Icon, label: &str, help: &str) -> egui::Response {
    tool_count(ui, icon, label, help, 0)
}

/// A toolbar button that opens a menu: the same, with a small arrow next to the icon.
fn tool_menu(ui: &mut Ui, icon: &Icon, label: &str) -> egui::Response {
    let response = tool_count(ui, icon, label, label, 0);
    let at = response.rect.center_top() + vec2(17.0, 17.0);
    icons::paint(
        ui.painter(),
        egui::Rect::from_center_size(at, vec2(9.0, 9.0)),
        &icons::CHEVRON_DOWN,
        palette(ui).muted,
    );
    response
}

/// A toolbar button with a round badge on the top right corner of its icon when `count` is not 0:
/// the commits to pull or push. Accent, not red: it is work to do, not an error.
fn tool_count(ui: &mut Ui, icon: &Icon, label: &str, help: &str, count: u32) -> egui::Response {
    let p = palette(ui);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::small(), p.ink);
    // In a narrow window only the icons, so that every button still fits; the name is in the
    // tooltip.
    let compact = ui.ctx().content_rect().width() < COMPACT;
    let width = if compact {
        40.0
    } else {
        galley.size().x.max(32.0) + 18.0
    };
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, if compact { 34.0 } else { 48.0 }),
        egui::Sense::click(),
    );
    let name = if count > 0 {
        format!("{label} ({count})")
    } else {
        label.to_owned()
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
    let enabled = ui.is_enabled();
    let hot = enabled && (response.hovered() || response.has_focus());
    let t = ui.ctx().animate_bool_with_time(response.id, hot, 0.1);
    ui.painter()
        .rect_filled(rect, 8.0, p.hover.gamma_multiply(t));
    let color = if enabled {
        p.ink
    } else {
        p.muted.gamma_multiply(0.6)
    };
    let icon_rect =
        egui::Rect::from_center_size(rect.center_top() + vec2(0.0, 17.0), vec2(20.0, 20.0));
    let tint = if hot { p.accent_ink } else { color };
    icons::paint(ui.painter(), icon_rect, icon, tint);
    if count > 0 {
        let text = ui.painter().layout_no_wrap(
            crate::widgets::tabs::count_text(count),
            egui::FontId::proportional(10.0),
            p.on_accent,
        );
        let size = vec2((text.size().x + 8.0).max(16.0), 16.0);
        let pill = egui::Rect::from_center_size(icon_rect.right_top() + vec2(3.0, 1.0), size);
        // A ring of the background colour keeps it apart from the icon.
        ui.painter().rect(
            pill,
            8.0,
            p.accent,
            egui::Stroke::new(1.5, p.panel),
            egui::StrokeKind::Outside,
        );
        ui.painter()
            .galley(pill.center() - text.size() / 2.0, text, p.on_accent);
    }
    if compact {
        return response.on_hover_text(format!("{label}: {help}"));
    }
    ui.painter().galley(
        egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.bottom() - galley.size().y - 4.0,
        ),
        galley,
        color,
    );
    response.on_hover_text(help)
}

fn separator(ui: &mut Ui) {
    ui.add_space(4.0);
    let rect = ui
        .allocate_exact_size(vec2(1.0, 32.0), egui::Sense::hover())
        .0;
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        egui::Stroke::new(1.0, palette(ui).line),
    );
    ui.add_space(4.0);
}

fn open_failed(ui: &mut Ui, path: &Path, error: &UiError) {
    let p = palette(ui);
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.3);
        ui.heading(tr(error.title));
        ui.add_space(6.0);
        ui.label(RichText::new(path.display().to_string()).color(p.muted));
        ui.add_space(6.0);
        ui.label(RichText::new(&error.detail).monospace().color(p.error));
    });
}

/// Hash, date and author lines shared by the history, the search and the blame.
pub fn when(time: i64) -> String {
    jiff::Timestamp::from_second(time)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_shortened_and_names_kept() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short(hash), "01234567");
        assert_eq!(short("main"), "main");
        assert!(when(0).starts_with("19"));
    }
}
