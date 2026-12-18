//! Search in the history: by message, author, hash, path, or by the content of the changes
//! (`git log -S` and `-G`). The results stream in, and the selected commit opens below.

use eframe::egui::{self, Key, Panel, RichText, Stroke, Ui, pos2};
use thundergit_core::link::{RequestId, UiLink, Waker};
use thundergit_core::settings::Settings;
use thundergit_git::log::SearchQuery;
use thundergit_git::model::CommitRow;
use thundergit_git::{RepoCmd, RepoEvt};

use super::history::CommitPanel;
use super::{Action, Data, when};
use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::list::{ListSpec, ListState, line_job};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Field {
    #[default]
    Message,
    Author,
    /// `-S`: the number of occurrences of a text changes.
    Content,
    /// `-G`: a changed line matches a regular expression.
    Regex,
    Path,
    Hash,
}

impl Field {
    const ALL: [Self; 6] = [
        Self::Message,
        Self::Author,
        Self::Content,
        Self::Regex,
        Self::Path,
        Self::Hash,
    ];

    fn name(self) -> &'static str {
        tr(match self {
            Self::Message => i18n::SEARCH_MESSAGE,
            Self::Author => i18n::SEARCH_AUTHOR,
            Self::Content => i18n::SEARCH_CONTENT,
            Self::Regex => i18n::SEARCH_REGEX,
            Self::Path => i18n::SEARCH_PATH,
            Self::Hash => i18n::SEARCH_HASH,
        })
    }
}

/// The query for one field and a text.
pub fn query(field: Field, text: &str, all: bool) -> SearchQuery {
    let text = text.trim().to_owned();
    let mut q = SearchQuery {
        all,
        ..SearchQuery::default()
    };
    match field {
        Field::Message => q.message = text,
        Field::Author => q.author = text,
        Field::Content => q.content = text,
        Field::Regex => q.regex = text,
        Field::Path => q.path = text,
        Field::Hash => q.hash = text,
    }
    q
}

pub struct Search {
    pub field: Field,
    pub text: String,
    pub all: bool,
    pub rows: Vec<CommitRow>,
    req: Option<RequestId>,
    fresh: bool,
    pub done: bool,
    searched: bool,
    list: ListState,
    pub panel: CommitPanel,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            field: Field::Message,
            text: String::new(),
            all: true,
            rows: Vec::new(),
            req: None,
            fresh: false,
            done: true,
            searched: false,
            list: ListState::default(),
            panel: CommitPanel::new("search"),
        }
    }
}

impl Search {
    pub fn start(&mut self, link: &UiLink<RepoCmd, RepoEvt>) {
        let q = query(self.field, &self.text, self.all);
        if q.is_empty() {
            return;
        }
        self.req = Some(link.send(RepoCmd::Search(q)));
        self.fresh = true;
        self.done = false;
        self.searched = true;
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
                    self.list = ListState::default();
                }
                self.rows.extend(page.rows);
                self.done = page.done;
                if page.done {
                    self.req = None;
                }
                true
            }
            Some(RepoEvt::Failed(error)) if Some(id) == self.req => {
                self.req = None;
                self.done = true;
                *event = Some(RepoEvt::Failed(error));
                false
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
        let p = palette(ui);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            egui::ComboBox::from_id_salt("search-field")
                .selected_text(self.field.name())
                .show_ui(ui, |ui| {
                    for field in Field::ALL {
                        ui.selectable_value(&mut self.field, field, field.name());
                    }
                });
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .hint_text(tr(i18n::SEARCH_HINT))
                    .desired_width(320.0),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.checkbox(&mut self.all, tr(i18n::ALL_BRANCHES));
            let button = ui.add_enabled(
                !self.text.trim().is_empty(),
                theme::primary_button(ui, tr(i18n::SEARCH)),
            );
            if button.clicked() || enter {
                self.start(link);
            }
            if !self.done {
                ui.spinner();
                if ui.button(tr(i18n::CANCEL)).clicked() {
                    self.req = None;
                    self.done = true;
                }
            }
            if self.searched && self.done {
                ui.label(
                    RichText::new(i18n::count(
                        self.rows.len(),
                        i18n::COMMIT_ONE,
                        i18n::COMMIT_MANY,
                    ))
                    .small()
                    .color(p.muted),
                );
            }
        });
        let help = match self.field {
            Field::Content => Some(tr(i18n::SEARCH_CONTENT_HELP)),
            Field::Regex => Some(tr(i18n::SEARCH_REGEX_HELP)),
            _ => None,
        };
        if let Some(help) = help {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(help).small().color(p.muted));
            });
        }
        let height = ui.available_height();
        Panel::bottom("search-details")
            .resizable(true)
            .default_size(height * 0.5)
            .size_range(120.0..=(height - 100.0).max(120.0))
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| {
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.max_rect().top(),
                    Stroke::new(1.0, p.line),
                );
                self.panel.ui(ui, data, settings, link, acts);
            });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.rows.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    let text = if self.searched && self.done {
                        tr(i18n::NO_RESULTS)
                    } else {
                        tr(i18n::SEARCH_EMPTY)
                    };
                    ui.label(RichText::new(text).color(p.muted));
                });
                return;
            }
            commit_table(
                ui,
                "search-results",
                &self.rows,
                &mut self.list,
                data,
                &mut self.panel,
                link,
                acts,
            );
        });
    }
}

