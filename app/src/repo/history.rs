//! The history: a virtual table of commits with the graph, the branch and tag badges, filters,
//! and a bottom panel with the selected commit, its files and the diff of each one.

use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Painter, Panel, Pos2, Rect, RichText, Sense, Stroke, Ui,
    epaint::CubicBezierShape, pos2, vec2,
};
use thundergit_core::UiError;
use thundergit_core::link::{RequestId, UiLink, Waker};
use thundergit_core::search::fold;
use thundergit_core::settings::Settings;
use thundergit_git::diff::{DiffOptions, DiffTarget};
use thundergit_git::graph::{COLORS, GraphRow, SegmentKind};
use thundergit_git::log::{LogQuery, Order};
use thundergit_git::model::{ChangeKind, CommitDetails, CommitRow, FileChange, RefKind, RefLabel};
use thundergit_git::ops::{ResetMode, TodoAction, TodoItem};
use thundergit_git::{Oid, RepoCmd, RepoEvt};

use super::diff_view::{DiffView, Mode};
use super::{Action, Data, dialogs, short, when};
use crate::i18n::{self, tr};
use crate::theme::{self, Palette, palette};
use crate::widgets::controls::{self, Choice, Select};
use crate::widgets::icons;
use crate::widgets::list::{ListSpec, ListState, line_job};

pub const ROW: f32 = 28.0;
const LANE: f32 = 13.0;
const HEADER: f32 = 28.0;

/// Colours of the graph lanes.
pub fn lane_color(index: u8, p: &Palette) -> Color32 {
    const LANES: [Color32; COLORS as usize] = [
        Color32::from_rgb(255, 193, 7),
        Color32::from_rgb(88, 166, 255),
        Color32::from_rgb(94, 212, 138),
        Color32::from_rgb(240, 113, 170),
        Color32::from_rgb(178, 132, 255),
        Color32::from_rgb(64, 200, 210),
        Color32::from_rgb(255, 145, 77),
        Color32::from_rgb(230, 92, 92),
    ];
    let c = LANES[usize::from(index) % LANES.len()];
    if p.dark {
        c
    } else {
        // Darker on white, so thin lines can be seen.
        Color32::from_rgb(
            (f32::from(c.r()) * 0.72) as u8,
            (f32::from(c.g()) * 0.72) as u8,
            (f32::from(c.b()) * 0.72) as u8,
        )
    }
}

pub struct History {
    pub query: LogQuery,
    /// Names of the user's actions, for the menu of a commit.
    actions: Vec<String>,
    pub rows: Vec<CommitRow>,
    pub graph: Vec<GraphRow>,
    pub done: bool,
    req: Option<RequestId>,
    /// The next page replaces the rows instead of adding to them.
    fresh: bool,
    started: Option<Instant>,
    pub list: ListState,
    pub filter: String,
    filtered: Option<(String, Vec<usize>)>,
    pub panel: CommitPanel,
    /// Commit to select when it shows up.
    pending: Option<Oid>,
    /// `pending` was asked for by the user, not kept from before: it is looked for in every
    /// branch if it isn't in the ones shown.
    wanted: bool,
    /// Width of the date, author and hash columns.
    cols: [f32; 3],
}

impl History {
    pub fn new() -> Self {
        Self {
            actions: Vec::new(),
            query: LogQuery {
                all: true,
                remotes: true,
                order: Order::Date,
            },
            rows: Vec::new(),
            graph: Vec::new(),
            done: false,
            req: None,
            fresh: true,
            started: None,
            list: ListState::default(),
            filter: String::new(),
            filtered: None,
            panel: CommitPanel::new("history"),
            pending: None,
            wanted: false,
            cols: [128.0, 150.0, 76.0],
        }
    }

    /// Reads the history again, keeping the selected commit.
    pub fn reload(&mut self, link: &UiLink<RepoCmd, RepoEvt>) {
        if self.pending.is_none() {
            self.pending = self.selected().map(|r| r.id);
        }
        link.send(RepoCmd::CancelLog);
        self.req = Some(link.send(RepoCmd::Log(self.query.clone())));
        self.fresh = true;
        self.started = Some(Instant::now());
    }

    pub fn select(&mut self, id: Oid, link: &UiLink<RepoCmd, RepoEvt>) {
        self.filter.clear();
        self.filtered = None;
        if let Some(row) = self.rows.iter().position(|r| r.id == id) {
            self.list.selected = Some(row);
            self.list.scroll.center(row);
            self.panel.show_commit(link, id);
        } else {
            self.pending = Some(id);
            self.wanted = true;
            if self.done {
                self.widen(link);
            }
        }
    }

    /// Shows every branch, to find a commit that isn't in the ones on screen.
    fn widen(&mut self, link: &UiLink<RepoCmd, RepoEvt>) {
        self.wanted = false;
        if self.query.all && self.query.remotes {
            self.pending = None;
            return;
        }
        self.query.all = true;
        self.query.remotes = true;
        self.reload(link);
    }

