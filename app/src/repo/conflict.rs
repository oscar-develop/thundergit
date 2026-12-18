//! The conflict editor: each conflicting region with "ours" and "theirs" side by side (and the
//! base, when git has it), a choice per region, the result as it will be saved, and the result
//! editable by hand.

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use thundergit_core::link::{RequestId, UiLink};
use thundergit_git::conflict::{self, Chunk, ConflictSides, Pick};
use thundergit_git::ops::Op;
use thundergit_git::{RepoCmd, RepoEvt};

use super::Action;
use crate::i18n::{self, tr};
use crate::theme::{self, palette};

pub struct Editor {
    pub path: String,
    req: Option<RequestId>,
    sides: Option<ConflictSides>,
    chunks: Vec<Chunk>,
    picks: Vec<Pick>,
    /// The result edited by hand; `None` while it follows the choices.
    manual: Option<String>,
    show_base: bool,
    error: Option<String>,
}

impl Editor {
    pub fn open(link: &UiLink<RepoCmd, RepoEvt>, path: String) -> Self {
        let req = link.send(RepoCmd::Conflict(path.clone()));
        Self {
            path,
            req: Some(req),
            sides: None,
            chunks: Vec::new(),
            picks: Vec::new(),
            manual: None,
            show_base: false,
            error: None,
        }
    }

