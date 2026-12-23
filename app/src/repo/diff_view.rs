//! The diff of one file: unified or side by side, with syntax colours, the words that changed
//! inside a line, and, in the file status, staging, unstaging or discarding by hunk and by
//! line. Binary images are shown before and after.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Ui,
    pos2, text::LayoutJob, text::TextFormat, vec2,
};
use thundergit_core::link::{RequestId, UiLink, Waker};
use thundergit_git::diff::{self, DiffOptions, DiffTarget, FileDiff, LineKind, Selection};
use thundergit_git::ops::Op;
use thundergit_git::{RepoCmd, RepoEvt};
use tokio::sync::oneshot::{self, error::TryRecvError};

use super::Action;
use crate::highlight::{self, LineSpans, Tok};
use crate::i18n::{self, tr};
use crate::theme::{self, Palette, palette};
use crate::widgets::controls;
use crate::widgets::icons;
use crate::widgets::scroll::VirtualScroll;

const ROW: f32 = 19.0;
/// Characters shown of a very long line.
const MAX_SHOWN: usize = 1_000;

/// What can be done with the lines of the diff on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A commit or a comparison: only reading.
    ReadOnly,
    /// Working tree against the index: stage or discard.
    Unstaged,
    /// Index against HEAD: unstage.
    Staged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A hunk header.
    Header(usize),
    Line(usize, usize),
    /// Side by side: what was on the left and what is on the right.
    Pair(usize, Option<usize>, Option<usize>),
}

/// Text chosen by dragging: from `anchor` to `head`, each a row and a character, on one side
/// (0 is the unified view or the left, 1 the right).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TextSel {
    side: usize,
    anchor: (usize, usize),
    head: (usize, usize),
}

impl TextSel {
    fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// Characters chosen in `row`, `None` if none.
    fn cols(&self, row: usize, side: usize) -> Option<Range<usize>> {
        let ((r0, c0), (r1, c1)) = self.ordered();
        if side != self.side || row < r0 || row > r1 || self.anchor == self.head {
            return None;
        }
        let start = if row == r0 { c0 } else { 0 };
        let end = if row == r1 { c1 } else { usize::MAX };
        Some(start..end)
    }
}

/// Colours of each line, computed away from the window.
type Spans = Vec<Vec<LineSpans>>;

struct Images {
    old: Option<RequestId>,
    new: Option<RequestId>,
    old_tex: Option<Result<TextureHandle, String>>,
    new_tex: Option<Result<TextureHandle, String>>,
    decoding: Vec<(bool, oneshot::Receiver<Result<egui::ColorImage, String>>)>,
}

pub struct DiffView {
    salt: &'static str,
    /// Width of the buttons on the right of the toolbar last frame, so the path leaves them room.
    buttons_width: f32,
    pub target: Option<DiffTarget>,
    options: DiffOptions,
    req: Option<RequestId>,
    /// What is on screen is about to be replaced: its lines can't be staged.
    pub stale: bool,
    pub diff: Option<Arc<FileDiff>>,
    pub error: Option<String>,
    rows: Vec<Row>,
    rows_side_by_side: bool,
    spans: Option<Spans>,
    highlighting: Option<oneshot::Receiver<Option<Spans>>>,
    pub selection: Selection,
    anchor: Option<(usize, usize)>,
    scroll: VirtualScroll,
    images: Option<Images>,
    /// Text chosen by dragging, to copy.
    text_sel: Option<TextSel>,
    /// The line under the pointer when the context menu opened.
    menu_line: Option<(usize, usize)>,
    /// Longest line, for the horizontal scroll.
    widest: usize,
}

impl DiffView {
    pub fn new(salt: &'static str) -> Self {
        Self {
            salt,
            buttons_width: 200.0,
            target: None,
            options: DiffOptions::default(),
            req: None,
            stale: false,
            diff: None,
            error: None,
            rows: Vec::new(),
            rows_side_by_side: false,
            spans: None,
            highlighting: None,
            selection: Selection::new(),
            anchor: None,
            scroll: VirtualScroll::default(),
            text_sel: None,
            menu_line: None,
            images: None,
            widest: 0,
        }
    }

    /// Shows another file, or the same one read again.
    pub fn open(
        &mut self,
        link: &UiLink<RepoCmd, RepoEvt>,
        target: DiffTarget,
        options: DiffOptions,
    ) {
        let same = self.target.as_ref() == Some(&target);
        if !same {
            self.diff = None;
            self.spans = None;
            self.scroll = VirtualScroll::default();
            self.images = None;
        }
        self.selection.clear();
        self.anchor = None;
        self.error = None;
        self.text_sel = None;
        self.options = options;
        self.stale = false;
        self.req = Some(link.send(RepoCmd::Diff {
            target: target.clone(),
            options,
        }));
        self.target = Some(target);
    }

    /// Reads the file again, if one is shown (after the working tree changed). What is on screen,
    /// with what is chosen in it, stays until the answer comes, and after it if nothing changed.
    pub fn reload(&mut self, link: &UiLink<RepoCmd, RepoEvt>) {
        if let Some(target) = self.target.clone() {
            let options = self.options;
            self.req = Some(link.send(RepoCmd::Diff { target, options }));
        }
    }