    #[cfg(test)]
    pub fn only_current_branch(&mut self, link: &UiLink<RepoCmd, RepoEvt>) {
        self.query.all = false;
        self.reload(link);
    }

    fn selected(&self) -> Option<&CommitRow> {
        self.list.selected.and_then(|i| self.row_at(i))
    }

    /// The row shown at `index`, with the filter applied.
    fn row_at(&self, index: usize) -> Option<&CommitRow> {
        match &self.filtered {
            Some((_, rows)) => rows.get(index).and_then(|i| self.rows.get(*i)),
            None => self.rows.get(index),
        }
    }

    fn index_at(&self, index: usize) -> Option<usize> {
        match &self.filtered {
            Some((_, rows)) => rows.get(index).copied(),
            None => (index < self.rows.len()).then_some(index),
        }
    }

    pub fn event(
        &mut self,
        id: RequestId,
        event: &mut Option<RepoEvt>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        link: &UiLink<RepoCmd, RepoEvt>,
    ) -> bool {
        match event.take() {
            Some(RepoEvt::Log(page)) if Some(id) == self.req => {
                if self.fresh {
                    self.fresh = false;
                    self.rows.clear();
                    self.graph.clear();
                    self.list.selected = None;
                    if let Some(started) = self.started {
                        log::info!(
                            "first {} commits in {} ms",
                            page.rows.len(),
                            started.elapsed().as_millis()
                        );
                    }
                }
                self.rows.extend(page.rows);
                self.graph.extend(page.graph);
                self.done = page.done;
                if page.done {
                    self.req = None;
                }
                if self.filtered.is_some() {
                    self.filtered = None;
                }
                if let Some(pending) = self.pending
                    && let Some(row) = self.rows.iter().position(|r| r.id == pending)
                {
                    self.pending = None;
                    self.wanted = false;
                    self.list.selected = Some(row);
                    self.list.scroll.center(row);
                    if self.panel.commit != Some(pending) {
                        self.panel.show_commit(link, pending);
                    }
                } else if self.done && self.wanted {
                    self.widen(link);
                } else if self.done {
                    self.pending = None;
                }
                true
            }
            other => {
                *event = other;
                self.panel.event(id, event, runtime, waker, link)
            }
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        settings: &mut Settings,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        self.actions = settings
            .custom_actions
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let p = palette(ui);
        // Filters.
        controls::view_bar(ui, |ui| {
            let before = self.query.clone();
            let branches = [
                Choice::new(true, tr(i18n::ALL_BRANCHES)),
                Choice::new(false, tr(i18n::CURRENT_BRANCH)),
            ];
            let shown = if self.query.all {
                tr(i18n::ALL_BRANCHES)
            } else {
                tr(i18n::CURRENT_BRANCH)
            };
            Select::new(ui, "history-branches", shown)
                .icon(&icons::BRANCH)
                .show(ui, &mut self.query.all, &branches);
            let orders = [
                Choice::new(Order::Date, tr(i18n::DATE_ORDER)),
                Choice::new(Order::Topo, tr(i18n::TOPO_ORDER)),
            ];
            let shown = match self.query.order {
                Order::Date => tr(i18n::DATE_ORDER),
                Order::Topo => tr(i18n::TOPO_ORDER),
            };
            Select::new(ui, "history-order", shown)
                .icon(&icons::HISTORY)
                .show(ui, &mut self.query.order, &orders);
            ui.add_space(4.0);
            ui.add_enabled_ui(self.query.all, |ui| {
                controls::toggle(ui, &mut self.query.remotes, tr(i18n::SHOW_REMOTES));
            });
            ui.add_space(4.0);
            if self.query != before {
                self.reload(link);
            }
            // The number of commits needs its room on the right; in the narrowest windows the
            // filter takes it.
            let room = ui.available_width() - 110.0;
            let counted = room >= 100.0;
            let width = if counted {
                room.min(270.0)
            } else {
                (room + 100.0).max(60.0)
            };
            controls::search_field(ui, &mut self.filter, tr(i18n::FILTER_COMMITS), width);
            if !self.done {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !counted {
                    return;
                }
                ui.label(
                    RichText::new(i18n::count(
                        self.rows.len(),
                        i18n::COMMIT_ONE,
                        i18n::COMMIT_MANY,
                    ))
                    .small()
                    .color(p.muted),
                );
            });
        });
        self.apply_filter();

        let height = ui.available_height();
        Panel::bottom("history-details")
            .resizable(true)
            .default_size(height * 0.45)
            .size_range(120.0..=(height - 120.0).max(120.0))
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| {
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.max_rect().top(),
                    Stroke::new(1.0, p.line),
                );
                // Without this the panel shrinks to its content and forgets its height.
                ui.set_min_size(ui.available_size());
                self.panel.ui(ui, data, settings, link, acts);
            });
        egui::CentralPanel::no_frame().show(ui, |ui| self.table(ui, data, link, acts));
    }

    fn apply_filter(&mut self) {
        let needle = fold(self.filter.trim());
        if needle.is_empty() {
            if self.filtered.is_some() {
                // The commit found stays chosen, now among the ones around it.
                let row = self.list.selected.and_then(|i| self.index_at(i));
                self.filtered = None;
                self.list.selected = row;
                if let Some(row) = row {
                    self.list.scroll.center(row);
                }
            }
            return;
        }
        if self.filtered.as_ref().is_some_and(|(n, _)| *n == needle) {
            return;
        }
        let rows = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                fold(&r.summary).contains(&needle)
                    || fold(&r.author).contains(&needle)
                    || r.id.to_string().starts_with(&needle)
            })
            .map(|(i, _)| i)
            .collect();
        self.filtered = Some((needle, rows));
        self.list.selected = None;
    }

    #[allow(clippy::too_many_lines)]
    fn table(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        let total = self
            .filtered
            .as_ref()
            .map_or(self.rows.len(), |(_, rows)| rows.len());
        if total == 0 {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                if self.done || self.filtered.is_some() {
                    ui.label(RichText::new(tr(i18n::NO_COMMITS)).color(p.muted));
                } else {
                    ui.spinner();
                }
            });
            return;
        }
        let full = ui.available_rect_before_wrap();
        let show_graph = self.filtered.is_none();
        let graph_w = if show_graph {
            let widest = self
                .graph
                .iter()
                .take(2_000)
                .map(|g| g.width)
                .max()
                .unwrap_or(1);
            (f32::from(widest) * LANE + 19.0).clamp(56.0, 267.0)
        } else {
            0.0
        };
        // Header with resizable columns.
        let header = Rect::from_min_size(full.min, vec2(full.width(), HEADER));
        let [date_w, author_w, hash_w] = self.cols;
        let hash_x = header.right() - hash_w - 10.0;
        let author_x = hash_x - author_w;
        let date_x = author_x - date_w;
        let painter = ui.painter();
        painter.rect_filled(header, 0.0, p.panel);
        painter.hline(
            header.x_range(),
            header.bottom() - 0.5,
            Stroke::new(1.0, p.line),
        );
        let titles = [
            (header.left() + 8.0, tr(i18n::GRAPH)),
            (header.left() + graph_w + 8.0, tr(i18n::DESCRIPTION)),
            (date_x + 6.0, tr(i18n::DATE)),
            (author_x + 6.0, tr(i18n::AUTHOR)),
            (hash_x + 6.0, tr(i18n::COMMIT_HASH)),
        ];
        for (i, (x, title)) in titles.into_iter().enumerate() {
            if i == 0 && !show_graph {
                continue;
            }
            painter.text(
                pos2(x, header.center().y),
                Align2::LEFT_CENTER,
                title,
                theme::small(),
                p.muted,
            );
        }
        // Dragging a column's left edge changes its width.
        for (i, x) in [date_x, author_x, hash_x].into_iter().enumerate() {
            let handle = Rect::from_center_size(pos2(x, header.center().y), vec2(8.0, HEADER));
            let response = ui
                .interact(
                    handle,
                    ui.scope_id().with(("history-col", i)),
                    Sense::drag(),
                )
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
            painter.vline(x, header.y_range().shrink(5.0), Stroke::new(1.0, p.line));
            if response.dragged() {
                self.cols[i] = (self.cols[i] - response.drag_delta().x).clamp(50.0, 400.0);
            }
        }

        let rect = Rect::from_min_max(pos2(full.left(), header.bottom()), full.max);
        let spec = ListSpec {
            rect,
            row_height: ROW,
            total,
            content_width: 0.0,
            highlight: true,
        };
        let filtered = self.filtered.as_ref().map(|(_, rows)| rows.clone());
        let rows = &self.rows;
        let graph = &self.graph;
        let head_id = data.info.and_then(|i| i.head.id);
        let out = self.list.show(
            ui,
            ui.scope_id().with("history-list"),
            &spec,
            |painter, viewport, row| {
                let index = match &filtered {
                    Some(f) => f[row],
                    None => row,
                };
                let commit = &rows[index];
                let r = viewport.row_rect(row);
                if show_graph && let Some(g) = graph.get(index) {
                    let graph_rect = Rect::from_min_size(r.min, vec2(graph_w, ROW));
                    paint_graph(
                        &painter.with_clip_rect(graph_rect.intersect(painter.clip_rect())),
                        graph_rect,
                        g,
                        head_id == Some(commit.id),
                        p,
                    );
                }
                let y = r.center().y;
                let mut x = r.left() + graph_w + 6.0;
                if let Some(labels) = data.labels.get(&commit.id) {
                    for label in labels {
                        x = paint_label(painter, pos2(x, y), label, p) + 4.0;
                        if x > date_x - 80.0 {
                            break;
                        }
                    }
                }
                let width = (date_x - x - 8.0).max(0.0);
                let galley =
                    painter.layout_job(line_job(&commit.summary, theme::body(), p.ink, width));
                painter.galley(pos2(x, y - galley.size().y / 2.0), galley, p.ink);
                for (x, w, text, color, font, avatar) in [
                    (
                        date_x,
                        date_w,
                        when(commit.time),
                        p.muted,
                        theme::small(),
                        false,
                    ),
                    (
                        author_x,
                        author_w,
                        commit.author.to_string(),
                        p.ink,
                        theme::small(),
                        true,
                    ),
                    (
                        hash_x,
                        hash_w,
                        commit.id.to_string()[..8].to_owned(),
                        p.muted,
                        theme::mono(),
                        false,
                    ),
                ] {
                    let galley = painter.layout_job(line_job(
                        &text,
                        font,
                        color,
                        w - if avatar { 35.0 } else { 10.0 },
                    ));
                    let mut x = x + 6.0;
                    if avatar {
                        controls::paint_avatar(painter, pos2(x + 9.0, y), 9.5, &commit.author, p);
                        x += 25.0;
                    }
                    painter.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
                }
            },
        );

        if let Some((row, _)) = out.clicked
            && let Some(commit) = self.row_at(row)
        {
            let id = commit.id;
            if self.panel.commit != Some(id) {
                self.panel.show_commit(link, id);
            }
        }
        // Keyboard moves also change the commit shown.
        if let Some(selected) = self.selected().map(|r| r.id)
            && self.panel.commit != Some(selected)
            && out.clicked.is_none()
        {
            self.panel.show_commit(link, selected);
        }
        if let Some(row) = out.opened
            && let Some(commit) = self.row_at(row)
            && let Some(act) = open_commit(commit.id, data)
        {
            acts.push(act);
        }
        if out.copy
            && let Some(commit) = self.selected()
        {
            ui.ctx().copy_text(commit.id.to_string());
        }
        let selected = self.list.selected.and_then(|i| self.index_at(i));
        controls::context_menu(&out.response, |ui| {
            if let Some(index) = selected {
                self.commit_menu(ui, index, data, acts);
            }
        });
        // Near the end, nothing more to read: the engine sends pages by itself until done.
    }

    #[allow(clippy::too_many_lines)]
    fn commit_menu(&mut self, ui: &mut Ui, index: usize, data: &Data<'_>, acts: &mut Vec<Action>) {
        let commit = &self.rows[index];
        let id = commit.id;
        let hash = id.to_string();
        let current = data.info.and_then(|i| i.head.branch.clone());
        let mut push = |ui: &mut Ui, act: Action| {
            acts.push(act);
            ui.close();
        };
        if self.filtered.is_some() {
            if ui.button(tr(i18n::SHOW_IN_TREE)).clicked() {
                push(ui, Action::ShowCommit(id));
            }
            ui.separator();
        }
        if ui.button(tr(i18n::CHECKOUT_COMMIT)).clicked() {
            push(ui, checkout_detached(id));
        }
        ui.separator();
        if ui.button(tr(i18n::BRANCH_HERE)).clicked() {
            push(
                ui,
                Action::Dialog(dialogs::Dialog::branch(data, Some(hash.clone()))),
            );
        }
        if ui.button(tr(i18n::TAG_HERE)).clicked() {
            push(ui, Action::Dialog(dialogs::Dialog::tag(hash.clone())));
        }
        ui.separator();
        if let Some(current) = &current {
            if ui
                .button(format!("{} {current}", tr(i18n::MERGE_INTO)))
                .clicked()
            {
                push(
                    ui,
                    Action::Dialog(dialogs::Dialog::merge(data, Some(hash.clone()))),
                );
            }
            if ui
                .button(format!(
                    "{} {current} {}",
                    tr(i18n::REBASE),
                    tr(i18n::ONTO_THIS)
                ))
                .clicked()
            {
                push(
                    ui,
                    Action::Ask {
                        title: tr(i18n::REBASE).to_owned(),
                        body: format!("{} {current} → {}", tr(i18n::REBASE_BODY), short(&hash)),
                        button: tr(i18n::REBASE).to_owned(),
                        op: thundergit_git::ops::Op::Rebase { onto: hash.clone() },
                        twice: false,
                    },
                );
            }
        }
        if ui.button(tr(i18n::INTERACTIVE_REBASE_FROM)).clicked() {
            let act = match self.todo_since(index, data) {
                Some(items) => Action::Dialog(dialogs::Dialog::interactive(Some(id), items)),
                None => Action::Notice(UiError::new(i18n::NOT_ANCESTOR, short(&hash).to_owned())),
            };
            push(ui, act);
        }
        ui.separator();
        if ui.button(tr(i18n::CHERRY_PICK)).clicked() {
            push(
                ui,
                Action::Ask {
                    title: tr(i18n::CHERRY_PICK).to_owned(),
                    body: format!(
                        "{}\n\n{} {}",
                        tr(i18n::CHERRY_PICK_BODY),
                        short(&hash),
                        commit.summary
                    ),
                    button: tr(i18n::CHERRY_PICK).to_owned(),
                    op: thundergit_git::ops::Op::CherryPick {
                        commits: vec![id],
                        no_commit: false,
                    },
                    twice: false,
                },
            );
        }
        if ui.button(tr(i18n::REVERT_COMMIT)).clicked() {
            push(
                ui,
                Action::Ask {
                    title: tr(i18n::REVERT_COMMIT).to_owned(),
                    body: format!(
                        "{}\n\n{} {}",
                        tr(i18n::REVERT_BODY),
                        short(&hash),
                        commit.summary
                    ),
                    button: tr(i18n::REVERT_COMMIT).to_owned(),
                    op: thundergit_git::ops::Op::Revert {
                        commits: vec![id],
                        no_commit: false,
                    },
                    twice: false,
                },
            );
        }
        controls::menu_button(ui, tr(i18n::RESET_TO_HERE), |ui| {
            for (mode, name, help) in [
                (ResetMode::Soft, i18n::RESET_SOFT, i18n::RESET_SOFT_HELP),
                (ResetMode::Mixed, i18n::RESET_MIXED, i18n::RESET_MIXED_HELP),
                (ResetMode::Hard, i18n::RESET_HARD, i18n::RESET_HARD_HELP),
            ] {
                if ui.button(tr(name)).on_hover_text(tr(help)).clicked() {
                    acts.push(Action::Dialog(dialogs::Dialog::reset(hash.clone(), mode)));
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button(tr(i18n::COMPARE_WORKING_COPY)).clicked() {
            self.panel.pending_compare = Some(hash.clone());
            ui.close();
        }
        if ui.button(tr(i18n::COPY_HASH)).clicked() {
            ui.ctx().copy_text(hash.clone());
            ui.close();
        }
        if ui.button(tr(i18n::COPY_MESSAGE)).clicked() {
            ui.ctx().copy_text(commit.summary.clone());
            ui.close();
        }
        ui.separator();
        if ui.button(tr(i18n::SAVE_PATCH)).clicked() {
            acts.push(Action::SavePatch(hash.clone()));
            ui.close();
        }
        if ui.button(tr(i18n::ARCHIVE)).clicked() {
            acts.push(Action::SaveArchive(hash.clone()));
            ui.close();
        }
        if !self.actions.is_empty() {
            ui.separator();
            for (index, name) in self.actions.iter().enumerate() {
                if ui.button(name).clicked() {
                    acts.push(Action::Custom {
                        index,
                        sha: Some(hash.clone()),
                        file: None,
                    });
                    ui.close();
                }
            }
        }
    }

    /// The commits from `base` (not included) to HEAD, oldest first, following first parents.
    /// `None` if `base` is not on that line or a merge is in the way.
    fn todo_since(&self, base: usize, data: &Data<'_>) -> Option<Vec<TodoItem>> {
        let head = data.info?.head.id?;
        let base_id = self.rows[base].id;
        let by_id: std::collections::HashMap<Oid, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id, i))
            .collect();
        let mut items = Vec::new();
        let mut at = head;
        while at != base_id {
            let row = &self.rows[*by_id.get(&at)?];
            if row.parents.len() > 1 {
                return None;
            }
            items.push(TodoItem {
                action: TodoAction::Pick,
                id: row.id,
                summary: row.summary.clone(),
                message: None,
            });
            at = *row.parents.first()?;
        }
        items.reverse();
        (!items.is_empty()).then_some(items)
    }
}

/// A double click on a commit, as in SourceTree: the branch at it, a choice when there are
/// several, a local branch for a remote one, and a detached HEAD only when no branch is there.
fn open_commit(id: Oid, data: &Data<'_>) -> Option<Action> {
    let local: Vec<_> = data
        .refs
        .branches
        .iter()
        .filter(|b| b.target == id)
        .collect();
    match local.as_slice() {
        [b] if b.is_head => None,
        [b] => Some(Action::Run(thundergit_git::ops::Op::Checkout(
            b.name.clone(),
        ))),
        [_, _, ..] => Some(Action::Dialog(dialogs::Dialog::PickBranch {
            branches: local.iter().map(|b| b.name.clone()).collect(),
            chosen: local.iter().position(|b| !b.is_head).unwrap_or(0),
        })),
        [] => Some(
            match data
                .refs
                .remote_branches
                .iter()
                .find(|b| b.target == id && b.name != "HEAD")
            {
                Some(b) => Action::Dialog(dialogs::Dialog::checkout_remote(b)),
                None => checkout_detached(id),
            },
        ),
    }
}

fn checkout_detached(id: Oid) -> Action {
    let hash = id.to_string();
    Action::Ask {
        title: tr(i18n::CHECKOUT_COMMIT).to_owned(),
        body: format!("{}\n\n{}", tr(i18n::DETACHED_BODY), short(&hash)),
        button: tr(i18n::CHECKOUT).to_owned(),
        op: thundergit_git::ops::Op::CheckoutDetached(hash),
        twice: false,
    }
}

/// Draws the lanes of one row and the commit's dot.
pub fn paint_graph(painter: &Painter, rect: Rect, row: &GraphRow, head: bool, p: &Palette) {
    let x = |lane: u16| rect.left() + 15.0 + f32::from(lane) * LANE;
    let top = rect.top();
    let mid = rect.center().y;
    let bottom = rect.bottom();
    let curve = |from: Pos2, to: Pos2, color: Color32| {
        if (from.x - to.x).abs() < 0.5 {
            painter.line_segment([from, to], Stroke::new(1.6, color));
        } else {
            let dy = (to.y - from.y) * 0.55;
            painter.add(CubicBezierShape::from_points_stroke(
                [from, pos2(from.x, from.y + dy), pos2(to.x, to.y - dy), to],
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.6, color),
            ));
        }
    };
    for seg in &row.segments {
        let color = lane_color(seg.color, p);
        match seg.kind {
            SegmentKind::Pass => curve(pos2(x(seg.from), top), pos2(x(seg.to), bottom), color),
            SegmentKind::Join => curve(pos2(x(seg.from), top), pos2(x(seg.to), mid), color),
            SegmentKind::Fork => curve(pos2(x(seg.from), mid), pos2(x(seg.to), bottom), color),
        }
    }
    let center = pos2(x(row.lane), mid);
    let color = lane_color(row.color, p);
    if row.merge {
        painter.circle(center, 3.6, p.bg, Stroke::new(1.8, color));
    } else {
        painter.circle_filled(center, 4.2, color);
    }
    if head {
        painter.circle_stroke(center, 6.5, Stroke::new(1.4, p.ink));
    }
}

