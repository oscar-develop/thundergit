//! The sidebar of a repository: the workspace views, then branches, tags, remotes, stashes and
//! submodules, each with its menu. A double click checks out, applies or opens.

use std::collections::BTreeSet;

use eframe::egui::{
    Align2, Color32, Rect, Response, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2,
};
use thundergit_git::model::{Branch, RemoteBranch};
use thundergit_git::ops::Op;

use super::{Action, Data, View, dialogs, when};
use crate::hosting::WebRepo;
use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::controls;
use crate::widgets::icons::{self, Icon};

const ROW: f32 = 27.0;

#[derive(Default)]
pub struct Sidebar {
    /// Closed sections and folders.
    collapsed: BTreeSet<String>,
}

struct Item<'a> {
    depth: usize,
    icon: Option<&'a Icon>,
    text: &'a str,
    /// Small text on the right: counts, ahead/behind.
    badge: Option<(String, Color32)>,
    selected: bool,
    strong: bool,
    folder: Option<bool>,
    /// A second line, smaller.
    detail: Option<String>,
}

impl<'a> Item<'a> {
    fn new(depth: usize, icon: Option<&'a Icon>, text: &'a str) -> Self {
        Self {
            depth,
            icon,
            text,
            badge: None,
            selected: false,
            strong: false,
            folder: None,
            detail: None,
        }
    }
}

fn item(ui: &mut Ui, it: &Item<'_>) -> Response {
    let p = palette(ui);
    let height = if it.detail.is_some() { 41.0 } else { ROW };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, it.selected, it.text));
    let painter = ui.painter();
    if it.selected {
        painter.rect_filled(rect, 7.0, p.selection);
        let bar = Rect::from_min_size(rect.min + vec2(0.0, 6.0), vec2(3.0, ROW - 12.0));
        painter.rect_filled(bar, 1.5, p.accent);
    } else if response.hovered() {
        painter.rect_filled(rect, 7.0, p.hover);
    }
    let mut x = rect.left() + 9.0 + it.depth as f32 * 14.0;
    let y = rect.center().y;
    if let Some(open) = it.folder {
        let chevron = if open {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        };
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 5.0, y), vec2(11.0, 11.0)),
            chevron,
            p.muted,
        );
        x += 14.0;
    }
    if let Some(icon) = it.icon {
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 7.0, y), vec2(15.0, 15.0)),
            icon,
            if it.selected || it.strong {
                p.accent_ink
            } else {
                p.muted
            },
        );
        x += 22.0;
    }
    let mut right = rect.right() - 6.0;
    if let Some((badge, color)) = &it.badge {
        let fill = color.gamma_multiply(0.16);
        right = controls::paint_pill(painter, pos2(right, y), badge, *color, fill) - 6.0;
    }
    let font = if it.strong {
        theme::semibold(13.5)
    } else {
        theme::body()
    };
    let color = if it.strong { p.accent_ink } else { p.ink };
    let job = crate::widgets::list::line_job(it.text, font, color, (right - x).max(10.0));
    let galley = painter.layout_job(job);
    let Some(detail) = &it.detail else {
        painter.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
        return response;
    };
    let job = crate::widgets::list::line_job(detail, theme::small(), p.muted, right - x);
    let detail = painter.layout_job(job);
    let top = y - (galley.size().y + detail.size().y) / 2.0;
    let below = top + galley.size().y;
    painter.galley(pos2(x, top), galley, color);
    painter.galley(pos2(x, below), detail, p.muted);
    response
}

