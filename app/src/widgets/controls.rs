//! The controls of the interface, painted by us so they look the same everywhere: the drop-down
//! with its search, the segmented selector, the switch, the check box, the option card, the
//! search field, and the pieces around them (cards, view bars, avatars, empty states).

use eframe::egui::{
    self, Color32, FontId, Frame, Galley, Id, Key, Margin, Modifiers, Painter, Popup,
    PopupCloseBehavior, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;
use thundergit_core::search::fold;

use super::icons::{self, Icon};
use super::list::line_job;
use crate::i18n::{self, tr};
use crate::theme::{self, CONTROL, Palette, RADIUS, RADIUS_CARD, palette};

/// Seconds a control takes to move from one state to the other.
const MOVE: f32 = 0.12;
/// From this many choices on, a drop-down has a search field.
const SEARCH_FROM: usize = 9;
/// Height of a choice in a drop-down.
const CHOICE: f32 = 30.0;

/// The colour halfway between two, for the animations.
fn mix(from: Color32, to: Color32, t: f32) -> Color32 {
    from.lerp_to_gamma(to, t.clamp(0.0, 1.0))
}

/// The ring around the control that has the keyboard.
fn focus_ring(ui: &Ui, rect: Rect, radius: f32, response: &Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.5, palette(ui).accent_ink),
            StrokeKind::Outside,
        );
    }
}

// --- Drop-down ---------------------------------------------------------------------------

/// One of the values of a [`Select`].
pub struct Choice<T> {
    value: T,
    text: String,
    icon: Option<&'static Icon>,
}

impl<T> Choice<T> {
    pub fn new(value: T, text: impl Into<String>) -> Self {
        Self {
            value,
            text: text.into(),
            icon: None,
        }
    }

