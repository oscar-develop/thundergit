//! The repository browser, the first tab: the saved repositories grouped in folders, with
//! their branch and whether they have changes, plus clone, add, scan a folder and create.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Id, Layout, ProgressBar, Rect, RichText, ScrollArea, Sense, TextEdit, Ui,
    pos2, vec2,
};
use thundergit_core::UiError;
use thundergit_core::link::Waker;
use thundergit_core::repos::RepoEntry;
use thundergit_core::secrets::SecretStore;
use thundergit_core::settings::Settings;
use thundergit_git::cli::{Call, OnProgress};
use thundergit_git::ops::{self, CloneOptions};
use thundergit_git::progress::Progress;
use thundergit_git::{Git, read, status};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::i18n::{self, tr};
use crate::integrations::Services;
use crate::remote_repos::{RemoteOut, RemoteRepos};
use crate::system;
use crate::theme::{self, dialog, palette};
use crate::widgets::icons;
use crate::widgets::list::line_job;

/// Summaries are read again after this long.
const SUMMARY_EVERY: Duration = Duration::from_secs(30);
/// Folders deeper than this are not scanned.
const SCAN_DEPTH: usize = 5;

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
    Remove(PathBuf),
    Rename(PathBuf, String),
    SetFolder(PathBuf, String),
    Error(UiError),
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