    /// The same file is now compared with something else (it was staged, for example). What is on
    /// screen stays until the answer comes, but only to be read.
    pub fn retarget(&mut self, link: &UiLink<RepoCmd, RepoEvt>, target: DiffTarget) {
        self.stale = true;
        self.selection.clear();
        self.anchor = None;
        self.target = Some(target);
        self.reload(link);
    }

    /// Whether an answer is on its way.
    pub fn reading(&self) -> bool {
        self.req.is_some()
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.salt);
    }

    /// Takes the events meant for this view. `true` if it was one of them.
    pub fn event(
        &mut self,
        id: RequestId,
        event: &mut Option<RepoEvt>,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        link: &UiLink<RepoCmd, RepoEvt>,
    ) -> bool {
        match event.take() {
            Some(RepoEvt::Diff(target, diff)) if Some(id) == self.req => {
                self.req = None;
                if self.target.as_ref() != Some(&target) {
                    return true;
                }
                self.stale = false;
                self.loaded(*diff, runtime, waker, link);
                true
            }
            Some(RepoEvt::Failed(error)) if Some(id) == self.req => {
                self.req = None;
                self.stale = false;
                self.error = Some(format!("{}\n{}", tr(error.title), error.detail));
                true
            }
            Some(RepoEvt::Blob { data, .. })
                if self
                    .images
                    .as_ref()
                    .is_some_and(|i| i.old == Some(id) || i.new == Some(id)) =>
            {
                if let Some(images) = &mut self.images {
                    let old = images.old == Some(id);
                    if old {
                        images.old = None;
                    } else {
                        images.new = None;
                    }
                    let (tx, rx) = oneshot::channel();
                    let waker = Arc::clone(waker);
                    runtime.spawn_blocking(move || {
                        let decoded = match data {
                            Some(bytes) => decode(&bytes),
                            None => Err(tr(i18n::IMAGE_TOO_BIG).to_owned()),
                        };
                        let _ = tx.send(decoded);
                        waker();
                    });
                    images.decoding.push((old, rx));
                }
                true
            }
            other => {
                *event = other;
                false
            }
        }
    }

    fn loaded(
        &mut self,
        diff: FileDiff,
        runtime: &tokio::runtime::Handle,
        waker: &Waker,
        link: &UiLink<RepoCmd, RepoEvt>,
    ) {
        self.error = None;
        // An image can be another one with the same diff.
        if !diff.binary
            && let Some(shown) = &mut self.diff
            && !shown.binary
            && shown.path == diff.path
            && shown.hunks == diff.hunks
            && !diff.hunks.is_empty()
        {
            // The same lines, maybe against another version: they keep their colours.
            if **shown != diff {
                *shown = Arc::new(diff);
            }
            return;
        }
        // The lines are others: what was chosen would stage or copy something else.
        self.selection.clear();
        self.anchor = None;
        self.text_sel = None;
        self.menu_line = None;
        self.spans = None;
        let shown = self.images.take();
        let diff = Arc::new(diff);
        self.widest = diff
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .map(|l| l.text.len().min(MAX_SHOWN))
            .max()
            .unwrap_or(0);
        self.rows.clear();
        if diff.binary && is_image(&diff.path) {
            if let Some(target) = &self.target {
                let (old_rev, new_rev) = target.sides();
                let path = target.path().to_owned();
                let old_path = match target {
                    DiffTarget::Commit { old_path, .. } | DiffTarget::Range { old_path, .. } => {
                        old_path.clone().unwrap_or_else(|| path.clone())
                    }
                    _ => path.clone(),
                };
                let old = (!diff.new_file && old_rev.is_some()).then(|| {
                    link.send(RepoCmd::Blob {
                        rev: old_rev,
                        path: old_path,
                    })
                });
                let new = (!diff.deleted_file).then(|| {
                    link.send(RepoCmd::Blob {
                        rev: new_rev,
                        path: path.clone(),
                    })
                });
                // The ones on screen stay until the new ones are read.
                let (old_tex, new_tex) = shown.map_or((None, None), |i| (i.old_tex, i.new_tex));
                self.images = Some(Images {
                    old_tex: old_tex.filter(|_| old.is_some()),
                    new_tex: new_tex.filter(|_| new.is_some()),
                    old,
                    new,
                    decoding: Vec::new(),
                });
            }
        } else if diff.line_count() <= highlight::MAX_LINES && highlight::supported(&diff.path) {
            let (tx, rx) = oneshot::channel();
            let waker = Arc::clone(waker);
            let for_thread = Arc::clone(&diff);
            runtime.spawn_blocking(move || {
                let _ = tx.send(spans_of(&for_thread));
                waker();
            });
            self.highlighting = Some(rx);
        }
        self.diff = Some(diff);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &mut self.highlighting {
            match rx.try_recv() {
                Ok(spans) => {
                    self.spans = spans;
                    self.highlighting = None;
                }
                Err(TryRecvError::Closed) => self.highlighting = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(images) = &mut self.images {
            let path = self.target.as_ref().map_or("", |t| t.path()).to_owned();
            images.decoding.retain_mut(|(old, rx)| match rx.try_recv() {
                Ok(decoded) => {
                    let tex = decoded.map(|image| {
                        let name = format!("diff-{}-{path}", if *old { "old" } else { "new" });
                        ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
                    });
                    if *old {
                        images.old_tex = Some(tex);
                    } else {
                        images.new_tex = Some(tex);
                    }
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Closed) => false,
            });
        }
    }

    /// The patch of the lines chosen, or of the hunk if `hunk` is given.
    fn patch(&self, hunk: Option<usize>, reverse: bool) -> Option<String> {
        let diff = self.diff.as_ref()?;
        let selection = match hunk {
            Some(h) => diff::hunk_selection(diff, h),
            None => self.selection.clone(),
        };
        diff::build_patch(diff, &selection, reverse)
    }

    /// Draws the toolbar and the diff. Settings that change here (side by side, whitespace,
    /// context) are written back in `settings`.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        settings: &mut thundergit_core::settings::Settings,
        link: &UiLink<RepoCmd, RepoEvt>,
        acts: &mut Vec<Action>,
    ) {
        self.poll(ui.ctx());
        let p = palette(ui);
        let Some(target) = self.target.clone() else {
            controls::empty_state(ui, &icons::FILE, tr(i18n::NO_FILE_SELECTED), "");
            return;
        };

        // Toolbar: the file, the options and the actions on the lines chosen.
        controls::view_bar(ui, |ui| {
            // The path takes what the buttons leave and is cut with an ellipsis: a long one
            // must never push them out of the window.
            let counts = self.diff.as_ref().map(|d| count(d));
            let room = ui.available_width() - self.buttons_width - 90.0;
            ui.scope(|ui| {
                ui.set_max_width(room.max(40.0));
                ui.add(
                    egui::Label::new(RichText::new(target.path()).font(theme::semibold(13.5)))
                        .truncate(),
                )
                .on_hover_text(target.path());
            });
            if let Some((added, removed)) = counts {
                ui.label(RichText::new(format!("+{added}")).color(p.ok).small());
                ui.label(RichText::new(format!("−{removed}")).color(p.error).small());
            }
            let right = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                let mut options = DiffOptions {
                    context: settings.diff_context,
                    ignore_whitespace: settings.ignore_whitespace,
                };
                let button = icons::icon_button(ui, &icons::SLIDERS, tr(i18n::DIFF_OPTIONS));
                controls::panel_of(&button, |ui| {
                    controls::toggle(
                        ui,
                        &mut options.ignore_whitespace,
                        tr(i18n::IGNORE_WHITESPACE),
                    );
                    ui.horizontal(|ui| {
                        ui.label(tr(i18n::CONTEXT_LINES));
                        ui.add(egui::DragValue::new(&mut options.context).range(0..=50));
                    });
                });
                controls::segmented(
                    ui,
                    "diff-sides",
                    &mut settings.side_by_side,
                    &[(false, tr(i18n::UNIFIED)), (true, tr(i18n::SIDE_BY_SIDE))],
                );
                if options.context != settings.diff_context
                    || options.ignore_whitespace != settings.ignore_whitespace
                {
                    settings.diff_context = options.context;
                    settings.ignore_whitespace = options.ignore_whitespace;
                }
                if options != self.options && self.req.is_none() {
                    self.open(link, target.clone(), options);
                }
                if !self.selection.is_empty() && !options.ignore_whitespace {
                    self.selection_buttons(ui, mode, acts);
                }
                // Only what the buttons took, not the free space the layout was given.
                ui.min_rect().width()
            });
            self.buttons_width = right.inner;
        });

        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(p.error).monospace());
            return;
        }
        let Some(diff) = self.diff.clone() else {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.spinner();
            });
            return;
        };
        if diff.binary {
            self.binary(ui, &diff);
            return;
        }
        if diff.is_empty() {
            let text = if diff.header.iter().any(|h| h.starts_with("old mode")) {
                tr(i18n::MODE_CHANGED)
            } else if self.options.ignore_whitespace {
                tr(i18n::ONLY_WHITESPACE)
            } else {
                tr(i18n::NO_CHANGES)
            };
            controls::empty_state(ui, &icons::FILE, text, "");
            return;
        }
        if diff.truncated {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(i18n::DIFF_TRUNCATED))
                        .color(p.accent_ink)
                        .small(),
                );
            });
        }
        if self.rows.is_empty() || self.rows_side_by_side != settings.side_by_side {
            self.rows = rows(&diff, settings.side_by_side);
            self.rows_side_by_side = settings.side_by_side;
        }
        // Whitespace-blind patches don't apply: lines can only be chosen in a normal diff.
        let editable = mode != Mode::ReadOnly && !self.options.ignore_whitespace;
        self.lines(ui, &diff, mode, editable, settings.side_by_side, acts);
    }

    fn selection_buttons(&mut self, ui: &mut Ui, mode: Mode, acts: &mut Vec<Action>) {
        match mode {
            Mode::Unstaged => {
                if ui.button(tr(i18n::DISCARD_LINES)).clicked()
                    && let Some(patch) = self.patch(None, true)
                {
                    acts.push(Action::Ask {
                        title: tr(i18n::DISCARD_LINES).to_owned(),
                        body: tr(i18n::DISCARD_LINES_BODY).to_owned(),
                        button: tr(i18n::DISCARD).to_owned(),
                        op: Op::ApplyPatch {
                            patch,
                            cached: false,
                            reverse: true,
                        },
                        twice: false,
                    });
                }
                if ui
                    .add(theme::primary_button(ui, tr(i18n::STAGE_LINES)))
                    .clicked()
                    && let Some(patch) = self.patch(None, false)
                {
                    acts.push(Action::Run(Op::ApplyPatch {
                        patch,
                        cached: true,
                        reverse: false,
                    }));
                    self.selection.clear();
                }
            }
            Mode::Staged => {
                if ui
                    .add(theme::primary_button(ui, tr(i18n::UNSTAGE_LINES)))
                    .clicked()
                    && let Some(patch) = self.patch(None, true)
                {
                    acts.push(Action::Run(Op::ApplyPatch {
                        patch,
                        cached: true,
                        reverse: true,
                    }));
                    self.selection.clear();
                }
            }
            Mode::ReadOnly => {}
        }
        if ui.button(tr(i18n::CLEAR_SELECTION)).clicked() {
            self.selection.clear();
        }
    }

    fn binary(&mut self, ui: &mut Ui, diff: &FileDiff) {
        let p = palette(ui);
        let Some(images) = &self.images else {
            controls::empty_state(ui, &icons::FILE, tr(i18n::BINARY_FILE), "");
            return;
        };
        let sides = [
            (tr(i18n::BEFORE), &images.old_tex, images.old.is_some()),
            (tr(i18n::AFTER), &images.new_tex, images.new.is_some()),
        ];
        let width = (ui.available_width() / 2.0 - 16.0).max(80.0);
        ui.horizontal_top(|ui| {
            for (i, (title, tex, loading)) in sides.into_iter().enumerate() {
                let missing = (i == 0 && diff.new_file) || (i == 1 && diff.deleted_file);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.label(RichText::new(title).strong());
                    match tex {
                        _ if missing => {
                            ui.label(RichText::new("—").color(p.muted));
                        }
                        Some(Ok(tex)) => {
                            let size = tex.resolution_vec2();
                            let scale = (width / size.x).min(1.0);
                            ui.image((tex.id(), size * scale));
                            ui.label(
                                RichText::new(format!("{} × {}", size.x, size.y))
                                    .small()
                                    .color(p.muted),
                            );
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(e).color(p.error).small());
                        }
                        None if loading || !images.decoding.is_empty() => {
                            ui.spinner();
                        }
                        None => {
                            ui.label(RichText::new("—").color(p.muted));
                        }
                    }
                });
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn lines(
        &mut self,
        ui: &mut Ui,
        diff: &FileDiff,
        mode: Mode,
        editable: bool,
        side_by_side: bool,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        let font = theme::mono();
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let gutter = if side_by_side { 44.0 } else { 88.0 };
        let rect = ui.available_rect_before_wrap();
        let content_width = if side_by_side {
            rect.width()
        } else {
            gutter + 24.0 + self.widest as f32 * char_w
        };
        let id = ui.scope_id().with(("diff", self.salt));
        ui.allocate_rect(rect, Sense::hover());
        let viewport = self
            .scroll
            .show(ui, id, rect, ROW, self.rows.len(), content_width);
        let response = ui.interact(viewport.rect, id.with("lines"), Sense::click_and_drag());
        let painter = ui.painter_at(viewport.rect);
        // Where the text of each side starts, to turn a pointer into a character.
        let half = viewport.rect.width() / 2.0;
        let origin = |side: usize| {
            if side_by_side {
                viewport.rect.left() + half * side as f32 + gutter
            } else {
                viewport.rect.left() + gutter - viewport.x + 18.0
            }
        };
        let side_at = |x: f32| usize::from(side_by_side && x >= viewport.rect.center().x);
        let text_sel = self.text_sel;
        let hover_row = response.hover_pos().and_then(|pos| viewport.row_at(pos.y));
        let spans = self.spans.as_ref();
        let mut header_action = None;
        for row in viewport.rows.clone() {
            let row_rect = viewport.row_rect(row);
            match self.rows[row] {
                Row::Header(h) => {
                    let hunk = &diff.hunks[h];
                    painter.rect_filled(row_rect, 0.0, p.raised);
                    painter.text(
                        pos2(row_rect.left() + 8.0, row_rect.center().y),
                        Align2::LEFT_CENTER,
                        &hunk.header,
                        font.clone(),
                        p.muted,
                    );
                    if editable {
                        let buttons = match mode {
                            Mode::Unstaged => vec![
                                (tr(i18n::STAGE_HUNK), false, false),
                                (tr(i18n::DISCARD_HUNK), true, true),
                            ],
                            Mode::Staged => vec![(tr(i18n::UNSTAGE_HUNK), true, false)],
                            Mode::ReadOnly => Vec::new(),
                        };
                        let mut right = row_rect.right() - 6.0;
                        for (text, reverse, discard) in buttons {
                            let galley =
                                painter.layout_no_wrap(text.to_owned(), theme::small(), p.ink);
                            let w = galley.size().x + 22.0;
                            let at = Rect::from_min_max(
                                pos2(right - w, row_rect.top() + 1.5),
                                pos2(right, row_rect.bottom() - 1.5),
                            );
                            right -= w + 6.0;
                            let button = ui.put(
                                at,
                                egui::Button::new(RichText::new(text).small())
                                    .small()
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                            if button.clicked() {
                                header_action = Some((h, reverse, discard));
                            }
                        }
                    }
                }
                Row::Line(h, i) => {
                    let line = &diff.hunks[h].lines[i];
                    let selected = self.selection.contains(&(h, i));
                    let shown = spans.and_then(|s| s.get(h)).and_then(|s| s.get(i));
                    paint_unified(
                        &painter,
                        row_rect,
                        viewport.x,
                        gutter,
                        line,
                        shown,
                        selected,
                        hover_row == Some(row) && editable && changed(line.kind),
                        p,
                        &font,
                        text_sel.and_then(|s| s.cols(row, 0)).map(|c| (c, char_w)),
                    );
                }
                Row::Pair(h, left, right) => {
                    let half = row_rect.width() / 2.0;
                    let sides = [
                        (left, Rect::from_min_size(row_rect.min, vec2(half, ROW))),
                        (
                            right,
                            Rect::from_min_size(row_rect.min + vec2(half, 0.0), vec2(half, ROW)),
                        ),
                    ];
                    for (side, (index, side_rect)) in sides.into_iter().enumerate() {
                        let painter = painter.with_clip_rect(side_rect.intersect(viewport.rect));
                        let Some(i) = index else {
                            painter.rect_filled(side_rect, 0.0, p.panel);
                            continue;
                        };
                        let line = &diff.hunks[h].lines[i];
                        let selected = self.selection.contains(&(h, i));
                        let shown = spans.and_then(|s| s.get(h)).and_then(|s| s.get(i));
                        paint_side(
                            &painter,
                            side_rect,
                            gutter,
                            side == 0,
                            line,
                            shown,
                            selected,
                            p,
                            &font,
                            text_sel
                                .and_then(|s| s.cols(row, side))
                                .map(|c| (c, char_w)),
                        );
                    }
                    painter.vline(
                        row_rect.center().x,
                        row_rect.y_range(),
                        Stroke::new(1.0, p.line),
                    );
                }
            }
        }

        if let Some((h, reverse, discard)) = header_action {
            if let Some(patch) = self.patch(Some(h), reverse) {
                if discard {
                    acts.push(Action::Ask {
                        title: tr(i18n::DISCARD_HUNK).to_owned(),
                        body: tr(i18n::DISCARD_LINES_BODY).to_owned(),
                        button: tr(i18n::DISCARD).to_owned(),
                        op: Op::ApplyPatch {
                            patch,
                            cached: false,
                            reverse: true,
                        },
                        twice: false,
                    });
                } else {
                    acts.push(Action::Run(Op::ApplyPatch {
                        patch,
                        cached: true,
                        reverse,
                    }));
                }
            }
            self.selection.clear();
        } else if editable
            && response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(row) = viewport.row_at(pos.y)
        {
            let clicked = match self.rows[row] {
                Row::Line(h, i) => Some((h, i)),
                Row::Pair(h, left, right) => {
                    let on_left = pos.x < viewport.rect.center().x;
                    if on_left { left } else { right }.map(|i| (h, i))
                }
                Row::Header(_) => None,
            };
            if let Some((h, i)) = clicked
                && changed(diff.hunks[h].lines[i].kind)
            {
                let shift = ui.input(|i| i.modifiers.shift);
                match self.anchor {
                    Some((ah, ai)) if shift && ah == h => {
                        let lines = diff.hunks[h].lines.iter().enumerate();
                        for (k, line) in lines.take(ai.max(i) + 1).skip(ai.min(i)) {
                            if changed(line.kind) {
                                self.selection.insert((h, k));
                            }
                        }
                    }
                    _ => {
                        if !self.selection.remove(&(h, i)) {
                            self.selection.insert((h, i));
                        }
                        self.anchor = Some((h, i));
                    }
                }
            }
        }

        // Choosing text by dragging, to copy it.
        let text_of = |row: usize, side: usize| {
            self.line_of(row, side)
                .map(|(h, i)| diff.hunks[h].lines[i].text.as_str())
        };
        if response.drag_started()
            && let Some(start) = ui.input(|i| i.pointer.press_origin())
            && let Some(row) = viewport.row_at(start.y)
        {
            let side = side_at(start.x);
            let col = text_of(row, side).map_or(0, |t| col_at(start.x, origin(side), char_w, t));
            self.text_sel = Some(TextSel {
                side,
                anchor: (row, col),
                head: (row, col),
            });
            response.request_focus();
        }
        if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(sel) = self.text_sel
        {
            // Past the top or the bottom: the list scrolls and the choice follows.
            let rect = viewport.rect;
            if pos.y < rect.top() + ROW {
                self.scroll.scroll_rows(-0.5);
                ui.ctx().request_repaint();
            } else if pos.y > rect.bottom() - ROW {
                self.scroll.scroll_rows(0.5);
                ui.ctx().request_repaint();
            }
            if let Some(row) = viewport.row_at(pos.y.clamp(rect.top() + 1.0, rect.bottom() - 1.0)) {
                let col = self.line_of(row, sel.side).map_or(0, |(h, i)| {
                    col_at(
                        pos.x,
                        origin(sel.side),
                        char_w,
                        &diff.hunks[h].lines[i].text,
                    )
                });
                if let Some(sel) = &mut self.text_sel {
                    sel.head = (row, col);
                }
            }
        }
        if response.secondary_clicked() {
            self.menu_line = response.interact_pointer_pos().and_then(|pos| {
                viewport
                    .row_at(pos.y)
                    .and_then(|row| self.line_of(row, side_at(pos.x)))
            });
        }
        // A click elsewhere (not in a menu) or Esc forgets the text chosen; a click inside
        // forgets it too, and leaves the keyboard here for Ctrl+C.
        let pressed_outside = ui.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !viewport.rect.contains(pos))
        });
        if (pressed_outside && !egui::Popup::is_any_open(ui.ctx()))
            || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            self.text_sel = None;
        }
        if response.clicked() {
            self.text_sel = None;
            response.request_focus();
        }
        // Ctrl+C copies the text chosen by dragging or, without one, the lines picked.
        let copy_keys = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        if copy_keys
            && (response.has_focus() || response.hovered())
            && let Some(text) = self.chosen_text(diff).or_else(|| self.picked_text(diff))
        {
            ui.ctx().copy_text(text);
        }
        let chosen = self.chosen_text(diff);
        let picked = self.picked_text(diff);
        let menu_line = self.menu_line;
        controls::context_menu(&response, |ui| {
            if let Some(text) = &chosen
                && ui.button(tr(i18n::COPY)).clicked()
            {
                ui.ctx().copy_text(text.clone());
                ui.close();
            }
            if let Some((h, i)) = menu_line
                && ui.button(tr(i18n::COPY_LINE)).clicked()
            {
                ui.ctx().copy_text(diff.hunks[h].lines[i].text.clone());
                ui.close();
            }
            if let Some(text) = &picked
                && ui.button(tr(i18n::COPY_LINES)).clicked()
            {
                ui.ctx().copy_text(text.clone());
                ui.close();
            }
        });

        if editable && hover_row.is_some() {
            response.on_hover_text_at_pointer(tr(i18n::CLICK_TO_SELECT_LINES));
        }
    }

    /// The line shown in `row` on `side`.
    fn line_of(&self, row: usize, side: usize) -> Option<(usize, usize)> {
        match *self.rows.get(row)? {
            Row::Line(h, i) => Some((h, i)),
            Row::Pair(h, left, right) => if side == 0 { left } else { right }.map(|i| (h, i)),
            Row::Header(_) => None,
        }
    }

    /// The text chosen by dragging, one line of the file per line.
    fn chosen_text(&self, diff: &FileDiff) -> Option<String> {
        let sel = self.text_sel?;
        if sel.anchor == sel.head {
            return None;
        }
        let ((r0, _), (r1, _)) = sel.ordered();
        let mut lines = Vec::new();
        for row in r0..=r1 {
            let (Some((h, i)), Some(cols)) = (self.line_of(row, sel.side), sel.cols(row, sel.side))
            else {
                continue;
            };
            lines.push(slice_chars(&diff.hunks[h].lines[i].text, cols));
        }
        Some(lines.join("\n"))
    }

    /// The lines picked with clicks, in the order of the file.
    fn picked_text(&self, diff: &FileDiff) -> Option<String> {
        if self.selection.is_empty() {
            return None;
        }
        let mut picked: Vec<&(usize, usize)> = self.selection.iter().collect();
        picked.sort_unstable();
        let lines: Vec<&str> = picked
            .into_iter()
            .filter_map(|(h, i)| diff.hunks.get(*h)?.lines.get(*i))
            .map(|l| l.text.as_str())
            .collect();
        Some(lines.join("\n"))
    }
}