    pub fn icon(mut self, icon: &'static Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

/// A drop-down. With many choices it can be searched by typing.
pub struct Select {
    id: Id,
    text: String,
    icon: Option<&'static Icon>,
    width: Option<f32>,
}

impl Select {
    /// `text` is what the closed control shows, which may be a value that is not in the list.
    pub fn new(ui: &Ui, salt: impl egui::AsIdSalt, text: impl Into<String>) -> Self {
        Self {
            id: ui.scope_id().with(salt),
            text: text.into(),
            icon: None,
            width: None,
        }
    }

    pub fn icon(mut self, icon: &'static Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Without it, as wide as the longest choice, so it doesn't change size with the value.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// `true` when the user has picked another value.
    pub fn show<T: PartialEq + Clone>(
        self,
        ui: &mut Ui,
        value: &mut T,
        choices: &[Choice<T>],
    ) -> bool {
        let p = palette(ui);
        // The longest few hundred are enough to know the width.
        let longest = choices
            .iter()
            .take(300)
            .map(|c| {
                ui.painter()
                    .layout_no_wrap(c.text.clone(), theme::body(), p.ink)
                    .size()
                    .x
                    + if c.icon.is_some() { 24.0 } else { 0.0 }
            })
            .fold(0.0, f32::max);
        let lead = if self.icon.is_some() { 22.0 } else { 0.0 };
        let width = self
            .width
            .unwrap_or_else(|| (longest + lead + 44.0).clamp(110.0, 340.0))
            .min(ui.available_width().max(80.0));

        let rect = ui
            .allocate_exact_size(vec2(width, CONTROL), Sense::hover())
            .0;
        let response = ui.interact(rect, self.id, Sense::click());
        let popup_id = self.id.with("popup");
        let open = Popup::is_id_open(ui.ctx(), popup_id);
        let shown = self.text.clone();
        response.widget_info(|| {
            let mut info = WidgetInfo::new(Role::ComboBox);
            info.enabled = ui.is_enabled();
            info.label = Some(shown.clone());
            info.current_text_value = Some(shown.clone());
            info
        });

        let turn = ui
            .ctx()
            .animate_bool_with_time(self.id.with("open"), open, MOVE);
        let hot =
            ui.ctx()
                .animate_bool_with_time(self.id.with("hot"), response.hovered() || open, MOVE);
        let painter = ui.painter();
        painter.rect(
            rect,
            RADIUS,
            mix(p.raised, p.hover, hot),
            Stroke::new(
                1.0,
                mix(mix(p.line, p.muted, hot * 0.5), p.accent_ink, turn),
            ),
            StrokeKind::Inside,
        );
        let mut x = rect.left() + 11.0;
        if let Some(icon) = self.icon {
            let at = Rect::from_center_size(pos2(x + 7.0, rect.center().y), vec2(15.0, 15.0));
            icons::paint(painter, at, icon, mix(p.muted, p.accent_ink, turn));
            x += lead;
        }
        let job = line_job(&self.text, theme::body(), p.ink, rect.right() - 28.0 - x);
        let galley = painter.layout_job(job);
        painter.galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            p.ink,
        );
        // The arrow turns over as the list opens.
        let center = pos2(rect.right() - 16.0, rect.center().y);
        let tip = 2.2 - 4.4 * turn;
        painter.line(
            vec![
                center + vec2(-4.4, -tip),
                center + vec2(0.0, tip),
                center + vec2(4.4, -tip),
            ],
            Stroke::new(1.5, mix(p.muted, p.accent_ink, turn)),
        );
        focus_ring(ui, rect, f32::from(RADIUS), &response);

        let searchable = choices.len() >= SEARCH_FROM;
        let state = self.id.with("search");
        if response.clicked() {
            // Opens with an empty search that takes the keyboard.
            ui.data_mut(|d| d.insert_temp(state, (String::new(), true)));
        }
        let mut picked = None;
        Popup::menu(&response)
            .id(popup_id)
            .gap(5.0)
            .width(width.max((longest + ROW_EXTRA + LIST_FRAME).min(520.0)))
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(ui.available_width());
                let mut needle = String::new();
                let mut enter = false;
                if searchable {
                    let (mut text, fresh) = ui
                        .data(|d| d.get_temp::<(String, bool)>(state))
                        .unwrap_or_default();
                    // Taken before the field sees it: Enter picks here, and must not also accept
                    // the dialog underneath.
                    let field = state.with("field");
                    enter = ui.memory(|m| m.has_focus(field))
                        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                    let width = ui.available_width();
                    let edit = search_with_id(ui, Some(field), &mut text, tr(i18n::SEARCH), width);
                    if fresh {
                        edit.request_focus();
                    }
                    needle = fold(text.trim());
                    let fresh = fresh && !edit.has_focus();
                    ui.data_mut(|d| d.insert_temp(state, (text, fresh)));
                    ui.add_space(2.0);
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    let mut any = false;
                    for c in choices {
                        if !needle.is_empty() && !fold(&c.text).contains(&needle) {
                            continue;
                        }
                        let first = !any;
                        any = true;
                        let selected = c.value == *value;
                        let row = choice(ui, c, selected);
                        if row.clicked() || (first && enter) {
                            picked = Some(c.value.clone());
                            ui.close();
                        }
                    }
                    if !any {
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr(i18n::NO_RESULTS)).small().color(p.muted));
                        ui.add_space(6.0);
                    }
                });
            });
        match picked {
            Some(new) if new != *value => {
                *value = new;
                true
            }
            _ => false,
        }
    }
}

/// Room a row of a drop-down leaves around its text, for the tick.
const ROW_EXTRA: f32 = 39.0;

/// Margin and border of the open list, both sides.
const LIST_FRAME: f32 = 16.0;

/// A row of an open drop-down; the value in use has a tick.
fn choice<T>(ui: &mut Ui, c: &Choice<T>, selected: bool) -> Response {
    let p = palette(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), CHOICE), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &c.text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 6.0, p.hover);
    } else if selected {
        painter.rect_filled(rect, 6.0, p.selection);
    }
    let ink = if selected { p.accent_ink } else { p.ink };
    let mut x = rect.left() + 9.0;
    if let Some(icon) = c.icon {
        let at = Rect::from_center_size(pos2(x + 7.0, rect.center().y), vec2(15.0, 15.0));
        icons::paint(
            painter,
            at,
            icon,
            if selected { p.accent_ink } else { p.muted },
        );
        x += 24.0;
    }
    let galley = painter.layout_job(line_job(
        &c.text,
        theme::body(),
        ink,
        rect.right() - 30.0 - x,
    ));
    painter.galley(
        pos2(x, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    if selected {
        let at =
            Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(14.0, 14.0));
        icons::paint(painter, at, &icons::CHECK, p.accent_ink);
    }
    response
}

