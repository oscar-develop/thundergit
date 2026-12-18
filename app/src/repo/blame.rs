//! Blame (who last changed each line) and the history of one file, as views that cover the
//! workspace until "Back".

use std::sync::mpsc;

use eframe::egui::{self, Align2, Panel, RichText, Stroke, Ui, pos2};
use thundergit_core::link::{RequestId, UiLink, Waker};
use thundergit_core::settings::Settings;
use thundergit_git::blame::BlameLine;
use thundergit_git::log::SearchQuery;
use thundergit_git::model::CommitRow;
use thundergit_git::{RepoCmd, RepoEvt};

use super::diff_view::{text_job, tok_color};
use super::history::{CommitPanel, lane_color};
use super::search::commit_table;
use super::{Action, Data, when};
use crate::highlight::{self, LineSpans};
use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::list::{ListSpec, ListState, line_job};

pub struct Blame {
    pub path: String,
    rev: Option<String>,
    req: Option<RequestId>,
    lines: Vec<BlameLine>,
    spans: Option<Vec<LineSpans>>,
    highlighting: Option<mpsc::Receiver<Option<Vec<LineSpans>>>>,
    error: Option<String>,
    list: ListState,
}

impl Blame {
    pub fn open(link: &UiLink<RepoCmd, RepoEvt>, path: String, rev: Option<String>) -> Self {
        let req = link.send(RepoCmd::Blame {
            path: path.clone(),
            rev: rev.clone(),
        });
        Self {
            path,
            rev,
            req: Some(req),
            lines: Vec::new(),
            spans: None,
            highlighting: None,
            error: None,
            list: ListState::default(),
        }
    }

    pub fn event(&mut self, id: RequestId, event: &mut Option<RepoEvt>) -> bool {
        match event.take() {
            Some(RepoEvt::Blame(_, lines)) if Some(id) == self.req => {
                self.req = None;
                if lines.len() <= highlight::MAX_LINES {
                    let texts: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
                    let path = self.path.clone();
                    let (tx, rx) = mpsc::channel();
                    let _ = std::thread::Builder::new()
                        .name("blame-colours".into())
                        .spawn(move || {
                            let _ =
                                tx.send(highlight::lines(&path, texts.iter().map(String::as_str)));
                        });
                    self.highlighting = Some(rx);
                }
                self.lines = lines;
                true
            }
            Some(RepoEvt::Failed(error)) if Some(id) == self.req => {
                self.req = None;
                self.error = Some(format!("{}\n{}", tr(error.title), error.detail));
                true
            }
            other => {
                *event = other;
                false
            }
        }
    }

