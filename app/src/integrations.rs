//! The settings sections that reach outside the repository: accounts on GitHub and GitLab,
//! SSH keys, and the user's own actions.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke, TextEdit, Ui};
use thundergit_core::secrets::{Secret, SecretStore};
use thundergit_core::settings::{Account, CustomAction, Protocol, Provider, Settings};
use thundergit_git::Git;
use thundergit_git::cli::Call;
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::hosting::{self, User};
use crate::i18n::{self, tr};
use crate::shell::AppCx;
use crate::ssh::{self, KeyInfo, KeyKind};
use crate::theme::{self, palette, primary_button};

type Pending<T> = Option<oneshot::Receiver<Result<T, String>>>;

/// Takes the answer of a background job, once it is there.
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

/// What the sections need from the window.
pub struct Services<'a> {
    pub cx: &'a AppCx,
    pub secrets: &'a Arc<dyn SecretStore>,
    pub git: &'a Arc<Git>,
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = palette(ui);
    Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(8.0);
}

fn result_line(ui: &mut Ui, result: &Result<String, String>) {
    let p = palette(ui);
    match result {
        Ok(text) if !text.is_empty() => {
            ui.label(RichText::new(text).color(p.ok));
        }
        Err(text) if !text.is_empty() => {
            ui.label(RichText::new(text).color(p.error));
        }
        _ => {}
    }
}

// --- Accounts ----------------------------------------------------------------------------

struct AddForm {
    provider: Provider,
    host: String,
    token: Secret,
    protocol: Protocol,
    error: Option<String>,
}

impl AddForm {
    fn new() -> Self {
        Self {
            provider: Provider::GitHub,
            host: Provider::GitHub.default_host().into(),
            token: Secret::default(),
            protocol: Protocol::Https,
            error: None,
        }
    }
}

#[derive(Default)]
pub struct Accounts {
    form: Option<AddForm>,
    adding: Pending<(Account, User)>,
    checking: Pending<String>,
    /// The result of the last check, with the account it was for.
    checked: Option<(String, Result<String, String>)>,
}

impl Accounts {
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut Settings, sv: &Services<'_>) {
        let p = palette(ui);
        if let Some(result) = take(&mut self.adding) {
            match result {
                Ok((account, _)) => {
                    settings
                        .accounts
                        .retain(|a| a.secret_key() != account.secret_key());
                    settings.accounts.push(account);
                    self.form = None;
                }
                Err(e) => {
                    if let Some(form) = &mut self.form {
                        form.error = Some(e);
                    }
                }
            }
        }
        if let Some(result) = take(&mut self.checking)
            && let Some((_, slot)) = &mut self.checked
        {
            *slot = result;
        }

