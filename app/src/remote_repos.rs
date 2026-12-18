//! The "Remote" side of the repository browser: the repositories of the GitHub and GitLab
//! accounts, to clone them, open them on the web or create a new one.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use thundergit_core::settings::Settings;
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::hosting::{self, RemoteRepo};
use crate::i18n::{self, tr};
use crate::integrations::Services;
use crate::theme::{self, dialog, palette, primary_button};

type Pending<T> = Option<oneshot::Receiver<Result<T, String>>>;

fn take<T>(pending: &mut Pending<T>) -> Option<Result<T, String>> {
    let rx = pending.as_mut()?;
    match rx.try_recv() {
        Ok(result) => {
            *pending = None;
            Some(result)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Closed) => {
            *pending = None;
            Some(Err(String::new()))
        }
    }
}

/// What the remote list asks of the browser.
pub enum RemoteOut {
    /// Opens the clone form with this URL.
    Clone(String),
    OpenAccounts,
}

struct CreateForm {
    name: String,
    description: String,
    private: bool,
    error: Option<String>,
}

#[derive(Default)]
pub struct RemoteRepos {
    /// The account shown, by its keyring key.
    account: Option<String>,
    lists: HashMap<String, Vec<RemoteRepo>>,
    loading: Pending<(String, Vec<RemoteRepo>)>,
    error: Option<String>,
    filter: String,
    create: Option<CreateForm>,
    creating: Pending<RemoteRepo>,
}