impl Sidebar {
    fn section(
        &mut self,
        ui: &mut Ui,
        key: &str,
        title: &str,
        count: usize,
        add: Option<&str>,
    ) -> (bool, bool) {
        let p = palette(ui);
        let open = !self.collapsed.contains(key);
        ui.add_space(8.0);
        let mut added = false;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, title));
        let painter = ui.painter();
        let chevron = if open {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        };
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + 8.0, rect.center().y), vec2(10.0, 10.0)),
            chevron,
            p.muted,
        );
        let name = painter.text(
            pos2(rect.left() + 18.0, rect.center().y),
            Align2::LEFT_CENTER,
            title,
            theme::semibold(12.0),
            p.muted,
        );
        painter.text(
            pos2(name.right() + 7.0, rect.center().y),
            Align2::LEFT_CENTER,
            count,
            theme::small(),
            p.muted.gamma_multiply(0.75),
        );
        if let Some(label) = add {
            let button_rect = Rect::from_center_size(
                pos2(rect.right() - 12.0, rect.center().y),
                vec2(20.0, 20.0),
            );
            let button = ui.interact(button_rect, response.id.with("add"), Sense::click());
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
            if button.hovered() {
                ui.painter().rect_filled(button_rect, 4.0, p.hover);
            }
            icons::paint(ui.painter(), button_rect.shrink(4.0), &icons::PLUS, p.muted);
            if button.on_hover_text(label).clicked() {
                added = true;
            }
        }
        if response.clicked() && !added {
            if open {
                self.collapsed.insert(key.to_owned());
            } else {
                self.collapsed.remove(key);
            }
        }
        (!self.collapsed.contains(key), added)
    }

    fn folder(&mut self, ui: &mut Ui, key: String, name: &str, depth: usize) -> bool {
        let open = !self.collapsed.contains(&key);
        let it = Item {
            folder: Some(open),
            ..Item::new(depth, Some(&icons::FOLDER), name)
        };
        if item(ui, &it).clicked() {
            if open {
                self.collapsed.insert(key);
            } else {
                self.collapsed.remove(&key);
            }
        }
        open
    }

    #[allow(clippy::too_many_lines)]
    pub fn ui(&mut self, ui: &mut Ui, data: &Data<'_>, view: View, acts: &mut Vec<Action>) {
        let p = palette(ui);
        ScrollArea::vertical()
            .id_salt("repo-sidebar")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                // Workspace.
                let (open, _) = self.section(ui, "workspace", tr(i18n::WORKSPACE), 4, None);
                if open {
                    let changes = data.status.entries.len();
                    let rows = [
                        (
                            View::Status,
                            &icons::STATUS,
                            tr(i18n::FILE_STATUS),
                            (changes > 0).then(|| changes.to_string()),
                        ),
                        (View::History, &icons::HISTORY, tr(i18n::HISTORY), None),
                        (View::Search, &icons::SEARCH, tr(i18n::SEARCH), None),
                        (View::Stats, &icons::STATS, tr(i18n::STATISTICS), None),
                    ];
                    for (target, icon, name, badge) in rows {
                        let it = Item {
                            selected: view == target,
                            badge: badge.map(|b| (b, p.accent_ink)),
                            ..Item::new(0, Some(icon), name)
                        };
                        if item(ui, &it).clicked() {
                            acts.push(Action::View(target));
                        }
                    }
                }

                // Branches, as a tree on the slashes of their names.
                let (open, add) = self.section(
                    ui,
                    "branches",
                    tr(i18n::BRANCHES),
                    data.refs.branches.len(),
                    Some(tr(i18n::NEW_BRANCH)),
                );
                if add {
                    acts.push(Action::Dialog(dialogs::Dialog::branch(data, None)));
                }
                if open {
                    let branches: Vec<&Branch> = data.refs.branches.iter().collect();
                    self.tree(
                        ui,
                        "b:",
                        &branches,
                        |b| &b.name,
                        |this, ui, b, depth, label| {
                            this.branch(ui, b, depth, label, data, acts);
                        },
                    );
                }

                let (open, add) = self.section(
                    ui,
                    "tags",
                    tr(i18n::TAGS),
                    data.refs.tags.len(),
                    Some(tr(i18n::NEW_TAG)),
                );
                if add {
                    acts.push(Action::Dialog(dialogs::Dialog::tag("HEAD".into())));
                }
                if open {
                    for tag in &data.refs.tags {
                        let response = item(ui, &Item::new(0, Some(&icons::TAG), &tag.name));
                        if response.clicked() {
                            acts.push(Action::ShowCommit(tag.target));
                        }
                        controls::context_menu(&response, |ui| {
                            tag_menu(ui, &tag.name, tag.target, data, acts)
                        });
                    }
                }

                let (open, add) = self.section(
                    ui,
                    "remotes",
                    tr(i18n::REMOTES),
                    data.refs.remotes.len(),
                    Some(tr(i18n::ADD_REMOTE)),
                );
                if add {
                    acts.push(Action::Dialog(dialogs::Dialog::add_remote()));
                }
                if open {
                    for remote in &data.refs.remotes {
                        let key = format!("r:{}", remote.name);
                        let is_open = !self.collapsed.contains(&key);
                        let it = Item {
                            folder: Some(is_open),
                            ..Item::new(0, Some(&icons::REMOTE), &remote.name)
                        };
                        let response = item(ui, &it).on_hover_text(&remote.fetch_url);
                        if response.clicked() {
                            if is_open {
                                self.collapsed.insert(key.clone());
                            } else {
                                self.collapsed.remove(&key);
                            }
                        }
                        controls::context_menu(&response, |ui| {
                            remote_menu(ui, &remote.name, &remote.fetch_url, acts)
                        });
                        if is_open {
                            let branches: Vec<&RemoteBranch> = data
                                .refs
                                .remote_branches
                                .iter()
                                .filter(|b| b.remote == remote.name && b.name != "HEAD")
                                .collect();
                            let prefix = format!("rb:{}:", remote.name);
                            self.tree(
                                ui,
                                &prefix,
                                &branches,
                                |b| &b.name,
                                |_, ui, b, depth, label| {
                                    let response = item(
                                        ui,
                                        &Item::new(depth + 1, Some(&icons::BRANCH), label),
                                    );
                                    if response.clicked() {
                                        acts.push(Action::ShowCommit(b.target));
                                    }
                                    if response.double_clicked() {
                                        acts.push(Action::Dialog(
                                            dialogs::Dialog::checkout_remote(b),
                                        ));
                                    }
                                    controls::context_menu(&response, |ui| {
                                        remote_branch_menu(ui, b, data, acts)
                                    });
                                },
                            );
                        }
                    }
                }

                let (open, add) = self.section(
                    ui,
                    "stashes",
                    tr(i18n::STASHES),
                    data.refs.stashes.len(),
                    Some(tr(i18n::STASH)),
                );
                if add {
                    acts.push(Action::Dialog(dialogs::Dialog::stash()));
                }
                if open {
                    for stash in &data.refs.stashes {
                        let text = format!("{}: {}", stash.index, stash.message);
                        let it = Item {
                            detail: Some(when(stash.time)),
                            ..Item::new(0, Some(&icons::STASH), &text)
                        };
                        let response = item(ui, &it).on_hover_text(&stash.message);
                        if response.clicked() {
                            acts.push(Action::Inspect(stash.id));
                        }
                        if response.double_clicked() {
                            acts.push(Action::Dialog(dialogs::Dialog::apply_stash(
                                stash.index,
                                &stash.message,
                            )));
                        }
                        let index = stash.index;
                        controls::context_menu(&response, |ui| {
                            if ui.button(tr(i18n::SHOW_CHANGES)).clicked() {
                                acts.push(Action::Inspect(stash.id));
                                ui.close();
                            }
                            if ui.button(tr(i18n::APPLY_STASH)).clicked() {
                                acts.push(Action::Run(Op::StashApply { index, pop: false }));
                                ui.close();
                            }
                            if ui.button(tr(i18n::POP_STASH)).clicked() {
                                acts.push(Action::Run(Op::StashApply { index, pop: true }));
                                ui.close();
                            }
                            if ui.button(tr(i18n::DROP_STASH)).clicked() {
                                acts.push(Action::Ask {
                                    title: tr(i18n::DROP_STASH).to_owned(),
                                    body: format!(
                                        "{}\n\n{}",
                                        tr(i18n::DROP_STASH_BODY),
                                        stash.message
                                    ),
                                    button: tr(i18n::DROP_STASH).to_owned(),
                                    op: Op::StashDrop(index),
                                    twice: false,
                                });
                                ui.close();
                            }
                        });
                    }
                }

                if !data.refs.submodules.is_empty() {
                    let (open, _) = self.section(
                        ui,
                        "submodules",
                        tr(i18n::SUBMODULES),
                        data.refs.submodules.len(),
                        None,
                    );
                    if open {
                        for sub in &data.refs.submodules {
                            let badge = match sub.state {
                                '-' => Some((tr(i18n::NOT_INITIALIZED).to_owned(), p.muted)),
                                '+' => Some((tr(i18n::MODIFIED).to_owned(), p.accent_ink)),
                                'U' => Some((tr(i18n::CONFLICT).to_owned(), p.error)),
                                _ => None,
                            };
                            let it = Item {
                                badge,
                                ..Item::new(0, Some(&icons::SUBMODULE), &sub.path)
                            };
                            let response = item(ui, &it).on_hover_text(&sub.url);
                            if response.double_clicked() {
                                acts.push(Action::OpenSubmodule(sub.path.clone()));
                            }
                            controls::context_menu(&response, |ui| {
                                if ui.button(tr(i18n::OPEN_SUBMODULE)).clicked() {
                                    acts.push(Action::OpenSubmodule(sub.path.clone()));
                                    ui.close();
                                }
                                if ui.button(tr(i18n::SUBMODULE_UPDATE)).clicked() {
                                    acts.push(Action::Run(Op::SubmoduleUpdate {
                                        init: true,
                                        recursive: true,
                                    }));
                                    ui.close();
                                }
                                if ui.button(tr(i18n::SUBMODULE_SYNC)).clicked() {
                                    acts.push(Action::Run(Op::SubmoduleSync));
                                    ui.close();
                                }
                                if ui.button(tr(i18n::SHOW_IN_EXPLORER)).clicked() {
                                    acts.push(Action::Reveal(sub.path.clone()));
                                    ui.close();
                                }
                                if let Some(web) = WebRepo::from_remote(&sub.url)
                                    && ui.button(tr(i18n::OPEN_IN_BROWSER)).clicked()
                                {
                                    acts.push(Action::OpenUrl(web.page()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button(tr(i18n::REMOVE_SUBMODULE)).clicked() {
                                    acts.push(Action::Ask {
                                        title: tr(i18n::REMOVE_SUBMODULE).to_owned(),
                                        body: format!(
                                            "{}\n\n{}",
                                            tr(i18n::REMOVE_SUBMODULE_BODY),
                                            sub.path
                                        ),
                                        button: tr(i18n::REMOVE).to_owned(),
                                        op: Op::SubmoduleRemove(sub.path.clone()),
                                        twice: false,
                                    });
                                    ui.close();
                                }
                            });
                        }
                    }
                }
                ui.add_space(12.0);
            });
    }

    /// Items grouped in folders by the slashes of their names (`feature/login`).
    fn tree<T>(
        &mut self,
        ui: &mut Ui,
        prefix: &str,
        items: &[&T],
        name: impl Fn(&T) -> &str,
        mut leaf: impl FnMut(&mut Self, &mut Ui, &T, usize, &str),
    ) {
        let mut open_folders: Vec<String> = Vec::new();
        let mut hidden_from: Option<usize> = None;
        for it in items {
            let full = name(it);
            let parts: Vec<&str> = full.split('/').collect();
            let folders = &parts[..parts.len() - 1];
            let common = open_folders
                .iter()
                .zip(folders.iter())
                .take_while(|(a, b)| a.as_str() == **b)
                .count();
            open_folders.truncate(common);
            if hidden_from.is_some_and(|d| d >= common) {
                hidden_from = None;
            }
            for (depth, folder) in folders.iter().enumerate().skip(common) {
                if hidden_from.is_none() {
                    let key = format!("{prefix}{}", folders[..=depth].join("/"));
                    if !self.folder(ui, key, folder, depth) {
                        hidden_from = Some(depth);
                    }
                }
                open_folders.push((*folder).to_owned());
            }
            if hidden_from.is_none() {
                leaf(self, ui, it, folders.len(), parts[parts.len() - 1]);
            }
        }
    }

    fn branch(
        &mut self,
        ui: &mut Ui,
        b: &Branch,
        depth: usize,
        label: &str,
        data: &Data<'_>,
        acts: &mut Vec<Action>,
    ) {
        let p = palette(ui);
        let mut badge = String::new();
        if b.gone {
            badge.push_str(tr(i18n::GONE));
        } else {
            if b.ahead > 0 {
                badge.push_str(&format!("↑{} ", b.ahead));
            }
            if b.behind > 0 {
                badge.push_str(&format!("↓{}", b.behind));
            }
        }
        let it = Item {
            strong: b.is_head,
            selected: false,
            badge: (!badge.is_empty()).then(|| {
                (
                    badge.trim().to_owned(),
                    if b.gone { p.error } else { p.muted },
                )
            }),
            ..Item::new(depth, Some(&icons::BRANCH), label)
        };
        let response = item(ui, &it);
        let response = match &b.upstream {
            Some(upstream) => response.on_hover_text(format!("{} → {upstream}", b.name)),
            None => response.on_hover_text(&b.name),
        };
        if response.clicked() {
            acts.push(Action::ShowCommit(b.target));
        }
        if response.double_clicked() && !b.is_head {
            acts.push(Action::Run(Op::Checkout(b.name.clone())));
        }
        controls::context_menu(&response, |ui| branch_menu(ui, b, data, acts));
    }
}