        ui.label(RichText::new(tr(i18n::ACCOUNTS_HELP)).color(p.muted));
        ui.add_space(12.0);
        let mut remove = None;
        let mut check = None;
        for (i, account) in settings.accounts.iter_mut().enumerate() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(account.provider.name()).strong());
                    ui.label(format!("{}@{}", account.user, account.host));
                    if !account.name.is_empty() {
                        ui.label(RichText::new(&account.name).color(p.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr(i18n::REMOVE)).clicked() {
                            remove = Some(i);
                        }
                        if ui.button(tr(i18n::CHECK_ACCOUNT)).clicked() {
                            check = Some(i);
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr(i18n::CLONE_WITH)).color(p.muted));
                    ui.selectable_value(&mut account.protocol, Protocol::Https, "HTTPS");
                    ui.selectable_value(&mut account.protocol, Protocol::Ssh, "SSH");
                });
                if let Some((key, result)) = &self.checked
                    && *key == account.secret_key()
                {
                    if self.checking.is_some() {
                        ui.spinner();
                    } else {
                        result_line(ui, result);
                    }
                }
            });
        }
        if let Some(i) = check
            && let Some(account) = settings.accounts.get(i).cloned()
        {
            let secrets = Arc::clone(sv.secrets);
            self.checked = Some((account.secret_key(), Ok(String::new())));
            self.checking = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
                let token = hosting::token(&secrets, &account).await?;
                let user = hosting::verify(account.provider, &account.address(), &token).await?;
                Ok(format!("{} {}", tr(i18n::ACCOUNT_OK), user.login))
            }));
        }
        if let Some(i) = remove
            && i < settings.accounts.len()
        {
            let account = settings.accounts.remove(i);
            let secrets = Arc::clone(sv.secrets);
            sv.cx.runtime.spawn_blocking(move || {
                if let Err(e) = secrets.delete(&account.secret_key()) {
                    log::warn!("could not delete the token of {}: {e}", account.label());
                }
            });
        }
        if settings.accounts.is_empty() && self.form.is_none() {
            ui.label(RichText::new(tr(i18n::NO_ACCOUNTS)).color(p.muted));
            ui.add_space(8.0);
        }
        match &mut self.form {
            None => {
                if ui.add(primary_button(ui, tr(i18n::ADD_ACCOUNT))).clicked() {
                    self.form = Some(AddForm::new());
                }
            }
            Some(form) => {
                let mut cancel = false;
                let mut connect = false;
                card(ui, |ui| {
                    ui.label(RichText::new(tr(i18n::ADD_ACCOUNT)).strong());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for provider in Provider::ALL {
                            if ui
                                .selectable_label(form.provider == provider, provider.name())
                                .clicked()
                                && form.provider != provider
                            {
                                if form.host == form.provider.default_host() {
                                    form.host = provider.default_host().into();
                                }
                                form.provider = provider;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(i18n::HOST)).color(p.muted));
                    ui.add(TextEdit::singleline(&mut form.host).desired_width(320.0));
                    ui.label(RichText::new(tr(i18n::HOST_HELP)).small().color(p.muted));
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(i18n::ACCESS_TOKEN)).color(p.muted));
                    let edit = ui.add(
                        TextEdit::singleline(form.token.expose_mut())
                            .password(true)
                            .desired_width(320.0),
                    );
                    connect |= edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr(i18n::TOKEN_HELP)).small().color(p.muted));
                        ui.hyperlink_to(
                            RichText::new(tr(i18n::CREATE_TOKEN)).small(),
                            hosting::token_page(form.provider, &form.host),
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr(i18n::CLONE_WITH)).color(p.muted));
                        ui.selectable_value(&mut form.protocol, Protocol::Https, "HTTPS");
                        ui.selectable_value(&mut form.protocol, Protocol::Ssh, "SSH");
                    });
                    if let Some(error) = &form.error {
                        ui.add_space(6.0);
                        ui.label(RichText::new(error).color(p.error));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let ready = !form.token.is_empty()
                            && !form.host.trim().is_empty()
                            && self.adding.is_none();
                        if ui
                            .add_enabled(ready, primary_button(ui, tr(i18n::CONNECT)))
                            .clicked()
                        {
                            connect = true;
                        }
                        if ui.button(tr(i18n::CANCEL)).clicked() {
                            cancel = true;
                        }
                        if self.adding.is_some() {
                            ui.spinner();
                        }
                    });
                });
                if cancel {
                    self.form = None;
                } else if connect && self.adding.is_none() && !form.token.is_empty() {
                    form.error = None;
                    let (provider, host, protocol) = (
                        form.provider,
                        hosting::clean_host(&form.host),
                        form.protocol,
                    );
                    let http = hosting::scheme(&form.host) == "http";
                    let token = form.token.clone();
                    let secrets = Arc::clone(sv.secrets);
                    self.adding = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
                        let address = if http {
                            format!("http://{host}")
                        } else {
                            host.clone()
                        };
                        let user = hosting::verify(provider, &address, &token).await?;
                        let account = Account {
                            provider,
                            host,
                            user: user.login.clone(),
                            name: user.name.clone(),
                            protocol,
                            http,
                        };
                        let key = account.secret_key();
                        tokio::task::spawn_blocking(move || secrets.set(&key, &token))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())?;
                        Ok((account, user))
                    }));
                }
            }
        }
    }
}

