//! File status: the staged and unstaged files (flat or as a tree), the diff of the one
//! selected, and the commit area.

use std::collections::{BTreeSet, HashSet};

use eframe::egui::{
    self, Align, Align2, CursorIcon, Key, Layout, Modifiers, Panel, Rect, RichText, Sense, Stroke,
    TextEdit, Ui, UiBuilder, pos2, vec2,
};
use thundergit_core::link::{RequestId, UiLink};
use thundergit_git::diff::{DiffOptions, DiffTarget};
use thundergit_git::model::ChangeKind;
use thundergit_git::ops::Op;
use thundergit_git::status::{Status, StatusEntry};
use thundergit_git::{RepoCmd, RepoEvt};

use super::diff_view::{DiffView, Mode};
use super::history::paint_kind;
use super::{Action, Data, RepoCx};
use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::controls;
use crate::widgets::icons;
use crate::widgets::list::{ListSpec, ListState, line_job};

const ROW: f32 = 26.0;
/// Git's advice for the first line of a message.
const SUMMARY_LIMIT: usize = 72;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Staged,
    Unstaged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Folder {
        path: String,
        name: String,
        depth: usize,
    },
    File {
        entry: usize,
        depth: usize,
    },
}

pub struct FileStatus {
    /// Names of the user's actions, for the menu of a file.
    actions: Vec<String>,
    pub selected: Option<(Side, String)>,
    staged_list: ListState,
    unstaged_list: ListState,
    staged_rows: Vec<Row>,
    unstaged_rows: Vec<Row>,
    /// The last status read from git.
    raw: Vec<StatusEntry>,
    /// Staging sent and not finished yet, already applied to `entries`.
    pending: Vec<(RequestId, Op)>,
    /// Lines staged or discarded and not finished yet: the diff on screen is the one before.
    patches: Vec<RequestId>,
    /// The commit under way, with its message.
    committing: Option<(RequestId, String)>,
    /// The message of the last commit that ended.
    committed: Option<String>,
    /// The files chosen with Ctrl and Shift, besides the one open.
    marked: BTreeSet<(Side, String)>,
    /// What is shown: `raw` with `pending` applied.
    entries: Vec<StatusEntry>,
    /// Changes with each new status, to rebuild the rows.
    generation: u64,
    built: Option<(u64, bool)>,
    collapsed: BTreeSet<String>,
    pub diff: DiffView,
    pub message: String,
    pub amend: bool,
    amend_req: Option<RequestId>,
    pub sign: bool,
    pub author: String,
    pub focus_message: bool,
    pub copy: Option<String>,
}

impl Default for FileStatus {
    fn default() -> Self {
        Self {
            actions: Vec::new(),
            selected: None,
            staged_list: ListState::default(),
            unstaged_list: ListState::default(),
            staged_rows: Vec::new(),
            unstaged_rows: Vec::new(),
            raw: Vec::new(),
            pending: Vec::new(),
            patches: Vec::new(),
            committing: None,
            committed: None,
            marked: BTreeSet::new(),
            entries: Vec::new(),
            generation: 0,
            built: None,
            collapsed: BTreeSet::new(),
            diff: DiffView::new("status"),
            message: String::new(),
            amend: false,
            amend_req: None,
            sign: false,
            author: String::new(),
            focus_message: false,
            copy: None,
        }
    }
}

fn staged_kind(e: &StatusEntry) -> Option<ChangeKind> {
    if e.is_conflict() { None } else { e.staged }
}

fn unstaged_kind(e: &StatusEntry) -> Option<ChangeKind> {
    if e.is_conflict() {
        Some(ChangeKind::Conflicted)
    } else {
        e.unstaged
    }
}

fn kind_in(side: Side, e: &StatusEntry) -> Option<ChangeKind> {
    match side {
        Side::Staged => staged_kind(e),
        Side::Unstaged => unstaged_kind(e),
    }
}

/// The file as it is in one of the lists. A path can have two entries: staged as deleted and,
/// apart, on disk as a new file.
fn find(entries: &[StatusEntry], side: Side, path: &str) -> Option<StatusEntry> {
    entries
        .iter()
        .find(|e| e.path == path && kind_in(side, e).is_some())
        .cloned()
}

impl FileStatus {
    /// A new status arrived: the lists are rebuilt and the open diff is read again.
    pub fn update(&mut self, status: &Status, link: &UiLink<RepoCmd, RepoEvt>) {
        // Even with the same files, the open one may have other changes now.
        self.raw = status.entries.clone();
        self.recompute(link, true);
    }

    /// Staging or unstaging was sent: the files move at once, before git answers, and the
    /// status that comes after it confirms (or corrects) it.
    pub fn expect(&mut self, id: RequestId, op: &Op, link: &UiLink<RepoCmd, RepoEvt>) {
        match op {
            Op::Stage(_) | Op::Unstage(_) | Op::StageAll | Op::UnstageAll => {
                self.pending.push((id, op.clone()));
                self.recompute(link, false);
            }
            Op::ApplyPatch { .. } | Op::Discard { .. } => self.patches.push(id),
            Op::Commit { message, .. } => self.committing = Some((id, message.clone())),
            _ => {}
        }
    }

    /// Whether git has still to stage or unstage the file: its diff can't be read from the index.
    fn on_its_way(&self, path: &str) -> bool {
        self.pending.iter().any(|(_, op)| match op {
            Op::Stage(paths) | Op::Unstage(paths) => paths.iter().any(|p| p == path),
            _ => true,
        })
    }

    /// An operation ended; its status has already arrived.
    pub fn op_finished(&mut self, id: RequestId, link: &UiLink<RepoCmd, RepoEvt>) {
        let before = self.pending.len();
        self.pending.retain(|(p, _)| *p != id);
        if self.pending.len() != before {
            self.recompute(link, false);
        }
        if self.patches.contains(&id) {
            self.patches.retain(|p| *p != id);
            self.diff.stale |= self.diff.reading();
        }
        if self.committing.as_ref().is_some_and(|(c, _)| *c == id) {
            self.committed = self.committing.take().map(|(_, message)| message);
        }
    }

