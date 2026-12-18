//! A gallery of the pieces of the interface, without a repository: icons, colours, badges, a
//! sample graph, a diff and a conflict. Opened with `--gallery`, for checking the look of both
//! themes in one place.

use eframe::egui::{self, Rect, RichText, ScrollArea, Sense, Ui, pos2, vec2};
use thundergit_core::settings::Settings;
use thundergit_core::settings::ThemeChoice;
use thundergit_git::graph::GraphBuilder;
use thundergit_git::{ChangeKind, Oid, RefKind, RefLabel};

use crate::highlight;
use crate::i18n::{self, tr};
use crate::repo::diff_view::{text_job, tok_color};
use crate::repo::history::{ROW, paint_graph, paint_kind, paint_label};
use crate::theme::{self, palette};
use crate::widgets::icons;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scene {
    #[default]
    Basics,
    Graph,
    Diff,
}

#[derive(Default)]
pub struct Gallery {
    scene: Scene,
}

fn oid(n: u8) -> Oid {
    let mut bytes = [0u8; 20];
    bytes[0] = n;
    bytes[19] = n.wrapping_mul(7);
    Oid::from_bytes_or_panic(&bytes)
}

const SAMPLE: &str = "use std::collections::HashMap;\n\n/// Counts the words of a text.\npub fn count(text: &str) -> HashMap<&str, usize> {\n    let mut words = HashMap::new();\n    for word in text.split_whitespace() {\n        *words.entry(word).or_insert(0) += 1;\n    }\n    words // 42 and \"done\"\n}\n";

impl Gallery {
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut Settings) {
        egui::Frame::new()
            .inner_margin(egui::Margin::same(20))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr(i18n::GALLERY)).size(20.0).strong());
                    ui.add_space(20.0);
                    for (scene, name) in [
                        (Scene::Basics, "Basics"),
                        (Scene::Graph, "Graph"),
                        (Scene::Diff, "Diff"),
                    ] {
                        ui.selectable_value(&mut self.scene, scene, name);
                    }
                    ui.add_space(20.0);
                    let before = settings.theme;
                    ui.selectable_value(
                        &mut settings.theme,
                        ThemeChoice::Light,
                        tr(i18n::THEME_LIGHT),
                    );
                    ui.selectable_value(
                        &mut settings.theme,
                        ThemeChoice::Dark,
                        tr(i18n::THEME_DARK),
                    );
                    if settings.theme != before {
                        theme::apply(ui.ctx(), settings.theme, settings.zoom_percent);
                    }
                });
                ui.add_space(10.0);
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.scene {
                        Scene::Basics => basics(ui),
                        Scene::Graph => graph(ui),
                        Scene::Diff => diff(ui),
                    });
            });
    }
}

fn basics(ui: &mut Ui) {
    let p = palette(ui);
    ui.label(RichText::new("Icons").strong());
    ui.horizontal_wrapped(|ui| {
        for icon in icons::ALL {
            let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            icons::paint(ui.painter(), rect.shrink(4.0), icon, p.ink);
        }
    });
    ui.add_space(12.0);
    ui.label(RichText::new("Palette").strong());
    ui.horizontal_wrapped(|ui| {
        for (name, color) in [
            ("bg", p.bg),
            ("panel", p.panel),
            ("raised", p.raised),
            ("line", p.line),
            ("ink", p.ink),
            ("muted", p.muted),
            ("accent", p.accent),
            ("accent_ink", p.accent_ink),
            ("selection", p.selection),
            ("error", p.error),
            ("ok", p.ok),
        ] {
            ui.vertical(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(64.0, 36.0), Sense::hover());
                ui.painter().rect_filled(rect, 6.0, color);
                ui.painter().rect_stroke(
                    rect,
                    6.0,
                    egui::Stroke::new(1.0, p.line),
                    egui::StrokeKind::Inside,
                );
                ui.label(RichText::new(name).small().color(p.muted));
            });
        }
    });
    ui.add_space(12.0);
    ui.label(RichText::new("Labels").strong());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let mut x = rect.left();
    for (kind, name) in [
        (RefKind::Head, "main"),
        (RefKind::Branch, "feature/login"),
        (RefKind::Remote, "origin/main"),
        (RefKind::Tag, "v1.2.0"),
        (RefKind::Stash, "stash@{0}"),
    ] {
        let label = RefLabel {
            kind,
            name: name.into(),
        };
        x += paint_label(ui.painter(), pos2(x, rect.center().y), &label, p) + 6.0;
    }
    ui.add_space(8.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    for (i, kind) in [
        ChangeKind::Added,
        ChangeKind::Modified,
        ChangeKind::Deleted,
        ChangeKind::Renamed,
        ChangeKind::Untracked,
        ChangeKind::Conflicted,
    ]
    .into_iter()
    .enumerate()
    {
        paint_kind(
            ui.painter(),
            pos2(rect.left() + 10.0 + i as f32 * 26.0, rect.center().y),
            kind,
            p,
        );
    }
    ui.add_space(12.0);
    ui.label(RichText::new("Buttons").strong());
    ui.horizontal(|ui| {
        let _ = ui.add(theme::primary_button(ui, tr(i18n::COMMIT)));
        let _ = ui.button(tr(i18n::CANCEL));
        let _ = ui.add_enabled(false, egui::Button::new(tr(i18n::PUSH)));
        ui.spinner();
        ui.add(
            egui::ProgressBar::new(0.42)
                .desired_width(180.0)
                .show_percentage(),
        );
    });
}

fn graph(ui: &mut Ui) {
    let p = palette(ui);
    // main with a feature branch, a merge and a second branch still open.
    let commits: &[(u8, &[u8], &str)] = &[
        (10, &[9, 8], "Merge branch 'feature/login'"),
        (9, &[7], "Update the README"),
        (8, &[6], "Login form validation"),
        (11, &[7], "Spike: new cache"),
        (6, &[5], "Login form"),
        (7, &[5], "Fix the tests on Windows"),
        (5, &[4], "Add the settings page"),
        (4, &[], "Initial commit"),
    ];
    let mut builder = GraphBuilder::default();
    for (n, parents, summary) in commits {
        let parents: Vec<Oid> = parents.iter().map(|&p| oid(p)).collect();
        let row = builder.push(oid(*n), &parents);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let graph = Rect::from_min_size(rect.min, vec2(90.0, ROW));
        paint_graph(ui.painter(), graph, &row, *n == 10, p);
        ui.painter().text(
            pos2(graph.right() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            *summary,
            theme::body(),
            p.ink,
        );
    }
}

fn diff(ui: &mut Ui) {
    let p = palette(ui);
    let spans = highlight::lines("sample.rs", SAMPLE.lines()).unwrap_or_default();
    for (i, line) in SAMPLE.lines().enumerate() {
        let (sign, fill) = match i {
            3 => ("-", p.error.gamma_multiply(0.16)),
            4 | 5 => ("+", p.ok.gamma_multiply(0.16)),
            _ => (" ", egui::Color32::TRANSPARENT),
        };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, fill);
        ui.painter().text(
            pos2(rect.left() + 4.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            sign,
            theme::mono(),
            p.muted,
        );
        let job = text_job(line, spans.get(i), &[], p.accent, p, &theme::mono());
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            pos2(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0),
            galley,
            p.ink,
        );
    }
    let _ = tok_color;
}