fn changed(kind: LineKind) -> bool {
    matches!(kind, LineKind::Added | LineKind::Removed)
}

fn count(diff: &FileDiff) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in diff.hunks.iter().flat_map(|h| &h.lines) {
        match line.kind {
            LineKind::Added => added += 1,
            LineKind::Removed => removed += 1,
            _ => {}
        }
    }
    (added, removed)
}

fn rows(diff: &FileDiff, side_by_side: bool) -> Vec<Row> {
    let mut rows = Vec::with_capacity(diff.line_count());
    for (h, hunk) in diff.hunks.iter().enumerate() {
        rows.push(Row::Header(h));
        if !side_by_side {
            rows.extend((0..hunk.lines.len()).map(|i| Row::Line(h, i)));
            continue;
        }
        // Each block of removed lines is paired with the added lines that follow it.
        let mut i = 0;
        let lines = &hunk.lines;
        while i < lines.len() {
            match lines[i].kind {
                LineKind::Context => {
                    rows.push(Row::Pair(h, Some(i), Some(i)));
                    i += 1;
                }
                LineKind::NoNewline => i += 1,
                LineKind::Removed | LineKind::Added => {
                    let mut removed = Vec::new();
                    let mut added = Vec::new();
                    while i < lines.len() && lines[i].kind != LineKind::Context {
                        match lines[i].kind {
                            LineKind::Removed => removed.push(i),
                            LineKind::Added => added.push(i),
                            _ => {}
                        }
                        i += 1;
                    }
                    for k in 0..removed.len().max(added.len()) {
                        rows.push(Row::Pair(h, removed.get(k).copied(), added.get(k).copied()));
                    }
                }
            }
        }
    }
    rows
}