    /// The entries shown: the last status with the operations still on their way applied.
    /// `fresh`: a new status from git, after which the open diff is read again even if the entry
    /// looks the same (its content may have changed).
    fn recompute(&mut self, link: &UiLink<RepoCmd, RepoEvt>, fresh: bool) {
        let mut entries = self.raw.clone();
        for (_, op) in &self.pending {
            predict(&mut entries, op);
        }
        if entries != self.entries || self.built.is_none() {
            self.entries = entries;
            self.generation += 1;
            let entries = &self.entries;
            self.marked
                .retain(|(side, path)| find(entries, *side, path).is_some());
        }
        self.follow(link, fresh);
    }

    /// Keeps the open file and its diff up to date with the lists: if it went to the other list
    /// it is followed there, and its diff is read again whenever it can be another one.
    fn follow(&mut self, link: &UiLink<RepoCmd, RepoEvt>, fresh: bool) {
        let Some((side, path)) = self.selected.clone() else {
            return;
        };
        let other = match side {
            Side::Staged => Side::Unstaged,
            Side::Unstaged => Side::Staged,
        };
        let found = [side, other]
            .into_iter()
            .find_map(|s| find(&self.entries, s, &path).map(|e| (s, e)));
        let Some((side, entry)) = found else {
            self.selected = None;
            self.diff.clear();
            return;
        };
        let target = self.target(side, &entry);
        self.selected = Some((side, path));
        if self.diff.target.as_ref() != Some(&target) {
            self.diff.retarget(link, target);
        } else if fresh {
            self.diff.reload(link);
        }
    }

    /// What the file is compared with in each list.
    fn target(&self, side: Side, entry: &StatusEntry) -> DiffTarget {
        let path = entry.path.clone();
        if self.on_its_way(&path) && !entry.is_conflict() {
            // The index is not as it is shown yet, but what it will have is known: everything on
            // disk (or nothing), against the last commit.
            return match kind_in(side, entry) {
                Some(ChangeKind::Added | ChangeKind::Untracked) => DiffTarget::Unstaged {
                    path,
                    untracked: true,
                },
                _ => DiffTarget::Head {
                    path,
                    old_path: entry.old_path.clone(),
                },
            };
        }
        match side {
            Side::Staged => DiffTarget::Staged { path },
            Side::Unstaged => DiffTarget::Unstaged {
                path,
                untracked: entry.is_untracked(),
            },
        }
    }

    /// An operation went well; after a commit the message is cleared.
    pub fn op_succeeded(&mut self, name: &str) {
        if name == "commit" {
            // A message written for the next one while this was under way stays.
            let done = self.committed.take();
            if done.is_none_or(|m| m == self.message) {
                self.message.clear();
            }
            self.amend = false;
            self.author.clear();
        }
    }

    pub fn event(
        &mut self,
        id: RequestId,
        event: &mut Option<RepoEvt>,
        runtime: &tokio::runtime::Handle,
        waker: &thundergit_core::link::Waker,
        link: &UiLink<RepoCmd, RepoEvt>,
    ) -> bool {
        match event.take() {
            Some(RepoEvt::Details(details)) if Some(id) == self.amend_req => {
                self.amend_req = None;
                if self.amend && self.message.trim().is_empty() {
                    self.message = details.message;
                }
                true
            }
            other => {
                *event = other;
                self.diff.event(id, event, runtime, waker, link)
            }
        }
    }

    fn rebuild(&mut self, tree: bool) {
        if self.built == Some((self.generation, tree)) {
            return;
        }
        self.built = Some((self.generation, tree));
        let staged: Vec<usize> = (0..self.entries.len())
            .filter(|i| staged_kind(&self.entries[*i]).is_some())
            .collect();
        let unstaged: Vec<usize> = (0..self.entries.len())
            .filter(|i| unstaged_kind(&self.entries[*i]).is_some())
            .collect();
        self.staged_rows = rows(&self.entries, &staged, tree, &self.collapsed, "s:");
        self.unstaged_rows = rows(&self.entries, &unstaged, tree, &self.collapsed, "u:");
    }

    #[cfg(test)]
    pub fn open_changed(&mut self, path: &str, link: &UiLink<RepoCmd, RepoEvt>) {
        self.open_in(Side::Unstaged, path, link);
    }

    #[cfg(test)]
    pub fn open_in(&mut self, side: Side, path: &str, link: &UiLink<RepoCmd, RepoEvt>) {
        let entry = find(&self.entries, side, path).unwrap();
        self.open(side, &entry, link, DiffOptions::default());
    }

    /// The paths of a list, as shown.
    #[cfg(test)]
    pub fn shown(&self, side: Side) -> Vec<String> {
        let here = self.entries.iter().filter(|e| kind_in(side, e).is_some());
        here.map(|e| e.path.clone()).collect()
    }

