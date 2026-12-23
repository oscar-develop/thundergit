//! The repository browser, the first tab: the saved repositories grouped in folders, with
//! their branch and whether they have changes, plus clone, add, scan a folder and create.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Id, Layout, ProgressBar, Rect, RichText, ScrollArea, Sense, TextEdit, Ui, pos2,
    vec2,
};
use thundergit_core::link::Waker;
use thundergit_core::repos::RepoEntry;
use thundergit_core::search::fold;
use thundergit_core::secrets::SecretStore;
use thundergit_core::settings::Settings;
use thundergit_core::{UiError, folders};
use thundergit_git::cli::{Call, OnProgress};
use thundergit_git::ops::{self, CloneOptions};
use thundergit_git::progress::Progress;
use thundergit_git::{Git, read, status};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::chooser::Answer;
use crate::i18n::{self, tr};
use crate::integrations::Services;
use crate::remote_repos::{RemoteOut, RemoteRepos};
use crate::system;
use crate::theme::{self, Palette, dialog, palette};
use crate::widgets::controls;
use crate::widgets::drag::{self, Carry, Phase};
use crate::widgets::icons;
use crate::widgets::list::line_job;

/// Summaries are read again after this long.
const SUMMARY_EVERY: Duration = Duration::from_secs(30);
/// Folders deeper than this are not scanned.
const SCAN_DEPTH: usize = 5;
/// Repositories fetched or pulled at the same time.
const AT_ONCE: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub branch: Option<String>,
    pub changes: usize,
    pub ahead: u32,
    pub behind: u32,
    pub missing: bool,
}

/// What the browser asks the window to do.
#[derive(Debug)]
pub enum HomeOut {
    Open(PathBuf),
    /// Saves these repositories in the list; with `open`, opens them too.
    Add(Vec<PathBuf>, bool),
    Remove(Vec<PathBuf>),
    Rename(PathBuf, String),
    SetFolder(Vec<PathBuf>, String),
    Error(UiError),
    Toast(String, bool),
    /// Opens the Accounts section of the settings.
    OpenAccounts,
}

pub struct CloneForm {
    pub url: String,
    pub parent: String,
    pub name: String,
    name_edited: bool,
    pub branch: String,
    pub depth: u32,
    pub recursive: bool,
    running: Option<Cloning>,
    error: Option<String>,
}

struct Cloning {
    cancel: CancellationToken,
    progress: mpsc::UnboundedReceiver<Progress>,
    last: Option<Progress>,
    done: oneshot::Receiver<Result<String, String>>,
    dest: PathBuf,
}

pub struct InitForm {
    pub path: String,
    pub branch: String,
    running: Option<oneshot::Receiver<Result<String, String>>>,
    error: Option<String>,
}

enum Picking {
    AddExisting,
    Scan,
    CloneParent,
    InitPath,
}

/// What can be done with one repository of the list or with several.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Task {
    Open,
    Fetch,
    Pull,
    Move,
    Remove,
}

/// What is in the air while the mouse drags it.
enum Carried {
    Repos(Vec<PathBuf>),
    Folder(String),
}

/// What the menu of a folder asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderTask {
    Rename,
    Up,
    Down,
}

/// How a row looks besides its data.
#[derive(Clone, Copy, Default)]
struct RowLook {
    selected: bool,
    is_open: bool,
    /// From 0 to 1, with the mouse over it.
    hot: f32,
    /// From 0 to 1, its box.
    ticked: f32,
    tick_hovered: bool,
    tick_focused: bool,
}

/// A fetch or a pull of the chosen repositories.
struct Batch {
    title: &'static str,
    total: usize,
    done: usize,
    /// Name and git's output of the ones that failed.
    failed: Vec<(String, String)>,
    rx: mpsc::UnboundedReceiver<(String, Result<(), String>)>,
    cancel: CancellationToken,
}

#[derive(Default)]
pub struct Home {
    pub filter: String,
    /// The chosen repositories. Those the filter hides are left out of every action.
    picked: BTreeSet<PathBuf>,
    /// Where a range chosen with Shift starts.
    anchor: Option<PathBuf>,
    batch: Option<Batch>,
    /// Collapsed folders, kept between sessions.
    pub folded: BTreeSet<String>,
    /// The folders as the user arranged them, kept between sessions.
    pub folder_order: Vec<String>,
    carry: Option<Carry<Carried>>,
    pub clone: Option<CloneForm>,
    pub init: Option<InitForm>,
    picking: Option<(Picking, oneshot::Receiver<Answer>)>,
    /// It was asked for again with the window to choose still open.
    asked_again: bool,
    scanning: Option<oneshot::Receiver<Vec<PathBuf>>>,
    found: Option<Vec<(PathBuf, bool)>>,
    pub summaries: HashMap<PathBuf, Summary>,
    summary_rx: Option<mpsc::UnboundedReceiver<(PathBuf, Summary)>>,
    last_summary: Option<Instant>,
    editing: Option<(Vec<PathBuf>, String, bool)>,
    removing: Option<Vec<PathBuf>>,
    /// Drawn next to the title.
    pub logo: Option<egui::TextureHandle>,
    /// Showing the repositories of the accounts instead of the saved ones.
    pub remote_tab: bool,
    pub remote: RemoteRepos,
}

pub fn default_clone_dir(settings: &Settings) -> String {
    if !settings.clone_dir.trim().is_empty() {
        return settings.clone_dir.clone();
    }
    system::home()
        .join("source")
        .join("repos")
        .display()
        .to_string()
}

/// The folders under `root` that are repositories, without going into them.
pub fn scan(root: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if root.join(".git").exists() {
        found.push(root.to_owned());
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            !name.starts_with('.')
                && !matches!(
                    name.as_str(),
                    "node_modules" | "target" | "vendor" | "dist" | "build"
                )
        })
        .collect();
    dirs.sort();
    for dir in dirs {
        scan(&dir, depth - 1, found);
    }
}

impl Home {
    pub fn new_clone(&mut self, settings: &Settings) {
        self.clone = Some(CloneForm {
            url: String::new(),
            parent: default_clone_dir(settings),
            name: String::new(),
            name_edited: false,
            branch: String::new(),
            depth: 0,
            recursive: true,
            running: None,
            error: None,
        });
    }

    pub fn new_init(&mut self, path: Option<&Path>) {
        self.init = Some(InitForm {
            path: path.map(|p| p.display().to_string()).unwrap_or_default(),
            branch: "main".into(),
            running: None,
            error: None,
        });
    }

    /// Asks for the branch and the changes of every saved repository, in the background.
    pub fn refresh_summaries(
        &mut self,
        repos: &[RepoEntry],
        git: &Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
    ) {
        self.last_summary = Some(Instant::now());
        let (tx, rx) = mpsc::unbounded_channel();
        self.summary_rx = Some(rx);
        let paths: Vec<PathBuf> = repos.iter().map(|r| r.path.clone()).collect();
        let git = Arc::clone(git);
        let waker = Arc::clone(waker);
        runtime.spawn(async move {
            for path in paths {
                let summary = summary(&git, &path).await;
                if tx.send((path, summary)).is_err() {
                    break;
                }
                waker();
            }
        });
    }