#[derive(Default)]
pub struct Home {
    pub filter: String,
    selected: Option<PathBuf>,
    pub clone: Option<CloneForm>,
    pub init: Option<InitForm>,
    picking: Option<(Picking, oneshot::Receiver<Option<PathBuf>>)>,
    scanning: Option<oneshot::Receiver<Vec<PathBuf>>>,
    found: Option<Vec<(PathBuf, bool)>>,
    pub summaries: HashMap<PathBuf, Summary>,
    summary_rx: Option<mpsc::UnboundedReceiver<(PathBuf, Summary)>>,
    last_summary: Option<Instant>,
    editing: Option<(PathBuf, String, bool)>,
    removing: Option<PathBuf>,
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
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("source").join("repos").display().to_string()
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
        if let Some((kind, rx)) = &mut self.picking {
            match rx.try_recv() {
                Ok(picked) => {
                    match (kind, picked) {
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
        out
    }

    pub fn pick(
        &mut self,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        start: Option<PathBuf>,
        kind: u8,
    ) {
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
                ui.horizontal(|ui| {
                    if let Some(logo) = logo {
                        ui.image((logo.id(), vec2(34.0, 34.0)));
                    }
                    ui.label(RichText::new(tr(i18n::REPOSITORIES)).size(22.0).strong());
                    ui.add_space(12.0);
                    ui.selectable_value(&mut self.remote_tab, false, tr(i18n::LOCAL_REPOSITORIES));
                    ui.selectable_value(&mut self.remote_tab, true, tr(i18n::REMOTE_REPOSITORIES));
                    ui.add_space(12.0);
                    // The Remote tab has a search of its own, next to the account.
                    if !self.remote_tab {
                        ui.add(
                            TextEdit::singleline(&mut self.filter)
                                .hint_text(tr(i18n::SEARCH_REPOSITORIES))
                                .desired_width(260.0),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr(i18n::CREATE_REPO)).clicked() {
                            self.new_init(None);
                        }
                        if ui
                            .button(tr(i18n::SCAN_FOLDER))
                            .on_hover_text(tr(i18n::SCAN_HELP))
                            .clicked()
                        {
                            self.pick(runtime, waker, None, 1);
                        }
                        if ui.button(tr(i18n::ADD_EXISTING)).clicked() {
                            self.pick(runtime, waker, None, 0);
                        }
                        if ui.add(theme::primary_button(ui, tr(i18n::CLONE))).clicked() {
                            self.new_clone(settings);
                        }
                        if self.scanning.is_some() {
                            ui.spinner();
                        }
                    });
                });
                ui.add_space(12.0);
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
                    ui.vertical_centered(|ui| {
                        ui.add_space(60.0);
                        ui.label(RichText::new(tr(i18n::NO_REPOSITORIES)).size(16.0));
                        ui.label(RichText::new(tr(i18n::NO_REPOSITORIES_HINT)).color(p.muted));
                    });
                    return;
                }
                let needle = self.filter.trim().to_lowercase();
                let mut folders: Vec<&str> = repos.iter().map(|r| r.folder.as_str()).collect();
                folders.sort_unstable();
                folders.dedup();
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for folder in folders {
                            let items: Vec<&RepoEntry> = repos
                                .iter()
                                .filter(|r| r.folder == folder)
                                .filter(|r| {
                                    needle.is_empty()
                                        || r.name.to_lowercase().contains(&needle)
                                        || r.path
                                            .display()
                                            .to_string()
                                            .to_lowercase()
                                            .contains(&needle)
                                })
                                .collect();
                            if items.is_empty() {
                                continue;
                            }
                            if !folder.is_empty() {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    icons::paint(
                                        ui.painter(),
                                        Rect::from_min_size(ui.cursor().min, vec2(16.0, 16.0)),
                                        &icons::FOLDER,
                                        p.muted,
                                    );
                                    ui.add_space(20.0);
                                    ui.label(RichText::new(folder).strong().color(p.muted));
                                });
                            }
                            for entry in items {
                                let is_open = open.contains(&entry.path);
                                let response = self.row(ui, entry, is_open);
                                if response.clicked() {
                                    self.selected = Some(entry.path.clone());
                                }
                                if response.double_clicked() {
                                    out.push(HomeOut::Open(entry.path.clone()));
                                }
                                response.context_menu(|ui| {
                                    if ui.button(tr(i18n::OPEN)).clicked() {
                                        out.push(HomeOut::Open(entry.path.clone()));
                                        ui.close();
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
                                        self.editing =
                                            Some((entry.path.clone(), entry.name.clone(), false));
                                        ui.close();
                                    }
                                    if ui.button(tr(i18n::MOVE_TO_FOLDER)).clicked() {
                                        self.editing =
                                            Some((entry.path.clone(), entry.folder.clone(), true));
                                        ui.close();
                                    }
                                    if ui.button(tr(i18n::REMOVE_FROM_LIST)).clicked() {
                                        self.removing = Some(entry.path.clone());
                                        ui.close();
                                    }
                                });
                            }
                        }
                    });
            });
        self.dialogs(ui.ctx(), settings, git, runtime, waker, &mut out);
        out
    }

    fn row(&self, ui: &mut Ui, entry: &RepoEntry, is_open: bool) -> egui::Response {
        let p = palette(ui);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name));
        let painter = ui.painter();
        let selected = self.selected.as_ref() == Some(&entry.path);
        if selected {
            painter.rect_filled(rect, 8.0, p.selection);
        } else if response.hovered() {
            painter.rect_filled(rect, 8.0, p.raised);
        }
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(22.0, 22.0)),
            &icons::REPO,
            if is_open { p.accent_ink } else { p.muted },
        );
        let summary = self.summaries.get(&entry.path);
        let x = rect.left() + 46.0;
        let width = rect.width() - 300.0;
        let name = painter.layout_job(line_job(
            &entry.name,
            egui::FontId::new(14.5, egui::FontFamily::Proportional),
            p.ink,
            width,
        ));
        painter.galley(pos2(x, rect.top() + 8.0), name, p.ink);
        let path = painter.layout_job(line_job(
            &entry.path.display().to_string(),
            theme::small(),
            p.muted,
            width,
        ));
        painter.galley(pos2(x, rect.top() + 28.0), path, p.muted);
        let mut right = rect.right() - 14.0;
        let y = rect.center().y;
        if let Some(s) = summary {
            if s.missing {
                painter.text(
                    pos2(right, y),
                    Align2::RIGHT_CENTER,
                    tr(i18n::MISSING),
                    theme::small(),
                    p.error,
                );
                return response;
            }
            if s.changes > 0 {
                let text = format!(
                    "● {}",
                    i18n::count(s.changes, i18n::CHANGE_ONE, i18n::CHANGE_MANY)
                );
                let galley = painter.layout_no_wrap(text, theme::small(), p.accent_ink);
                right -= galley.size().x;
                painter.galley(pos2(right, y - galley.size().y / 2.0), galley, p.accent_ink);
                right -= 14.0;
            }
            if s.ahead > 0 || s.behind > 0 {
                let text = format!("↑{} ↓{}", s.ahead, s.behind);
                let galley = painter.layout_no_wrap(text, theme::small(), p.muted);
                right -= galley.size().x;
                painter.galley(pos2(right, y - galley.size().y / 2.0), galley, p.muted);
                right -= 14.0;
            }
            if let Some(branch) = &s.branch {
                let galley = painter.layout_no_wrap(branch.clone(), theme::small(), p.ink);
                let w = galley.size().x + 12.0;
                let badge = Rect::from_min_size(pos2(right - w, y - 10.0), vec2(w, 20.0));
                painter.rect_filled(badge, 5.0, p.raised);
                painter.galley(
                    badge.min + vec2(6.0, 10.0 - galley.size().y / 2.0),
                    galley,
                    p.ink,
                );
                icons::paint(
                    painter,
                    Rect::from_center_size(pos2(badge.left() - 10.0, y), vec2(14.0, 14.0)),
                    &icons::BRANCH,
                    p.muted,
                );
            }
        }
        response
    }

    /// Asks for a repository's name, the one shown in the list and in its tab (also from the
    /// tab's menu, so it works on any screen).
    pub fn rename(&mut self, path: PathBuf, name: String) {
        self.editing = Some((path, name, false));
    }

    /// The dialog to rename a repository or move it to a group. The shell shows it on every
    /// screen, since a tab can open it too.
    pub fn edit_dialog(&mut self, ctx: &egui::Context) -> Option<HomeOut> {
        let (path, value, folder) = self.editing.as_mut()?;
        let mut close = false;
        let mut save = false;
        let title = if *folder {
            tr(i18n::MOVE_TO_FOLDER)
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
                    .hint_text(if *folder { tr(i18n::NO_FOLDER) } else { "" }),
            );
            // Enter is read before asking for the focus again, which would hide that it was lost.
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                save = true;
            }
            response.request_focus();
            if !*folder {
                ui.add_space(4.0);
                ui.label(RichText::new(tr(i18n::RENAME_HINT)).small().weak());
                ui.label(RichText::new(path.display().to_string()).small().weak());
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
        let out = save.then(|| {
            let value = value.trim().to_owned();
            if *folder {
                HomeOut::SetFolder(path.clone(), value)
            } else {
                HomeOut::Rename(path.clone(), value)
            }
        });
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
                    let occupied = dest.exists()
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
                            ui.label(RichText::new(tr(i18n::DEPTH_HELP)).small().color(p.muted));
                        });
                        ui.checkbox(&mut form.recursive, tr(i18n::RECURSIVE_SUBMODULES));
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
                    if ui.small_button(tr(i18n::COPY_ERROR)).clicked() {
                        ui.ctx().copy_text(error.clone());
                    }
                }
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
                        ui.checkbox(chosen, path.display().to_string());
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

        if let Some(path) = &self.removing {
            let mut close = false;
            let modal = dialog(ctx, "remove-repo").show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(tr(i18n::REMOVE_FROM_LIST));
                ui.add_space(6.0);
                ui.label(tr(i18n::REMOVE_FROM_LIST_BODY));
                ui.label(
                    RichText::new(path.display().to_string())
                        .small()
                        .color(palette(ui).muted),
                );
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(theme::primary_button(ui, tr(i18n::REMOVE)))
                        .clicked()
                    {
                        out.push(HomeOut::Remove(path.clone()));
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