    fn open(
        &mut self,
        side: Side,
        entry: &StatusEntry,
        link: &UiLink<RepoCmd, RepoEvt>,
        options: DiffOptions,
    ) {
        self.selected = Some((side, entry.path.clone()));
        let target = self.target(side, entry);
        self.diff.open(link, target, options);
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        cx: &mut RepoCx<'_>,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        if let Some(text) = self.copy.take() {
            ui.ctx().copy_text(text);
        }
        self.rebuild(cx.settings.file_tree);
        self.actions = cx
            .settings
            .custom_actions
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let p = palette(ui);
        Panel::bottom("commit-area")
            .resizable(true)
            .default_size(170.0)
            .size_range(130.0..=420.0)
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ui, |ui| self.commit_area(ui, data, cx, link, acts));

        let width = ui.available_width();
        let options = DiffOptions {
            context: cx.settings.diff_context,
            ignore_whitespace: cx.settings.ignore_whitespace,
        };
        Panel::left("status-lists")
            .resizable(true)
            .default_size((width * 0.38).clamp(260.0, 560.0))
            .size_range(220.0..=(width - 240.0).max(220.0))
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| {
                controls::view_bar(ui, |ui| {
                    ui.label(RichText::new(tr(i18n::FILES)).font(theme::semibold(13.5)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        controls::segmented(
                            ui,
                            "file-tree",
                            &mut cx.settings.file_tree,
                            &[(false, tr(i18n::FLAT_LIST)), (true, tr(i18n::TREE_VIEW))],
                        );
                    });
                });
                // Staged above, unstaged below, and a bar between them that stays where the user
                // leaves it, whatever either list holds: both get exact heights, so neither can
                // push the bar (a panel grows with what is drawn in it).
                const BAR: f32 = 7.0;
                const MIN: f32 = 70.0;
                let full = ui.available_rect_before_wrap();
                let saved = cx.settings.staged_height;
                let wanted = if saved > 0.0 {
                    saved
                } else {
                    full.height() * 0.42
                };
                let top_h = wanted.clamp(MIN, (full.height() - BAR - MIN).max(MIN));
                let top = Rect::from_min_size(full.min, vec2(full.width(), top_h));
                let bar =
                    Rect::from_min_size(pos2(full.left(), top.bottom()), vec2(full.width(), BAR));
                let bottom = Rect::from_min_max(pos2(full.left(), bar.bottom()), full.max);
                ui.scope_builder(
                    UiBuilder::new().id_salt("staged-files").max_rect(top),
                    |ui| {
                        ui.set_clip_rect(top.intersect(ui.clip_rect()));
                        self.list(ui, Side::Staged, data, link, options, acts);
                    },
                );
                let handle = ui.interact(bar, ui.scope_id().with("staged-bar"), Sense::drag());
                let active = handle.hovered() || handle.dragged();
                if active {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
                ui.painter().hline(
                    bar.x_range(),
                    bar.center().y,
                    Stroke::new(
                        if active { 2.0 } else { 1.0 },
                        if active { p.accent } else { p.line },
                    ),
                );
                // Where the user leaves the bar is kept for the next time.
                if handle.dragged() {
                    let moved = (top_h + handle.drag_delta().y)
                        .clamp(MIN, (full.height() - BAR - MIN).max(MIN))
                        .round();
                    cx.settings.staged_height = moved;
                }
                ui.scope_builder(
                    UiBuilder::new().id_salt("unstaged-files").max_rect(bottom),
                    |ui| {
                        ui.set_clip_rect(bottom.intersect(ui.clip_rect()));
                        self.list(ui, Side::Unstaged, data, link, options, acts);
                    },
                );
                ui.allocate_rect(full, Sense::hover());
            });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if let Some((Side::Unstaged, path)) = &self.selected
                && self
                    .entries
                    .iter()
                    .any(|e| &e.path == path && e.is_conflict())
            {
                let path = path.clone();
                conflict_hint(ui, &path, acts);
                return;
            }
            let mode = match &self.selected {
                Some((_, path)) if self.on_its_way(path) => Mode::ReadOnly,
                Some((Side::Staged, _)) => Mode::Staged,
                Some((Side::Unstaged, _)) => Mode::Unstaged,
                None => Mode::ReadOnly,
            };
            if self.selected.is_none() {
                self.diff.clear();
            }
            let before = acts.len();
            self.diff.ui(ui, mode, cx.settings, link, acts);
            // These lines are from before the last operation: git wouldn't find them where they
            // say. The new ones come at once.
            if self.diff.stale || !self.patches.is_empty() {
                let old = |act: &Action| {
                    matches!(
                        act,
                        Action::Run(Op::ApplyPatch { .. })
                            | Action::Ask {
                                op: Op::ApplyPatch { .. },
                                ..
                            }
                    )
                };
                let kept: Vec<Action> = acts.drain(before..).filter(|a| !old(a)).collect();
                acts.extend(kept);
            }
        });
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn list(
        &mut self,
        ui: &mut Ui,
        side: Side,
        data: &Data<'_>,
        link: &UiLink<RepoCmd, RepoEvt>,
        options: DiffOptions,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        let rows = match side {
            Side::Staged => self.staged_rows.clone(),
            Side::Unstaged => self.unstaged_rows.clone(),
        };
        let files = rows
            .iter()
            .filter(|r| matches!(r, Row::File { .. }))
            .count();
        // Header: the title, how many, and everything at once.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let (title, button, op) = match side {
                Side::Staged => (i18n::STAGED_FILES, i18n::UNSTAGE_ALL, Op::UnstageAll),
                Side::Unstaged => (i18n::UNSTAGED_FILES, i18n::STAGE_ALL, Op::StageAll),
            };
            ui.label(RichText::new(tr(title)).font(theme::semibold(13.0)));
            ui.label(RichText::new(i18n::number(files)).small().color(p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if ui
                    .add_enabled(files > 0, controls::small_button(tr(button)))
                    .clicked()
                {
                    // The files in conflict stay as they are: staging one says it is resolved.
                    let op = if self.entries.iter().any(StatusEntry::is_conflict) {
                        let here =
                            |e: &&StatusEntry| !e.is_conflict() && kind_in(side, e).is_some();
                        let files: Vec<StatusEntry> =
                            self.entries.iter().filter(here).cloned().collect();
                        stage_files(side, &files)
                    } else {
                        Some(op)
                    };
                    acts.extend(op.map(Action::Run));
                }
            });
        });
        let entries = &self.entries;
        let selected_path = match &self.selected {
            Some((s, path)) if *s == side => Some(path.clone()),
            _ => None,
        };
        let list = match side {
            Side::Staged => &mut self.staged_list,
            Side::Unstaged => &mut self.unstaged_list,
        };
        // The list's selection follows the file open in the diff, and the files chosen with
        // Ctrl and Shift.
        list.multi = true;
        list.selected = selected_path.as_ref().and_then(|path| {
            rows.iter().position(|r| match r {
                Row::File { entry, .. } => entries[*entry].path == *path,
                Row::Folder { .. } => false,
            })
        });
        let marked = &self.marked;
        list.marked = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| match r {
                Row::File { entry, .. } => marked.contains(&(side, entries[*entry].path.clone())),
                Row::Folder { .. } => false,
            })
            .map(|(i, _)| i)
            .collect();
        let marked_before = list.marked.clone();
        if rows.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(14.0);
                let text = match side {
                    Side::Staged => tr(i18n::NOTHING_STAGED),
                    Side::Unstaged => tr(i18n::WORKING_TREE_CLEAN),
                };
                ui.label(RichText::new(text).small().color(p.muted));
            });
            return;
        }
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let spec = ListSpec::fill(ui, ROW, rows.len());
        let collapsed = &self.collapsed;
        let prefix = if side == Side::Staged { "s:" } else { "u:" };
        let out = list.show(
            ui,
            ui.scope_id().with(("status-list", side == Side::Staged)),
            &spec,
            |painter, viewport, row| {
                let r = viewport.row_rect(row);
                let y = r.center().y;
                match &rows[row] {
                    Row::Folder { path, name, depth } => {
                        let x = r.left() + 12.0 + *depth as f32 * 14.0;
                        let icon = if collapsed.contains(&format!("{prefix}{path}")) {
                            &icons::CHEVRON_RIGHT
                        } else {
                            &icons::CHEVRON_DOWN
                        };
                        icons::paint(
                            painter,
                            Rect::from_center_size(pos2(x + 6.0, y), vec2(12.0, 12.0)),
                            icon,
                            p.muted,
                        );
                        icons::paint(
                            painter,
                            Rect::from_center_size(pos2(x + 22.0, y), vec2(14.0, 14.0)),
                            &icons::FOLDER,
                            p.muted,
                        );
                        painter.text(
                            pos2(x + 34.0, y),
                            Align2::LEFT_CENTER,
                            name,
                            theme::body(),
                            p.muted,
                        );
                    }
                    Row::File { entry, depth } => {
                        let e = &entries[*entry];
                        let x = r.left() + 12.0 + *depth as f32 * 14.0;
                        let hovered = pointer.is_some_and(|at| r.contains(at) && at.x < x + 18.0);
                        controls::paint_check(
                            painter,
                            Rect::from_center_size(pos2(x + 8.0, y), vec2(15.0, 15.0)),
                            if side == Side::Staged { 1.0 } else { 0.0 },
                            hovered,
                            p,
                        );
                        let kind = match side {
                            Side::Staged => staged_kind(e),
                            Side::Unstaged => unstaged_kind(e),
                        };
                        if let Some(kind) = kind {
                            paint_kind(painter, pos2(x + 28.0, y), kind, p);
                        }
                        let name =
                            if *depth > 0 || rows.iter().any(|r| matches!(r, Row::Folder { .. })) {
                                e.path.rsplit('/').next().unwrap_or(&e.path).to_owned()
                            } else {
                                match &e.old_path {
                                    Some(old) => format!("{old} → {}", e.path),
                                    None => e.path.clone(),
                                }
                            };
                        let galley = painter.layout_job(line_job(
                            &name,
                            theme::body(),
                            p.ink,
                            r.right() - x - 46.0,
                        ));
                        painter.galley(pos2(x + 42.0, y - galley.size().y / 2.0), galley, p.ink);
                    }
                }
            },
        );

        // The files chosen now, as paths. A click on the box of a file already chosen acts on all
        // of them and keeps them chosen.
        let entry_of = |row: &usize| match rows.get(*row) {
            Some(Row::File { entry, .. }) => Some(entries[*entry].clone()),
            _ => None,
        };
        let mut chosen_rows = match side {
            Side::Staged => self.staged_list.marked.clone(),
            Side::Unstaged => self.unstaged_list.marked.clone(),
        };
        let mut open = None;
        if let Some((row, pos)) = out.clicked {
            match &rows[row] {
                Row::Folder { path, .. } => {
                    let key = format!("{prefix}{path}");
                    if !self.collapsed.remove(&key) {
                        self.collapsed.insert(key);
                    }
                    self.built = None;
                }
                Row::File { entry, depth } => {
                    let e = entries[*entry].clone();
                    let check_x = out.viewport.rect.left() + 12.0 + *depth as f32 * 14.0 + 18.0;
                    if pos.x < check_x && out.response.clicked() {
                        let files: Vec<StatusEntry> =
                            if marked_before.len() > 1 && marked_before.contains(&row) {
                                chosen_rows = marked_before.clone();
                                marked_before.iter().filter_map(entry_of).collect()
                            } else {
                                vec![e.clone()]
                            };
                        match stage_files(side, &files) {
                            Some(op) => acts.push(Action::Run(op)),
                            // In conflict: how to resolve it is shown instead.
                            None => open = Some(e),
                        }
                    } else {
                        open = Some(e);
                    }
                }
            }
        }
        let chosen: Vec<StatusEntry> = chosen_rows.iter().filter_map(entry_of).collect();
        if out.clicked.is_some() || chosen_rows != marked_before {
            // Choosing in one list forgets what was chosen in the other.
            self.marked.clear();
            self.marked
                .extend(chosen.iter().map(|e| (side, e.path.clone())));
        }
        if let Some(row) = out.opened
            && let Some(Row::File { entry, .. }) = rows.get(row)
        {
            let e = entries[*entry].clone();
            let kind = match side {
                Side::Staged => e.staged,
                Side::Unstaged => e.unstaged,
            };
            if e.is_conflict() {
                acts.push(Action::Conflict(e.path));
            } else if out.double && kind != Some(ChangeKind::Deleted) {
                // A double click opens the file; Enter (and Space) stage it.
                acts.push(Action::OpenFile(e.path));
            } else {
                acts.extend(stage_files(side, &[e]).map(Action::Run));
            }
        }
        // Keyboard moves open the file under the selection.
        if open.is_none()
            && let Some(row) = list_selected(match side {
                Side::Staged => &self.staged_list,
                Side::Unstaged => &self.unstaged_list,
            })
            && let Some(Row::File { entry, .. }) = rows.get(row)
            && selected_path.as_deref() != Some(self.entries[*entry].path.as_str())
        {
            open = Some(self.entries[*entry].clone());
        }
        // Space stages or unstages the files chosen, or the one open.
        let targets: Vec<StatusEntry> = if chosen.len() > 1 {
            chosen.clone()
        } else {
            let open = selected_path.as_deref();
            open.and_then(|path| find(&self.entries, side, path))
                .into_iter()
                .collect()
        };
        if out.response.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space))
        {
            acts.extend(stage_files(side, &targets).map(Action::Run));
        }
        if let Some(e) = &open {
            self.open(side, e, link, options);
        }
        let menu_entry = self
            .selected
            .as_ref()
            .filter(|(s, _)| *s == side)
            .and_then(|(_, path)| find(&self.entries, side, path));
        let several = if chosen.len() > 1 { chosen } else { Vec::new() };
        controls::context_menu(&out.response, |ui| {
            if !several.is_empty() {
                files_menu(ui, side, &several, acts);
            } else if let Some(e) = &menu_entry {
                file_menu(ui, side, e, data, acts);
                if !self.actions.is_empty() {
                    ui.separator();
                    for (index, name) in self.actions.iter().enumerate() {
                        if ui.button(name).clicked() {
                            acts.push(Action::Custom {
                                index,
                                sha: None,
                                file: Some(e.path.clone()),
                            });
                            ui.close();
                        }
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn commit_area(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        cx: &mut RepoCx<'_>,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        let staged = self
            .entries
            .iter()
            .filter(|e| staged_kind(e).is_some())
            .count();
        let conflicts = self.entries.iter().filter(|e| e.is_conflict()).count();
        ui.horizontal(|ui| {
            // The identity of this repository (its own, or the global one).
            let (name, email) = match data.info.filter(|i| !i.user_name.is_empty()) {
                Some(info) => (info.user_name.clone(), info.user_email.clone()),
                None => cx.tools.map_or((String::new(), String::new()), |t| {
                    (t.user_name.clone(), t.user_email.clone())
                }),
            };
            ui.label(RichText::new(tr(i18n::AUTHOR)).small().color(p.muted));
            let default = if name.is_empty() {
                tr(i18n::NO_IDENTITY).to_owned()
            } else {
                format!("{name} <{email}>")
            };
            ui.add(
                TextEdit::singleline(&mut self.author)
                    .hint_text(default)
                    .desired_width(300.0)
                    .font(theme::small()),
            )
            .on_hover_text(tr(i18n::AUTHOR_HELP));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let first = self.message.lines().next().unwrap_or("").chars().count();
                let color = if first > SUMMARY_LIMIT {
                    p.error
                } else {
                    p.muted
                };
                ui.label(
                    RichText::new(format!("{first}/{SUMMARY_LIMIT}"))
                        .small()
                        .color(color),
                )
                .on_hover_text(tr(i18n::SUMMARY_HELP));
                controls::menu_button(ui, tr(i18n::RECENT_MESSAGES), |ui| {
                    if cx.messages.is_empty() {
                        ui.label(RichText::new(tr(i18n::NO_RECENT_MESSAGES)).color(p.muted));
                    }
                    for message in cx.messages {
                        let first = message.lines().next().unwrap_or("");
                        if ui.button(first).clicked() {
                            self.message = message.clone();
                            ui.close();
                        }
                    }
                });
            });
        });
        let available = ui.available_height() - 34.0;
        let editor = ui.add_sized(
            vec2(ui.available_width(), available.max(40.0)),
            TextEdit::multiline(&mut self.message)
                .hint_text(tr(i18n::COMMIT_MESSAGE))
                .font(theme::mono())
                .id_salt("commit-message"),
        );
        if self.focus_message {
            editor.request_focus();
            self.focus_message = false;
        }
        let ctrl_enter =
            editor.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        ui.horizontal(|ui| {
            let before = self.amend;
            controls::check(ui, &mut self.amend, tr(i18n::AMEND))
                .on_hover_text(tr(i18n::AMEND_HELP));
            if self.amend
                && !before
                && self.message.trim().is_empty()
                && let Some(head) = data.info.and_then(|i| i.head.id)
            {
                self.amend_req = Some(link.send(RepoCmd::Details(head)));
            }
            if !data.refs.remotes.is_empty() {
                let push_target = data
                    .info
                    .and_then(|i| i.upstream.clone())
                    .or_else(|| data.refs.remotes.first().map(|r| r.name.clone()))
                    .unwrap_or_default();
                controls::toggle(
                    ui,
                    &mut cx.settings.push_after_commit,
                    tr(i18n::PUSH_IMMEDIATELY),
                )
                .on_hover_text(format!("git push → {push_target}"));
            }
            controls::check(ui, &mut self.sign, tr(i18n::SIGN_COMMIT))
                .on_hover_text(tr(i18n::SIGN_HELP));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // One at a time: a second click would commit again (or fail, with nothing left).
                let ready = !self.message.trim().is_empty()
                    && (staged > 0 || self.amend)
                    && conflicts == 0
                    && self.committing.is_none();
                let button = ui
                    .add_enabled_ui(ready, |ui| {
                        controls::icon_text_button(ui, &icons::CHECK, tr(i18n::COMMIT), true)
                    })
                    .inner
                    .on_hover_text("Ctrl+Enter");
                if !ready {
                    let why = if conflicts > 0 {
                        tr(i18n::RESOLVE_FIRST)
                    } else if staged == 0 && !self.amend {
                        tr(i18n::STAGE_TO_COMMIT)
                    } else {
                        ""
                    };
                    if !why.is_empty() {
                        ui.label(RichText::new(why).small().color(p.muted));
                    }
                }
                if ready && (button.clicked() || ctrl_enter) {
                    let author = self.author.trim();
                    acts.push(Action::Run(Op::Commit {
                        message: self.message.clone(),
                        amend: self.amend,
                        sign: self.sign,
                        author: (!author.is_empty()).then(|| author.to_owned()),
                    }));
                }
            });
        });
    }
}