    /// Reads what the background work has answered. Returns what the window has to do.
    pub fn poll(
        &mut self,
        repos: &[RepoEntry],
        git: &Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
    ) -> Vec<HomeOut> {
        let mut out = Vec::new();
        if self
            .last_summary
            .is_none_or(|t| t.elapsed() > SUMMARY_EVERY)
            && !repos.is_empty()
        {
            self.refresh_summaries(repos, git, runtime, waker);
        }
        if let Some(rx) = &mut self.summary_rx {
            while let Ok((path, summary)) = rx.try_recv() {
                self.summaries.insert(path, summary);
            }
        }
        if std::mem::take(&mut self.asked_again) {
            out.push(HomeOut::Toast(tr(i18n::CHOOSER_OPEN).to_owned(), false));
        }
        if let Some((kind, rx)) = &mut self.picking {
            match rx.try_recv() {
                Ok(picked) => {
                    if picked.is_err() {
                        out.push(HomeOut::Error(system::no_chooser()));
                    }
                    match (kind, picked.ok().flatten()) {
                        (Picking::AddExisting, Some(path)) => {
                            if read::is_repo(&path) {
                                let root = read::workdir_of(&path).unwrap_or(path);
                                out.push(HomeOut::Add(vec![root], true));
                            } else {
                                self.new_init(Some(&path));
                            }
                        }
                        (Picking::Scan, Some(path)) => {
                            let (tx, rx) = oneshot::channel();
                            let waker = Arc::clone(waker);
                            runtime.spawn_blocking(move || {
                                let mut found = Vec::new();
                                scan(&path, SCAN_DEPTH, &mut found);
                                let _ = tx.send(found);
                                waker();
                            });
                            self.scanning = Some(rx);
                        }
                        (Picking::CloneParent, Some(path)) => {
                            if let Some(form) = &mut self.clone {
                                form.parent = path.display().to_string();
                            }
                        }
                        (Picking::InitPath, Some(path)) => {
                            if let Some(form) = &mut self.init {
                                form.path = path.display().to_string();
                            }
                        }
                        (_, None) => {}
                    }
                    self.picking = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => self.picking = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &mut self.scanning {
            match rx.try_recv() {
                Ok(found) => {
                    let known: Vec<&PathBuf> = repos.iter().map(|r| &r.path).collect();
                    self.found = Some(
                        found
                            .into_iter()
                            .map(|p| {
                                let new = !known.contains(&&p);
                                (p, new)
                            })
                            .collect(),
                    );
                    self.scanning = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => self.scanning = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(form) = &mut self.clone
            && let Some(running) = &mut form.running
        {
            while let Ok(progress) = running.progress.try_recv() {
                running.last = Some(progress);
            }
            match running.done.try_recv() {
                Ok(Ok(_)) => {
                    out.push(HomeOut::Add(vec![running.dest.clone()], true));
                    self.clone = None;
                }
                Ok(Err(e)) => {
                    form.error = Some(e);
                    form.running = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => form.running = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(form) = &mut self.init
            && let Some(rx) = &mut form.running
        {
            match rx.try_recv() {
                Ok(Ok(_)) => {
                    out.push(HomeOut::Add(vec![PathBuf::from(form.path.trim())], true));
                    self.init = None;
                }
                Ok(Err(e)) => {
                    form.error = Some(e);
                    form.running = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => form.running = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        self.poll_batch(&mut out);
        out
    }

    fn poll_batch(&mut self, out: &mut Vec<HomeOut>) {
        let Some(batch) = &mut self.batch else { return };
        while let Ok((name, result)) = batch.rx.try_recv() {
            batch.done += 1;
            if let Err(e) = result {
                batch.failed.push((name, e));
            }
        }
        if batch.done < batch.total {
            return;
        }
        if let Some(batch) = self.batch.take() {
            // The branches and the changes are read again.
            self.last_summary = None;
            if batch.cancel.is_cancelled() {
                return;
            }
            let good = batch.total - batch.failed.len();
            if good > 0 {
                let count = i18n::count(good, i18n::REPOSITORY_ONE, i18n::REPOSITORY_MANY);
                out.push(HomeOut::Toast(format!("{}: {count}", batch.title), true));
            }
            if !batch.failed.is_empty() {
                let detail: Vec<String> = batch
                    .failed
                    .iter()
                    .map(|(name, e)| format!("{name}\n{}", e.trim()))
                    .collect();
                out.push(HomeOut::Error(UiError::new(
                    i18n::SOME_REPOS_FAILED,
                    detail.join("\n\n"),
                )));
            }
        }
    }

    /// Fetches or pulls these repositories, a few at a time, in the background.
    fn start_batch(
        &mut self,
        pull: bool,
        repos: Vec<(PathBuf, String)>,
        git: &Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
    ) {
        if self.batch.is_some() || repos.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let turns = Arc::new(Semaphore::new(AT_ONCE));
        self.batch = Some(Batch {
            title: tr(if pull { i18n::PULL } else { i18n::FETCH }),
            total: repos.len(),
            done: 0,
            failed: Vec::new(),
            rx,
            cancel: cancel.clone(),
        });
        for (path, name) in repos {
            let (tx, git, turns) = (tx.clone(), Arc::clone(git), Arc::clone(&turns));
            let (cancel, waker) = (cancel.clone(), Arc::clone(waker));
            runtime.spawn(async move {
                let _turn = turns.acquire_owned().await;
                // Several pulls at once can't stop to ask about merges: fast-forward or nothing.
                let call = if pull {
                    Call::new(["pull", "--ff-only"])
                } else {
                    Call::new(["fetch", "--all"])
                };
                let result = git
                    .ok(&path, call.cancel(Some(cancel)))
                    .await
                    .map(|_| ())
                    .map_err(|e| e.output());
                let _ = tx.send((name, result));
                waker();
            });
        }
    }

    /// What is running that closing the window would cut short.
    pub fn close_guard(&self) -> Option<&'static str> {
        self.batch.as_ref().map(|b| b.title)
    }

    /// Chooses a repository as a file manager does: `toggle` adds or takes it, `range` adds
    /// everything from the last one chosen, and otherwise it is the only one.
    fn choose(&mut self, path: &Path, toggle: bool, range: bool, visible: &[PathBuf]) {
        let at = |p: &Path| visible.iter().position(|v| v == p);
        if range
            && let Some(from) = self.anchor.as_deref().and_then(at)
            && let Some(to) = at(path)
        {
            let rows = &visible[from.min(to)..=from.max(to)];
            self.picked.extend(rows.iter().cloned());
            return;
        }
        if !toggle {
            self.picked.clear();
        }
        if !toggle || !self.picked.remove(path) {
            self.picked.insert(path.to_owned());
        }
        self.anchor = Some(path.to_owned());
    }

    fn start(
        &mut self,
        task: Task,
        repos: Vec<&RepoEntry>,
        git: &Arc<Git>,
        cx: &crate::shell::AppCx,
        out: &mut Vec<HomeOut>,
    ) {
        let paths = || repos.iter().map(|r| r.path.clone()).collect::<Vec<_>>();
        match task {
            Task::Open => out.extend(paths().into_iter().map(HomeOut::Open)),
            Task::Fetch | Task::Pull => {
                let named = repos
                    .iter()
                    .map(|r| (r.path.clone(), r.name.clone()))
                    .collect();
                self.start_batch(task == Task::Pull, named, git, &cx.runtime, &cx.waker);
            }
            Task::Move => {
                // The group they are in, if it is the same for all.
                let folder = repos.first().map(|r| r.folder.clone()).unwrap_or_default();
                let same = repos.iter().all(|r| r.folder == folder);
                let folder = if same { folder } else { String::new() };
                self.editing = Some((paths(), folder, true));
            }
            Task::Remove => self.removing = Some(paths()),
        }
    }

    /// The header of a folder: its box chooses everything in it, the rest collapses it.
    fn folder_header(
        &mut self,
        ui: &mut Ui,
        folder: &str,
        items: &[&RepoEntry],
        filtering: bool,
    ) -> (bool, Option<FolderTask>) {
        let p = palette(ui);
        let unfolded = filtering || !self.folded.contains(folder);
        ui.add_space(4.0);
        // What the filter finds is always in sight: there is nothing to collapse or arrange
        // meanwhile.
        let sense = if filtering {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        let id = folder_id(folder);
        let response = ui.interact(rect, id, sense);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, !filtering, unfolded, folder)
        });
        let left = Rect::from_min_size(rect.min, vec2(42.0, rect.height()));
        let tick = ui.interact(left, response.id.with("tick"), Sense::click());
        let picked = items
            .iter()
            .filter(|r| self.picked.contains(&r.path))
            .count();
        let all = picked == items.len();
        tick.widget_info(|| {
            let label = format!("{} {folder}", tr(i18n::SELECT));
            egui::WidgetInfo::selected(egui::Role::CheckBox, true, all, label)
        });
        if tick.clicked() {
            for entry in items {
                if all {
                    self.picked.remove(&entry.path);
                } else {
                    self.picked.insert(entry.path.clone());
                }
            }
        } else if response.clicked() && !self.folded.remove(folder) {
            self.folded.insert(folder.to_owned());
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let what = Carried::Folder(folder.to_owned());
            self.carry = Some(Carry::new(ui, &response, what));
        }
        let mut task = None;
        if !filtering {
            controls::context_menu(&response, |ui| {
                for (text, t) in [
                    (i18n::FOLDER_RENAME, FolderTask::Rename),
                    (i18n::MOVE_UP, FolderTask::Up),
                    (i18n::MOVE_DOWN, FolderTask::Down),
                ] {
                    if ui.button(tr(text)).clicked() {
                        task = Some(t);
                        ui.close();
                    }
                }
            });
        }

        let mut painter = ui.painter().clone();
        let carried =
            matches!(&self.carry, Some(c) if matches!(&c.what, Carried::Folder(f) if f == folder));
        if carried {
            painter.set_opacity(drag::LEFT_BEHIND);
        }
        let painter = &painter;
        let rect = drag::glide(ui, id, rect);
        let y = rect.center().y;
        if (response.hovered() && !filtering) || response.has_focus() {
            painter.rect_filled(rect, 8.0, p.raised);
        }
        let square = |x: f32, size: f32| Rect::from_center_size(pos2(x, y), vec2(size, size));
        let at = square(rect.left() + 22.0, 16.0);
        controls::paint_check(painter, at, f32::from(u8::from(all)), tick.hovered(), p);
        if picked > 0 && !all {
            painter.hline(
                at.shrink(4.0).x_range(),
                y,
                egui::Stroke::new(2.0, p.accent_ink),
            );
        }
        if tick.has_focus() {
            painter.rect_stroke(
                at.expand(3.0),
                6.0,
                egui::Stroke::new(1.5, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        let arrow = if unfolded {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        };
        icons::paint(painter, square(rect.left() + 52.0, 13.0), arrow, p.muted);
        icons::paint(
            painter,
            square(rect.left() + 73.0, 16.0),
            &icons::FOLDER,
            p.muted,
        );
        // Collapsed, it still tells whether there is something to look at inside.
        let changes: usize = items
            .iter()
            .filter_map(|r| self.summaries.get(&r.path))
            .map(|s| s.changes)
            .sum();
        let mut right = rect.right() - 16.0;
        if !unfolded && changes > 0 {
            let text = i18n::count(changes, i18n::CHANGE_ONE, i18n::CHANGE_MANY);
            let fill = p.accent_ink.gamma_multiply(0.16);
            right = controls::paint_pill(painter, pos2(right, y), &text, p.accent_ink, fill);
        }
        let x = rect.left() + 88.0;
        let width = (right - x - 50.0).max(40.0);
        let name = painter.layout_job(line_job(folder, theme::semibold(13.5), p.ink, width));
        let end = x + name.size().x + 8.0;
        painter.galley(pos2(x, y - name.size().y / 2.0), name, p.ink);
        painter.text(
            pos2(end, y),
            egui::Align2::LEFT_CENTER,
            i18n::number(items.len()),
            theme::small(),
            p.muted,
        );
        (unfolded, task)
    }

    /// Follows what is being dragged and, when it is dropped, does it. `zones` are the groups in
    /// sight, with the whole place of each one.
    fn drag_over(
        &mut self,
        ui: &mut Ui,
        repos: &[RepoEntry],
        zones: &mut Vec<(String, Rect)>,
        out: &mut Vec<HomeOut>,
    ) {
        let Some(carry) = &self.carry else { return };
        let ctx = ui.ctx().clone();
        let phase = drag::phase(&ctx);
        let card = carry.rect(&ctx);
        let (Some(at), Some(pointer)) = (card, ctx.pointer_latest_pos()) else {
            self.carry = None;
            return;
        };
        if phase == Phase::Cancelled {
            self.carry = None;
            return;
        }
        drag::edge_scroll(ui);
        match &carry.what {
            Carried::Repos(paths) => {
                let moving: Vec<&RepoEntry> =
                    repos.iter().filter(|r| paths.contains(&r.path)).collect();
                // Out of the folders, when nothing in sight is.
                if moving.iter().any(|r| !r.folder.is_empty())
                    && !zones.iter().any(|(f, _)| f.is_empty())
                {
                    let strip = drag::no_folder_strip(ui, tr(i18n::DROP_NO_FOLDER));
                    zones.push((String::new(), strip));
                }
                let target = zones
                    .iter()
                    .find(|(_, r)| r.y_range().contains(pointer.y))
                    .filter(|(f, _)| moving.iter().any(|r| r.folder != *f));
                if let Some((folder, rect)) = target {
                    if phase == Phase::Dropped {
                        out.push(HomeOut::SetFolder(paths.clone(), folder.clone()));
                    } else {
                        drag::mark_group(ui, *rect);
                    }
                }
                if phase == Phase::Dropped {
                    for path in paths {
                        drag::land(ui, repo_id(path), at);
                    }
                } else if let Some(first) = moving.first() {
                    let look = RowLook {
                        hot: 1.0,
                        ..RowLook::default()
                    };
                    let several = (moving.len() > 1).then(|| {
                        i18n::count(moving.len(), i18n::REPOSITORY_ONE, i18n::REPOSITORY_MANY)
                    });
                    let p = palette(ui);
                    drag::card(ui, at, |painter, rect| {
                        self.paint_row(painter, rect, first, look, several.as_deref(), p);
                    });
                }
            }
            Carried::Folder(name) => {
                let folders: Vec<(&str, Rect)> = zones
                    .iter()
                    .filter(|(f, _)| !f.is_empty())
                    .map(|(f, r)| (f.as_str(), *r))
                    .collect();
                let rects: Vec<Rect> = folders.iter().map(|(_, r)| *r).collect();
                let from = folders.iter().position(|(f, _)| f == name);
                let gap = drag::gap(&rects, pointer.y);
                let moves = from.is_some_and(|from| gap != from && gap != from + 1);
                if phase == Phase::Dropped {
                    drag::land(ui, folder_id(name), at);
                    if moves && let Some((target, _)) = folders.get(gap.saturating_sub(1)) {
                        let (name, target) = (name.clone(), (*target).to_owned());
                        self.arrange(repos, &name, &target, gap > 0);
                    }
                } else {
                    if moves {
                        drag::mark_gap(ui, &rects, gap);
                    }
                    let p = palette(ui);
                    drag::card(ui, at, |painter, rect| {
                        paint_folder_card(painter, rect, name, p)
                    });
                }
            }
        }
        if phase == Phase::Dropped {
            self.carry = None;
        }
        ctx.request_repaint();
    }

    /// Every folder there is, as the list shows them.
    fn all_folders(&self, repos: &[RepoEntry]) -> Vec<String> {
        let names = repos.iter().map(|r| r.folder.as_str());
        let names = folders::ordered(names, &self.folder_order);
        names.into_iter().map(str::to_owned).collect()
    }

    fn arrange(&mut self, repos: &[RepoEntry], name: &str, target: &str, after: bool) {
        let all = self.all_folders(repos);
        folders::place(&mut self.folder_order, &all, name, target, after);
    }

    fn folder_task(&mut self, repos: &[RepoEntry], name: &str, task: FolderTask) {
        let all = self.all_folders(repos);
        let at = all.iter().position(|f| f == name);
        let beside = match task {
            FolderTask::Rename => {
                let inside = repos.iter().filter(|r| r.folder == name);
                let paths = inside.map(|r| r.path.clone()).collect();
                self.editing = Some((paths, name.to_owned(), true));
                return;
            }
            FolderTask::Up => at.and_then(|i| i.checked_sub(1)),
            FolderTask::Down => at.map(|i| i + 1),
        };
        if let Some(target) = beside.and_then(|i| all.get(i)) {
            self.arrange(repos, name, target, task == FolderTask::Down);
        }
    }

    /// The strip over the list: the box that chooses everything and what can be done with the
    /// chosen ones. It is always there, so choosing doesn't move the rows.
    fn selection_bar(
        &mut self,
        ui: &mut Ui,
        visible: &[PathBuf],
        chosen: usize,
        folders: &[&str],
        button: &dyn Fn(&mut Ui, &icons::Icon, &str) -> egui::Response,
    ) -> Option<Task> {
        let mut task = None;
        ui.horizontal(|ui| {
            ui.set_min_height(theme::CONTROL);
            ui.add_space(14.0);
            let mut all = chosen > 0 && chosen == visible.len();
            let text = if chosen == 0 {
                tr(i18n::SELECT_ALL_REPOS).to_owned()
            } else {
                i18n::count(chosen, i18n::SELECTED_ONE, i18n::SELECTED_MANY)
            };
            ui.add_enabled_ui(!visible.is_empty(), |ui| {
                if controls::check(ui, &mut all, text).changed() {
                    self.picked.clear();
                    if all {
                        self.picked.extend(visible.iter().cloned());
                    }
                }
            });
            if chosen > 0 {
                if icons::icon_button(ui, &icons::CLOSE, tr(i18n::CLEAR_SELECTION)).clicked() {
                    self.picked.clear();
                }
                ui.add_space(8.0);
                if button(ui, &icons::EXTERNAL, tr(i18n::OPEN)).clicked() {
                    task = Some(Task::Open);
                }
                ui.add_enabled_ui(self.batch.is_none(), |ui| {
                    if button(ui, &icons::FETCH, tr(i18n::FETCH)).clicked() {
                        task = Some(Task::Fetch);
                    }
                    if button(ui, &icons::PULL, tr(i18n::PULL))
                        .on_hover_text(tr(i18n::PULL_REPOS_HELP))
                        .clicked()
                    {
                        task = Some(Task::Pull);
                    }
                });
                if button(ui, &icons::FOLDER, tr(i18n::MOVE_TO_FOLDER)).clicked() {
                    task = Some(Task::Move);
                }
                if button(ui, &icons::TRASH, tr(i18n::REMOVE_FROM_LIST)).clicked() {
                    task = Some(Task::Remove);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !folders.is_empty() {
                    let fold = folders.iter().any(|f| !self.folded.contains(*f));
                    let (icon, text) = if fold {
                        (&icons::FOLD_ALL, i18n::FOLD_ALL)
                    } else {
                        (&icons::UNFOLD_ALL, i18n::UNFOLD_ALL)
                    };
                    if button(ui, icon, tr(text)).clicked() {
                        self.folded.clear();
                        if fold {
                            self.folded.extend(folders.iter().map(|f| (*f).to_owned()));
                        }
                    }
                }
                if let Some(batch) = &self.batch {
                    if icons::icon_button(ui, &icons::CLOSE, tr(i18n::CANCEL)).clicked() {
                        batch.cancel.cancel();
                    }
                    ui.label(format!("{} {}/{}", batch.title, batch.done, batch.total));
                    ui.spinner();
                }
            });
        });
        // Nothing of this while a dialog, a menu or a text field has the keyboard.
        let ctx = ui.ctx();
        if ctx.text_edit_focused()
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || egui::Popup::is_any_open(ctx)
        {
            return task;
        }
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::A) {
                self.picked.extend(visible.iter().cloned());
            }
            if chosen > 0 && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                self.picked.clear();
            }
            if chosen > 0 && i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                task = Some(Task::Remove);
            }
        });
        task
    }

    pub fn pick(
        &mut self,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        start: Option<PathBuf>,
        kind: u8,
    ) {
        // One at a time: only the answer of the last one would be heard.
        if self.picking.is_some() {
            self.asked_again = true;
            return;
        }
        let kind = match kind {
            0 => Picking::AddExisting,
            1 => Picking::Scan,
            2 => Picking::CloneParent,
            _ => Picking::InitPath,
        };
        let rx = system::pick_folder(runtime, Arc::clone(waker), start);
        self.picking = Some((kind, rx));
    }

    pub fn busy(&self) -> bool {
        self.scanning.is_some()
            || self.batch.is_some()
            || self.clone.as_ref().is_some_and(|c| c.running.is_some())
            || self.init.as_ref().is_some_and(|i| i.running.is_some())
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        repos: &[RepoEntry],
        open: &[PathBuf],
        settings: &mut Settings,
        git: &Arc<Git>,
        cx: &crate::shell::AppCx,
        secrets: &Arc<dyn SecretStore>,
    ) -> Vec<HomeOut> {
        let logo = self.logo.clone();
        let logo = logo.as_ref();
        let (runtime, waker) = (&cx.runtime, &cx.waker);
        let mut out = Vec::new();
        let p = palette(ui);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(28, 18))
            .show(ui, |ui| {
                // In a narrow window the secondary buttons are only their icon.
                let compact = ui.available_width() < 1130.0;
                let secondary = |ui: &mut Ui, icon: &icons::Icon, text: &str| {
                    if compact {
                        icons::icon_button(ui, icon, text)
                    } else {
                        controls::icon_text_button(ui, icon, text, false)
                    }
                };
                ui.horizontal(|ui| {
                    if let Some(logo) = logo {
                        ui.image((logo.id(), vec2(34.0, 34.0)));
                    }
                    ui.label(RichText::new(tr(i18n::REPOSITORIES)).font(theme::semibold(22.0)));
                    ui.add_space(12.0);
                    controls::segmented(
                        ui,
                        "home-tab",
                        &mut self.remote_tab,
                        &[
                            (false, tr(i18n::LOCAL_REPOSITORIES)),
                            (true, tr(i18n::REMOTE_REPOSITORIES)),
                        ],
                    );
                    ui.add_space(12.0);
                    // The Remote tab has a search of its own, next to the account.
                    if !self.remote_tab {
                        controls::search_field(
                            ui,
                            &mut self.filter,
                            tr(i18n::SEARCH_REPOSITORIES),
                            (ui.available_width() - if compact { 240.0 } else { 570.0 })
                                .clamp(120.0, 280.0),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary(ui, &icons::PLUS, tr(i18n::CREATE_REPO)).clicked() {
                            self.new_init(None);
                        }
                        if secondary(ui, &icons::SEARCH, tr(i18n::SCAN_FOLDER))
                            .on_hover_text(tr(i18n::SCAN_HELP))
                            .clicked()
                        {
                            self.pick(runtime, waker, None, 1);
                        }
                        if secondary(ui, &icons::FOLDER, tr(i18n::ADD_EXISTING)).clicked() {
                            self.pick(runtime, waker, None, 0);
                        }
                        if controls::icon_text_button(ui, &icons::CLONE, tr(i18n::CLONE), true)
                            .clicked()
                        {
                            self.new_clone(settings);
                        }
                        if self.scanning.is_some() {
                            ui.spinner();
                        }
                    });
                });
                ui.add_space(16.0);
                if self.remote_tab {
                    let services = Services { cx, secrets, git };
                    let mut asked = Vec::new();
                    self.remote.ui(ui, settings, &services, &mut asked);
                    for ask in asked {
                        match ask {
                            RemoteOut::Clone(url) => {
                                self.new_clone(settings);
                                if let Some(form) = &mut self.clone {
                                    form.name = ops::name_from_url(&url);
                                    form.url = url;
                                }
                            }
                            RemoteOut::OpenAccounts => out.push(HomeOut::OpenAccounts),
                        }
                    }
                    return;
                }
                if repos.is_empty() {
                    controls::empty_state(
                        ui,
                        &icons::REPO,
                        tr(i18n::NO_REPOSITORIES),
                        tr(i18n::NO_REPOSITORIES_HINT),
                    );
                    return;
                }
                let needle = fold(self.filter.trim());
                let names = repos.iter().map(|r| r.folder.as_str());
                let mut folders = folders::ordered(names, &self.folder_order);
                self.folded.retain(|f| folders.contains(&f.as_str()));
                // Those without a folder go first.
                folders.insert(0, "");
                let filtering = !needle.is_empty();
                // The button that collapses them all: not while the filter shows everything.
                let foldable: Vec<&str> = folders
                    .iter()
                    .copied()
                    .filter(|f| !f.is_empty() && !filtering)
                    .collect();
                let groups: Vec<(&str, Vec<&RepoEntry>)> = folders
                    .into_iter()
                    .map(|folder| {
                        let items = repos
                            .iter()
                            .filter(|r| r.folder == folder)
                            .filter(|r| {
                                needle.is_empty()
                                    || fold(&r.name).contains(&needle)
                                    || fold(&r.path.display().to_string()).contains(&needle)
                            })
                            .collect::<Vec<_>>();
                        (folder, items)
                    })
                    .filter(|(_, items)| !items.is_empty())
                    .collect();
                let visible: Vec<PathBuf> = groups
                    .iter()
                    .flat_map(|(_, items)| items.iter().map(|r| r.path.clone()))
                    .collect();
                let chosen: Vec<&RepoEntry> = groups
                    .iter()
                    .flat_map(|(_, items)| items.iter().copied())
                    .filter(|r| self.picked.contains(&r.path))
                    .collect();
                let mut task = self
                    .selection_bar(ui, &visible, chosen.len(), &foldable, &secondary)
                    .map(|t| (t, chosen.clone()));
                // A range goes over what is on screen: not over what is inside a collapsed folder.
                let shown: Vec<PathBuf> = groups
                    .iter()
                    .filter(|(folder, _)| filtering || !self.folded.contains(*folder))
                    .flat_map(|(_, items)| items.iter().map(|r| r.path.clone()))
                    .collect();
                ui.add_space(8.0);
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut zones: Vec<(String, Rect)> = Vec::new();
                        let mut folder_task = None;
                        for (folder, items) in groups {
                            let top = ui.cursor().min;
                            let mut unfolded = true;
                            if !folder.is_empty() {
                                let (open, task) =
                                    self.folder_header(ui, folder, &items, filtering);
                                unfolded = open;
                                folder_task = folder_task.or(task.map(|t| (folder, t)));
                            }
                            for entry in items.iter().copied().filter(|_| unfolded) {
                                let is_open = open.contains(&entry.path);
                                let (response, tick) = self.row(ui, entry, is_open);
                                let mods = ui.input(|i| i.modifiers);
                                if tick.clicked() {
                                    self.choose(&entry.path, true, mods.shift, &shown);
                                } else if response.clicked() {
                                    self.choose(&entry.path, mods.command, mods.shift, &shown);
                                }
                                // The menu is for all the chosen ones if it opens on one of them.
                                if response.secondary_clicked()
                                    && !self.picked.contains(&entry.path)
                                {
                                    self.choose(&entry.path, false, false, &shown);
                                }
                                if response.double_clicked() && !mods.command && !mods.shift {
                                    out.push(HomeOut::Open(entry.path.clone()));
                                }
                                let several = chosen.len() > 1 && self.picked.contains(&entry.path);
                                if response.drag_started_by(egui::PointerButton::Primary) {
                                    let paths = if several {
                                        chosen.iter().map(|r| r.path.clone()).collect()
                                    } else {
                                        vec![entry.path.clone()]
                                    };
                                    let what = Carried::Repos(paths);
                                    self.carry = Some(Carry::new(ui, &response, what));
                                }
                                let targets = || {
                                    if several { chosen.clone() } else { vec![entry] }
                                };
                                controls::context_menu(&response, |ui| {
                                    if several {
                                        ui.label(
                                            RichText::new(i18n::count(
                                                chosen.len(),
                                                i18n::REPOSITORY_ONE,
                                                i18n::REPOSITORY_MANY,
                                            ))
                                            .small()
                                            .color(p.muted),
                                        );
                                    }
                                    let mut item = |ui: &mut Ui, text: &str, t: Task| {
                                        if ui.button(text).clicked() {
                                            task = Some((t, targets()));
                                            ui.close();
                                        }
                                    };
                                    item(ui, tr(i18n::OPEN), Task::Open);
                                    ui.add_enabled_ui(self.batch.is_none(), |ui| {
                                        item(ui, tr(i18n::FETCH), Task::Fetch);
                                        item(ui, tr(i18n::PULL), Task::Pull);
                                    });
                                    ui.separator();
                                    if several {
                                        item(ui, tr(i18n::MOVE_TO_FOLDER), Task::Move);
                                        item(ui, tr(i18n::REMOVE_FROM_LIST), Task::Remove);
                                        return;
                                    }
                                    if ui.button(tr(i18n::SHOW_IN_EXPLORER)).clicked() {
                                        if let Err(e) = system::open_folder(&entry.path) {
                                            out.push(HomeOut::Error(UiError::new(
                                                i18n::EXPLORER_FAILED,
                                                e.to_string(),
                                            )));
                                        }
                                        ui.close();
                                    }
                                    if ui.button(tr(i18n::TERMINAL)).clicked() {
                                        if let Err(e) =
                                            system::open_terminal(settings, &git.exe, &entry.path)
                                        {
                                            out.push(HomeOut::Error(UiError::new(
                                                i18n::TERMINAL_FAILED,
                                                e.to_string(),
                                            )));
                                        }
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(tr(i18n::RENAME)).clicked() {
                                        self.editing = Some((
                                            vec![entry.path.clone()],
                                            entry.name.clone(),
                                            false,
                                        ));
                                        ui.close();
                                    }
                                    let mut item = |ui: &mut Ui, text: &str, t: Task| {
                                        if ui.button(text).clicked() {
                                            task = Some((t, targets()));
                                            ui.close();
                                        }
                                    };
                                    item(ui, tr(i18n::MOVE_TO_FOLDER), Task::Move);
                                    item(ui, tr(i18n::REMOVE_FROM_LIST), Task::Remove);
                                });
                            }
                            let end = pos2(ui.max_rect().right(), ui.min_rect().bottom() + 2.0);
                            zones.push((folder.to_owned(), Rect::from_min_max(top, end)));
                        }
                        if let Some((folder, t)) = folder_task {
                            self.folder_task(repos, folder, t);
                        }
                        self.drag_over(ui, repos, &mut zones, &mut out);
                    });
                if let Some((task, repos)) = task {
                    self.start(task, repos, git, cx, &mut out);
                }
            });
        self.dialogs(ui.ctx(), settings, git, runtime, waker, &mut out);
        out
    }

    /// A repository of the list: the whole row and the box that chooses it.
    fn row(
        &self,
        ui: &mut Ui,
        entry: &RepoEntry,
        is_open: bool,
    ) -> (egui::Response, egui::Response) {
        let p = palette(ui);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::hover());
        // Its own id, not the one of its place: it is the same row wherever it goes.
        let id = repo_id(&entry.path);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name));
        let selected = self.picked.contains(&entry.path);
        // Easier to hit than what is painted: the whole left end of the row.
        let left = Rect::from_min_size(rect.min, vec2(42.0, rect.height()));
        let tick = ui.interact(left, response.id.with("tick"), Sense::click());
        tick.widget_info(|| {
            let label = format!("{} {}", tr(i18n::SELECT), entry.name);
            egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, label)
        });
        let over = response.hovered() || tick.hovered();
        let hot = ui.ctx().animate_bool_with_time(response.id, over, 0.1);
        let ticked = ui.ctx().animate_bool_with_time(tick.id, selected, 0.1);
        let mut painter = ui.painter().clone();
        if let Some(Carried::Repos(paths)) = self.carry.as_ref().map(|c| &c.what)
            && paths.contains(&entry.path)
        {
            painter.set_opacity(drag::LEFT_BEHIND);
        }
        let look = RowLook {
            selected,
            is_open,
            hot,
            ticked,
            tick_hovered: tick.hovered(),
            tick_focused: tick.has_focus(),
        };
        self.paint_row(&painter, drag::glide(ui, id, rect), entry, look, None, p);
        (response, tick)
    }

    /// Paints a repository. `instead` takes the place of its name, for a card that carries
    /// several.
    fn paint_row(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        entry: &RepoEntry,
        look: RowLook,
        instead: Option<&str>,
        p: &Palette,
    ) {
        let (fill, border) = if look.selected {
            (p.selection, p.accent.gamma_multiply(0.7))
        } else {
            (p.panel.lerp_to_gamma(p.raised, look.hot), p.line)
        };
        painter.rect(
            rect,
            theme::RADIUS_CARD,
            fill,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let tick_at =
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(16.0, 16.0));
        controls::paint_check(painter, tick_at, look.ticked, look.tick_hovered, p);
        if look.tick_focused {
            painter.rect_stroke(
                tick_at.expand(3.0),
                6.0,
                egui::Stroke::new(1.5, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        // A tile in a colour of its own, so each repository is found at a glance.
        let tint = controls::name_color(&entry.name, p);
        let tile =
            Rect::from_center_size(pos2(rect.left() + 62.0, rect.center().y), vec2(36.0, 36.0));
        painter.rect_filled(tile, 9.0, tint.gamma_multiply(0.16));
        icons::paint(painter, tile.shrink(8.5), &icons::REPO, tint);
        if look.is_open {
            painter.circle(
                tile.right_top() + vec2(-2.0, 2.0),
                4.5,
                p.accent,
                egui::Stroke::new(2.0, fill),
            );
        }

        // The state on the right, first: the name takes what it leaves.
        let y = rect.center().y;
        let mut right = rect.right() - 16.0;
        if let Some(s) = self.summaries.get(&entry.path)
            && instead.is_none()
        {
            let mut pill = |text: &str, color: egui::Color32| {
                let fill = color.gamma_multiply(0.16);
                right = controls::paint_pill(painter, pos2(right, y), text, color, fill) - 6.0;
            };
            if s.missing {
                pill(tr(i18n::MISSING), p.error);
            } else {
                if s.changes > 0 {
                    let text = i18n::count(s.changes, i18n::CHANGE_ONE, i18n::CHANGE_MANY);
                    pill(&text, p.accent_ink);
                }
                if s.ahead > 0 || s.behind > 0 {
                    pill(&format!("↑{} ↓{}", s.ahead, s.behind), p.key);
                }
                if let Some(branch) = &s.branch {
                    pill(branch, p.muted);
                    right -= 12.0;
                    icons::paint(
                        painter,
                        Rect::from_center_size(pos2(right + 4.0, y), vec2(14.0, 14.0)),
                        &icons::BRANCH,
                        p.muted,
                    );
                    right -= 8.0;
                }
            }
        }
        let x = tile.right() + 14.0;
        let width = (right - x - 12.0).max(40.0);
        let shown = instead.unwrap_or(&entry.name);
        let name = painter.layout_job(line_job(shown, theme::semibold(14.5), p.ink, width));
        let path = match instead {
            Some(_) => format!("{}…", entry.name),
            None => entry.path.display().to_string(),
        };
        let path = painter.layout_job(line_job(&path, theme::small(), p.muted, width));
        let top = y - (name.size().y + path.size().y + 1.0) / 2.0;
        let path_y = top + name.size().y + 1.0;
        painter.galley(pos2(x, top), name, p.ink);
        painter.galley(pos2(x, path_y), path, p.muted);
    }

    /// Asks for a repository's name, the one shown in the list and in its tab (also from the
    /// tab's menu, so it works on any screen).
    pub fn rename(&mut self, path: PathBuf, name: String) {
        self.editing = Some((vec![path], name, false));
    }

    /// The dialog to rename a repository or move it to a group. The shell shows it on every
    /// screen, since a tab can open it too.
    pub fn edit_dialog(&mut self, ctx: &egui::Context, repos: &[RepoEntry]) -> Option<HomeOut> {
        let folders = self.all_folders(repos);
        let (paths, value, folder) = self.editing.as_mut()?;
        let mut close = false;
        let mut save = false;
        let title = if *folder {
            tr(i18n::FOLDER)
        } else {
            tr(i18n::RENAME)
        };
        let modal = dialog(ctx, "edit-repo").show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(title);
            ui.add_space(8.0);
            let response = ui.add(
                TextEdit::singleline(value)
                    .desired_width(f32::INFINITY)
                    .hint_text(if *folder { tr(i18n::NEW_FOLDER) } else { "" }),
            );
            // Enter is read before asking for the focus again, which would hide that it was lost.
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                save = true;
            }
            response.request_focus();
            if !*folder {
                ui.add_space(4.0);
                ui.label(RichText::new(tr(i18n::RENAME_HINT)).small().weak());
                for path in paths.iter() {
                    ui.label(RichText::new(path.display().to_string()).small().weak());
                }
            } else if paths.len() > 1 {
                ui.add_space(4.0);
                let count = i18n::count(paths.len(), i18n::REPOSITORY_ONE, i18n::REPOSITORY_MANY);
                ui.label(RichText::new(count).small().weak());
            }
            // The ones there are, to choose with a click instead of typing.
            if *folder && !folders.is_empty() {
                ui.add_space(8.0);
                let p = palette(ui);
                ui.label(RichText::new(tr(i18n::FOLDERS)).small().color(p.muted));
                ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let inside = |f: &str| {
                        let mut all = paths.iter();
                        all.all(|p| repos.iter().any(|r| &r.path == p && r.folder == f))
                    };
                    for name in &folders {
                        if controls::nav_item(ui, &icons::FOLDER, name, inside(name)).clicked() {
                            value.clone_from(name);
                            save = true;
                        }
                    }
                    if !inside("")
                        && controls::nav_item(ui, &icons::CLOSE, tr(i18n::OUT_OF_FOLDER), false)
                            .clicked()
                    {
                        value.clear();
                        save = true;
                    }
                });
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(theme::primary_button(ui, tr(i18n::SAVE))).clicked() {
                    save = true;
                }
                if ui.button(tr(i18n::CANCEL)).clicked() {
                    close = true;
                }
            });
        });
        let mut out = None;
        if save {
            let value = value.trim().to_owned();
            out = if *folder {
                Some(HomeOut::SetFolder(paths.clone(), value))
            } else {
                paths.first().map(|p| HomeOut::Rename(p.clone(), value))
            };
        }
        if save || close || modal.should_close() {
            self.editing = None;
        }
        out
    }

    #[allow(clippy::too_many_lines)]
    fn dialogs(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        git: &Arc<Git>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        out: &mut Vec<HomeOut>,
    ) {
        let mut pick_parent = false;
        if let Some(form) = &mut self.clone {
            let mut close = false;
            let mut start = false;
            let modal = dialog(ctx, "clone").show(ctx, |ui| {
                ui.set_width(560.0);
                theme::dialog_scroll(ctx, 70.0).show(ui, |ui| {
                    let p = palette(ui);
                    ui.heading(tr(i18n::CLONE_REPO));
                    ui.add_space(10.0);
                    let running = form.running.is_some();
                    ui.add_enabled_ui(!running, |ui| {
                        ui.label(RichText::new(tr(i18n::SOURCE_URL)).small().color(p.muted));
                        let url = ui.add(
                            TextEdit::singleline(&mut form.url)
                                .hint_text("https://github.com/owner/repo.git")
                                .desired_width(f32::INFINITY),
                        );
                        if form.url.is_empty() && !running {
                            url.request_focus();
                        }
                        if url.changed() && !form.name_edited {
                            form.name = ops::name_from_url(&form.url);
                        }
                        if !form.url.trim().is_empty() && !ops::valid_url(&form.url) {
                            ui.label(RichText::new(tr(i18n::INVALID_URL)).small().color(p.error));
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr(i18n::DESTINATION)).small().color(p.muted));
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(&mut form.parent).desired_width(400.0));
                            if ui.button(tr(i18n::BROWSE)).clicked() {
                                pick_parent = true;
                            }
                        });
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr(i18n::NAME)).small().color(p.muted));
                        if ui
                            .add(TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY))
                            .changed()
                        {
                            form.name_edited = true;
                        }
                        let dest = PathBuf::from(form.parent.trim()).join(form.name.trim());
                        // While it clones, git is the one that fills it.
                        let occupied = form.running.is_none()
                            && dest.exists()
                            && std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some());
                        if occupied && !form.name.trim().is_empty() {
                            ui.label(
                                RichText::new(tr(i18n::DESTINATION_NOT_EMPTY))
                                    .small()
                                    .color(p.error),
                            );
                        }
                        ui.add_space(6.0);
                        ui.collapsing(tr(i18n::ADVANCED), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(tr(i18n::BRANCH));
                                ui.add(
                                    TextEdit::singleline(&mut form.branch)
                                        .hint_text(tr(i18n::DEFAULT_BRANCH))
                                        .desired_width(180.0),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label(tr(i18n::DEPTH));
                                ui.add(egui::DragValue::new(&mut form.depth).range(0..=100_000));
                                ui.label(
                                    RichText::new(tr(i18n::DEPTH_HELP)).small().color(p.muted),
                                );
                            });
                            controls::check(
                                ui,
                                &mut form.recursive,
                                tr(i18n::RECURSIVE_SUBMODULES),
                            );
                        });
                        let ready = ops::valid_url(&form.url)
                            && !form.name.trim().is_empty()
                            && !form.parent.trim().is_empty()
                            && !occupied;
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(
                                        ready && !running,
                                        theme::primary_button(ui, tr(i18n::CLONE)),
                                    )
                                    .clicked()
                                    || (ready && !running && theme::enter_submits(ui))
                                {
                                    start = true;
                                }
                                if !running && ui.button(tr(i18n::CANCEL)).clicked() {
                                    close = true;
                                }
                            });
                        });
                    });
                    if let Some(running) = &form.running {
                        ui.add_space(8.0);
                        let (fraction, text) = match &running.last {
                            Some(p) => (p.fraction, format!("{} {}", p.phase, p.detail)),
                            None => (None, tr(i18n::STARTING).to_owned()),
                        };
                        let bar = match fraction {
                            Some(f) => ProgressBar::new(f).show_percentage(),
                            None => ProgressBar::new(0.0).animate(true),
                        };
                        ui.add(bar.text(text));
                        if ui.button(tr(i18n::CANCEL)).clicked() {
                            running.cancel.cancel();
                        }
                    }
                    if let Some(error) = &form.error {
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr(i18n::CLONE_FAILED)).color(p.error));
                        let mut text = error.as_str();
                        ui.add(
                            TextEdit::multiline(&mut text)
                                .font(theme::mono())
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                        if ui
                            .add(controls::small_button(tr(i18n::COPY_ERROR)))
                            .clicked()
                        {
                            ui.ctx().copy_text(error.clone());
                        }
                    }
                });
            });
            if start {
                let dest = PathBuf::from(form.parent.trim()).join(form.name.trim());
                let options = CloneOptions {
                    url: form.url.trim().to_owned(),
                    dest: dest.clone(),
                    branch: (!form.branch.trim().is_empty()).then(|| form.branch.trim().to_owned()),
                    depth: form.depth,
                    recursive: form.recursive,
                };
                settings.clone_dir = form.parent.trim().to_owned();
                let cancel = CancellationToken::new();
                let (ptx, prx) = mpsc::unbounded_channel();
                let (dtx, drx) = oneshot::channel();
                let git = Arc::clone(git);
                let waker2 = Arc::clone(waker);
                let progress: OnProgress = Arc::new(move |p| {
                    let _ = ptx.send(p);
                    waker2();
                });
                let token = cancel.clone();
                let waker3 = Arc::clone(waker);
                runtime.spawn(async move {
                    let result = ops::clone(&git, &options, Some(progress), token)
                        .await
                        .map_err(|e| e.output());
                    let _ = dtx.send(result);
                    waker3();
                });
                form.error = None;
                form.running = Some(Cloning {
                    cancel,
                    progress: prx,
                    last: None,
                    done: drx,
                    dest,
                });
            }
            if (close || modal.should_close()) && form.running.is_none() {
                self.clone = None;
            }
        }
        if pick_parent {
            let start = self.clone.as_ref().map(|f| PathBuf::from(f.parent.trim()));
            self.pick(runtime, waker, start, 2);
        }

        let mut pick_init = false;
        if let Some(form) = &mut self.init {
            let mut close = false;
            let mut start = false;
            let modal = dialog(ctx, "init").show(ctx, |ui| {
                ui.set_width(520.0);
                let p = palette(ui);
                ui.heading(tr(i18n::CREATE_REPO));
                ui.add_space(10.0);
                ui.label(RichText::new(tr(i18n::FOLDER)).small().color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut form.path).desired_width(380.0));
                    if ui.button(tr(i18n::BROWSE)).clicked() {
                        pick_init = true;
                    }
                });
                let path = PathBuf::from(form.path.trim());
                let exists = path.join(".git").exists();
                if exists {
                    ui.label(
                        RichText::new(tr(i18n::ALREADY_A_REPO))
                            .small()
                            .color(p.error),
                    );
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(i18n::INITIAL_BRANCH))
                        .small()
                        .color(p.muted),
                );
                ui.add(TextEdit::singleline(&mut form.branch).desired_width(200.0));
                if let Some(error) = &form.error {
                    let mut text = error.as_str();
                    ui.add(
                        TextEdit::multiline(&mut text)
                            .font(theme::mono())
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                }
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = !form.path.trim().is_empty()
                        && path.is_absolute()
                        && !exists
                        && form.running.is_none();
                    if ui
                        .add_enabled(ready, theme::primary_button(ui, tr(i18n::CREATE)))
                        .clicked()
                        || (ready && theme::enter_submits(ui))
                    {
                        start = true;
                    }
                    if ui.button(tr(i18n::CANCEL)).clicked() {
                        close = true;
                    }
                    if form.running.is_some() {
                        ui.spinner();
                    }
                });
            });
            if start {
                let (tx, rx) = oneshot::channel();
                let git = Arc::clone(git);
                let path = PathBuf::from(form.path.trim());
                let branch = form.branch.clone();
                let waker = Arc::clone(waker);
                runtime.spawn(async move {
                    let result = ops::init(&git, &path, &branch)
                        .await
                        .map_err(|e| e.output());
                    let _ = tx.send(result);
                    waker();
                });
                form.running = Some(rx);
            }
            if close || modal.should_close() {
                self.init = None;
            }
        }
        if pick_init {
            self.pick(runtime, waker, None, 3);
        }

        if let Some(found) = &mut self.found {
            let mut close = false;
            let mut add = false;
            let modal = dialog(ctx, "scan").show(ctx, |ui| {
                ui.set_width(560.0);
                let p = palette(ui);
                ui.heading(tr(i18n::SCAN_FOLDER));
                ui.add_space(8.0);
                if found.is_empty() {
                    ui.label(RichText::new(tr(i18n::NOTHING_FOUND)).color(p.muted));
                }
                ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for (path, chosen) in found.iter_mut() {
                        controls::check(ui, chosen, path.display().to_string());
                    }
                });
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let any = found.iter().any(|f| f.1);
                    if ui
                        .add_enabled(any, theme::primary_button(ui, tr(i18n::ADD)))
                        .clicked()
                    {
                        add = true;
                    }
                    if ui.button(tr(i18n::CANCEL)).clicked() {
                        close = true;
                    }
                });
            });
            if add {
                out.push(HomeOut::Add(
                    found.iter().filter(|f| f.1).map(|f| f.0.clone()).collect(),
                    false,
                ));
            }
            if add || close || modal.should_close() {
                self.found = None;
            }
        }

        if let Some(paths) = &self.removing {
            let mut close = false;
            let modal = dialog(ctx, "remove-repo").show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(tr(i18n::REMOVE_FROM_LIST));
                ui.add_space(6.0);
                if paths.len() > 1 {
                    let count =
                        i18n::count(paths.len(), i18n::REPOSITORY_ONE, i18n::REPOSITORY_MANY);
                    ui.label(RichText::new(count).font(theme::semibold(13.5)));
                    ui.label(tr(i18n::REMOVE_REPOS_BODY));
                } else {
                    ui.label(tr(i18n::REMOVE_FROM_LIST_BODY));
                }
                ui.add_space(4.0);
                ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for path in paths {
                        ui.label(
                            RichText::new(path.display().to_string())
                                .small()
                                .color(palette(ui).muted),
                        );
                    }
                });
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(theme::primary_button(ui, tr(i18n::REMOVE)))
                        .clicked()
                    {
                        out.push(HomeOut::Remove(paths.clone()));
                        close = true;
                    }
                    if ui.button(tr(i18n::CANCEL)).clicked() {
                        close = true;
                    }
                });
            });
            if close || modal.should_close() {
                self.removing = None;
            }
        }
        let _ = Id::NULL;
    }
}