/// A list of commits without the graph: summary, author, date and hash.
#[allow(clippy::too_many_arguments)]
pub fn commit_table(
    ui: &mut Ui,
    salt: &str,
    rows: &[CommitRow],
    list: &mut ListState,
    data: &Data<'_>,
    panel: &mut CommitPanel,
    link: &UiLink<RepoCmd, RepoEvt>,
    acts: &mut Vec<Action>,
) {
    let p = palette(ui);
    let spec = ListSpec::fill(ui, super::history::ROW, rows.len());
    let out = list.show(
        ui,
        ui.scope_id().with(salt),
        &spec,
        |painter, viewport, row| {
            let commit = &rows[row];
            let r = viewport.row_rect(row);
            let y = r.center().y;
            let right = r.right();
            let cols = [
                (
                    right - 86.0,
                    commit.id.to_string()[..8].to_owned(),
                    p.muted,
                    theme::mono(),
                    80.0,
                ),
                (
                    right - 230.0,
                    commit.author.to_string(),
                    p.ink,
                    theme::small(),
                    140.0,
                ),
                (
                    right - 360.0,
                    when(commit.time),
                    p.muted,
                    theme::small(),
                    126.0,
                ),
            ];
            let mut x = r.left() + 10.0;
            if let Some(labels) = data.labels.get(&commit.id) {
                for label in labels.iter().take(3) {
                    x = super::history::paint_label(painter, pos2(x, y), label, p) + 4.0;
                }
            }
            let galley = painter.layout_job(line_job(
                &commit.summary,
                theme::body(),
                p.ink,
                (right - 370.0 - x).max(20.0),
            ));
            painter.galley(pos2(x, y - galley.size().y / 2.0), galley, p.ink);
            for (x, text, color, font, width) in cols {
                let galley = painter.layout_job(line_job(&text, font, color, width));
                painter.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
            }
        },
    );
    if let Some(selected) = list.selected.and_then(|i| rows.get(i))
        && panel.commit != Some(selected.id)
    {
        panel.show_commit(link, selected.id);
    }
    if let Some(row) = out.opened
        && let Some(commit) = rows.get(row)
    {
        acts.push(Action::ShowCommit(commit.id));
    }
    let selected = list
        .selected
        .and_then(|i| rows.get(i))
        .map(|c| (c.id, c.summary.clone()));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_field_fills_its_part_of_the_query() {
        let q = query(Field::Content, "  needle ", false);
        assert_eq!(q.content, "needle");
        assert!(!q.all && q.message.is_empty());
        assert!(query(Field::Path, "  ", true).is_empty());
        assert_eq!(query(Field::Hash, "abc", true).hash, "abc");
    }
}