fn close_with(ui: &mut Ui, acts: &mut Vec<Action>, act: Action) {
    acts.push(act);
    ui.close();
}

fn branch_menu(ui: &mut Ui, b: &Branch, data: &Data<'_>, acts: &mut Vec<Action>) {
    let name = b.name.clone();
    let current = data.info.and_then(|i| i.head.branch.clone());
    if !b.is_head
        && ui
            .button(format!("{} {name}", tr(i18n::CHECKOUT)))
            .clicked()
    {
        close_with(ui, acts, Action::Run(Op::Checkout(name.clone())));
    }
    if let Some(current) = current.filter(|c| *c != name) {
        if ui
            .button(format!("{} {name} → {current}", tr(i18n::MERGE)))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Dialog(dialogs::Dialog::merge(data, Some(name.clone()))),
            );
        }
        if ui
            .button(format!(
                "{} {current} {} {name}",
                tr(i18n::REBASE),
                tr(i18n::ONTO)
            ))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Ask {
                    title: tr(i18n::REBASE).to_owned(),
                    body: format!("{} {current} → {name}", tr(i18n::REBASE_BODY)),
                    button: tr(i18n::REBASE).to_owned(),
                    op: Op::Rebase { onto: name.clone() },
                    twice: false,
                },
            );
        }
    }
    ui.separator();
    if ui.button(tr(i18n::PUSH_BRANCH)).clicked() {
        close_with(
            ui,
            acts,
            Action::Dialog(dialogs::Dialog::push_branch(data, &name)),
        );
    }
    if !data.refs.remotes.is_empty() && ui.button(tr(i18n::CREATE_PULL_REQUEST)).clicked() {
        close_with(ui, acts, Action::PullRequest(name.clone()));
    }
    if ui.button(tr(i18n::SET_UPSTREAM)).clicked() {
        close_with(ui, acts, Action::Dialog(dialogs::Dialog::upstream(data, b)));
    }
    if ui.button(tr(i18n::BRANCH_FROM_HERE)).clicked() {
        close_with(
            ui,
            acts,
            Action::Dialog(dialogs::Dialog::branch(data, Some(name.clone()))),
        );
    }
    if ui.button(tr(i18n::SHOW_IN_HISTORY)).clicked() {
        close_with(ui, acts, Action::ShowCommit(b.target));
    }
    ui.separator();
    if ui.button(tr(i18n::RENAME)).clicked() {
        close_with(
            ui,
            acts,
            Action::Dialog(dialogs::Dialog::rename_branch(&name)),
        );
    }
    if !b.is_head && ui.button(tr(i18n::DELETE)).clicked() {
        close_with(
            ui,
            acts,
            Action::AskForce {
                title: tr(i18n::DELETE_BRANCH).to_owned(),
                body: format!("{}\n\n{name}", tr(i18n::DELETE_BRANCH_BODY)),
                button: tr(i18n::DELETE).to_owned(),
                op: Op::DeleteBranch {
                    name: name.clone(),
                    force: false,
                },
                label: format!("{} (-D)", tr(i18n::DELETE_FORCE)),
                warning: tr(i18n::DELETE_FORCE_BODY).to_owned(),
                forced: Op::DeleteBranch {
                    name: name.clone(),
                    force: true,
                },
            },
        );
    }
    ui.separator();
    if ui.button(tr(i18n::COPY_NAME)).clicked() {
        ui.ctx().copy_text(name);
        ui.close();
    }
}