impl RemoteRepos {
    fn load(&mut self, sv: &Services<'_>, settings: &Settings, key: &str) {
        let Some(account) = settings
            .accounts
            .iter()
            .find(|a| a.secret_key() == key)
            .cloned()
        else {
            return;
        };
        let secrets = Arc::clone(sv.secrets);
        self.error = None;
        self.loading = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
            let token = hosting::token(&secrets, &account).await?;
            let repos = hosting::repositories(&account, &token).await?;
            Ok((account.secret_key(), repos))
        }));
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        settings: &Settings,
        sv: &Services<'_>,
        out: &mut Vec<RemoteOut>,
    ) {
        let p = palette(ui);
        if let Some(result) = take(&mut self.loading) {
            match result {
                Ok((key, repos)) => {
                    self.lists.insert(key, repos);
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(result) = take(&mut self.creating) {
            match result {
                Ok(repo) => {
                    self.create = None;
                    if let Some(key) = &self.account {
                        self.lists.entry(key.clone()).or_default().insert(0, repo);
                    }
                }
                Err(e) => {
                    if let Some(form) = &mut self.create {
                        form.error = Some(e);
                    }
                }
            }
        }
        if settings.accounts.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.label(RichText::new(tr(i18n::NO_ACCOUNTS_HOME)).size(15.0));
                ui.add_space(10.0);
                if ui
                    .add(primary_button(ui, tr(i18n::OPEN_ACCOUNTS)))
                    .clicked()
                {
                    out.push(RemoteOut::OpenAccounts);
                }
            });
            return;
        }
        let keys: Vec<String> = settings.accounts.iter().map(|a| a.secret_key()).collect();
        if self.account.as_ref().is_none_or(|k| !keys.contains(k)) {
            self.account = keys.first().cloned();
        }
        let Some(key) = self.account.clone() else {
            return;
        };
        if !self.lists.contains_key(&key) && self.loading.is_none() && self.error.is_none() {
            self.load(sv, settings, &key);
        }

        ui.horizontal(|ui| {
            let label = settings
                .accounts
                .iter()
                .find(|a| a.secret_key() == key)
                .map(|a| a.label())
                .unwrap_or_default();
            egui::ComboBox::from_id_salt("remote-account")
                .selected_text(label)
                .width(280.0)
                .show_ui(ui, |ui| {
                    for account in &settings.accounts {
                        let k = account.secret_key();
                        if ui
                            .selectable_label(self.account.as_ref() == Some(&k), account.label())
                            .clicked()
                        {
                            self.account = Some(k);
                            self.error = None;
                        }
                    }
                });
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text(tr(i18n::SEARCH_REPOSITORIES))
                    .desired_width(220.0),
            );
            if ui.button(tr(i18n::REFRESH)).clicked() && self.loading.is_none() {
                self.load(sv, settings, &key);
            }
            if self.loading.is_some() {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr(i18n::CREATE_REMOTE_REPO)).clicked() {
                    self.create = Some(CreateForm {
                        name: String::new(),
                        description: String::new(),
                        private: true,
                        error: None,
                    });
                }
            });
        });
        ui.add_space(10.0);
        if let Some(error) = &self.error {
            ui.label(RichText::new(tr(i18n::LOAD_FAILED)).color(p.error));
            ui.label(RichText::new(error).small().color(p.muted));
        }
        let account = settings
            .accounts
            .iter()
            .find(|a| a.secret_key() == key)
            .cloned()
            .unwrap_or_default();
        let needle = self.filter.trim().to_lowercase();
        if let Some(list) = self.lists.get(&key) {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for repo in list.iter().filter(|r| {
                        needle.is_empty()
                            || r.full_name.to_lowercase().contains(&needle)
                            || r.description.to_lowercase().contains(&needle)
                    }) {
                        let url = repo.clone_url(&account).to_owned();
                        let frame = egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .corner_radius(egui::CornerRadius::same(theme::RADIUS));
                        let response = frame
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&repo.full_name).strong());
                                            let visibility = if repo.private {
                                                tr(i18n::PRIVATE)
                                            } else {
                                                tr(i18n::PUBLIC)
                                            };
                                            ui.label(
                                                RichText::new(visibility).small().color(p.muted),
                                            );
                                        });
                                        if !repo.description.is_empty() {
                                            ui.label(
                                                RichText::new(&repo.description)
                                                    .small()
                                                    .color(p.muted),
                                            );
                                        }
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.button(tr(i18n::CLONE)).clicked() {
                                            out.push(RemoteOut::Clone(url.clone()));
                                        }
                                        if !repo.web_url.is_empty()
                                            && ui.button(tr(i18n::OPEN_IN_BROWSER)).clicked()
                                        {
                                            ui.ctx().open_url(egui::OpenUrl::new_tab(
                                                repo.web_url.clone(),
                                            ));
                                        }
                                    });
                                });
                            })
                            .response
                            .interact(egui::Sense::click());
                        if response.double_clicked() {
                            out.push(RemoteOut::Clone(url.clone()));
                        }
                        response.context_menu(|ui| {
                            if ui.button(tr(i18n::CLONE)).clicked() {
                                out.push(RemoteOut::Clone(url.clone()));
                                ui.close();
                            }
                            if ui.button(tr(i18n::COPY_CLONE_URL)).clicked() {
                                ui.ctx().copy_text(url.clone());
                                ui.close();
                            }
                        });
                    }
                });
        }
        self.create_dialog(ui.ctx(), sv, &account);
    }

    fn create_dialog(
        &mut self,
        ctx: &egui::Context,
        sv: &Services<'_>,
        account: &thundergit_core::settings::Account,
    ) {
        let Some(form) = &mut self.create else {
            return;
        };
        let mut close = false;
        let mut go = false;
        let busy = self.creating.is_some();
        let modal = dialog(ctx, "create-remote").show(ctx, |ui| {
            ui.set_width(460.0);
            let p = palette(ui);
            ui.heading(tr(i18n::CREATE_REMOTE_REPO));
            ui.label(RichText::new(account.label()).color(p.muted));
            ui.add_space(10.0);
            ui.label(RichText::new(tr(i18n::NAME)).color(p.muted));
            ui.add(TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
            ui.label(RichText::new(tr(i18n::DESCRIPTION)).color(p.muted));
            ui.add(TextEdit::singleline(&mut form.description).desired_width(f32::INFINITY));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut form.private, true, tr(i18n::PRIVATE));
                ui.selectable_value(&mut form.private, false, tr(i18n::PUBLIC));
            });
            if let Some(error) = &form.error {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(p.error));
            }
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let valid = !form.name.trim().is_empty()
                    && form
                        .name
                        .trim()
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
                if ui
                    .add_enabled(valid && !busy, primary_button(ui, tr(i18n::CREATE)))
                    .clicked()
                {
                    go = true;
                }
                if ui.button(tr(i18n::CANCEL)).clicked() {
                    close = true;
                }
                if busy {
                    ui.spinner();
                }
            });
        });
        if go {
            form.error = None;
            let secrets = Arc::clone(sv.secrets);
            let account = account.clone();
            let (name, description, private) = (
                form.name.trim().to_owned(),
                form.description.trim().to_owned(),
                form.private,
            );
            self.creating = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
                let token = hosting::token(&secrets, &account).await?;
                hosting::create_repository(&account, &token, &name, &description, private).await
            }));
        } else if close || (modal.should_close() && !busy) {
            self.create = None;
        }
    }
}