/// The colours of both sides of every hunk: context and removed lines follow the old file,
/// context and added lines the new one.
fn spans_of(diff: &FileDiff) -> Option<Spans> {
    let mut out = Vec::with_capacity(diff.hunks.len());
    for hunk in &diff.hunks {
        let old: Vec<usize> = (0..hunk.lines.len())
            .filter(|i| matches!(hunk.lines[*i].kind, LineKind::Context | LineKind::Removed))
            .collect();
        let new: Vec<usize> = (0..hunk.lines.len())
            .filter(|i| matches!(hunk.lines[*i].kind, LineKind::Context | LineKind::Added))
            .collect();
        let old_spans =
            highlight::lines(&diff.path, old.iter().map(|i| hunk.lines[*i].text.as_str()))?;
        let new_spans =
            highlight::lines(&diff.path, new.iter().map(|i| hunk.lines[*i].text.as_str()))?;
        let mut by_line: HashMap<usize, LineSpans> = HashMap::new();
        for (i, spans) in old.iter().zip(old_spans) {
            by_line.insert(*i, spans);
        }
        for (i, spans) in new.iter().zip(new_spans) {
            by_line.insert(*i, spans);
        }
        out.push(
            (0..hunk.lines.len())
                .map(|i| by_line.remove(&i).unwrap_or_default())
                .collect(),
        );
    }
    Some(out)
}