fn repo_id(path: &Path) -> Id {
    Id::unique(("repo-row", path))
}

fn folder_id(name: &str) -> Id {
    Id::unique(("repo-folder", name))
}

/// A folder in the air.
fn paint_folder_card(painter: &egui::Painter, rect: Rect, name: &str, p: &Palette) {
    let line = egui::Stroke::new(1.0, p.line);
    painter.rect(rect, 8.0, p.raised, line, egui::StrokeKind::Inside);
    let y = rect.center().y;
    let icon = Rect::from_center_size(pos2(rect.left() + 73.0, y), vec2(16.0, 16.0));
    icons::paint(painter, icon, &icons::FOLDER, p.accent_ink);
    let width = rect.width() - 110.0;
    let name = painter.layout_job(line_job(name, theme::semibold(13.5), p.ink, width));
    painter.galley(
        pos2(rect.left() + 88.0, y - name.size().y / 2.0),
        name,
        p.ink,
    );
}

/// Branch, changes and ahead/behind of one repository, as cheaply as git can tell.
async fn summary(git: &Git, path: &Path) -> Summary {
    if !path.exists() {
        return Summary {
            missing: true,
            ..Summary::default()
        };
    }
    let call = Call::read([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=normal",
        "--ignore-submodules=dirty",
    ]);
    match git.run(path, call).await {
        Ok(output) if output.success() => {
            let st = status::parse(&output.stdout);
            Summary {
                branch: st.branch.clone(),
                changes: st.entries.len(),
                ahead: st.ahead,
                behind: st.behind,
                missing: false,
            }
        }
        _ => Summary {
            missing: !read::is_repo(path),
            ..Summary::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanning_finds_repositories_without_entering_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for repo in ["a", "group/b", "group/deep/c"] {
            std::fs::create_dir_all(root.join(repo).join(".git")).unwrap();
        }
        std::fs::create_dir_all(root.join("a/nested/.git")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x/.git")).unwrap();
        let mut found = Vec::new();
        scan(root, SCAN_DEPTH, &mut found);
        let names: Vec<String> = found
            .iter()
            .map(|p| {
                p.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, ["a", "group/b", "group/deep/c"]);
    }
}