fn list_selected(list: &ListState) -> Option<usize> {
    list.selected
}

/// Sends the files to the other list. The ones in conflict are left out: staging one says that it
/// is resolved, and that is asked for by its name. `None` if there is nothing left to do.
fn stage_files(side: Side, files: &[StatusEntry]) -> Option<Op> {
    let mut paths = Vec::new();
    for e in files.iter().filter(|e| !e.is_conflict()) {
        paths.push(e.path.clone());
        // A renamed file is two changes in the index: the new name and the old one, deleted.
        if side == Side::Staged
            && e.staged == Some(ChangeKind::Renamed)
            && let Some(old) = &e.old_path
        {
            paths.push(old.clone());
        }
    }
    if paths.is_empty() {
        return None;
    }
    Some(match side {
        Side::Staged => Op::Unstage(paths),
        Side::Unstaged => Op::Stage(paths),
    })
}

/// The menu of several files chosen at once.
fn files_menu(ui: &mut Ui, side: Side, entries: &[StatusEntry], acts: &mut Vec<Action>) {
    let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    let count = paths.len();
    match side {
        Side::Staged => {
            if ui
                .button(format!("{} ({count})", tr(i18n::UNSTAGE)))
                .clicked()
            {
                acts.extend(stage_files(side, entries).map(Action::Run));
                ui.close();
            }
        }
        Side::Unstaged => {
            let movable: Vec<String> = entries
                .iter()
                .filter(|e| !e.is_conflict())
                .map(|e| e.path.clone())
                .collect();
            if !movable.is_empty()
                && ui
                    .button(format!("{} ({})", tr(i18n::STAGE), movable.len()))
                    .clicked()
            {
                acts.push(Action::Run(Op::Stage(movable.clone())));
                ui.close();
            }
            if !movable.is_empty()
                && ui
                    .button(format!("{} ({})", tr(i18n::DISCARD), movable.len()))
                    .clicked()
            {
                let (untracked, tracked): (Vec<&StatusEntry>, Vec<&StatusEntry>) = entries
                    .iter()
                    .filter(|e| !e.is_conflict())
                    .partition(|e| e.is_untracked());
                let body = if untracked.is_empty() {
                    tr(i18n::DISCARD_FILE_BODY)
                } else {
                    tr(i18n::DISCARD_UNTRACKED_BODY)
                };
                acts.push(Action::Ask {
                    title: tr(i18n::DISCARD).to_owned(),
                    body: format!("{body}\n\n{}", short_list(&movable)),
                    button: tr(i18n::DISCARD).to_owned(),
                    op: Op::Discard {
                        tracked: tracked.iter().map(|e| e.path.clone()).collect(),
                        untracked: untracked.iter().map(|e| e.path.clone()).collect(),
                    },
                    twice: false,
                });
                ui.close();
            }
        }
    }
    ui.separator();
    if ui.button(tr(i18n::COPY_PATH)).clicked() {
        acts.push(Action::Copy(paths.join("\n")));
        ui.close();
    }
}