// --- Segmented selector ------------------------------------------------------------------

/// A few values side by side, all in sight, with a thumb that slides to the one chosen. `true`
/// when the user has picked another value.
pub fn segmented<T: PartialEq + Clone>(
    ui: &mut Ui,
    salt: impl egui::AsIdSalt,
    value: &mut T,
    items: &[(T, &str)],
) -> bool {
    const PAD: f32 = 13.0;
    const INSET: f32 = 3.0;
    let p = palette(ui);
    let id = ui.scope_id().with(salt);
    let galleys: Vec<Arc<Galley>> = items
        .iter()
        .map(|(v, text)| {
            let (font, color) = if v == value {
                (theme::semibold(13.0), p.accent_ink)
            } else {
                (theme::body(), p.muted)
            };
            ui.painter().layout_no_wrap((*text).to_owned(), font, color)
        })
        .collect();
    // Room for the wider of both weights, so the others don't move when the choice does.
    let widths: Vec<f32> = items
        .iter()
        .map(|(_, text)| {
            [theme::semibold(13.0), theme::body()]
                .into_iter()
                .map(|font| {
                    ui.painter()
                        .layout_no_wrap((*text).to_owned(), font, p.ink)
                        .size()
                        .x
                })
                .fold(0.0, f32::max)
                + PAD * 2.0
        })
        .collect();
    let total = widths.iter().sum::<f32>() + INSET * 2.0;
    let track = ui
        .allocate_exact_size(vec2(total, CONTROL), Sense::hover())
        .0;
    ui.painter().rect(
        track,
        RADIUS + 1,
        p.raised,
        Stroke::new(1.0, p.line),
        StrokeKind::Inside,
    );

    let mut rects = Vec::with_capacity(items.len());
    let mut x = track.left() + INSET;
    for w in &widths {
        rects.push(Rect::from_min_size(
            pos2(x, track.top() + INSET),
            vec2(*w, track.height() - INSET * 2.0),
        ));
        x += w;
    }
    if let Some(at) = items.iter().position(|(v, _)| v == value) {
        // Relative to the track: scrolling or resizing must not make the thumb chase it.
        let left =
            ui.ctx()
                .animate_value_with_time(id.with("x"), rects[at].left() - track.left(), MOVE);
        let width = ui
            .ctx()
            .animate_value_with_time(id.with("w"), widths[at], MOVE);
        let thumb = Rect::from_min_size(
            pos2(track.left() + left, rects[at].top()),
            vec2(width, rects[at].height()),
        );
        ui.painter().rect(
            thumb,
            RADIUS - 1,
            p.selection,
            Stroke::new(1.0, p.accent.gamma_multiply(0.45)),
            StrokeKind::Inside,
        );
    }
    let mut picked = None;
    for (i, ((v, text), galley)) in items.iter().zip(galleys).enumerate() {
        let response = ui.interact(rects[i], id.with(i), Sense::click());
        let selected = v == value;
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, *text));
        if !selected && response.hovered() {
            ui.painter().rect_filled(rects[i], RADIUS - 1, p.hover);
        }
        let color = if selected {
            p.accent_ink
        } else if response.hovered() {
            p.ink
        } else {
            p.muted
        };
        ui.painter().galley_with_override_text_color(
            rects[i].center() - galley.size() / 2.0,
            galley,
            color,
        );
        focus_ring(ui, rects[i], f32::from(RADIUS) - 1.0, &response);
        if response.clicked() && !selected {
            picked = Some(v.clone());
        }
    }
    match picked {
        Some(new) => {
            *value = new;
            true
        }
        None => false,
    }
}

// --- Switch, check box and option cards --------------------------------------------------