/// A branch, tag or remote badge. Returns where it ends.
pub fn paint_label(painter: &Painter, at: Pos2, label: &RefLabel, p: &Palette) -> f32 {
    let (fill, ink, stroke) = match label.kind {
        RefKind::Head => (p.accent, p.on_accent, None),
        RefKind::Branch => (p.accent.gamma_multiply(0.18), p.accent_ink, Some(p.accent)),
        RefKind::Remote => (p.key.gamma_multiply(0.15), p.key, Some(p.key)),
        RefKind::Tag => (p.number.gamma_multiply(0.15), p.number, Some(p.number)),
        RefKind::Stash => (p.raised, p.muted, None),
    };
    // What it is, before the name.
    let kind = match label.kind {
        RefKind::Head | RefKind::Branch => &icons::BRANCH,
        RefKind::Remote => &icons::REMOTE,
        RefKind::Tag => &icons::TAG,
        RefKind::Stash => &icons::STASH,
    };
    let icon = 14.0;
    let galley = painter.layout_no_wrap(label.name.clone(), theme::small(), ink);
    let size = galley.size();
    let rect = Rect::from_min_size(
        pos2(at.x, at.y - size.y / 2.0 - 2.0),
        vec2(size.x.min(220.0) + 14.0 + icon, size.y + 4.0),
    );
    painter.rect_filled(rect, 6.0, fill);
    if let Some(stroke) = stroke {
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, stroke.gamma_multiply(0.5)),
            egui::StrokeKind::Inside,
        );
    }
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(rect.min + vec2(7.0 + icon, 2.0), galley, ink);
    let at = Rect::from_center_size(pos2(rect.left() + 12.0, rect.center().y), vec2(11.0, 11.0));
    icons::paint(painter, at, kind, ink);
    rect.right()
}