// --- SSH keys ----------------------------------------------------------------------------

struct Generate {
    kind: KeyKind,
    name: String,
    comment: String,
    passphrase: Secret,
    again: Secret,
    error: Option<String>,
}

#[derive(Default)]
pub struct SshKeys {
    keys: Option<Vec<KeyInfo>>,
    /// `core.sshCommand` from the global configuration.
    command: Option<String>,
    loading: Pending<(Vec<KeyInfo>, String)>,
    form: Option<Generate>,
    generating: Pending<PathBuf>,
    testing: Pending<String>,
    tested: Option<Result<String, String>>,
    uploading: Pending<String>,
    uploaded: Option<Result<String, String>>,
    setting: Pending<()>,
    pub copied: Option<String>,
}

impl SshKeys {
    fn reload(&mut self, sv: &Services<'_>) {
        let git = Arc::clone(sv.git);
        self.loading = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
            let keys = ssh::list(&git.exe, &ssh::ssh_dir()).await;
            let dir = std::env::temp_dir();
            let command = git
                .run(&dir, Call::read(["config", "--global", "core.sshCommand"]))
                .await
                .map(|o| o.stdout_text().trim().to_owned())
                .unwrap_or_default();
            Ok((keys, command))
        }));
    }

    fn set_command(&mut self, sv: &Services<'_>, value: Option<String>) {
        let git = Arc::clone(sv.git);
        self.setting = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
            let dir = std::env::temp_dir();
            let call = match value {
                Some(v) => Call::new(["config", "--global", "core.sshCommand"]).arg(v),
                None => Call::new(["config", "--global", "--unset", "core.sshCommand"]),
            };
            let out = git.run(&dir, call).await.map_err(|e| e.to_string())?;
            if out.success() || out.code == Some(5) {
                Ok(())
            } else {
                Err(out.combined())
            }
        }));
    }

    fn test(&mut self, sv: &Services<'_>, host: String, key: Option<PathBuf>) {
        let git = Arc::clone(sv.git);
        let env: Vec<(OsString, OsString)> = git.env.clone();
        self.tested = None;
        self.testing = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
            ssh::test(&git.exe, &env, &host, key.as_deref()).await
        }));
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &Settings, sv: &Services<'_>, email: &str) {
        let p = palette(ui);
        if self.keys.is_none() && self.loading.is_none() {
            self.reload(sv);
        }
        if let Some(Ok((keys, command))) = take(&mut self.loading) {
            self.keys = Some(keys);
            self.command = Some(command);
        }
        if let Some(result) = take(&mut self.generating) {
            match result {
                Ok(_) => {
                    self.form = None;
                    self.reload(sv);
                }
                Err(e) => {
                    if let Some(form) = &mut self.form {
                        form.error = Some(e);
                    }
                }
            }
        }
        if let Some(result) = take(&mut self.testing) {
            self.tested = Some(result);
        }
        if let Some(result) = take(&mut self.uploading) {
            self.uploaded = Some(result);
        }
        if let Some(result) = take(&mut self.setting) {
            if let Err(e) = result {
                self.tested = Some(Err(e));
            }
            self.reload(sv);
        }

        ui.label(RichText::new(tr(i18n::SSH_HELP)).color(p.muted));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(ssh::ssh_dir().display().to_string())
                    .small()
                    .color(p.muted),
            );
            if ui.small_button(tr(i18n::OPEN)).clicked() {
                let dir = ssh::ssh_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = crate::system::open_folder(&dir);
            }
            if ui.small_button(tr(i18n::REFRESH)).clicked() {
                self.reload(sv);
            }
        });
        ui.add_space(10.0);

        let in_use = self
            .command
            .as_deref()
            .and_then(ssh::key_of_command)
            .map(|p| p.display().to_string().replace('\\', "/"));
        let mut hosts: Vec<String> = vec!["github.com".into(), "gitlab.com".into()];
        for account in &settings.accounts {
            let host = hosting::clean_host(&account.host);
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let mut use_key = None;
        let mut test = None;
        let mut upload = None;
        match &self.keys {
            None => {
                ui.spinner();
            }
            Some(keys) if keys.is_empty() => {
                ui.label(RichText::new(tr(i18n::NO_SSH_KEYS)).color(p.muted));
                ui.add_space(8.0);
            }
            Some(keys) => {
                for key in keys {
                    let used = in_use.as_deref()
                        == Some(&key.private.display().to_string().replace('\\', "/"));
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(key.file_name()).strong());
                            ui.label(RichText::new(&key.kind).color(p.muted));
                            if !key.comment.is_empty() {
                                ui.label(RichText::new(&key.comment).color(p.muted));
                            }
                            if used {
                                ui.label(RichText::new(tr(i18n::KEY_IN_USE)).color(p.accent_ink));
                            }
                        });
                        if !key.fingerprint.is_empty() {
                            ui.label(
                                RichText::new(&key.fingerprint)
                                    .font(theme::mono())
                                    .color(p.muted),
                            );
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(tr(i18n::COPY_PUBLIC_KEY)).clicked() {
                                ui.ctx().copy_text(key.public.clone());
                                self.copied = Some(key.file_name());
                            }
                            if !used && ui.button(tr(i18n::USE_FOR_GIT)).clicked() {
                                use_key = Some(key.private.clone());
                            }
                            ui.menu_button(tr(i18n::TEST_CONNECTION), |ui| {
                                for host in &hosts {
                                    if ui.button(host).clicked() {
                                        test = Some((host.clone(), key.private.clone()));
                                        ui.close();
                                    }
                                }
                            });
                            ui.menu_button(tr(i18n::ADD_TO_ACCOUNT), |ui| {
                                for account in &settings.accounts {
                                    if ui.button(account.label()).clicked() {
                                        upload = Some((account.clone(), key.clone()));
                                        ui.close();
                                    }
                                }
                                if !settings.accounts.is_empty() {
                                    ui.separator();
                                }
                                for provider in Provider::ALL {
                                    if ui
                                        .button(format!(
                                            "{} {}",
                                            tr(i18n::OPEN_KEYS_PAGE),
                                            provider.name()
                                        ))
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(key.public.clone());
                                        ui.ctx().open_url(egui::OpenUrl::new_tab(
                                            hosting::ssh_keys_page(
                                                provider,
                                                provider.default_host(),
                                            ),
                                        ));
                                        ui.close();
                                    }
                                }
                            });
                        });
                        if self.copied.as_deref() == Some(&key.file_name()) {
                            ui.label(RichText::new(tr(i18n::COPIED)).small().color(p.ok));
                        }
                    });
                }
            }
        }
        if let Some(key) = use_key {
            self.set_command(sv, Some(ssh::ssh_command(&key)));
        }
        if let Some((host, key)) = test {
            self.test(sv, host, Some(key));
        }
        if let Some((account, key)) = upload {
            let secrets = Arc::clone(sv.secrets);
            self.uploaded = None;
            let title = format!("ThunderGit {}", key.file_name());
            self.uploading = Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
                let token = hosting::token(&secrets, &account).await?;
                hosting::add_ssh_key(&account, &token, &title, &key.public).await?;
                Ok(format!("{} {}", tr(i18n::KEY_ADDED), account.label()))
            }));
        }
        if let Some(command) = self.command.clone().filter(|c| !c.is_empty()) {
            let mut unset = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("core.sshCommand")
                        .font(theme::mono())
                        .color(p.muted),
                );
                ui.label(RichText::new(command).font(theme::mono()));
                unset = ui.small_button(tr(i18n::USE_DEFAULT_KEYS)).clicked();
            });
            if unset {
                self.set_command(sv, None);
            }
            ui.add_space(6.0);
        }
        if self.testing.is_some() || self.uploading.is_some() || self.setting.is_some() {
            ui.spinner();
        }
        for result in [&self.tested, &self.uploaded].into_iter().flatten() {
            result_line(ui, result);
        }
        ui.add_space(10.0);

        match &mut self.form {
            None => {
                ui.horizontal(|ui| {
                    if ui.add(primary_button(ui, tr(i18n::GENERATE_KEY))).clicked() {
                        let taken: Vec<String> =
                            self.keys.iter().flatten().map(KeyInfo::file_name).collect();
                        let mut name = KeyKind::Ed25519.file_name().to_owned();
                        let mut n = 2;
                        while taken.contains(&name) || ssh::ssh_dir().join(&name).exists() {
                            name = format!("{}_{n}", KeyKind::Ed25519.file_name());
                            n += 1;
                        }
                        self.form = Some(Generate {
                            kind: KeyKind::Ed25519,
                            name,
                            comment: email.to_owned(),
                            passphrase: Secret::default(),
                            again: Secret::default(),
                            error: None,
                        });
                    }
                    if ui.button(tr(i18n::TEST_DEFAULT)).clicked() {
                        self.test(sv, "github.com".into(), None);
                    }
                });
            }
            Some(form) => {
                let mut cancel = false;
                let mut go = false;
                card(ui, |ui| {
                    ui.label(RichText::new(tr(i18n::GENERATE_KEY)).strong());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for kind in [KeyKind::Ed25519, KeyKind::Rsa] {
                            ui.selectable_value(&mut form.kind, kind, kind.label());
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(i18n::FILE_NAME)).color(p.muted));
                    ui.add(TextEdit::singleline(&mut form.name).desired_width(260.0));
                    ui.label(RichText::new(tr(i18n::KEY_COMMENT)).color(p.muted));
                    ui.add(TextEdit::singleline(&mut form.comment).desired_width(260.0));
                    ui.label(RichText::new(tr(i18n::PASSPHRASE)).color(p.muted));
                    ui.add(
                        TextEdit::singleline(form.passphrase.expose_mut())
                            .password(true)
                            .desired_width(260.0),
                    );
                    ui.label(RichText::new(tr(i18n::PASSPHRASE_AGAIN)).color(p.muted));
                    ui.add(
                        TextEdit::singleline(form.again.expose_mut())
                            .password(true)
                            .desired_width(260.0),
                    );
                    ui.label(
                        RichText::new(tr(i18n::PASSPHRASE_HELP))
                            .small()
                            .color(p.muted),
                    );
                    let mismatch = form.passphrase != form.again;
                    if mismatch {
                        ui.label(RichText::new(tr(i18n::PASSPHRASES_DIFFER)).color(p.error));
                    }
                    let bad_name = !ssh::valid_name(form.name.trim());
                    if let Some(error) = &form.error {
                        ui.label(RichText::new(error).color(p.error));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let ready = !mismatch && !bad_name && self.generating.is_none();
                        if ui
                            .add_enabled(ready, primary_button(ui, tr(i18n::CREATE)))
                            .clicked()
                            || (ready && theme::enter_submits(ui))
                        {
                            go = true;
                        }
                        if ui.button(tr(i18n::CANCEL)).clicked() {
                            cancel = true;
                        }
                        if self.generating.is_some() {
                            ui.spinner();
                        }
                    });
                });
                if cancel {
                    self.form = None;
                } else if go {
                    form.error = None;
                    let git = Arc::clone(sv.git);
                    let (kind, name, comment, passphrase) = (
                        form.kind,
                        form.name.trim().to_owned(),
                        form.comment.trim().to_owned(),
                        form.passphrase.clone(),
                    );
                    self.generating =
                        Some(hosting::spawn(&sv.cx.runtime, &sv.cx.waker, async move {
                            ssh::generate(
                                &git.exe,
                                &ssh::ssh_dir(),
                                kind,
                                &name,
                                &comment,
                                &passphrase,
                            )
                            .await
                        }));
                }
            }
        }
    }
}

