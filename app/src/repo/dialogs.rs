//! The dialogs of the operations: what to pull, push or fetch, a new branch, a merge, a stash,
//! a tag, a reset, the interactive rebase and the repository settings.
//!
//! Each one validates what it can before running, and the dangerous ones (force push, hard
//! reset) go through a confirmation that asks for a second click.

use eframe::egui::{
    self, Align, Context, Layout, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui,
};
use thundergit_core::link::UiLink;
use thundergit_core::settings::Settings;
use thundergit_git::model::{Branch, RemoteBranch};
use thundergit_git::ops::{FlowKind, MergeMode, Op, PatchMode, ResetMode, TodoAction, TodoItem};
use thundergit_git::status::Status;
use thundergit_git::{Oid, RepoCmd, RepoEvt};

use super::{Action, Data, short};
use crate::i18n::{self, tr};
use crate::theme::{self, dialog, palette};
use crate::widgets::controls::{self, Choice, Select};
use crate::widgets::icons;

#[derive(Debug)]
pub struct PushRow {
    pub local: String,
    pub remote_name: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Remotes,
    Identity,
    Ignore,
    Config,
}

#[derive(Debug)]
pub struct RemoteRow {
    pub original: String,
    pub name: String,
    pub url: String,
    pub original_url: String,
}

#[derive(Debug)]
pub struct RepoSettings {
    pub tab: SettingsTab,
    pub remotes: Vec<RemoteRow>,
    pub new_name: String,
    pub new_url: String,
    pub user_name: String,
    pub user_email: String,
    identity_loaded: bool,
    pub exclude: String,
    pub config: String,
    original_config: Option<String>,
}

impl RepoSettings {
    /// The text of `.git/config` arrived: the editor and the identity fields are filled.
    pub fn config_loaded(&mut self, text: String) {
        if !self.identity_loaded {
            self.identity_loaded = true;
            let (name, email) = identity(&text);
            self.user_name = name;
            self.user_email = email;
        }
        self.config = text.clone();
        self.original_config = Some(text);
    }
}

/// `user.name` and `user.email` from the `[user]` section of a config file.
pub fn identity(config: &str) -> (String, String) {
    let mut in_user = false;
    let (mut name, mut email) = (String::new(), String::new());
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_user = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .eq_ignore_ascii_case("user");
            continue;
        }
        if !in_user {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"').to_owned();
            match key.trim().to_ascii_lowercase().as_str() {
                "name" => name = value,
                "email" => email = value,
                _ => {}
            }
        }
    }
    (name, email)
}

#[derive(Debug)]
pub enum Dialog {
    Pull {
        remote: String,
        branch: String,
        rebase: bool,
    },
    Push {
        remote: String,
        rows: Vec<PushRow>,
        tags: bool,
        force: bool,
    },
    Fetch {
        remote: Option<String>,
        prune: bool,
    },
    Branch {
        name: String,
        start: String,
        checkout: bool,
    },
    Merge {
        target: String,
        mode: MergeMode,
        message: String,
    },
    Stash {
        message: String,
        include_untracked: bool,
        keep_index: bool,
    },
    Discard {
        files: Vec<(String, bool, bool)>,
    },
    Tag {
        name: String,
        target: String,
        message: String,
        annotated: bool,
        push: bool,
        remote: String,
        force: bool,
    },
    Flow {
        kind: FlowKind,
        start: bool,
        name: String,
    },
    LfsTrack {
        pattern: String,
    },
    ApplyPatch {
        file: std::path::PathBuf,
        mode: PatchMode,
    },
    AddSubmodule {
        url: String,
        path: String,
        branch: String,
    },
    /// Several branches point at the commit double-clicked in the history.
    PickBranch {
        branches: Vec<String>,
        chosen: usize,
    },
    Settings(Box<RepoSettings>),
    Interactive {
        base: Option<Oid>,
        items: Vec<TodoItem>,
        editing: Option<usize>,
    },
    Reset {
        target: String,
        mode: ResetMode,
    },
    CheckoutRemote {
        remote_branch: String,
        local: String,
    },
    ApplyStash {
        index: usize,
        message: String,
        pop: bool,
    },
    Upstream {
        branch: String,
        upstream: String,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    AddRemote {
        name: String,
        url: String,
    },
    EditRemote {
        original: String,
        name: String,
        url: String,
        original_url: String,
    },
}

fn current_remote(data: &Data<'_>) -> String {
    data.info
        .and_then(|i| i.upstream.as_deref())
        .and_then(|u| u.split_once('/'))
        .map(|(remote, _)| remote.to_owned())
        .or_else(|| data.refs.remotes.first().map(|r| r.name.clone()))
        .unwrap_or_else(|| "origin".into())
}

impl Dialog {
    pub fn pull(data: &Data<'_>, settings: &Settings) -> Self {
        let upstream = data.info.and_then(|i| i.upstream.clone());
        let (remote, branch) = match upstream.as_deref().and_then(|u| u.split_once('/')) {
            Some((r, b)) => (r.to_owned(), b.to_owned()),
            None => (
                current_remote(data),
                data.info
                    .and_then(|i| i.head.branch.clone())
                    .unwrap_or_default(),
            ),
        };
        Self::Pull {
            remote,
            branch,
            rebase: settings.pull_rebase,
        }
    }

    pub fn push(data: &Data<'_>) -> Self {
        let head = data.info.and_then(|i| i.head.branch.clone());
        let rows = data
            .refs
            .branches
            .iter()
            .map(|b| PushRow {
                local: b.name.clone(),
                remote_name: b
                    .upstream
                    .as_deref()
                    .and_then(|u| u.split_once('/'))
                    .map_or_else(|| b.name.clone(), |(_, n)| n.to_owned()),
                selected: Some(&b.name) == head.as_ref(),
            })
            .collect();
        Self::Push {
            remote: current_remote(data),
            rows,
            tags: false,
            force: false,
        }
    }

    pub fn push_branch(data: &Data<'_>, name: &str) -> Self {
        let mut dialog = Self::push(data);
        if let Self::Push { rows, .. } = &mut dialog {
            for row in rows {
                row.selected = row.local == name;
            }
        }
        dialog
    }

    pub fn fetch() -> Self {
        Self::Fetch {
            remote: None,
            prune: false,
        }
    }