/// Allocates a mark of `mark` points with its text after it, both clickable.
fn marked(ui: &mut Ui, mark: egui::Vec2, text: String) -> (Rect, Response, Pos2, Arc<Galley>) {
    let p = palette(ui);
    let gap = if text.is_empty() { 0.0 } else { 8.0 };
    let wrap = (ui.available_width() - mark.x - gap).max(40.0);
    let galley = ui.painter().layout(text, theme::body(), p.ink, wrap);
    let height = galley.size().y.max(mark.y).max(24.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(mark.x + gap + galley.size().x, height), Sense::click());
    let at = Rect::from_min_size(pos2(rect.left(), rect.center().y - mark.y / 2.0), mark);
    let text_at = pos2(at.right() + gap, rect.center().y - galley.size().y / 2.0);
    (at, response, text_at, galley)
}

/// Paints a check box; `t` goes from empty (0) to ticked (1).
pub fn paint_check(painter: &Painter, rect: Rect, t: f32, hovered: bool, p: &Palette) {
    let radius = rect.width() * 0.3;
    let border = if hovered { p.accent_ink } else { p.muted };
    painter.rect(
        rect,
        radius,
        p.accent.gamma_multiply(t),
        Stroke::new(1.2, mix(border, p.accent, t)),
        StrokeKind::Inside,
    );
    if t > 0.3 {
        icons::paint(
            painter,
            rect.shrink(rect.width() * 0.12),
            &icons::CHECK,
            p.on_accent.gamma_multiply(t),
        );
    }
}

/// A check box: something that will be done with the rest of a form.
pub fn check(ui: &mut Ui, value: &mut bool, text: impl Into<String>) -> Response {
    let text = text.into();
    let (at, mut response, text_at, galley) = marked(ui, vec2(16.0, 16.0), text.clone());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    let (on, enabled) = (*value, ui.is_enabled());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, on, &text));
    let t = ui.ctx().animate_bool_with_time(response.id, on, MOVE);
    let p = palette(ui);
    paint_check(ui.painter(), at, t, response.hovered(), p);
    ui.painter().galley(text_at, galley, p.ink);
    focus_ring(ui, at.expand(1.5), 6.0, &response);
    response
}

/// A switch: a setting that takes effect at once.
pub fn toggle(ui: &mut Ui, value: &mut bool, text: impl Into<String>) -> Response {
    let text = text.into();
    let (at, mut response, text_at, galley) = marked(ui, vec2(34.0, 20.0), text.clone());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    let (on, enabled) = (*value, ui.is_enabled());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, on, &text));
    let t = ui.ctx().animate_bool_with_time(response.id, on, MOVE);
    let p = palette(ui);
    let off = if response.hovered() {
        p.hover
    } else {
        p.raised
    };
    ui.painter().rect(
        at,
        10.0,
        mix(off, p.accent, t),
        Stroke::new(1.0, mix(p.muted.gamma_multiply(0.7), p.accent, t)),
        StrokeKind::Inside,
    );
    let knob = pos2(
        egui::lerp((at.left() + 10.0)..=(at.right() - 10.0), t),
        at.center().y,
    );
    ui.painter()
        .circle_filled(knob, 6.5, mix(p.muted, p.on_accent, t));
    ui.painter().galley(text_at, galley, p.ink);
    focus_ring(ui, at.expand(1.5), 11.0, &response);
    response
}