/// Up to 12 paths, one per line, and how many more.
fn short_list(paths: &[String]) -> String {
    let mut text = paths
        .iter()
        .take(12)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if paths.len() > 12 {
        text.push_str(&format!("\n… (+{})", paths.len() - 12));
    }
    text
}

/// What staging or unstaging will most likely leave, to show it before git answers.
fn predict(entries: &mut Vec<StatusEntry>, op: &Op) {
    let (paths, stage): (Option<&[String]>, bool) = match op {
        Op::Stage(paths) => (Some(paths), true),
        Op::Unstage(paths) => (Some(paths), false),
        Op::StageAll => (None, true),
        Op::UnstageAll => (None, false),
        _ => return,
    };
    let paths: Option<HashSet<&String>> = paths.map(|p| p.iter().collect());
    let mut deleted = Vec::new();
    for e in entries.iter_mut() {
        if e.is_conflict() || paths.as_ref().is_some_and(|p| !p.contains(&e.path)) {
            continue;
        }
        if stage {
            if let Some(kind) = e.unstaged.take() {
                e.staged = match (e.staged, kind) {
                    (_, ChangeKind::Untracked) => Some(ChangeKind::Added),
                    // Added and then deleted from disk: nothing is left of it.
                    (Some(ChangeKind::Added), ChangeKind::Deleted) => None,
                    (Some(staged), ChangeKind::Modified) => Some(staged),
                    (_, kind) => Some(kind),
                };
            }
        } else if let Some(kind) = e.staged.take() {
            e.unstaged = match (kind, e.unstaged) {
                (ChangeKind::Added, Some(ChangeKind::Deleted)) => None,
                (ChangeKind::Added | ChangeKind::Copied, _) => Some(ChangeKind::Untracked),
                (ChangeKind::Renamed, _) => {
                    // The new name is a new file again, and the old one is missing.
                    deleted.extend(e.old_path.take().map(|path| StatusEntry {
                        path,
                        old_path: None,
                        staged: None,
                        unstaged: Some(ChangeKind::Deleted),
                        conflict: None,
                        submodule: false,
                    }));
                    Some(ChangeKind::Untracked)
                }
                (_, Some(unstaged)) => Some(unstaged),
                (kind, None) => Some(kind),
            };
        }
    }
    entries.append(&mut deleted);
    // Deleted in the index and new on disk were two entries: in the same list they are one file.
    for side in [Side::Staged, Side::Unstaged] {
        let mut seen = HashSet::new();
        let twice: Vec<String> = entries
            .iter()
            .filter(|e| kind_in(side, e).is_some() && !seen.insert(&e.path))
            .map(|e| e.path.clone())
            .collect();
        for path in twice {
            entries.retain(|e| e.path != path || kind_in(side, e) != Some(ChangeKind::Deleted));
            if let Some(e) = entries.iter_mut().find(|e| e.path == path) {
                match side {
                    Side::Staged => e.staged = Some(ChangeKind::Modified),
                    Side::Unstaged => e.unstaged = Some(ChangeKind::Modified),
                }
            }
        }
    }
    entries.retain(|e| e.staged.is_some() || e.unstaged.is_some() || e.is_conflict());
}