    pub fn branch(data: &Data<'_>, start: Option<String>) -> Self {
        let start = start.unwrap_or_else(|| {
            data.info
                .and_then(|i| i.head.branch.clone())
                .unwrap_or_else(|| "HEAD".into())
        });
        Self::Branch {
            name: String::new(),
            start,
            checkout: true,
        }
    }

    pub fn merge(data: &Data<'_>, target: Option<String>) -> Self {
        let head = data.info.and_then(|i| i.head.branch.clone());
        let target = target.unwrap_or_else(|| {
            data.refs
                .branches
                .iter()
                .find(|b| Some(&b.name) != head.as_ref())
                .map(|b| b.name.clone())
                .unwrap_or_default()
        });
        Self::Merge {
            target,
            mode: MergeMode::FastForward,
            message: String::new(),
        }
    }

    pub fn stash() -> Self {
        Self::Stash {
            message: String::new(),
            include_untracked: true,
            keep_index: false,
        }
    }

    pub fn discard(status: &Status) -> Self {
        let files = status
            .entries
            .iter()
            .filter(|e| e.unstaged.is_some() || e.staged.is_some())
            .filter(|e| !e.is_conflict())
            .map(|e| (e.path.clone(), e.is_untracked(), false))
            .collect();
        Self::Discard { files }
    }

    pub fn tag(target: String) -> Self {
        Self::Tag {
            name: String::new(),
            target,
            message: String::new(),
            annotated: false,
            push: false,
            remote: "origin".into(),
            force: false,
        }
    }

    pub fn flow(kind: FlowKind, start: bool) -> Self {
        Self::Flow {
            kind,
            start,
            name: String::new(),
        }
    }

    pub fn lfs_track() -> Self {
        Self::LfsTrack {
            pattern: String::new(),
        }
    }

    pub fn settings(data: &Data<'_>) -> Self {
        Self::Settings(Box::new(RepoSettings {
            tab: SettingsTab::Remotes,
            remotes: data
                .refs
                .remotes
                .iter()
                .map(|r| RemoteRow {
                    original: r.name.clone(),
                    name: r.name.clone(),
                    url: r.fetch_url.clone(),
                    original_url: r.fetch_url.clone(),
                })
                .collect(),
            new_name: String::new(),
            new_url: String::new(),
            user_name: String::new(),
            user_email: String::new(),
            identity_loaded: false,
            exclude: String::new(),
            config: String::new(),
            original_config: None,
        }))
    }

    pub fn interactive(base: Option<Oid>, items: Vec<TodoItem>) -> Self {
        Self::Interactive {
            base,
            items,
            editing: None,
        }
    }

    pub fn reset(target: String, mode: ResetMode) -> Self {
        Self::Reset { target, mode }
    }

    pub fn checkout_remote(b: &RemoteBranch) -> Self {
        Self::CheckoutRemote {
            remote_branch: b.full(),
            local: b.name.clone(),
        }
    }

    pub fn apply_stash(index: usize, message: &str) -> Self {
        Self::ApplyStash {
            index,
            message: message.to_owned(),
            pop: false,
        }
    }

    pub fn upstream(data: &Data<'_>, b: &Branch) -> Self {
        let upstream = b.upstream.clone().unwrap_or_else(|| {
            data.refs
                .remote_branches
                .iter()
                .find(|r| r.name == b.name)
                .map(RemoteBranch::full)
                .unwrap_or_default()
        });
        Self::Upstream {
            branch: b.name.clone(),
            upstream,
        }
    }

    pub fn rename_branch(name: &str) -> Self {
        Self::RenameBranch {
            old: name.to_owned(),
            new: name.to_owned(),
        }
    }

    pub fn add_remote() -> Self {
        Self::AddRemote {
            name: String::new(),
            url: String::new(),
        }
    }

    pub fn edit_remote(name: &str, url: &str) -> Self {
        Self::EditRemote {
            original: name.to_owned(),
            name: name.to_owned(),
            url: url.to_owned(),
            original_url: url.to_owned(),
        }
    }
}

/// Whether git would accept this as a branch or tag name (`git check-ref-format`).
pub fn valid_ref_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && !name.starts_with('-')
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.ends_with('.')
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && name != "@"
        && !name.split('/').any(|part| part.starts_with('.'))
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
}

enum Outcome {
    Stay,
    Cancel,
    Accept,
}

/// A dialog with a title, its fields, and Cancel plus the main button. `body` says whether the
/// main button can be pressed.
fn form(
    ctx: &Context,
    id: &'static str,
    title: &str,
    accept: &str,
    width: f32,
    body: impl FnOnce(&mut Ui) -> bool,
) -> Outcome {
    let mut outcome = Outcome::Stay;
    let modal = dialog(ctx, id).show(ctx, |ui| {
        ui.set_width(width);
        ui.heading(title);
        ui.add_space(10.0);
        let ready = theme::dialog_scroll(ctx, 170.0)
            .id_salt("form-body")
            .show(ui, body)
            .inner;
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add_enabled(ready, theme::primary_button(ui, accept));
                // Enter accepts when it ends a one-line field (which then lets the focus go) or
                // nothing has the focus; in a multi-line field it is a new line, so Ctrl+Enter.
                let enter = ready && theme::enter_submits(ui);
                if button.clicked() || enter {
                    outcome = Outcome::Accept;
                }
                if ui.button(tr(i18n::CANCEL)).clicked() {
                    outcome = Outcome::Cancel;
                }
            });
        });
    });
    if matches!(outcome, Outcome::Stay) && modal.should_close() {
        outcome = Outcome::Cancel;
    }
    outcome
}

fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(palette(ui).muted));
}

fn field(ui: &mut Ui, text: &str, value: &mut String, hint: &str) -> egui::Response {
    label(ui, text);
    ui.add(
        TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    )
}

fn remote_combo(ui: &mut Ui, id: &str, data: &Data<'_>, remote: &mut String) {
    let choices: Vec<_> = data
        .refs
        .remotes
        .iter()
        .map(|r| Choice::new(r.name.clone(), &r.name).icon(&icons::REMOTE))
        .collect();
    Select::new(ui, id, remote.as_str())
        .icon(&icons::REMOTE)
        .width(ui.available_width())
        .show(ui, remote, &choices);
}