pub fn tok_color(tok: Tok, p: &Palette) -> Color32 {
    match tok {
        Tok::Plain => p.ink,
        Tok::Comment => p.muted,
        Tok::String => p.string,
        Tok::Number | Tok::Constant => p.number,
        Tok::Keyword => p.key,
        Tok::Type => p.special,
        Tok::Function => p.accent_ink,
    }
}

/// The text of a line with its colours and the changed words marked.
pub fn text_job(
    text: &str,
    spans: Option<&LineSpans>,
    marks: &[Range<usize>],
    mark: Color32,
    p: &Palette,
    font: &FontId,
) -> LayoutJob {
    let shown = if text.len() > MAX_SHOWN {
        let mut end = MAX_SHOWN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    } else {
        text
    };
    let mut cuts = vec![0, shown.len()];
    for (range, _) in spans.into_iter().flatten() {
        cuts.extend([range.start, range.end]);
    }
    for range in marks {
        cuts.extend([range.start, range.end]);
    }
    cuts.retain(|c| *c <= shown.len() && shown.is_char_boundary(*c));
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let tok = spans
            .and_then(|s| s.iter().find(|(r, _)| r.start <= start && start < r.end))
            .map_or(Tok::Plain, |(_, t)| *t);
        let marked = marks.iter().any(|r| r.start <= start && start < r.end);
        job.append(
            &shown[start..end],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: tok_color(tok, p),
                background: if marked { mark } else { Color32::TRANSPARENT },
                ..Default::default()
            },
        );
    }
    job
}