/// One of several exclusive options, as a card with what it does below its name.
pub fn option_card<T: PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    this: T,
    title: &str,
    help: Option<&str>,
) -> Response {
    let p = palette(ui);
    let selected = *value == this;
    let width = ui.available_width();
    let wrap = (width - 52.0).max(40.0);
    let title_galley = ui
        .painter()
        .layout(title.to_owned(), theme::body(), p.ink, wrap);
    let help_galley = help.map(|h| {
        ui.painter()
            .layout(h.to_owned(), theme::small(), p.muted, wrap)
    });
    let text_height =
        title_galley.size().y + help_galley.as_ref().map_or(0.0, |g| g.size().y + 1.0);
    let (rect, mut response) =
        ui.allocate_exact_size(vec2(width, text_height + 14.0), Sense::click());
    if response.clicked() && !selected {
        *value = this;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, title));
    let t = ui.ctx().animate_bool_with_time(response.id, selected, MOVE);
    let painter = ui.painter();
    let rest = if response.hovered() {
        p.hover
    } else {
        p.raised
    };
    painter.rect(
        rect,
        RADIUS + 1,
        mix(rest, p.selection, t),
        Stroke::new(1.0, mix(p.line, p.accent.gamma_multiply(0.7), t)),
        StrokeKind::Inside,
    );
    let dot = pos2(rect.left() + 20.0, rect.center().y);
    painter.circle_stroke(dot, 7.0, Stroke::new(1.4, mix(p.muted, p.accent, t)));
    painter.circle_filled(dot, 3.8 * t, p.accent);
    let x = rect.left() + 38.0;
    let mut y = rect.top() + 7.0;
    let title_height = title_galley.size().y;
    painter.galley(pos2(x, y), title_galley, p.ink);
    y += title_height + 1.0;
    if let Some(help) = help_galley {
        painter.galley(pos2(x, y), help, p.muted);
    }
    focus_ring(ui, rect, f32::from(RADIUS) + 1.0, &response);
    response
}

// --- Fields and buttons ------------------------------------------------------------------

/// A one-line field with a magnifying glass, and a cross to empty it once it has text.
pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    search_with_id(ui, None, text, hint, width)
}

fn search_with_id(
    ui: &mut Ui,
    id: Option<Id>,
    text: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let p = palette(ui);
    let margin = Margin {
        left: 30,
        right: 26,
        top: 5,
        bottom: 5,
    };
    let mut edit = TextEdit::singleline(text)
        .hint_text(hint)
        .margin(margin)
        .min_size(vec2(0.0, CONTROL))
        .align(egui::Align2::LEFT_CENTER)
        .desired_width(width);
    if let Some(id) = id {
        edit = edit.id(id);
    }
    let mut response = ui.add(edit);
    let rect = response.rect;
    let glass = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(14.0, 14.0));
    let color = if response.has_focus() {
        p.accent_ink
    } else {
        p.muted
    };
    icons::paint(ui.painter(), glass, &icons::SEARCH, color);
    if !text.is_empty() {
        let at =
            Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(18.0, 18.0));
        let clear = ui
            .interact(at, response.id.with("clear"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::Default);
        clear.widget_info(|| WidgetInfo::labeled(Role::Button, true, tr(i18n::CLEAR)));
        if clear.hovered() {
            ui.painter().circle_filled(at.center(), 9.0, p.hover);
        }
        icons::paint(ui.painter(), at.shrink(4.0), &icons::CLOSE, p.muted);
        if clear.clicked() {
            text.clear();
            response.request_focus();
            response.mark_changed();
        }
    }
    response
}

/// A button with an icon before its text; `primary` for the main action.
pub fn icon_text_button(ui: &mut Ui, icon: &Icon, text: &str, primary: bool) -> Response {
    let p = palette(ui);
    let (font, ink) = if primary {
        (theme::semibold(13.5), p.on_accent)
    } else {
        (theme::body(), p.ink)
    };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, ink);
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 44.0, CONTROL), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let hot = ui
        .ctx()
        .animate_bool_with_time(response.id, response.hovered(), MOVE);
    let painter = ui.painter();
    if primary {
        painter.rect_filled(rect, RADIUS, mix(p.accent, Color32::WHITE, hot * 0.22));
    } else {
        painter.rect(
            rect,
            RADIUS,
            mix(p.raised, p.hover, hot),
            Stroke::new(1.0, mix(p.line, p.muted, hot * 0.6)),
            StrokeKind::Inside,
        );
    }
    let at = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(15.0, 15.0));
    let tint = if primary {
        ink
    } else {
        mix(p.muted, p.ink, hot)
    };
    icons::paint(painter, at, icon, tint);
    painter.galley(
        pos2(rect.left() + 31.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    focus_ring(ui, rect, f32::from(RADIUS), &response);
    response
}

/// A smaller button, for what goes with a title or a line of text.
pub fn small_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).font(theme::small()))
        .min_size(vec2(0.0, 22.0))
        .corner_radius(6)
}

// --- Menus -------------------------------------------------------------------------------