/// The local branches and, with `remotes`, the remote ones after them.
fn ref_combo(ui: &mut Ui, id: &str, data: &Data<'_>, value: &mut String, remotes: bool) {
    let local = data
        .refs
        .branches
        .iter()
        .map(|b| Choice::new(b.name.clone(), &b.name).icon(&icons::BRANCH));
    let remote = data
        .refs
        .remote_branches
        .iter()
        .filter(|_| remotes)
        .map(|b| Choice::new(b.full(), b.full()).icon(&icons::REMOTE));
    let choices: Vec<_> = local.chain(remote).collect();
    Select::new(ui, id, short(value))
        .icon(&icons::BRANCH)
        .width(ui.available_width())
        .show(ui, value, &choices);
}

fn error(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(palette(ui).error));
}

/// Draws the open dialog. `false` once it has closed.
#[allow(clippy::too_many_lines)]
pub fn show(
    ctx: &Context,
    dialog: &mut Dialog,
    data: &Data<'_>,
    settings: &mut Settings,
    link: &UiLink<RepoCmd, RepoEvt>,
    acts: &mut Vec<Action>,
) -> bool {
    let outcome = match dialog {
        Dialog::Pull {
            remote,
            branch,
            rebase,
        } => {
            let outcome = form(ctx, "pull", tr(i18n::PULL), tr(i18n::PULL), 440.0, |ui| {
                label(ui, tr(i18n::REMOTE));
                remote_combo(ui, "pull-remote", data, remote);
                ui.add_space(6.0);
                label(ui, tr(i18n::REMOTE_BRANCH));
                let branches: Vec<_> = data
                    .refs
                    .remote_branches
                    .iter()
                    .filter(|b| &b.remote == remote && b.name != "HEAD")
                    .map(|b| Choice::new(b.name.clone(), &b.name).icon(&icons::BRANCH))
                    .collect();
                Select::new(ui, "pull-branch", branch.as_str())
                    .icon(&icons::BRANCH)
                    .width(ui.available_width())
                    .show(ui, branch, &branches);
                ui.add_space(6.0);
                controls::check(ui, rebase, tr(i18n::PULL_REBASE));
                if data.refs.remotes.is_empty() {
                    error(ui, tr(i18n::NO_REMOTES));
                }
                !data.refs.remotes.is_empty()
            });
            if let Outcome::Accept = outcome {
                settings.pull_rebase = *rebase;
                acts.push(Action::Run(Op::Pull {
                    remote: Some(remote.clone()),
                    branch: (!branch.is_empty()).then(|| branch.clone()),
                    rebase: *rebase,
                }));
            }
            outcome
        }
        Dialog::Push {
            remote,
            rows,
            tags,
            force,
        } => {
            let outcome = form(ctx, "push", tr(i18n::PUSH), tr(i18n::PUSH), 560.0, |ui| {
                label(ui, tr(i18n::PUSH_TO));
                remote_combo(ui, "push-remote", data, remote);
                ui.add_space(8.0);
                label(ui, tr(i18n::BRANCHES_TO_PUSH));
                ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    egui::Grid::new("push-rows")
                        .num_columns(3)
                        .striped(true)
                        .show(ui, |ui| {
                            for row in rows.iter_mut() {
                                controls::check(ui, &mut row.selected, &row.local);
                                ui.label("→");
                                ui.add(
                                    TextEdit::singleline(&mut row.remote_name).desired_width(220.0),
                                );
                                ui.end_row();
                            }
                        });
                });
                ui.add_space(6.0);
                controls::check(ui, tags, tr(i18n::PUSH_ALL_TAGS));
                controls::check(ui, force, tr(i18n::FORCE_WITH_LEASE));
                if *force {
                    ui.label(
                        RichText::new(tr(i18n::FORCE_WARNING))
                            .small()
                            .color(palette(ui).error),
                    );
                }
                if data.refs.remotes.is_empty() {
                    error(ui, tr(i18n::NO_REMOTES));
                }
                !data.refs.remotes.is_empty() && (rows.iter().any(|r| r.selected) || *tags)
            });
            if let Outcome::Accept = outcome {
                let selected: Vec<&PushRow> = rows.iter().filter(|r| r.selected).collect();
                let refspecs: Vec<String> = selected
                    .iter()
                    .map(|r| {
                        if r.local == r.remote_name.trim() || r.remote_name.trim().is_empty() {
                            r.local.clone()
                        } else {
                            format!("{}:{}", r.local, r.remote_name.trim())
                        }
                    })
                    .collect();
                // Branches without upstream get one, as SourceTree does.
                let set_upstream = selected.iter().any(|r| {
                    data.refs
                        .branches
                        .iter()
                        .any(|b| b.name == r.local && b.upstream.is_none())
                });
                let op = Op::Push {
                    remote: remote.clone(),
                    refspecs,
                    set_upstream,
                    tags: *tags,
                    force_with_lease: *force,
                };
                if *force {
                    let names = selected
                        .iter()
                        .map(|r| r.local.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    acts.push(Action::Ask {
                        title: tr(i18n::FORCE_WITH_LEASE).to_owned(),
                        body: format!("{}\n\n{remote}: {names}", tr(i18n::FORCE_BODY)),
                        button: tr(i18n::FORCE_PUSH).to_owned(),
                        op,
                        twice: true,
                    });
                } else {
                    acts.push(Action::Run(op));
                }
            }
            outcome
        }
        Dialog::Fetch { remote, prune } => {
            let outcome = form(
                ctx,
                "fetch",
                tr(i18n::FETCH),
                tr(i18n::FETCH),
                420.0,
                |ui| {
                    label(ui, tr(i18n::REMOTE));
                    let all = Choice::new(None, tr(i18n::ALL_REMOTES));
                    let choices: Vec<_> = std::iter::once(all)
                        .chain(data.refs.remotes.iter().map(|r| {
                            Choice::new(Some(r.name.clone()), &r.name).icon(&icons::REMOTE)
                        }))
                        .collect();
                    let shown = remote
                        .clone()
                        .unwrap_or_else(|| tr(i18n::ALL_REMOTES).to_owned());
                    Select::new(ui, "fetch-remote", shown)
                        .icon(&icons::REMOTE)
                        .width(ui.available_width())
                        .show(ui, remote, &choices);
                    ui.add_space(6.0);
                    controls::check(ui, prune, tr(i18n::PRUNE)).on_hover_text(tr(i18n::PRUNE_HELP));
                    !data.refs.remotes.is_empty()
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::Fetch {
                    remote: remote.clone(),
                    prune: *prune,
                }));
            }
            outcome
        }
        Dialog::Branch {
            name,
            start,
            checkout,
        } => {
            let exists = data.refs.branches.iter().any(|b| b.name == name.trim());
            let outcome = form(
                ctx,
                "branch",
                tr(i18n::NEW_BRANCH),
                tr(i18n::CREATE_BRANCH),
                440.0,
                |ui| {
                    let response = field(ui, tr(i18n::BRANCH_NAME), name, "feature/…");
                    if name.is_empty() {
                        response.request_focus();
                    }
                    if !name.is_empty() && !valid_ref_name(name) {
                        error(ui, tr(i18n::INVALID_NAME));
                    } else if exists {
                        error(ui, tr(i18n::BRANCH_EXISTS));
                    }
                    ui.add_space(6.0);
                    label(ui, tr(i18n::START_POINT));
                    ui.add(TextEdit::singleline(start).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    controls::check(ui, checkout, tr(i18n::CHECKOUT_NEW_BRANCH));
                    valid_ref_name(name) && !exists && !start.trim().is_empty()
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::CreateBranch {
                    name: name.trim().to_owned(),
                    start: Some(start.trim().to_owned()),
                    checkout: *checkout,
                }));
            }
            outcome
        }
        Dialog::Merge {
            target,
            mode,
            message,
        } => {
            let current = data
                .info
                .and_then(|i| i.head.branch.clone())
                .unwrap_or_else(|| "HEAD".into());
            let outcome = form(
                ctx,
                "merge",
                tr(i18n::MERGE),
                tr(i18n::MERGE),
                480.0,
                |ui| {
                    label(ui, &format!("{} {current}", tr(i18n::MERGE_INTO_CURRENT)));
                    ref_combo(ui, "merge-target", data, target, true);
                    ui.add_space(8.0);
                    for (value, name, help) in [
                        (MergeMode::FastForward, i18n::MERGE_FF, i18n::MERGE_FF_HELP),
                        (
                            MergeMode::NoFastForward,
                            i18n::MERGE_NO_FF,
                            i18n::MERGE_NO_FF_HELP,
                        ),
                        (
                            MergeMode::FastForwardOnly,
                            i18n::MERGE_FF_ONLY,
                            i18n::MERGE_FF_ONLY_HELP,
                        ),
                        (
                            MergeMode::Squash,
                            i18n::MERGE_SQUASH,
                            i18n::MERGE_SQUASH_HELP,
                        ),
                    ] {
                        controls::option_card(ui, mode, value, tr(name), Some(tr(help)));
                    }
                    if matches!(mode, MergeMode::NoFastForward | MergeMode::FastForward) {
                        ui.add_space(6.0);
                        label(ui, tr(i18n::MERGE_MESSAGE));
                        ui.add(
                            TextEdit::multiline(message)
                                .hint_text(format!("Merge {target}"))
                                .desired_rows(2)
                                .desired_width(f32::INFINITY),
                        );
                    }
                    !target.trim().is_empty() && *target != current
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::Merge {
                    target: target.clone(),
                    mode: *mode,
                    message: (!message.trim().is_empty()).then(|| message.trim().to_owned()),
                }));
            }
            outcome
        }
        Dialog::Stash {
            message,
            include_untracked,
            keep_index,
        } => {
            let outcome = form(
                ctx,
                "stash",
                tr(i18n::STASH),
                tr(i18n::STASH),
                440.0,
                |ui| {
                    field(ui, tr(i18n::STASH_MESSAGE), message, tr(i18n::OPTIONAL));
                    ui.add_space(6.0);
                    controls::check(ui, include_untracked, tr(i18n::INCLUDE_UNTRACKED));
                    controls::check(ui, keep_index, tr(i18n::KEEP_STAGED));
                    !data.status.entries.is_empty()
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::StashSave {
                    message: message.trim().to_owned(),
                    include_untracked: *include_untracked,
                    keep_index: *keep_index,
                }));
            }
            outcome
        }
        Dialog::Discard { files } => {
            let outcome = form(
                ctx,
                "discard",
                tr(i18n::DISCARD),
                tr(i18n::DISCARD),
                560.0,
                |ui| {
                    ui.label(tr(i18n::DISCARD_BODY));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(controls::small_button(tr(i18n::SELECT_ALL)))
                            .clicked()
                        {
                            files.iter_mut().for_each(|f| f.2 = true);
                        }
                        if ui
                            .add(controls::small_button(tr(i18n::SELECT_NONE)))
                            .clicked()
                        {
                            files.iter_mut().for_each(|f| f.2 = false);
                        }
                    });
                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (path, untracked, checked) in files.iter_mut() {
                            let text = if *untracked {
                                format!("{path}  ({})", tr(i18n::WILL_BE_DELETED))
                            } else {
                                path.clone()
                            };
                            controls::check(ui, checked, text);
                        }
                    });
                    files.iter().any(|f| f.2)
                },
            );
            if let Outcome::Accept = outcome {
                let tracked = files
                    .iter()
                    .filter(|f| f.2 && !f.1)
                    .map(|f| f.0.clone())
                    .collect();
                let untracked = files
                    .iter()
                    .filter(|f| f.2 && f.1)
                    .map(|f| f.0.clone())
                    .collect();
                // Staged changes go back too: the index is reset for these files first.
                let staged: Vec<String> = files
                    .iter()
                    .filter(|f| f.2 && !f.1)
                    .filter(|f| {
                        data.status
                            .entries
                            .iter()
                            .any(|e| e.path == f.0 && e.staged.is_some())
                    })
                    .map(|f| f.0.clone())
                    .collect();
                if !staged.is_empty() {
                    acts.push(Action::Run(Op::Unstage(staged)));
                }
                acts.push(Action::Run(Op::Discard { tracked, untracked }));
            }
            outcome
        }
        Dialog::Tag {
            name,
            target,
            message,
            annotated,
            push,
            remote,
            force,
        } => {
            let exists = data.refs.tags.iter().any(|t| t.name == name.trim());
            let outcome = form(
                ctx,
                "tag",
                tr(i18n::NEW_TAG),
                tr(i18n::CREATE_TAG),
                460.0,
                |ui| {
                    let response = field(ui, tr(i18n::TAG_NAME), name, "v1.0.0");
                    if name.is_empty() {
                        response.request_focus();
                    }
                    if !name.is_empty() && !valid_ref_name(name) {
                        error(ui, tr(i18n::INVALID_NAME));
                    } else if exists && !*force {
                        error(ui, tr(i18n::TAG_EXISTS));
                    }
                    ui.add_space(6.0);
                    label(ui, tr(i18n::COMMIT_HASH));
                    ui.add(TextEdit::singleline(target).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    controls::check(ui, annotated, tr(i18n::ANNOTATED_TAG));
                    if *annotated {
                        ui.add(
                            TextEdit::multiline(message)
                                .hint_text(tr(i18n::TAG_MESSAGE))
                                .desired_rows(2)
                                .desired_width(f32::INFINITY),
                        );
                    }
                    if exists {
                        controls::check(ui, force, tr(i18n::MOVE_EXISTING_TAG));
                    }
                    if !data.refs.remotes.is_empty() {
                        ui.horizontal(|ui| {
                            controls::check(ui, push, tr(i18n::PUSH_TAG));
                            if *push {
                                remote_combo(ui, "tag-remote", data, remote);
                            }
                        });
                    }
                    valid_ref_name(name)
                        && (!exists || *force)
                        && !target.trim().is_empty()
                        && (!*annotated || !message.trim().is_empty())
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::Tag {
                    name: name.trim().to_owned(),
                    target: target.trim().to_owned(),
                    message: annotated.then(|| message.trim().to_owned()),
                    force: *force,
                }));
                if *push {
                    acts.push(Action::Run(Op::PushTag {
                        remote: remote.clone(),
                        name: name.trim().to_owned(),
                    }));
                }
            }
            outcome
        }
        Dialog::Flow { kind, start, name } => {
            let title = format!(
                "git flow {} {}",
                kind.word(),
                if *start { "start" } else { "finish" }
            );
            let accept = if *start {
                tr(i18n::FLOW_START)
            } else {
                tr(i18n::FLOW_FINISH)
            };
            let outcome = form(ctx, "flow", &title, accept, 420.0, |ui| {
                if *start {
                    field(ui, tr(i18n::NAME), name, "");
                } else {
                    label(ui, tr(i18n::NAME));
                    let prefix = format!("{}/", kind.word());
                    let choices: Vec<_> = data
                        .refs
                        .branches
                        .iter()
                        .filter_map(|b| b.name.strip_prefix(&prefix))
                        .map(|short| Choice::new(short.to_owned(), short).icon(&icons::BRANCH))
                        .collect();
                    Select::new(ui, "flow-finish", name.as_str())
                        .icon(&icons::BRANCH)
                        .width(ui.available_width())
                        .show(ui, name, &choices);
                }
                valid_ref_name(name)
            });
            if let Outcome::Accept = outcome {
                let name = name.trim().to_owned();
                acts.push(Action::Run(if *start {
                    Op::FlowStart { kind: *kind, name }
                } else {
                    Op::FlowFinish { kind: *kind, name }
                }));
            }
            outcome
        }
        Dialog::LfsTrack { pattern } => {
            let outcome = form(
                ctx,
                "lfs-track",
                tr(i18n::LFS_TRACK),
                tr(i18n::LFS_TRACK),
                400.0,
                |ui| {
                    field(ui, tr(i18n::PATTERN), pattern, "*.psd");
                    if data.tools.is_some_and(|t| !t.lfs) {
                        error(ui, tr(i18n::LFS_MISSING));
                    }
                    !pattern.trim().is_empty()
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::LfsTrack(pattern.trim().to_owned())));
            }
            outcome
        }
        Dialog::ApplyPatch { file, mode } => {
            let outcome = form(
                ctx,
                "apply-patch",
                tr(i18n::APPLY_PATCH),
                tr(i18n::APPLY_PATCH).trim_end_matches('…'),
                480.0,
                |ui| {
                    ui.label(RichText::new(tr(i18n::PATCH_FILE)).color(palette(ui).muted));
                    ui.label(file.display().to_string());
                    ui.add_space(8.0);
                    for (value, text) in [
                        (PatchMode::WorkingTree, i18n::PATCH_WORKING_TREE),
                        (PatchMode::Index, i18n::PATCH_INDEX),
                        (PatchMode::Commit, i18n::PATCH_COMMIT),
                    ] {
                        controls::option_card(ui, mode, value, tr(text), None);
                    }
                    file.is_file()
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::ApplyPatchFile {
                    file: file.clone(),
                    mode: *mode,
                }));
            }
            outcome
        }
        Dialog::AddSubmodule { url, path, branch } => {
            let outcome = form(
                ctx,
                "add-submodule",
                tr(i18n::ADD_SUBMODULE),
                tr(i18n::ADD),
                480.0,
                |ui| {
                    field(
                        ui,
                        tr(i18n::SOURCE_URL),
                        url,
                        "https://github.com/owner/repo.git",
                    );
                    let guessed = thundergit_git::ops::name_from_url(url);
                    let hint = if guessed.is_empty() {
                        "vendor/lib".to_owned()
                    } else {
                        guessed
                    };
                    field(ui, tr(i18n::SUBMODULE_PATH), path, &hint);
                    field(ui, tr(i18n::BRANCH), branch, tr(i18n::OPTIONAL));
                    let bad_path = path.split(['/', '\\']).any(|p| p == "..")
                        || std::path::Path::new(path.trim()).is_absolute();
                    !url.trim().is_empty() && !bad_path
                },
            );
            if let Outcome::Accept = outcome {
                let mut dest = path.trim().replace('\\', "/");
                if dest.is_empty() {
                    dest = thundergit_git::ops::name_from_url(url);
                }
                acts.push(Action::Run(Op::SubmoduleAdd {
                    url: url.trim().to_owned(),
                    path: dest,
                    branch: Some(branch.trim().to_owned()).filter(|b| !b.is_empty()),
                }));
            }
            outcome
        }
        Dialog::Settings(s) => repo_settings(ctx, s, data, link, acts),
        Dialog::Interactive {
            base,
            items,
            editing,
        } => {
            let outcome = form(
                ctx,
                "interactive-rebase",
                tr(i18n::INTERACTIVE_REBASE),
                tr(i18n::START_REBASE),
                720.0,
                |ui| {
                    interactive(ui, items, editing);
                    items.iter().any(|i| i.action != TodoAction::Drop)
                        && items.first().is_none_or(|i| {
                            !matches!(i.action, TodoAction::Squash | TodoAction::Fixup)
                        })
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::InteractiveRebase {
                    base: *base,
                    todo: items.clone(),
                }));
            }
            outcome
        }
        Dialog::Reset { target, mode } => {
            let branch = data
                .info
                .and_then(|i| i.head.branch.clone())
                .unwrap_or_else(|| "HEAD".into());
            let outcome = form(
                ctx,
                "reset",
                tr(i18n::RESET),
                tr(i18n::RESET),
                480.0,
                |ui| {
                    ui.label(format!(
                        "{} {branch} → {}",
                        tr(i18n::RESET_BODY),
                        short(target)
                    ));
                    ui.add_space(6.0);
                    for (value, name, help) in [
                        (ResetMode::Soft, i18n::RESET_SOFT, i18n::RESET_SOFT_HELP),
                        (ResetMode::Mixed, i18n::RESET_MIXED, i18n::RESET_MIXED_HELP),
                        (ResetMode::Hard, i18n::RESET_HARD, i18n::RESET_HARD_HELP),
                    ] {
                        controls::option_card(ui, mode, value, tr(name), Some(tr(help)));
                    }
                    if *mode == ResetMode::Hard {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tr(i18n::RESET_HARD_WARNING)).color(palette(ui).error),
                        );
                    }
                    true
                },
            );
            if let Outcome::Accept = outcome {
                let op = Op::Reset {
                    target: target.clone(),
                    mode: *mode,
                };
                if *mode == ResetMode::Hard {
                    acts.push(Action::Ask {
                        title: tr(i18n::RESET_HARD).to_owned(),
                        body: format!(
                            "{}\n\n{branch} → {}",
                            tr(i18n::RESET_HARD_WARNING),
                            short(target)
                        ),
                        button: tr(i18n::RESET_HARD).to_owned(),
                        op,
                        twice: true,
                    });
                } else {
                    acts.push(Action::Run(op));
                }
            }
            outcome
        }
        Dialog::CheckoutRemote {
            remote_branch,
            local,
        } => {
            let exists = data.refs.branches.iter().any(|b| b.name == local.trim());
            let outcome = form(
                ctx,
                "checkout-remote",
                tr(i18n::CHECKOUT),
                tr(i18n::CHECKOUT),
                440.0,
                |ui| {
                    ui.label(format!(
                        "{} {remote_branch}",
                        tr(i18n::CHECKOUT_REMOTE_BODY)
                    ));
                    ui.add_space(6.0);
                    field(ui, tr(i18n::LOCAL_BRANCH), local, "");
                    if exists {
                        error(ui, tr(i18n::BRANCH_EXISTS));
                    }
                    valid_ref_name(local) && !exists
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::CheckoutRemote {
                    remote_branch: remote_branch.clone(),
                    local: local.trim().to_owned(),
                }));
            }
            outcome
        }
        Dialog::PickBranch { branches, chosen } => {
            let outcome = form(
                ctx,
                "pick-branch",
                tr(i18n::PICK_BRANCH),
                tr(i18n::CHECKOUT),
                440.0,
                |ui| {
                    ui.label(tr(i18n::PICK_BRANCH_BODY));
                    ui.add_space(8.0);
                    for (i, name) in branches.iter().enumerate() {
                        controls::option_card(ui, chosen, i, name, None);
                    }
                    *chosen < branches.len()
                },
            );
            if let Outcome::Accept = outcome
                && let Some(name) = branches.get(*chosen)
            {
                acts.push(Action::Run(Op::Checkout(name.clone())));
            }
            outcome
        }
        Dialog::ApplyStash {
            index,
            message,
            pop,
        } => {
            let outcome = form(
                ctx,
                "apply-stash",
                tr(i18n::APPLY_STASH),
                tr(i18n::APPLY_STASH),
                420.0,
                |ui| {
                    ui.label(format!("{index}: {message}"));
                    ui.add_space(6.0);
                    controls::check(ui, pop, tr(i18n::DELETE_AFTER_APPLY));
                    true
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::StashApply {
                    index: *index,
                    pop: *pop,
                }));
            }
            outcome
        }
        Dialog::Upstream { branch, upstream } => {
            let outcome = form(
                ctx,
                "upstream",
                tr(i18n::SET_UPSTREAM),
                tr(i18n::SAVE),
                440.0,
                |ui| {
                    label(ui, &format!("{} {branch}", tr(i18n::UPSTREAM_OF)));
                    let none = Choice::new(String::new(), tr(i18n::NONE));
                    let choices: Vec<_> = std::iter::once(none)
                        .chain(
                            data.refs
                                .remote_branches
                                .iter()
                                .map(|b| Choice::new(b.full(), b.full()).icon(&icons::REMOTE)),
                        )
                        .collect();
                    let shown = if upstream.is_empty() {
                        tr(i18n::NONE)
                    } else {
                        upstream.as_str()
                    };
                    Select::new(ui, "upstream", shown)
                        .icon(&icons::REMOTE)
                        .width(ui.available_width())
                        .show(ui, upstream, &choices);
                    true
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::SetUpstream {
                    branch: branch.clone(),
                    upstream: (!upstream.is_empty()).then(|| upstream.clone()),
                }));
            }
            outcome
        }
        Dialog::RenameBranch { old, new } => {
            let exists =
                new.trim() != old && data.refs.branches.iter().any(|b| b.name == new.trim());
            let outcome = form(
                ctx,
                "rename-branch",
                tr(i18n::RENAME),
                tr(i18n::RENAME),
                420.0,
                |ui| {
                    field(ui, tr(i18n::BRANCH_NAME), new, "");
                    if exists {
                        error(ui, tr(i18n::BRANCH_EXISTS));
                    }
                    valid_ref_name(new) && !exists && new.trim() != old
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::RenameBranch {
                    old: old.clone(),
                    new: new.trim().to_owned(),
                }));
            }
            outcome
        }
        Dialog::AddRemote { name, url } => {
            let exists = data.refs.remotes.iter().any(|r| r.name == name.trim());
            let outcome = form(
                ctx,
                "add-remote",
                tr(i18n::ADD_REMOTE),
                tr(i18n::ADD),
                480.0,
                |ui| {
                    field(ui, tr(i18n::NAME), name, "origin");
                    if exists {
                        error(ui, tr(i18n::REMOTE_EXISTS));
                    }
                    ui.add_space(6.0);
                    field(ui, "URL", url, "https://github.com/…/….git");
                    if !url.is_empty() && !thundergit_git::ops::valid_url(url) {
                        error(ui, tr(i18n::INVALID_URL));
                    }
                    valid_ref_name(name) && !exists && thundergit_git::ops::valid_url(url)
                },
            );
            if let Outcome::Accept = outcome {
                acts.push(Action::Run(Op::AddRemote {
                    name: name.trim().to_owned(),
                    url: url.trim().to_owned(),
                }));
            }
            outcome
        }
        Dialog::EditRemote {
            original,
            name,
            url,
            original_url,
        } => {
            let outcome = form(
                ctx,
                "edit-remote",
                tr(i18n::EDIT_REMOTE),
                tr(i18n::SAVE),
                480.0,
                |ui| {
                    field(ui, tr(i18n::NAME), name, "");
                    ui.add_space(6.0);
                    field(ui, "URL", url, "");
                    valid_ref_name(name) && thundergit_git::ops::valid_url(url)
                },
            );
            if let Outcome::Accept = outcome {
                if url.trim() != original_url {
                    acts.push(Action::Run(Op::SetRemoteUrl {
                        name: original.clone(),
                        url: url.trim().to_owned(),
                        push: false,
                    }));
                }
                if name.trim() != original {
                    acts.push(Action::Run(Op::RenameRemote {
                        old: original.clone(),
                        new: name.trim().to_owned(),
                    }));
                }
            }
            outcome
        }
    };
    matches!(outcome, Outcome::Stay)
}