fn tag_menu(
    ui: &mut Ui,
    name: &str,
    target: thundergit_git::Oid,
    data: &Data<'_>,
    acts: &mut Vec<Action>,
) {
    if ui.button(tr(i18n::SHOW_IN_HISTORY)).clicked() {
        close_with(ui, acts, Action::ShowCommit(target));
    }
    if ui.button(tr(i18n::CHECKOUT)).clicked() {
        close_with(
            ui,
            acts,
            Action::Ask {
                title: tr(i18n::CHECKOUT).to_owned(),
                body: format!("{}\n\n{name}", tr(i18n::DETACHED_BODY)),
                button: tr(i18n::CHECKOUT).to_owned(),
                op: Op::CheckoutDetached(name.to_owned()),
                twice: false,
            },
        );
    }
    if !data.refs.remotes.is_empty() {
        controls::menu_button(ui, tr(i18n::PUSH_TAG), |ui| {
            for remote in &data.refs.remotes {
                if ui.button(&remote.name).clicked() {
                    close_with(
                        ui,
                        acts,
                        Action::Run(Op::PushTag {
                            remote: remote.name.clone(),
                            name: name.to_owned(),
                        }),
                    );
                }
            }
        });
    }
    ui.separator();
    if ui.button(tr(i18n::DELETE)).clicked() {
        close_with(
            ui,
            acts,
            Action::Ask {
                title: tr(i18n::DELETE_TAG).to_owned(),
                body: format!("{}\n\n{name}", tr(i18n::DELETE_TAG_BODY)),
                button: tr(i18n::DELETE).to_owned(),
                op: Op::DeleteTag {
                    name: name.to_owned(),
                    remote: None,
                },
                twice: false,
            },
        );
    }
    for remote in &data.refs.remotes {
        if ui
            .button(format!("{} ({})", tr(i18n::DELETE_TAG_REMOTE), remote.name))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Ask {
                    title: tr(i18n::DELETE_TAG_REMOTE).to_owned(),
                    body: format!(
                        "{}\n\n{name} @ {}",
                        tr(i18n::DELETE_TAG_REMOTE_BODY),
                        remote.name
                    ),
                    button: tr(i18n::DELETE).to_owned(),
                    op: Op::DeleteTag {
                        name: name.to_owned(),
                        remote: Some(remote.name.clone()),
                    },
                    twice: true,
                },
            );
        }
    }
    ui.separator();
    if ui.button(tr(i18n::COPY_NAME)).clicked() {
        ui.ctx().copy_text(name.to_owned());
        ui.close();
    }
}