/// Room around the text of a menu's rows: egui's own leaves the highlight touching it.
fn menu_spacing(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.button_padding = vec2(10.0, 3.0);
    spacing.item_spacing.y = 2.0;
}

/// The menu of the right button.
pub fn context_menu(response: &Response, add: impl FnOnce(&mut Ui)) {
    response.context_menu(|ui| {
        menu_spacing(ui);
        add(ui);
    });
}

/// A button that opens a menu.
pub fn menu_button(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    ui.menu_button(text, |ui| {
        menu_spacing(ui);
        add(ui);
    });
}

/// The menu of a button painted elsewhere.
pub fn menu_of(response: &Response, add: impl FnOnce(&mut Ui)) {
    Popup::menu(response).gap(5.0).show(|ui| {
        menu_spacing(ui);
        add(ui);
    });
}

/// Settings that drop from a button and stay open while they are changed.
pub fn panel_of(response: &Response, add: impl FnOnce(&mut Ui)) {
    Popup::from_toggle_button_response(response)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(5.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            Frame::new().inner_margin(Margin::same(6)).show(ui, add);
        });
}

/// A row of a side navigation: an icon and a name, with the bar of what is selected.
pub fn nav_item(ui: &mut Ui, icon: &Icon, text: &str, selected: bool) -> Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, text));
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 8.0, p.selection);
        let bar = Rect::from_min_size(rect.min + vec2(0.0, 9.0), vec2(3.0, 16.0));
        painter.rect_filled(bar, 1.5, p.accent);
    } else if response.hovered() {
        painter.rect_filled(rect, 8.0, p.hover);
    }
    let (font, ink, tint) = if selected {
        (theme::semibold(13.5), p.ink, p.accent_ink)
    } else {
        (theme::body(), p.ink, p.muted)
    };
    let at = Rect::from_center_size(pos2(rect.left() + 21.0, rect.center().y), vec2(16.0, 16.0));
    icons::paint(painter, at, icon, tint);
    let galley = painter.layout_job(line_job(text, font, ink, rect.width() - 46.0));
    painter.galley(
        pos2(rect.left() + 38.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    focus_ring(ui, rect, 8.0, &response);
    response
}

// --- Around the controls -----------------------------------------------------------------

/// The strip of controls at the top of a view.
pub fn view_bar<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    let out = Frame::new()
        .fill(p.panel)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(add).inner
        });
    let rect = out.response.rect;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.line),
    );
    // What comes next starts right below the line.
    ui.add_space(-ui.spacing().item_spacing.y);
    out.inner
}

/// A framed group of controls.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    let out = Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(RADIUS_CARD)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(4.0);
    out
}

/// A short text in a rounded box ending at `right`. Returns where it starts.
pub fn paint_pill(painter: &Painter, right: Pos2, text: &str, ink: Color32, fill: Color32) -> f32 {
    let galley = painter.layout_no_wrap(text.to_owned(), theme::small(), ink);
    let size = vec2((galley.size().x + 14.0).max(20.0), 20.0);
    let rect = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    painter.rect_filled(rect, 10.0, fill);
    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
    rect.left()
}

/// A colour of the palette that is always the same for the same name.
pub fn name_color(name: &str, p: &Palette) -> Color32 {
    let colors = [p.key, p.ok, p.special, p.accent_ink, p.string, p.number];
    let hash = name
        .bytes()
        .fold(7_usize, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    colors[hash % colors.len()]
}

/// The first letters of the first and the last word of a name.
fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().next());
    let first = words.next();
    first
        .into_iter()
        .chain(words.next_back())
        .flat_map(char::to_uppercase)
        .collect()
}

/// A person as a coloured disc with their initials.
pub fn paint_avatar(painter: &Painter, center: Pos2, radius: f32, name: &str, p: &Palette) {
    let color = name_color(name, p);
    painter.circle_filled(center, radius, color.gamma_multiply(0.24));
    let font = FontId::new(radius * 0.95, theme::semibold(1.0).family);
    let galley = painter.layout_no_wrap(initials(name), font, color);
    painter.galley(center - galley.size() / 2.0, galley, color);
}

