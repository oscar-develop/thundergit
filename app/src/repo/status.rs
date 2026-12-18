//! File status: the staged and unstaged files (flat or as a tree), the diff of the one
//! selected, and the commit area.

use std::collections::BTreeSet;

use eframe::egui::{
    self, Align, Align2, Key, Layout, Modifiers, Panel, Pos2, Rect, RichText, Stroke, TextEdit, Ui,
    pos2, vec2,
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
use crate::widgets::icons;
use crate::widgets::list::{ListSpec, ListState, line_job};

const ROW: f32 = 22.0;
/// Git's advice for the first line of a message.
const SUMMARY_LIMIT: usize = 72;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl FileStatus {
    /// A new status arrived: the lists are rebuilt and the open diff is read again.
    pub fn update(&mut self, status: &Status, link: &UiLink<RepoCmd, RepoEvt>) {
        if self.entries == status.entries && self.built.is_some() {
            return;
        }
        self.entries = status.entries.clone();
        self.generation += 1;
        let Some((side, path)) = self.selected.clone() else {
            return;
        };
        let still = self
            .entries
            .iter()
            .find(|e| e.path == path)
            .and_then(|e| match side {
                Side::Staged => staged_kind(e),
                Side::Unstaged => unstaged_kind(e),
            });
        match still {
            Some(_) => self.diff.reload(link),
            None => {
                self.selected = None;
                self.diff.clear();
            }
        }
    }

    /// An operation went well; after a commit the message is cleared.
    pub fn op_succeeded(&mut self, name: &str) {
        if name == "commit" {
            self.message.clear();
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

    fn open(
        &mut self,
        side: Side,
        entry: &StatusEntry,
        link: &UiLink<RepoCmd, RepoEvt>,
        options: DiffOptions,
    ) {
        self.selected = Some((side, entry.path.clone()));
        let target = match side {
            Side::Staged => DiffTarget::Staged {
                path: entry.path.clone(),
            },
            Side::Unstaged => DiffTarget::Unstaged {
                path: entry.path.clone(),
                untracked: entry.is_untracked(),
            },
        };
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
                    .inner_margin(egui::Margin::symmetric(10, 8)),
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
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(i18n::FILES)).small().color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if cx.settings.file_tree {
                            tr(i18n::FLAT_LIST)
                        } else {
                            tr(i18n::TREE_VIEW)
                        };
                        if ui.small_button(label).clicked() {
                            cx.settings.file_tree = !cx.settings.file_tree;
                        }
                    });
                });
                let height = ui.available_height();
                Panel::top("staged-files")
                    .resizable(true)
                    .default_size(height * 0.42)
                    .size_range(70.0..=(height - 70.0).max(70.0))
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        self.list(ui, Side::Staged, data, link, options, acts)
                    });
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    self.list(ui, Side::Unstaged, data, link, options, acts)
                });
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
            let mode = match self.selected {
                Some((Side::Staged, _)) => Mode::Staged,
                Some((Side::Unstaged, _)) => Mode::Unstaged,
                None => Mode::ReadOnly,
            };
            if self.selected.is_none() {
                self.diff.clear();
            }
            self.diff.ui(ui, mode, cx.settings, link, acts);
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
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let (title, button, op) = match side {
                Side::Staged => (i18n::STAGED_FILES, i18n::UNSTAGE_ALL, Op::UnstageAll),
                Side::Unstaged => (i18n::UNSTAGED_FILES, i18n::STAGE_ALL, Op::StageAll),
            };
            ui.label(RichText::new(tr(title)).strong());
            ui.label(RichText::new(i18n::number(files)).small().color(p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(files > 0, egui::Button::new(tr(button)).small())
                    .clicked()
                {
                    acts.push(Action::Run(op));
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
        // The list's selection follows the file open in the diff.
        list.selected = selected_path.as_ref().and_then(|path| {
            rows.iter().position(|r| match r {
                Row::File { entry, .. } => entries[*entry].path == *path,
                Row::Folder { .. } => false,
            })
        });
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
                        let x = r.left() + 8.0 + *depth as f32 * 14.0;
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
                        let x = r.left() + 6.0 + *depth as f32 * 14.0;
                        paint_check(painter, pos2(x + 8.0, y), side == Side::Staged, p);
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
                    let check_x = out.viewport.rect.left() + 6.0 + *depth as f32 * 14.0 + 18.0;
                    if pos.x < check_x && out.response.clicked() {
                        acts.push(Action::Run(stage_toggle(side, &e)));
                    } else {
                        open = Some(e);
                    }
                }
            }
        }
        if let Some(row) = out.opened
            && let Some(Row::File { entry, .. }) = rows.get(row)
        {
            let e = entries[*entry].clone();
            if e.is_conflict() {
                acts.push(Action::Conflict(e.path));
            } else {
                acts.push(Action::Run(stage_toggle(side, &e)));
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
        // Space stages or unstages the selected file.
        if out.response.has_focus()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space))
            && let Some(path) = &selected_path
            && let Some(e) = self.entries.iter().find(|e| &e.path == path)
        {
            acts.push(Action::Run(stage_toggle(side, e)));
        }
        if let Some(e) = &open {
            self.open(side, e, link, options);
        }
        let menu_entry = self
            .selected
            .as_ref()
            .filter(|(s, _)| *s == side)
            .and_then(|(_, path)| self.entries.iter().find(|e| &e.path == path).cloned());
        out.response.context_menu(|ui| {
            if let Some(e) = &menu_entry {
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
                ui.menu_button(tr(i18n::RECENT_MESSAGES), |ui| {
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
            ui.checkbox(&mut self.amend, tr(i18n::AMEND))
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
                ui.checkbox(
                    &mut cx.settings.push_after_commit,
                    tr(i18n::PUSH_IMMEDIATELY),
                )
                .on_hover_text(format!("git push → {push_target}"));
            }
            ui.checkbox(&mut self.sign, tr(i18n::SIGN_COMMIT))
                .on_hover_text(tr(i18n::SIGN_HELP));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ready =
                    !self.message.trim().is_empty() && (staged > 0 || self.amend) && conflicts == 0;
                let button = ui
                    .add_enabled(ready, theme::primary_button(ui, tr(i18n::COMMIT)))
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

fn stage_toggle(side: Side, e: &StatusEntry) -> Op {
    match side {
        Side::Staged => Op::Unstage(vec![e.path.clone()]),
        Side::Unstaged => Op::Stage(vec![e.path.clone()]),
    }
}

fn paint_check(painter: &egui::Painter, center: Pos2, checked: bool, p: &crate::theme::Palette) {
    let rect = Rect::from_center_size(center, vec2(13.0, 13.0));
    if checked {
        painter.rect_filled(rect, 3.0, p.accent);
        icons::paint(painter, rect.shrink(1.0), &icons::CHECK, p.on_accent);
    } else {
        painter.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0, p.muted),
            egui::StrokeKind::Inside,
        );
    }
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
                        typed: None,
                    },
                );
            }
            ui.menu_button(tr(i18n::IGNORE), |ui| {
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
                        typed: None,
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