/// The to-do list of an interactive rebase: drag to reorder, an action per commit and the new
/// messages for reword and squash.
fn interactive(ui: &mut Ui, items: &mut Vec<TodoItem>, editing: &mut Option<usize>) {
    let p = palette(ui);
    ui.label(
        RichText::new(tr(i18n::INTERACTIVE_HELP))
            .small()
            .color(p.muted),
    );
    ui.add_space(6.0);
    let mut moved: Option<(usize, usize)> = None;
    ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
        let count = items.len();
        for (i, item) in items.iter_mut().enumerate() {
            let frame = egui::Frame::new()
                .fill(if item.action == TodoAction::Drop {
                    p.panel
                } else {
                    p.raised
                })
                .corner_radius(theme::RADIUS)
                .inner_margin(egui::Margin::symmetric(8, 5));
            let row = frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    let handle = ui
                        .dnd_drag_source(ui.scope_id().with(("todo-drag", i)), i, |ui| {
                            ui.label(RichText::new("↕").color(p.muted));
                        })
                        .response;
                    handle
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(tr(i18n::DRAG_TO_REORDER));
                    if ui.add_enabled(i > 0, controls::small_button("▲")).clicked() {
                        moved = Some((i, i - 1));
                    }
                    if ui
                        .add_enabled(i + 1 < count, controls::small_button("▼"))
                        .clicked()
                    {
                        moved = Some((i, i + 1));
                    }
                    let actions = TodoAction::ALL.map(|a| Choice::new(a, a.word()));
                    Select::new(ui, ("todo-action", i), item.action.word())
                        .width(100.0)
                        .show(ui, &mut item.action, &actions);
                    ui.label(
                        RichText::new(short(&item.id.to_string()))
                            .monospace()
                            .color(p.muted),
                    );
                    let summary = RichText::new(&item.summary);
                    let summary = if item.action == TodoAction::Drop {
                        summary.strikethrough().color(p.muted)
                    } else {
                        summary
                    };
                    ui.label(summary);
                    if matches!(item.action, TodoAction::Reword | TodoAction::Squash)
                        && ui
                            .add(controls::small_button(tr(i18n::EDIT_MESSAGE)))
                            .clicked()
                    {
                        *editing = if *editing == Some(i) { None } else { Some(i) };
                        if item.message.is_none() {
                            item.message = Some(item.summary.clone());
                        }
                    }
                });
                if *editing == Some(i)
                    && matches!(item.action, TodoAction::Reword | TodoAction::Squash)
                {
                    let message = item.message.get_or_insert_with(|| item.summary.clone());
                    ui.add(
                        TextEdit::multiline(message)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .font(theme::mono()),
                    );
                }
            });
            let response = row.response.interact(Sense::hover());
            if let Some(from) = response.dnd_hover_payload::<usize>()
                && *from != i
            {
                let y = if *from < i {
                    response.rect.bottom()
                } else {
                    response.rect.top()
                };
                ui.painter()
                    .hline(response.rect.x_range(), y, Stroke::new(2.0, p.accent));
            }
            if let Some(from) = response.dnd_release_payload::<usize>() {
                moved = Some((*from, i));
            }
            ui.add_space(2.0);
        }
    });
    if let Some((from, to)) = moved
        && from < items.len()
        && to < items.len()
        && from != to
    {
        let item = items.remove(from);
        items.insert(to, item);
        *editing = None;
    }
}