/// What a view shows when it has nothing: an icon, a title and what to do about it.
pub fn empty_state(ui: &mut Ui, icon: &Icon, title: &str, hint: &str) {
    let p = palette(ui);
    ui.vertical_centered(|ui| {
        // Above the middle, and without the icon where there is little room.
        let height = ui.available_height();
        ui.add_space(((height - 120.0) * 0.38).clamp(8.0, 220.0));
        if height > 120.0 {
            let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 28.0, p.raised.gamma_multiply(0.8));
            icons::paint(ui.painter(), rect.shrink(16.0), icon, p.muted);
            ui.add_space(6.0);
        }
        if hint.is_empty() {
            ui.label(RichText::new(title).color(p.muted));
        } else {
            ui.label(RichText::new(title).font(theme::semibold(16.0)));
            ui.label(RichText::new(hint).color(p.muted));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn initials_are_of_the_first_and_last_word() {
        assert_eq!(initials("Ana Ruiz"), "AR");
        assert_eq!(initials("ana maria ruiz"), "AR");
        assert_eq!(initials("oscar"), "O");
        assert_eq!(initials(""), "");
    }

    /// The open list has room for its longest option.
    #[test]
    fn the_longest_option_is_not_cut() {
        for longest in [
            "Short",
            "Not so short any more",
            "A much longer option than any other one",
        ] {
            let mut h = Harness::new_ui(move |ui| {
                theme::install(ui.ctx());
                let choices = [Choice::new(0, "One"), Choice::new(1, longest)];
                Select::new(ui, "s", "One").show(ui, &mut 0, &choices);
            });
            h.get_by_role(Role::ComboBox).click();
            h.run_steps(4);
            let row = h.get_by_role_and_label(Role::Button, longest).rect();
            let text = h
                .ctx
                .fonts_mut(|f| f.layout_no_wrap(longest.into(), theme::body(), Color32::WHITE))
                .size()
                .x;
            let room = row.width() - ROW_EXTRA;
            assert!(room >= text, "{longest}: {room} for {text}");
        }
    }

    #[test]
    fn a_segment_a_check_and_a_card_change_their_value() {
        let mut h = Harness::builder()
            .with_size(vec2(400.0, 300.0))
            .build_ui_state(
                |ui, (tab, on, mode): &mut (u8, bool, u8)| {
                    theme::install(ui.ctx());
                    segmented(ui, "tab", tab, &[(0, "One"), (1, "Two")]);
                    check(ui, on, "Box");
                    option_card(ui, mode, 0, "Soft", None);
                    option_card(ui, mode, 1, "Hard", Some("Loses changes"));
                },
                (0, false, 0),
            );
        h.run_steps(2);
        for label in ["Two", "Box", "Hard"] {
            h.get_by_label(label).click();
            h.run_steps(2);
        }
        assert_eq!(*h.state(), (1, true, 1));
    }

    fn drop_down(count: usize) -> Harness<'static, (usize, bool)> {
        Harness::builder()
            .with_size(vec2(400.0, 500.0))
            .build_ui_state(
                move |ui, (value, submitted): &mut (usize, bool)| {
                    theme::install(ui.ctx());
                    let choices: Vec<Choice<usize>> = (0..count)
                        .map(|i| Choice::new(i, format!("branch-{i}")))
                        .collect();
                    Select::new(ui, "s", format!("now {value}")).show(ui, value, &choices);
                    // What a dialog does with Enter.
                    *submitted |= theme::enter_submits(ui);
                },
                (0, false),
            )
    }

    #[test]
    fn a_drop_down_picks_with_the_mouse() {
        let mut h = drop_down(3);
        h.run_steps(2);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(4);
        h.get_by_label("branch-2").click();
        h.run_steps(4);
        assert_eq!(h.state().0, 2);
        assert!(h.query_by_label("branch-1").is_none(), "it closes");
    }

    #[test]
    fn a_long_drop_down_is_searched_and_enter_does_not_reach_the_dialog() {
        let mut h = drop_down(40);
        h.run_steps(2);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(4);
        h.event(egui::Event::Text("ch-37".into()));
        h.run_steps(2);
        assert!(h.query_by_label("branch-1").is_none(), "filtered out");
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert_eq!(*h.state(), (37, false));
    }
}
