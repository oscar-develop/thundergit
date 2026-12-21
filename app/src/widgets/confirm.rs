//! Confirmation of dangerous actions.

use eframe::egui::{Button, Context, RichText, TextEdit};

use crate::i18n::{self, tr};
use crate::theme::{self, dialog, palette};

pub struct Confirm {
    title: String,
    body: String,
    action: String,
    expected: Option<String>,
    typed: String,
    /// A box that turns it into its forced form (`git branch -D`…), with what must be typed
    /// then.
    force: Option<(String, String, Option<String>)>,
    pub forced: bool,
}

impl Confirm {
    pub fn new(
        title: impl Into<String>,
        body: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            action: action.into(),
            expected: None,
            typed: String::new(),
            force: None,
            forced: false,
        }
    }

    /// For what is truly irreversible: this text has to be typed.
    pub fn type_to_confirm(mut self, text: impl Into<String>) -> Self {
        self.expected = Some(text.into());
        self
    }

    /// Offers the forced form with a box labelled `label`; once ticked, `typed` (if any) has to be
    /// typed.
    pub fn with_force(
        mut self,
        label: impl Into<String>,
        warning: impl Into<String>,
        typed: Option<String>,
    ) -> Self {
        self.force = Some((label.into(), warning.into(), typed));
        self
    }

    /// `Some(true)` if accepted, `Some(false)` if cancelled.
    pub fn show(&mut self, ctx: &Context) -> Option<bool> {
        let mut answer = None;
        let modal = dialog(ctx, "confirm").show(ctx, |ui| {
            ui.set_width(420.0);
            let p = palette(ui);
            ui.heading(&self.title);
            ui.label(&self.body);
            let mut ready = true;
            if let Some((label, warning, _)) = &self.force {
                ui.add_space(4.0);
                ui.checkbox(&mut self.forced, label);
                if self.forced {
                    ui.label(RichText::new(warning).color(p.error).small());
                }
            }
            let expected = match &self.force {
                Some((_, _, typed)) if self.forced => typed.as_ref().or(self.expected.as_ref()),
                _ => self.expected.as_ref(),
            };
            if let Some(expected) = expected {
                ui.horizontal(|ui| {
                    ui.label(tr(i18n::TYPE_TO_CONFIRM));
                    ui.label(RichText::new(expected).monospace().strong());
                });
                ui.add(TextEdit::singleline(&mut self.typed).font(theme::mono()));
                ready = self.typed == *expected;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let accept = Button::new(RichText::new(&self.action).color(p.bg)).fill(p.error);
                if ui.add_enabled(ready, accept).clicked() {
                    answer = Some(true);
                }
                let cancel = ui.button(tr(i18n::CANCEL));
                if cancel.clicked() {
                    answer = Some(false);
                }
                // Focus starts on Cancel: an Enter out of habit runs nothing.
                if expected.is_none() && ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
            });
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(false);
        }
        answer
    }
}