// --- Custom actions ----------------------------------------------------------------------

pub fn custom_actions(ui: &mut Ui, settings: &mut Settings) {
    let p = palette(ui);
    ui.label(RichText::new(tr(i18n::ACTIONS_HELP)).color(p.muted));
    ui.add_space(4.0);
    ui.label(
        RichText::new("$REPO  $SHA  $FILE  $BRANCH")
            .font(theme::mono())
            .color(p.accent_ink),
    );
    ui.add_space(12.0);
    let mut remove = None;
    for (i, action) in settings.custom_actions.iter_mut().enumerate() {
        card(ui, |ui| {
            egui::Grid::new(("custom-action", i))
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(tr(i18n::NAME)).color(p.muted));
                    ui.add(TextEdit::singleline(&mut action.name).desired_width(360.0));
                    ui.end_row();
                    ui.label(RichText::new(tr(i18n::PROGRAM)).color(p.muted));
                    ui.add(
                        TextEdit::singleline(&mut action.program)
                            .hint_text("C:\\tools\\script.cmd")
                            .desired_width(360.0),
                    );
                    ui.end_row();
                    ui.label(RichText::new(tr(i18n::ARGUMENTS)).color(p.muted));
                    ui.add(
                        TextEdit::singleline(&mut action.args)
                            .hint_text("$SHA $FILE")
                            .font(theme::mono())
                            .desired_width(360.0),
                    );
                    ui.end_row();
                });
            ui.horizontal(|ui| {
                ui.checkbox(&mut action.show_output, tr(i18n::SHOW_OUTPUT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr(i18n::DELETE)).clicked() {
                        remove = Some(i);
                    }
                });
            });
        });
    }
    if let Some(i) = remove
        && i < settings.custom_actions.len()
    {
        settings.custom_actions.remove(i);
    }
    if ui.add(primary_button(ui, tr(i18n::ADD_ACTION))).clicked() {
        settings.custom_actions.push(CustomAction {
            name: tr(i18n::NEW_ACTION).to_owned(),
            ..CustomAction::default()
        });
    }
}