fn remote_menu(ui: &mut Ui, name: &str, url: &str, acts: &mut Vec<Action>) {
    if ui
        .button(format!("{} {name}", tr(i18n::FETCH_FROM)))
        .clicked()
    {
        close_with(
            ui,
            acts,
            Action::Run(Op::Fetch {
                remote: Some(name.to_owned()),
                prune: false,
            }),
        );
    }
    if ui
        .button(tr(i18n::PRUNE))
        .on_hover_text(tr(i18n::PRUNE_HELP))
        .clicked()
    {
        close_with(
            ui,
            acts,
            Action::Run(Op::Fetch {
                remote: Some(name.to_owned()),
                prune: true,
            }),
        );
    }
    if ui.button(tr(i18n::EDIT_REMOTE)).clicked() {
        close_with(
            ui,
            acts,
            Action::Dialog(dialogs::Dialog::edit_remote(name, url)),
        );
    }
    if ui.button(tr(i18n::COPY_URL)).clicked() {
        ui.ctx().copy_text(url.to_owned());
        ui.close();
    }
    if let Some(web) = WebRepo::from_remote(url)
        && ui.button(tr(i18n::OPEN_IN_BROWSER)).clicked()
    {
        close_with(ui, acts, Action::OpenUrl(web.page()));
    }
    ui.separator();
    if ui.button(tr(i18n::REMOVE_REMOTE)).clicked() {
        close_with(
            ui,
            acts,
            Action::Ask {
                title: tr(i18n::REMOVE_REMOTE).to_owned(),
                body: format!("{}\n\n{name}", tr(i18n::REMOVE_REMOTE_BODY)),
                button: tr(i18n::REMOVE_REMOTE).to_owned(),
                op: Op::RemoveRemote(name.to_owned()),
                twice: false,
            },
        );
    }
}