/// The selected commit: who and when, the message, the files and the diff of one of them.
pub struct CommitPanel {
    salt: &'static str,
    pub commit: Option<Oid>,
    req: Option<RequestId>,
    pub details: Option<CommitDetails>,
    /// Files of a comparison with the working copy, instead of a commit's.
    compare: Option<(String, Vec<FileChange>)>,
    compare_req: Option<RequestId>,
    pub pending_compare: Option<String>,
    /// File to open first when a commit arrives, if it has it (the file history's).
    pub prefer: Option<String>,
    files: ListState,
    pub diff: DiffView,
}

impl CommitPanel {
    pub fn new(salt: &'static str) -> Self {
        Self {
            salt,
            commit: None,
            req: None,
            details: None,
            compare: None,
            compare_req: None,
            pending_compare: None,
            prefer: None,
            files: ListState::default(),
            diff: DiffView::new(salt),
        }
    }

    pub fn show_commit(&mut self, link: &UiLink<RepoCmd, RepoEvt>, id: Oid) {
        self.commit = Some(id);
        self.compare = None;
        self.req = Some(link.send(RepoCmd::Details(id)));
    }

    pub fn event(
        &mut self,
        id: RequestId,
        event: &mut Option<RepoEvt>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        link: &UiLink<RepoCmd, RepoEvt>,
    ) -> bool {
        match event.take() {
            Some(RepoEvt::Details(details)) if Some(id) == self.req => {
                self.req = None;
                // The same file stays open when moving between commits, if it's there.
                let open = self
                    .prefer
                    .clone()
                    .or_else(|| self.diff.target.as_ref().map(|t| t.path().to_owned()));
                let index = open
                    .and_then(|path| details.files.iter().position(|f| f.path == path))
                    .unwrap_or(0);
                self.files = ListState::default();
                if !details.files.is_empty() {
                    self.files.selected = Some(index);
                }
                let first = details.files.get(index).cloned();
                let commit = details.id;
                let parent = details.parents.first().copied();
                self.details = Some(details);
                match first {
                    Some(file) => self.diff.open(
                        link,
                        DiffTarget::Commit {
                            id: commit,
                            parent,
                            path: file.path,
                            old_path: file.old_path,
                        },
                        self.diff_options(),
                    ),
                    None => self.diff.clear(),
                }
                true
            }
            Some(RepoEvt::Compare(files)) if Some(id) == self.compare_req => {
                self.compare_req = None;
                if let Some(from) = self.pending_compare.take() {
                    self.files = ListState::default();
                    if let Some(file) = files.first() {
                        self.files.selected = Some(0);
                        self.diff.open(
                            link,
                            DiffTarget::Range {
                                from: from.clone(),
                                to: None,
                                path: file.path.clone(),
                                old_path: file.old_path.clone(),
                            },
                            self.diff_options(),
                        );
                    } else {
                        self.diff.clear();
                    }
                    self.compare = Some((from, files));
                }
                true
            }
            Some(RepoEvt::Failed(error))
                if Some(id) == self.req || Some(id) == self.compare_req =>
            {
                self.req = None;
                self.compare_req = None;
                self.pending_compare = None;
                self.details = None;
                self.diff.error = Some(format!("{}\n{}", tr(error.title), error.detail));
                true
            }
            other => {
                *event = other;
                self.diff.event(id, event, runtime, waker, link)
            }
        }
    }