    /// `true` when the user goes back.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) -> bool {
        let p = palette(ui);
        if let Some(rx) = &self.highlighting {
            match rx.try_recv() {
                Ok(spans) => {
                    self.spans = spans;
                    self.highlighting = None;
                }
                Err(mpsc::TryRecvError::Empty) => ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50)),
                Err(mpsc::TryRecvError::Disconnected) => self.highlighting = None,
            }
        }
        let mut back = false;
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            if ui.button(format!("← {}", tr(i18n::BACK))).clicked() {
                back = true;
            }
            ui.label(RichText::new(format!("{}: {}", tr(i18n::BLAME), self.path)).strong());
            if let Some(rev) = &self.rev {
                ui.label(RichText::new(super::short(rev)).monospace().color(p.muted));
            }
            if ui.button(tr(i18n::REFRESH)).clicked() {
                *self = Self::open(link, self.path.clone(), self.rev.clone());
            }
            if self.req.is_some() {
                ui.spinner();
            }
        });
        ui.separator();
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(p.error).monospace());
            return back;
        }
        let lines = &self.lines;
        let spans = self.spans.as_ref();
        let spec = ListSpec::fill(ui, 19.0, lines.len());
        let font = theme::mono();
        let out = self.list.show(
            ui,
            ui.scope_id().with("blame"),
            &spec,
            |painter, viewport, row| {
                let line = &lines[row];
                let r = viewport.row_rect(row);
                let y = r.center().y;
                // A coloured edge for each commit, so blocks can be told apart.
                let color = lane_color(line.id.as_bytes()[0] % 8, p);
                painter.vline(r.left() + 2.0, r.y_range(), Stroke::new(3.0, color));
                if line.first {
                    painter.hline(r.x_range(), r.top(), Stroke::new(1.0, p.line));
                    let info = format!("{}  {}", &line.id.to_string()[..8], line.author);
                    let galley = painter.layout_job(line_job(&info, theme::small(), p.ink, 200.0));
                    painter.galley(
                        pos2(r.left() + 10.0, y - galley.size().y / 2.0),
                        galley,
                        p.ink,
                    );
                    painter.text(
                        pos2(r.left() + 316.0, y),
                        Align2::RIGHT_CENTER,
                        when(line.time),
                        theme::small(),
                        p.muted,
                    );
                }
                painter.text(
                    pos2(r.left() + 366.0, y),
                    Align2::RIGHT_CENTER,
                    line.line.to_string(),
                    theme::small(),
                    p.muted,
                );
                let job = text_job(
                    &line.text,
                    spans.and_then(|s| s.get(row)),
                    &[],
                    egui::Color32::TRANSPARENT,
                    p,
                    &font,
                );
                let galley = painter.layout_job(job);
                painter.galley(
                    pos2(r.left() + 378.0, y - galley.size().y / 2.0),
                    galley,
                    tok_color(highlight::Tok::Plain, p),
                );
            },
        );
        let selected = self.list.selected.and_then(|i| lines.get(i));
        if let Some(row) = out.opened
            && let Some(line) = lines.get(row)
        {
            acts.push(Action::ShowCommit(line.id));
        }
        if let Some(line) = selected {
            out.response.clone().on_hover_text_at_pointer(format!(
                "{}\n{} · {}\n{}",
                &line.id.to_string()[..12],
                line.author,
                when(line.time),
                line.summary
            ));
        }
        let selected = selected.map(|l| (l.id, l.summary.clone()));
        out.response.context_menu(|ui| {
            let Some((id, summary)) = &selected else {
                return;
            };
            if ui.button(tr(i18n::SHOW_IN_HISTORY)).clicked() {
                acts.push(Action::ShowCommit(*id));
                ui.close();
            }
            if ui.button(tr(i18n::COPY_HASH)).clicked() {
                ui.ctx().copy_text(id.to_string());
                ui.close();
            }
            if ui.button(tr(i18n::COPY_MESSAGE)).clicked() {
                ui.ctx().copy_text(summary.clone());
                ui.close();
            }
        });
        back
    }
}

/// The commits that touched one file, following renames, with that file's diff below.
pub struct FileLog {
    pub path: String,
    req: Option<RequestId>,
    rows: Vec<CommitRow>,
    fresh: bool,
    done: bool,
    list: ListState,
    panel: CommitPanel,
}

impl FileLog {
    pub fn open(link: &UiLink<RepoCmd, RepoEvt>, path: String) -> Self {
        let req = link.send(RepoCmd::Search(SearchQuery {
            all: false,
            path: path.clone(),
            ..SearchQuery::default()
        }));
        let mut panel = CommitPanel::new("file-log");
        panel.prefer = Some(path.clone());
        Self {
            path,
            req: Some(req),
            rows: Vec::new(),
            fresh: true,
            done: false,
            list: ListState::default(),
            panel,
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
            Some(RepoEvt::Search(page)) if Some(id) == self.req => {
                if self.fresh {
                    self.fresh = false;
                    self.rows.clear();
                }
                self.rows.extend(page.rows);
                self.done = page.done;
                if page.done {
                    self.req = None;
                }
                if self.list.selected.is_none() && !self.rows.is_empty() {
                    self.list.selected = Some(0);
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
    ) -> bool {
        let p = palette(ui);
        let mut back = false;
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            if ui.button(format!("← {}", tr(i18n::BACK))).clicked() {
                back = true;
            }
            ui.label(RichText::new(format!("{}: {}", tr(i18n::FILE_HISTORY), self.path)).strong());
            ui.label(
                RichText::new(i18n::count(
                    self.rows.len(),
                    i18n::COMMIT_ONE,
                    i18n::COMMIT_MANY,
                ))
                .small()
                .color(p.muted),
            );
            if !self.done {
                ui.spinner();
            }
            if ui.button(tr(i18n::BLAME)).clicked() {
                acts.push(Action::Blame(self.path.clone()));
            }
        });
        let height = ui.available_height();
        Panel::bottom("file-log-details")
            .resizable(true)
            .default_size(height * 0.55)
            .size_range(120.0..=(height - 100.0).max(120.0))
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| self.panel.ui(ui, data, settings, link, acts));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.rows.is_empty() && self.done {
                ui.label(RichText::new(tr(i18n::NO_COMMITS)).color(p.muted));
                return;
            }
            commit_table(
                ui,
                "file-log",
                &self.rows,
                &mut self.list,
                data,
                &mut self.panel,
                link,
                acts,
            );
        });
        back
    }
}