fn remote_branch_menu(ui: &mut Ui, b: &RemoteBranch, data: &Data<'_>, acts: &mut Vec<Action>) {
    let full = b.full();
    if ui.button(tr(i18n::CHECKOUT)).clicked() {
        close_with(
            ui,
            acts,
            Action::Dialog(dialogs::Dialog::checkout_remote(b)),
        );
    }
    if let Some(current) = data.info.and_then(|i| i.head.branch.clone()) {
        if ui
            .button(format!("{} {full} → {current}", tr(i18n::MERGE)))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Dialog(dialogs::Dialog::merge(data, Some(full.clone()))),
            );
        }
        if ui
            .button(format!(
                "{} {current} {} {full}",
                tr(i18n::REBASE),
                tr(i18n::ONTO)
            ))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Ask {
                    title: tr(i18n::REBASE).to_owned(),
                    body: format!("{} {current} → {full}", tr(i18n::REBASE_BODY)),
                    button: tr(i18n::REBASE).to_owned(),
                    op: Op::Rebase { onto: full.clone() },
                    twice: false,
                },
            );
        }
        if ui
            .button(format!("{} {full}", tr(i18n::PULL_FROM)))
            .clicked()
        {
            close_with(
                ui,
                acts,
                Action::Run(Op::Pull {
                    remote: Some(b.remote.clone()),
                    branch: Some(b.name.clone()),
                    rebase: false,
                }),
            );
        }
    }
    if ui.button(tr(i18n::SHOW_IN_HISTORY)).clicked() {
        close_with(ui, acts, Action::ShowCommit(b.target));
    }
    ui.separator();
    if ui.button(tr(i18n::DELETE_REMOTE_BRANCH)).clicked() {
        close_with(
            ui,
            acts,
            Action::Ask {
                title: tr(i18n::DELETE_REMOTE_BRANCH).to_owned(),
                body: format!("{}\n\n{full}", tr(i18n::DELETE_REMOTE_BRANCH_BODY)),
                button: tr(i18n::DELETE).to_owned(),
                op: Op::DeleteRemoteBranch {
                    remote: b.remote.clone(),
                    name: b.name.clone(),
                },
                twice: true,
            },
        );
    }
    if ui.button(tr(i18n::COPY_NAME)).clicked() {
        ui.ctx().copy_text(full);
        ui.close();
    }
}