    pub fn event(&mut self, id: RequestId, event: &mut Option<RepoEvt>) -> bool {
        match event.take() {
            Some(RepoEvt::Conflict(sides)) if Some(id) == self.req => {
                self.req = None;
                self.chunks = conflict::parse_markers(&sides.merged);
                self.picks = vec![Pick::Unresolved; conflict::count(&self.chunks)];
                self.sides = Some(sides);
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

    fn result(&self) -> Option<String> {
        match &self.manual {
            Some(text) => Some(text.clone()),
            None => conflict::resolve(&self.chunks, &self.picks),
        }
    }

    /// `true` when the user goes back.
    #[allow(clippy::too_many_lines)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) -> bool {
        let p = palette(ui);
        let mut back = false;
        let resolved = self.result();
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            if ui.button(format!("← {}", tr(i18n::BACK))).clicked() {
                back = true;
            }
            ui.label(
                RichText::new(format!("{}: {}", tr(i18n::RESOLVE_CONFLICT), self.path)).strong(),
            );
            if self.req.is_some() {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let save = ui
                    .add_enabled(
                        resolved.is_some(),
                        theme::primary_button(ui, tr(i18n::SAVE_AND_RESOLVE)),
                    )
                    .on_disabled_hover_text(tr(i18n::CHOOSE_EVERY_REGION));
                if save.clicked()
                    && let Some(contents) = resolved.clone()
                {
                    acts.push(Action::Run(Op::WriteResolved {
                        path: self.path.clone(),
                        contents,
                    }));
                    back = true;
                }
                if ui.button(tr(i18n::MERGE_TOOL)).clicked() {
                    acts.push(Action::Run(Op::MergeTool {
                        path: self.path.clone(),
                        tool: None,
                    }));
                }
                if ui.button(tr(i18n::RESOLVE_THEIRS)).clicked() {
                    acts.push(Action::Run(Op::ResolveTheirs(vec![self.path.clone()])));
                    back = true;
                }
                if ui.button(tr(i18n::RESOLVE_OURS)).clicked() {
                    acts.push(Action::Run(Op::ResolveOurs(vec![self.path.clone()])));
                    back = true;
                }
                if ui.button(tr(i18n::REFRESH)).clicked() {
                    *self = Self::open(link, self.path.clone());
                }
            });
        });
        ui.separator();
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(p.error).monospace());
            return back;
        }
        let Some(sides) = &self.sides else {
            return back;
        };
        if sides.binary {
            ui.label(RichText::new(tr(i18n::BINARY_CONFLICT)).color(p.muted));
            return back;
        }
        let total = self.picks.len();
        let done = self
            .picks
            .iter()
            .filter(|p| **p != Pick::Unresolved)
            .count();
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(format!("{done}/{total} {}", tr(i18n::REGIONS_RESOLVED)));
            if ui.small_button(tr(i18n::ALL_OURS)).clicked() {
                self.picks.fill(Pick::Ours);
                self.manual = None;
            }
            if ui.small_button(tr(i18n::ALL_THEIRS)).clicked() {
                self.picks.fill(Pick::Theirs);
                self.manual = None;
            }
            if sides.base.is_some() {
                ui.checkbox(&mut self.show_base, tr(i18n::SHOW_BASE));
            }
            let mut manual = self.manual.is_some();
            if ui.checkbox(&mut manual, tr(i18n::EDIT_RESULT)).changed() {
                self.manual = manual.then(|| {
                    conflict::resolve(&self.chunks, &self.picks)
                        .unwrap_or_else(|| sides.merged.clone())
                });
            }
        });
        let height = ui.available_height();
        let mut picks = self.picks.clone();
        ScrollArea::vertical()
            .id_salt("conflict-regions")
            .max_height(height * 0.6)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut n = 0;
                for chunk in &self.chunks {
                    match chunk {
                        Chunk::Common(text) => {
                            let lines = text.lines().count();
                            if lines > 0 {
                                ui.label(
                                    RichText::new(format!(
                                        "… {}",
                                        i18n::count(lines, i18n::COMMON_LINE, i18n::COMMON_LINES)
                                    ))
                                    .small()
                                    .color(p.muted),
                                );
                            }
                        }
                        Chunk::Conflict {
                            ours,
                            base,
                            theirs,
                            ours_label,
                            theirs_label,
                        } => {
                            let index = n;
                            n += 1;
                            egui::Frame::new()
                                .stroke(egui::Stroke::new(1.0, p.line))
                                .corner_radius(6.0)
                                .inner_margin(8.0)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "{} {}",
                                                tr(i18n::REGION),
                                                index + 1
                                            ))
                                            .strong(),
                                        );
                                        for (pick, name) in [
                                            (Pick::Ours, i18n::USE_OURS),
                                            (Pick::Theirs, i18n::USE_THEIRS),
                                            (Pick::OursThenTheirs, i18n::OURS_THEN_THEIRS),
                                            (Pick::TheirsThenOurs, i18n::THEIRS_THEN_OURS),
                                        ] {
                                            if ui
                                                .selectable_label(picks[index] == pick, tr(name))
                                                .clicked()
                                            {
                                                picks[index] = pick;
                                            }
                                        }
                                        if base.is_some()
                                            && ui
                                                .selectable_label(
                                                    picks[index] == Pick::Base,
                                                    tr(i18n::USE_BASE),
                                                )
                                                .clicked()
                                        {
                                            picks[index] = Pick::Base;
                                        }
                                    });
                                    let columns = if self.show_base && base.is_some() {
                                        3
                                    } else {
                                        2
                                    };
                                    ui.columns(columns, |cols| {
                                        side(
                                            &mut cols[0],
                                            &format!("{} ({ours_label})", tr(i18n::OURS)),
                                            ours,
                                            p.ok,
                                        );
                                        if columns == 3 {
                                            side(
                                                &mut cols[1],
                                                tr(i18n::BASE),
                                                base.as_deref().unwrap_or(""),
                                                p.muted,
                                            );
                                        }
                                        side(
                                            &mut cols[columns - 1],
                                            &format!("{} ({theirs_label})", tr(i18n::THEIRS)),
                                            theirs,
                                            p.key,
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        }
                    }
                }
            });
        if picks != self.picks {
            self.picks = picks;
            self.manual = None;
        }
        ui.separator();
        ui.label(RichText::new(tr(i18n::RESULT)).strong());
        ScrollArea::vertical()
            .id_salt("conflict-result")
            .auto_shrink([false, false])
            .show(ui, |ui| match &mut self.manual {
                Some(text) => {
                    ui.add(
                        TextEdit::multiline(text)
                            .font(theme::mono())
                            .desired_width(f32::INFINITY),
                    );
                }
                None => match &resolved {
                    Some(text) => {
                        let mut shown = text.as_str();
                        ui.add(
                            TextEdit::multiline(&mut shown)
                                .font(theme::mono())
                                .desired_width(f32::INFINITY),
                        );
                    }
                    None => {
                        ui.label(RichText::new(tr(i18n::CHOOSE_EVERY_REGION)).color(p.muted));
                    }
                },
            });
        back
    }
}

fn side(ui: &mut Ui, title: &str, text: &str, color: egui::Color32) {
    ui.label(RichText::new(title).small().color(color));
    let mut shown = text;
    ui.add(
        TextEdit::multiline(&mut shown)
            .font(theme::mono())
            .desired_rows(1)
            .desired_width(f32::INFINITY),
    );
}