/// The rows of a list: files in order, or a tree with the folders that contain them.
fn rows(
    entries: &[StatusEntry],
    indices: &[usize],
    tree: bool,
    collapsed: &BTreeSet<String>,
    prefix: &str,
) -> Vec<Row> {
    let mut sorted: Vec<usize> = indices.to_vec();
    sorted.sort_by(|a, b| entries[*a].path.cmp(&entries[*b].path));
    if !tree {
        return sorted
            .into_iter()
            .map(|entry| Row::File { entry, depth: 0 })
            .collect();
    }
    let mut out = Vec::new();
    let mut open: Vec<String> = Vec::new();
    for entry in sorted {
        let path = &entries[entry].path;
        let parts: Vec<&str> = path.split('/').collect();
        let folders = &parts[..parts.len().saturating_sub(1)];
        // Close the folders that this file is not in.
        let common = open
            .iter()
            .zip(folders.iter())
            .take_while(|(a, b)| a.as_str() == **b)
            .count();
        open.truncate(common);
        let mut hidden = (0..common)
            .any(|d| collapsed.contains(&format!("{prefix}{}", folders[..=d].join("/"))));
        for (depth, name) in folders.iter().enumerate().skip(common) {
            let folder = folders[..=depth].join("/");
            if !hidden {
                out.push(Row::Folder {
                    path: folder.clone(),
                    name: (*name).to_owned(),
                    depth,
                });
            }
            hidden |= collapsed.contains(&format!("{prefix}{folder}"));
            open.push((*name).to_owned());
        }
        if !hidden {
            out.push(Row::File {
                entry,
                depth: folders.len(),
            });
        }
    }
    out
}