/// The values of a custom action's variables.
#[derive(Clone, Debug, Default)]
pub struct ActionVars {
    pub repo: PathBuf,
    pub sha: String,
    pub file: String,
    pub branch: String,
}

/// The arguments of `action` with its variables replaced; words are split as a shell would.
pub fn action_args(action: &CustomAction, vars: &ActionVars) -> Vec<String> {
    crate::system::split_command(&action.args)
        .into_iter()
        .map(|word| {
            word.replace("$REPO", &vars.repo.display().to_string())
                .replace("$SHA", &vars.sha)
                .replace("$FILE", &vars.file)
                .replace("$BRANCH", &vars.branch)
        })
        .collect()
}

/// Runs a custom action in the repository's folder. With `show_output`, waits for it and
/// answers with what it wrote.
pub fn run_action(
    runtime: &tokio::runtime::Handle,
    waker: &thundergit_core::link::Waker,
    action: &CustomAction,
    vars: &ActionVars,
) -> Option<oneshot::Receiver<Result<String, String>>> {
    let program = action.program.trim().to_owned();
    let args = action_args(action, vars);
    let dir = vars.repo.clone();
    if !action.show_output {
        let mut command = std::process::Command::new(&program);
        command.args(&args).current_dir(&dir);
        if let Err(e) = command.spawn() {
            log::warn!("custom action {} failed: {e}", action.name);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(Err(format!("{program}: {e}")));
            return Some(rx);
        }
        return None;
    }
    Some(hosting::spawn(runtime, waker, async move {
        run_captured(&program, &args, &dir).await
    }))
}

async fn run_captured(program: &str, args: &[String], dir: &Path) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .output()
        .await
        .map_err(|e| format!("{program}: {e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_variables_are_replaced() {
        let action = CustomAction {
            name: "x".into(),
            program: "echo".into(),
            args: "--sha=$SHA \"$FILE\" $BRANCH".into(),
            show_output: true,
        };
        let vars = ActionVars {
            repo: PathBuf::from("C:/r"),
            sha: "abc".into(),
            file: "a b.txt".into(),
            branch: "main".into(),
        };
        assert_eq!(
            action_args(&action, &vars),
            ["--sha=abc", "a b.txt", "main"]
        );
    }
}
