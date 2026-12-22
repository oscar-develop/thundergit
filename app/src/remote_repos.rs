//! The "Remote" side of the repository browser: the repositories of the GitHub and GitLab
//! accounts, to clone them, open them on the web or create a new one.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, Sense, TextEdit, Ui, UiBuilder};
use thundergit_core::search::fold;
use thundergit_core::settings::Settings;
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::hosting::{self, RemoteRepo};
use crate::i18n::{self, tr};
use crate::integrations::Services;
use crate::theme::{self, dialog, palette, primary_button};
use crate::widgets::controls::{self, Choice, Select};
use crate::widgets::icons;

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

/// One repository of the list: its name, visibility and description, the Open in browser and
/// Clone buttons, a double click to clone and a context menu.
///
/// The row senses clicks through `UiBuilder::sense`, which registers it before the buttons
/// inside it. A `Response::interact` after them would put the row on top of the buttons and
/// swallow every click on them.
fn repo_row(ui: &mut Ui, repo: &RemoteRepo, url: &str, out: &mut Vec<RemoteOut>) {
    let p = palette(ui);
    let frame = egui::Frame::new()
        .fill(p.panel)
        .stroke(egui::Stroke::new(1.0, p.line))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .corner_radius(theme::RADIUS_CARD);
    let response = ui
        .scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
            frame.show(ui, |ui| {
                // Selectable labels would take the clicks on the text, and a double click on the
                // name would no longer reach the row.
                ui.style_mut().interaction.selectable_labels = false;
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&repo.full_name).font(theme::semibold(14.0)));
                            let (icon, visibility) = if repo.private {
                                (&icons::LOCK, tr(i18n::PRIVATE))
                            } else {
                                (&icons::GLOBE, tr(i18n::PUBLIC))
                            };
                            let (at, _) =
                                ui.allocate_exact_size(egui::vec2(13.0, 13.0), Sense::hover());
                            icons::paint(ui.painter(), at, icon, p.muted);
                            ui.label(RichText::new(visibility).small().color(p.muted));
                        });
                        if !repo.description.is_empty() {
                            ui.label(RichText::new(&repo.description).small().color(p.muted));
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr(i18n::CLONE)).clicked() {
                            out.push(RemoteOut::Clone(url.to_owned()));
                        }
                        if !repo.web_url.is_empty()
                            && ui.button(tr(i18n::OPEN_IN_BROWSER)).clicked()
                        {
                            ui.ctx()
                                .open_url(egui::OpenUrl::new_tab(repo.web_url.clone()));
                        }
                    });
                });
            });
        })
        .response;
    if response.double_clicked() {
        out.push(RemoteOut::Clone(url.to_owned()));
    }
    controls::context_menu(&response, |ui| {
        if ui.button(tr(i18n::CLONE)).clicked() {
            out.push(RemoteOut::Clone(url.to_owned()));
            ui.close();
        }
        if ui.button(tr(i18n::COPY_CLONE_URL)).clicked() {
            ui.ctx().copy_text(url.to_owned());
            ui.close();
        }
    });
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
    /// Shows `repos` as the list of the account with this keyring key, without asking the API.
    #[cfg(test)]
    pub fn preload(&mut self, key: String, repos: Vec<RemoteRepo>) {
        self.account = Some(key.clone());
        self.lists.insert(key, repos);
    }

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
            let choices: Vec<_> = settings
                .accounts
                .iter()
                .map(|a| Choice::new(Some(a.secret_key()), a.label()).icon(&icons::USER))
                .collect();
            let changed = Select::new(ui, "remote-account", label)
                .icon(&icons::USER)
                .width(280.0)
                .show(ui, &mut self.account, &choices);
            if changed {
                self.error = None;
            }
            controls::search_field(ui, &mut self.filter, tr(i18n::SEARCH_REPOSITORIES), 260.0);
            if ui.button(tr(i18n::REFRESH)).clicked() && self.loading.is_none() {
                self.load(sv, settings, &key);
            }
            if self.loading.is_some() {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::icon_text_button(ui, &icons::PLUS, tr(i18n::CREATE_REMOTE_REPO), false)
                    .clicked()
                {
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
        let needle = fold(self.filter.trim());
        if let Some(list) = self.lists.get(&key) {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for repo in list.iter().filter(|r| {
                        needle.is_empty()
                            || fold(&r.full_name).contains(&needle)
                            || fold(&r.description).contains(&needle)
                    }) {
                        let url = repo.clone_url(&account).to_owned();
                        repo_row(ui, repo, &url, out);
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
                controls::segmented(
                    ui,
                    "visibility",
                    &mut form.private,
                    &[(true, tr(i18n::PRIVATE)), (false, tr(i18n::PUBLIC))],
                );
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
                    || (valid && !busy && theme::enter_submits(ui))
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn repo() -> RemoteRepo {
        RemoteRepo {
            full_name: "owner/name".into(),
            description: "A repository".into(),
            private: false,
            https_url: "https://example.com/owner/name.git".into(),
            ssh_url: "git@example.com:owner/name.git".into(),
            web_url: "https://example.com/owner/name".into(),
        }
    }

    fn harness() -> Harness<'static, Vec<RemoteOut>> {
        let repo = repo();
        // Every event is a step of its own: a short one keeps two clicks within a double click.
        Harness::builder().with_step_dt(1.0 / 60.0).build_ui_state(
            move |ui, out: &mut Vec<RemoteOut>| {
                theme::install(ui.ctx());
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| repo_row(ui, &repo, &repo.https_url, out));
            },
            Vec::new(),
        )
    }

    fn cloned(out: &[RemoteOut]) -> Vec<&str> {
        out.iter()
            .filter_map(|o| match o {
                RemoteOut::Clone(url) => Some(url.as_str()),
                RemoteOut::OpenAccounts => None,
            })
            .collect()
    }

    // The buttons used to do nothing: the row registered its click after them and took it.
    #[test]
    fn the_clone_button_clones_with_one_click() {
        let mut h = harness();
        h.run();
        h.get_by_label(tr(i18n::CLONE)).click();
        h.run();
        assert_eq!(cloned(h.state()), ["https://example.com/owner/name.git"]);
    }

    #[test]
    fn the_open_in_browser_button_opens_the_web_page() {
        let mut h = harness();
        h.run();
        h.get_by_label(tr(i18n::OPEN_IN_BROWSER)).click();
        h.step();
        let opened: Vec<&str> = h
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::OpenUrl(o) => Some(o.url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(opened, ["https://example.com/owner/name"]);
        assert!(cloned(h.state()).is_empty());
    }

    #[test]
    fn a_double_click_on_the_row_clones() {
        let mut h = harness();
        h.run();
        h.get_by_label("owner/name").click();
        h.step();
        h.get_by_label("owner/name").click();
        h.run();
        assert_eq!(cloned(h.state()), ["https://example.com/owner/name.git"]);
    }
}