fn conflict_hint(ui: &mut Ui, path: &str, acts: &mut Vec<Action>) {
    let p = palette(ui);
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.25);
        ui.label(RichText::new(path).strong());
        ui.add_space(4.0);
        ui.label(RichText::new(tr(i18n::FILE_IN_CONFLICT)).color(p.error));
        ui.add_space(10.0);
        if ui
            .add(theme::primary_button(ui, tr(i18n::OPEN_CONFLICT_EDITOR)))
            .clicked()
        {
            acts.push(Action::Conflict(path.to_owned()));
        }
        ui.horizontal(|ui| {
            ui.add_space((ui.available_width() - 420.0).max(0.0) / 2.0);
            if ui.button(tr(i18n::RESOLVE_OURS)).clicked() {
                acts.push(Action::Run(Op::ResolveOurs(vec![path.to_owned()])));
            }
            if ui.button(tr(i18n::RESOLVE_THEIRS)).clicked() {
                acts.push(Action::Run(Op::ResolveTheirs(vec![path.to_owned()])));
            }
            if ui.button(tr(i18n::MERGE_TOOL)).clicked() {
                acts.push(Action::Run(Op::MergeTool {
                    path: path.to_owned(),
                    tool: None,
                }));
            }
        });
    });
}

#[allow(clippy::too_many_lines)]
fn file_menu(ui: &mut Ui, side: Side, e: &StatusEntry, data: &Data<'_>, acts: &mut Vec<Action>) {
    let path = e.path.clone();
    let act = |ui: &mut Ui, acts: &mut Vec<Action>, a: Action| {
        acts.push(a);
        ui.close();
    };
    if e.is_conflict() {
        if ui.button(tr(i18n::OPEN_CONFLICT_EDITOR)).clicked() {
            act(ui, acts, Action::Conflict(path.clone()));
        }
        if ui.button(tr(i18n::RESOLVE_OURS)).clicked() {
            act(ui, acts, Action::Run(Op::ResolveOurs(vec![path.clone()])));
        }
        if ui.button(tr(i18n::RESOLVE_THEIRS)).clicked() {
            act(ui, acts, Action::Run(Op::ResolveTheirs(vec![path.clone()])));
        }
        if ui.button(tr(i18n::MARK_RESOLVED)).clicked() {
            act(ui, acts, Action::Run(Op::MarkResolved(vec![path.clone()])));
        }
        if ui.button(tr(i18n::MERGE_TOOL)).clicked() {
            act(
                ui,
                acts,
                Action::Run(Op::MergeTool {
                    path: path.clone(),
                    tool: None,
                }),
            );
        }
        ui.separator();
    }
    match side {
        Side::Unstaged if !e.is_conflict() => {
            if ui.button(tr(i18n::STAGE)).clicked() {
                act(ui, acts, Action::Run(Op::Stage(vec![path.clone()])));
            }
            if ui.button(tr(i18n::DISCARD)).clicked() {
                let (tracked, untracked) = if e.is_untracked() {
                    (Vec::new(), vec![path.clone()])
                } else {
                    (vec![path.clone()], Vec::new())
                };
                let body = if e.is_untracked() {
                    tr(i18n::DISCARD_UNTRACKED_BODY)
                } else {
                    tr(i18n::DISCARD_FILE_BODY)
                };
                act(
                    ui,
                    acts,
                    Action::Ask {
                        title: tr(i18n::DISCARD).to_owned(),
                        body: format!("{body}\n\n{path}"),
                        button: tr(i18n::DISCARD).to_owned(),
                        op: Op::Discard { tracked, untracked },
                        twice: false,
                    },
                );
            }
            controls::menu_button(ui, tr(i18n::IGNORE), |ui| {
                let name = path.rsplit('/').next().unwrap_or(&path);
                let mut patterns = vec![format!("/{path}")];
                if let Some((_, ext)) = name.rsplit_once('.') {
                    patterns.push(format!("*.{ext}"));
                }
                if let Some((folder, _)) = path.rsplit_once('/') {
                    patterns.push(format!("/{folder}/"));
                }
                for pattern in patterns {
                    if ui
                        .button(format!("{} {pattern}", tr(i18n::IGNORE)))
                        .clicked()
                    {
                        acts.push(Action::Run(Op::Ignore(pattern.clone())));
                        ui.close();
                    }
                    if ui
                        .button(format!("{} {pattern}", tr(i18n::EXCLUDE_LOCALLY)))
                        .on_hover_text(tr(i18n::EXCLUDE_LOCALLY_HELP))
                        .clicked()
                    {
                        acts.push(Action::Run(Op::ExcludeLocally(pattern)));
                        ui.close();
                    }
                }
            });
            if !e.is_untracked() && ui.button(tr(i18n::STOP_TRACKING)).clicked() {
                act(
                    ui,
                    acts,
                    Action::Ask {
                        title: tr(i18n::STOP_TRACKING).to_owned(),
                        body: format!("{}\n\n{path}", tr(i18n::STOP_TRACKING_BODY)),
                        button: tr(i18n::STOP_TRACKING).to_owned(),
                        op: Op::StopTracking(vec![path.clone()]),
                        twice: false,
                    },
                );
            }
        }
        Side::Staged => {
            if ui.button(tr(i18n::UNSTAGE)).clicked() {
                act(ui, acts, Action::Run(Op::Unstage(vec![path.clone()])));
            }
        }
        Side::Unstaged => {}
    }
    ui.separator();
    if !e.is_untracked() && ui.button(tr(i18n::EXTERNAL_DIFF)).clicked() {
        act(
            ui,
            acts,
            Action::Run(Op::DiffTool {
                path: path.clone(),
                staged: side == Side::Staged,
                tool: None,
            }),
        );
    }
    if ui.button(tr(i18n::OPEN_FILE)).clicked() {
        act(ui, acts, Action::OpenFile(path.clone()));
    }
    if cfg!(windows) && ui.button(tr(i18n::OPEN_WITH)).clicked() {
        act(ui, acts, Action::OpenWith(path.clone()));
    }
    if ui.button(tr(i18n::SHOW_IN_EXPLORER)).clicked() {
        act(ui, acts, Action::Reveal(path.clone()));
    }
    if e.submodule && ui.button(tr(i18n::OPEN_SUBMODULE)).clicked() {
        act(ui, acts, Action::OpenSubmodule(path.clone()));
    }
    if !e.is_untracked() {
        if ui.button(tr(i18n::BLAME)).clicked() {
            act(ui, acts, Action::Blame(path.clone()));
        }
        if ui.button(tr(i18n::FILE_HISTORY)).clicked() {
            act(ui, acts, Action::FileLog(path.clone()));
        }
    }
    if ui.button(tr(i18n::COPY_PATH)).clicked() {
        act(ui, acts, Action::Copy(path.clone()));
    }
    if ui.button(tr(i18n::COPY_FULL_PATH)).clicked() {
        act(
            ui,
            acts,
            Action::Copy(data.path.join(&path).display().to_string()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> StatusEntry {
        StatusEntry {
            path: path.into(),
            old_path: None,
            staged: None,
            unstaged: Some(ChangeKind::Modified),
            conflict: None,
            submodule: false,
        }
    }

    #[test]
    fn what_staging_leaves_is_known_before_git_answers() {
        use ChangeKind::{Added, Deleted, Modified, Renamed, Untracked};
        let file = |path: &str, staged, unstaged| StatusEntry {
            staged,
            unstaged,
            ..entry(path)
        };
        let after = |mut entries: Vec<StatusEntry>, op: Op| {
            predict(&mut entries, &op);
            let kinds = entries.into_iter().map(|e| (e.path, e.staged, e.unstaged));
            kinds.collect::<Vec<_>>()
        };
        let a = || "a".to_owned();
        for (before, stage, expected) in [
            ((None, Some(Modified)), true, Some((Some(Modified), None))),
            ((None, Some(Untracked)), true, Some((Some(Added), None))),
            ((None, Some(Deleted)), true, Some((Some(Deleted), None))),
            (
                (Some(Added), Some(Modified)),
                true,
                Some((Some(Added), None)),
            ),
            ((Some(Added), Some(Deleted)), true, None),
            ((Some(Added), None), false, Some((None, Some(Untracked)))),
            (
                (Some(Added), Some(Modified)),
                false,
                Some((None, Some(Untracked))),
            ),
            ((Some(Added), Some(Deleted)), false, None),
            (
                (Some(Modified), Some(Modified)),
                false,
                Some((None, Some(Modified))),
            ),
            (
                (Some(Modified), Some(Deleted)),
                false,
                Some((None, Some(Deleted))),
            ),
        ] {
            let op = if stage {
                Op::Stage(vec![a()])
            } else {
                Op::Unstage(vec![a()])
            };
            let expected: Vec<_> = expected.map(|(s, u)| (a(), s, u)).into_iter().collect();
            assert_eq!(after(vec![file("a", before.0, before.1)], op), expected);
        }
        // Two entries of the same path end up as one.
        let both = || {
            vec![
                file("a", Some(Deleted), None),
                file("a", None, Some(Untracked)),
            ]
        };
        let staged = after(both(), Op::StageAll);
        assert_eq!(staged, [(a(), Some(Modified), None)]);
        assert_eq!(after(both(), Op::UnstageAll), [(a(), None, Some(Modified))]);
        // A renamed file goes back to being two.
        let mut renamed = file("new", Some(Renamed), None);
        renamed.old_path = Some("old".into());
        assert_eq!(
            stage_files(Side::Staged, std::slice::from_ref(&renamed)),
            Some(Op::Unstage(vec!["new".into(), "old".into()]))
        );
        assert_eq!(
            after(vec![renamed], Op::UnstageAll),
            [
                ("new".into(), None, Some(Untracked)),
                ("old".into(), None, Some(Deleted))
            ]
        );
        // A conflict is never staged with the others.
        let mut conflict = file("c", None, Some(ChangeKind::Conflicted));
        conflict.conflict = Some("UU".into());
        assert_eq!(stage_files(Side::Unstaged, &[conflict]), None);
    }

    #[test]
    fn tree_rows_open_each_folder_once() {
        let entries = [
            entry("src/b.rs"),
            entry("README.md"),
            entry("src/a.rs"),
            entry("src/ui/c.rs"),
        ];
        let all: Vec<usize> = (0..entries.len()).collect();
        let rows = rows(&entries, &all, true, &BTreeSet::new(), "u:");
        let shown: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Folder { path, depth, .. } => format!("{depth}:{path}/"),
                Row::File { entry, depth } => format!("{depth}:{}", entries[*entry].path),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "0:README.md",
                "0:src/",
                "1:src/a.rs",
                "1:src/b.rs",
                "1:src/ui/",
                "2:src/ui/c.rs"
            ]
        );
        let collapsed = BTreeSet::from(["u:src".to_owned()]);
        let rows = super::rows(&entries, &all, true, &collapsed, "u:");
        assert_eq!(rows.len(), 2);
        let flat = super::rows(&entries, &all, false, &collapsed, "u:");
        assert_eq!(flat.len(), 4);
    }
}