/// Height of the repository settings' tabs.
const SETTINGS_BODY: f32 = 380.0;

fn repo_settings(
    ctx: &Context,
    s: &mut RepoSettings,
    data: &Data<'_>,
    link: &UiLink<RepoCmd, RepoEvt>,
    acts: &mut Vec<Action>,
) -> Outcome {
    let mut close = false;
    let modal = dialog(ctx, "repo-settings").show(ctx, |ui| {
        ui.set_width(620.0);
        let p = palette(ui);
        ui.heading(tr(i18n::REPO_SETTINGS));
        ui.label(
            RichText::new(data.path.display().to_string())
                .small()
                .color(p.muted),
        );
        ui.add_space(8.0);
        controls::segmented(
            ui,
            "repo-settings-tab",
            &mut s.tab,
            &[
                (SettingsTab::Remotes, tr(i18n::REMOTES)),
                (SettingsTab::Identity, tr(i18n::IDENTITY)),
                (SettingsTab::Ignore, tr(i18n::LOCAL_IGNORE)),
                (SettingsTab::Config, tr(i18n::CONFIG_FILE)),
            ],
        );
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(6.0);
        // The same height on every tab, so the dialog doesn't jump and Close stays at the bottom.
        let height = SETTINGS_BODY.min(theme::dialog_height(ctx, 210.0));
        ScrollArea::vertical()
            .id_salt("repo-settings-body")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| match s.tab {
                SettingsTab::Remotes => {
                    let height = ui.spacing().interact_size.y;
                    ui.spacing_mut().item_spacing.y = 6.0;
                    {
                        {
                            for row in &mut s.remotes {
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [120.0, height],
                                        TextEdit::singleline(&mut row.name),
                                    );
                                    ui.add_sized(
                                        [320.0, height],
                                        TextEdit::singleline(&mut row.url),
                                    );
                                    let changed = row.name.trim() != row.original
                                        || row.url.trim() != row.original_url;
                                    if ui
                                        .add_enabled(
                                            changed && valid_ref_name(&row.name),
                                            egui::Button::new(tr(i18n::SAVE)),
                                        )
                                        .clicked()
                                    {
                                        if row.url.trim() != row.original_url {
                                            acts.push(Action::Run(Op::SetRemoteUrl {
                                                name: row.original.clone(),
                                                url: row.url.trim().to_owned(),
                                                push: false,
                                            }));
                                            row.original_url = row.url.trim().to_owned();
                                        }
                                        if row.name.trim() != row.original {
                                            acts.push(Action::Run(Op::RenameRemote {
                                                old: row.original.clone(),
                                                new: row.name.trim().to_owned(),
                                            }));
                                            row.original = row.name.trim().to_owned();
                                        }
                                    }
                                    if ui.button(tr(i18n::REMOVE)).clicked() {
                                        acts.push(Action::Ask {
                                            title: tr(i18n::REMOVE_REMOTE).to_owned(),
                                            body: format!(
                                                "{}\n\n{}",
                                                tr(i18n::REMOVE_REMOTE_BODY),
                                                row.original
                                            ),
                                            button: tr(i18n::REMOVE_REMOTE).to_owned(),
                                            op: Op::RemoveRemote(row.original.clone()),
                                            twice: false,
                                        });
                                        close = true;
                                    }
                                });
                            }
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [120.0, height],
                                    TextEdit::singleline(&mut s.new_name).hint_text(tr(i18n::NAME)),
                                );
                                ui.add_sized(
                                    [320.0, height],
                                    TextEdit::singleline(&mut s.new_url).hint_text("URL"),
                                );
                                let ok = valid_ref_name(&s.new_name)
                                    && thundergit_git::ops::valid_url(&s.new_url);
                                if ui
                                    .add_enabled(ok, egui::Button::new(tr(i18n::ADD)))
                                    .clicked()
                                {
                                    acts.push(Action::Run(Op::AddRemote {
                                        name: s.new_name.trim().to_owned(),
                                        url: s.new_url.trim().to_owned(),
                                    }));
                                    s.remotes.push(RemoteRow {
                                        original: s.new_name.trim().to_owned(),
                                        name: s.new_name.trim().to_owned(),
                                        url: s.new_url.trim().to_owned(),
                                        original_url: s.new_url.trim().to_owned(),
                                    });
                                    s.new_name.clear();
                                    s.new_url.clear();
                                }
                            });
                        }
                    }
                }
                SettingsTab::Identity => {
                    ui.label(
                        RichText::new(tr(i18n::IDENTITY_HELP))
                            .small()
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                    field(ui, tr(i18n::NAME), &mut s.user_name, tr(i18n::GLOBAL_VALUE));
                    field(ui, "Email", &mut s.user_email, tr(i18n::GLOBAL_VALUE));
                    ui.add_space(6.0);
                    if ui.add(theme::primary_button(ui, tr(i18n::SAVE))).clicked() {
                        for (key, value) in
                            [("user.name", &s.user_name), ("user.email", &s.user_email)]
                        {
                            acts.push(Action::Run(Op::SetConfig {
                                key: key.into(),
                                value: (!value.trim().is_empty()).then(|| value.trim().to_owned()),
                                global: false,
                            }));
                        }
                        link.send(RepoCmd::ReadConfig);
                    }
                }
                SettingsTab::Ignore => {
                    ui.label(
                        RichText::new(tr(i18n::LOCAL_IGNORE_HELP))
                            .small()
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut s.exclude)
                                .hint_text("*.log")
                                .desired_width(360.0),
                        );
                        if ui
                            .add_enabled(
                                !s.exclude.trim().is_empty(),
                                egui::Button::new(tr(i18n::ADD)),
                            )
                            .clicked()
                        {
                            acts.push(Action::Run(Op::ExcludeLocally(s.exclude.trim().to_owned())));
                            s.exclude.clear();
                        }
                    });
                }
                SettingsTab::Config => {
                    ui.label(RichText::new(tr(i18n::CONFIG_HELP)).small().color(p.muted));
                    ScrollArea::vertical()
                        .max_height(height - 70.0)
                        .show(ui, |ui| {
                            ui.add(
                                TextEdit::multiline(&mut s.config)
                                    .font(theme::mono())
                                    .desired_rows(14)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    let changed = s.original_config.as_ref().is_some_and(|o| *o != s.config);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(changed, theme::primary_button(ui, tr(i18n::SAVE)))
                            .clicked()
                        {
                            acts.push(Action::Run(Op::WriteConfig(s.config.clone())));
                            s.original_config = Some(s.config.clone());
                        }
                        if ui.button(tr(i18n::RELOAD)).clicked() {
                            link.send(RepoCmd::ReadConfig);
                        }
                    });
                }
            });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr(i18n::CLOSE)).clicked() {
                    close = true;
                }
            });
        });
    });
    if close || modal.should_close() {
        Outcome::Cancel
    } else {
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_names_follow_git() {
        for good in ["main", "feature/login", "v1.0.0", "fix-123", "ünïcode"] {
            assert!(valid_ref_name(good), "{good}");
        }
        for bad in [
            "", " ", "-x", "a..b", "a b", "x.lock", "a/", "/a", "a//b", "a~1", "a^", "a:b", "a?",
            "a*", "a[", "a\\b", "@", "a@{1}", ".hidden", "a/.b", "end.",
        ] {
            assert!(!valid_ref_name(bad), "{bad}");
        }
    }

    #[test]
    fn identity_comes_from_the_user_section() {
        let config = "[core]\n\tname = no\n[user]\n\tname = Ana Ruiz\n\temail = \"ana@example.com\"\n[remote \"origin\"]\n\turl = x\n";
        assert_eq!(
            identity(config),
            ("Ana Ruiz".into(), "ana@example.com".into())
        );
        assert_eq!(identity(""), (String::new(), String::new()));
    }
}