fn line_colors(kind: LineKind, p: &Palette) -> (Color32, Color32) {
    let (base, alpha_line, alpha_mark) = match kind {
        LineKind::Added => (p.ok, 0.13, 0.32),
        LineKind::Removed => (p.error, 0.13, 0.32),
        _ => return (Color32::TRANSPARENT, Color32::TRANSPARENT),
    };
    (
        base.gamma_multiply(alpha_line),
        base.gamma_multiply(alpha_mark),
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_unified(
    painter: &Painter,
    rect: Rect,
    x: f32,
    gutter: f32,
    line: &diff::DiffLine,
    spans: Option<&LineSpans>,
    selected: bool,
    hovered: bool,
    p: &Palette,
    font: &FontId,
    chosen: Option<(Range<usize>, f32)>,
) {
    let (fill, mark) = line_colors(line.kind, p);
    painter.rect_filled(rect, 0.0, fill);
    if let Some((cols, char_w)) = chosen {
        let x = rect.left() + gutter - x + 18.0;
        paint_chosen(
            painter,
            rect,
            rect.left() + gutter,
            x,
            &line.text,
            cols,
            char_w,
            p,
        );
    }
    if selected {
        painter.rect_filled(rect, 0.0, p.selection);
        painter.vline(
            rect.left() + 1.5,
            rect.y_range(),
            Stroke::new(3.0, p.accent),
        );
    } else if hovered {
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, p.line),
            egui::StrokeKind::Inside,
        );
    }
    let number = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    let y = rect.center().y;
    painter.text(
        pos2(rect.left() + 38.0, y),
        Align2::RIGHT_CENTER,
        number(line.old),
        theme::small(),
        p.muted,
    );
    painter.text(
        pos2(rect.left() + 78.0, y),
        Align2::RIGHT_CENTER,
        number(line.new),
        theme::small(),
        p.muted,
    );
    let sign = match line.kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::NoNewline => "\\",
        LineKind::Context => " ",
    };
    let text_x = rect.left() + gutter - x;
    painter.text(
        pos2(text_x + 4.0, y),
        Align2::LEFT_CENTER,
        sign,
        font.clone(),
        p.muted,
    );
    let job = if line.kind == LineKind::NoNewline {
        let mut job = LayoutJob::default();
        job.append(
            &line.text,
            0.0,
            TextFormat {
                font_id: theme::small(),
                color: p.muted,
                italics: true,
                ..Default::default()
            },
        );
        job
    } else {
        text_job(&line.text, spans, &line.changed, mark, p, font)
    };
    let galley = painter.layout_job(job);
    let text_painter = painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_min_max(
        pos2(rect.left() + gutter, rect.top()),
        rect.max,
    )));
    text_painter.galley(
        Pos2::new(text_x + 18.0, y - galley.size().y / 2.0),
        galley,
        p.ink,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_side(
    painter: &Painter,
    rect: Rect,
    gutter: f32,
    left: bool,
    line: &diff::DiffLine,
    spans: Option<&LineSpans>,
    selected: bool,
    p: &Palette,
    font: &FontId,
    chosen: Option<(Range<usize>, f32)>,
) {
    let (fill, mark) = line_colors(line.kind, p);
    painter.rect_filled(rect, 0.0, fill);
    if selected {
        painter.rect_filled(rect, 0.0, p.selection);
    }
    if let Some((cols, char_w)) = chosen {
        let x = rect.left() + gutter;
        paint_chosen(painter, rect, x, x, &line.text, cols, char_w, p);
    }
    let number = if left { line.old } else { line.new };
    painter.text(
        pos2(rect.left() + gutter - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        number.map(|n| n.to_string()).unwrap_or_default(),
        theme::small(),
        p.muted,
    );
    let galley = painter.layout_job(text_job(&line.text, spans, &line.changed, mark, p, font));
    painter.galley(
        pos2(
            rect.left() + gutter,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        p.ink,
    );
}

/// The background of the characters `cols` of `text`, which starts at `x`; nothing is painted left of
/// `clip_left` (the line numbers). A choice that goes on to the next line also covers the end of
/// this one.
#[allow(clippy::too_many_arguments)]
fn paint_chosen(
    painter: &Painter,
    rect: Rect,
    clip_left: f32,
    x: f32,
    text: &str,
    cols: Range<usize>,
    char_w: f32,
    p: &Palette,
) {
    let len = text.chars().count();
    let start = cols.start.min(len);
    let end = if cols.end == usize::MAX {
        len + 1
    } else {
        cols.end.min(len)
    };
    if end <= start {
        return;
    }
    let chosen = Rect::from_min_max(
        pos2(x + start as f32 * char_w, rect.top() + 1.0),
        pos2(x + end as f32 * char_w, rect.bottom() - 1.0),
    );
    let clip = Rect::from_min_max(pos2(clip_left, rect.top()), rect.max);
    painter
        .with_clip_rect(painter.clip_rect().intersect(clip))
        .rect_filled(chosen, 0.0, p.accent.gamma_multiply(0.35));
}

/// The character under `x` in `text`, which starts at `origin`.
fn col_at(x: f32, origin: f32, char_w: f32, text: &str) -> usize {
    let col = ((x - origin) / char_w).round().max(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let col = col as usize;
    col.min(text.chars().count())
}

/// The characters `cols` of `text` (`usize::MAX` is the end).
fn slice_chars(text: &str, cols: Range<usize>) -> String {
    text.chars()
        .skip(cols.start)
        .take(cols.end.saturating_sub(cols.start))
        .collect()
}

pub fn is_image(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".ico", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn decode(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_text_spans_lines() {
        let sel = TextSel {
            side: 0,
            anchor: (3, 4),
            head: (1, 2),
        };
        assert_eq!(sel.cols(0, 0), None);
        assert_eq!(sel.cols(1, 0), Some(2..usize::MAX));
        assert_eq!(sel.cols(2, 0), Some(0..usize::MAX));
        assert_eq!(sel.cols(3, 0), Some(0..4));
        assert_eq!(sel.cols(2, 1), None);
        assert_eq!(slice_chars("año nuevo", 1..usize::MAX), "ño nuevo");
        assert_eq!(slice_chars("año nuevo", 0..3), "año");
        assert_eq!(col_at(100.0 + 7.0 * 2.4, 100.0, 7.0, "abcdef"), 2);
        assert_eq!(col_at(10.0, 100.0, 7.0, "abcdef"), 0);
        assert_eq!(col_at(900.0, 100.0, 7.0, "abcdef"), 6);
    }

    #[test]
    fn side_by_side_pairs_removed_with_added() {
        let text = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,4 @@\n same\n-old one\n-old two\n+new one\n+new two\n+new three\n same\n";
        let diff = diff::parse(text, "f.txt");
        let rows = rows(&diff, true);
        assert_eq!(
            rows,
            [
                Row::Header(0),
                Row::Pair(0, Some(0), Some(0)),
                Row::Pair(0, Some(1), Some(3)),
                Row::Pair(0, Some(2), Some(4)),
                Row::Pair(0, None, Some(5)),
                Row::Pair(0, Some(6), Some(6)),
            ]
        );
        assert_eq!(super::rows(&diff, false).len(), 8);
        assert_eq!(count(&diff), (3, 2));
    }

    #[test]
    fn images_are_recognised() {
        assert!(is_image("docs/Logo.PNG"));
        assert!(!is_image("src/main.rs"));
    }
}