    fn diff_options(&self) -> DiffOptions {
        DIFF_OPTIONS.with(|o| *o.borrow())
    }

    fn files(&self) -> &[FileChange] {
        match &self.compare {
            Some((_, files)) => files,
            None => self.details.as_ref().map_or(&[], |d| &d.files),
        }
    }

    fn target(&self, file: &FileChange) -> Option<DiffTarget> {
        if let Some((from, _)) = &self.compare {
            return Some(DiffTarget::Range {
                from: from.clone(),
                to: None,
                path: file.path.clone(),
                old_path: file.old_path.clone(),
            });
        }
        let details = self.details.as_ref()?;
        Some(DiffTarget::Commit {
            id: details.id,
            parent: details.parents.first().copied(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
        })
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        settings: &mut Settings,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        DIFF_OPTIONS.with(|o| {
            *o.borrow_mut() = DiffOptions {
                context: settings.diff_context,
                ignore_whitespace: settings.ignore_whitespace,
            };
        });
        if let Some(from) = self.pending_compare.clone()
            && self.compare_req.is_none()
        {
            self.compare_req = Some(link.send(RepoCmd::Compare { from, to: None }));
        }
        let p = palette(ui);
        if self.details.is_none() && self.compare.is_none() {
            if self.req.is_some() || self.compare_req.is_some() {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.spinner();
                });
            } else {
                controls::empty_state(ui, &icons::COMMIT, tr(i18n::SELECT_A_COMMIT), "");
            }
            return;
        }
        let width = ui.available_width();
        Panel::left(ui.scope_id().with(("commit-files", self.salt)))
            .resizable(true)
            .default_size((width * 0.38).clamp(240.0, 520.0))
            .size_range(200.0..=(width - 200.0).max(200.0))
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                self.header(ui, data, link, acts);
                ui.add_space(4.0);
                self.file_list(ui, link, acts);
            });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.diff.ui(ui, Mode::ReadOnly, settings, link, acts);
        });
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        data: &Data<'_>,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        if let Some((from, files)) = &self.compare {
            ui.label(RichText::new(format!("{} {}", tr(i18n::COMPARING), short(from))).strong());
            ui.label(
                RichText::new(i18n::count(files.len(), i18n::FILE_ONE, i18n::FILE_MANY))
                    .small()
                    .color(p.muted),
            );
            if ui.button(tr(i18n::BACK)).clicked() {
                self.compare = None;
                if let Some(id) = self.commit {
                    self.show_commit(link, id);
                }
            }
            return;
        }
        let Some(d) = &self.details else { return };
        egui::ScrollArea::vertical()
            .id_salt(("commit-header", self.salt))
            .max_height(150.0)
            .show(ui, |ui| {
                let hash = d.id.to_string();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr(i18n::COMMIT_HASH)).small().color(p.muted));
                    if ui
                        .link(RichText::new(&hash[..12]).monospace())
                        .on_hover_text(tr(i18n::COPY_HASH))
                        .clicked()
                    {
                        ui.ctx().copy_text(hash.clone());
                    }
                    for parent in &d.parents {
                        let parent_hash = parent.to_string();
                        if ui
                            .link(RichText::new(format!("↑ {}", &parent_hash[..8])).small())
                            .on_hover_text(tr(i18n::GO_TO_PARENT))
                            .clicked()
                        {
                            acts.push(Action::ShowCommit(*parent));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                    controls::paint_avatar(ui.painter(), rect.center(), 16.0, &d.author.name, p);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(&d.author.name).font(theme::semibold(13.5)));
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  {}",
                                d.author.email,
                                when(d.author.time)
                            ))
                            .small()
                            .color(p.muted),
                        );
                    });
                });
                if d.committer.name != d.author.name || d.committer.time != d.author.time {
                    ui.label(
                        RichText::new(format!(
                            "{} {} · {}",
                            tr(i18n::COMMITTED_BY),
                            d.committer.name,
                            when(d.committer.time)
                        ))
                        .small()
                        .color(p.muted),
                    );
                }
                if let Some(labels) = data.labels.get(&d.id) {
                    ui.horizontal_wrapped(|ui| {
                        for label in labels {
                            ui.label(RichText::new(&label.name).small().color(p.accent_ink));
                        }
                    });
                }
                ui.add_space(4.0);
                let mut message = d.message.as_str();
                ui.add(
                    egui::TextEdit::multiline(&mut message)
                        .desired_rows(1)
                        .desired_width(f32::INFINITY)
                        .frame(egui::Frame::NONE),
                );
            });
    }

    fn file_list(&mut self, ui: &mut Ui, link: &UiLink<RepoCmd, RepoEvt>, acts: &mut Vec<Action>) {
        let p = palette(ui);
        let files = self.files().to_vec();
        ui.separator();
        let spec = ListSpec::fill(ui, 26.0, files.len());
        let out = self.files.show(
            ui,
            ui.scope_id().with(("commit-file-list", self.salt)),
            &spec,
            |painter, viewport, row| {
                let file = &files[row];
                let r = viewport.row_rect(row);
                let y = r.center().y;
                paint_kind(painter, pos2(r.left() + 18.0, y), file.kind, p);
                let text = match &file.old_path {
                    Some(old) => format!("{old} → {}", file.path),
                    None => file.path.clone(),
                };
                let stats = if file.binary {
                    vec![("bin".to_owned(), p.muted)]
                } else {
                    vec![
                        (format!("−{}", file.deletions), p.error),
                        (format!("+{}", file.additions), p.ok),
                    ]
                };
                let mut stats_w = 0.0;
                for (text, color) in stats {
                    let galley = painter.layout_no_wrap(text, theme::small(), color);
                    stats_w += galley.size().x + 6.0;
                    let at = pos2(r.right() - stats_w - 6.0, y - galley.size().y / 2.0);
                    painter.galley(at, galley, color);
                }
                let galley = painter.layout_job(line_job(
                    &text,
                    theme::body(),
                    p.ink,
                    r.width() - stats_w - 46.0,
                ));
                painter.galley(
                    pos2(r.left() + 32.0, y - galley.size().y / 2.0),
                    galley,
                    p.ink,
                );
            },
        );
        let selected = self.files.selected.and_then(|i| files.get(i));
        if let Some(file) = selected
            && let Some(target) = self.target(file)
            && self.diff.target.as_ref() != Some(&target)
        {
            self.diff.open(link, target, self.diff_options());
        }
        controls::context_menu(&out.response, |ui| {
            let Some(file) = selected else { return };
            if ui.button(tr(i18n::OPEN_FILE)).clicked() {
                acts.push(Action::OpenFile(file.path.clone()));
                ui.close();
            }
            if cfg!(windows) && ui.button(tr(i18n::OPEN_WITH)).clicked() {
                acts.push(Action::OpenWith(file.path.clone()));
                ui.close();
            }
            if ui.button(tr(i18n::SHOW_IN_EXPLORER)).clicked() {
                acts.push(Action::Reveal(file.path.clone()));
                ui.close();
            }
            if ui.button(tr(i18n::BLAME)).clicked() {
                acts.push(Action::Blame(file.path.clone()));
                ui.close();
            }
            if ui.button(tr(i18n::FILE_HISTORY)).clicked() {
                acts.push(Action::FileLog(file.path.clone()));
                ui.close();
            }
            if ui.button(tr(i18n::COPY_PATH)).clicked() {
                ui.ctx().copy_text(file.path.clone());
                ui.close();
            }
        });
    }
}

thread_local! {
    /// Diff options of the last frame, for diffs opened from events.
    static DIFF_OPTIONS: std::cell::RefCell<DiffOptions> = std::cell::RefCell::new(DiffOptions::default());
}

/// The letter of a change in a small coloured square.
pub fn paint_kind(painter: &Painter, center: Pos2, kind: ChangeKind, p: &Palette) {
    let color = kind_color(kind, p);
    let rect = Rect::from_center_size(center, vec2(16.0, 16.0));
    painter.rect_filled(rect, 4.0, color.gamma_multiply(0.2));
    painter.text(
        center,
        Align2::CENTER_CENTER,
        kind.letter().to_string(),
        egui::FontId::new(10.5, egui::FontFamily::Monospace),
        color,
    );
}

pub fn kind_color(kind: ChangeKind, p: &Palette) -> Color32 {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => p.ok,
        ChangeKind::Deleted | ChangeKind::Conflicted => p.error,
        ChangeKind::Renamed | ChangeKind::Copied => p.key,
        ChangeKind::Modified | ChangeKind::TypeChange => p.accent_ink,
    }
}
