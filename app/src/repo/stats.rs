//! Statistics: commits by day or by month, by day of the week and by hour, and what each person
//! has done. Clicking on a person leaves only their commits.
//!
//! Days and hours are the author's: a commit made at nine in the morning counts at nine wherever
//! it is looked at from.

use std::collections::BTreeSet;

use eframe::egui::{
    self, Align, Align2, CornerRadius, FontId, Layout, Rect, RichText, Role, ScrollArea, Sense,
    Stroke, Ui, WidgetInfo, pos2, vec2,
};
use jiff::civil::Date;
use thundergit_core::Text;
use thundergit_core::link::{RequestId, UiLink};
use thundergit_git::stats::Stats;
use thundergit_git::{RepoCmd, RepoEvt};

use super::when;
use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::controls::{self, Choice, Select};
use crate::widgets::icons;
use crate::widgets::list::line_job;

const MONTHS: [Text; 12] = [
    Text::new("enero", "gener", "January"),
    Text::new("febrero", "febrer", "February"),
    Text::new("marzo", "març", "March"),
    Text::new("abril", "abril", "April"),
    Text::new("mayo", "maig", "May"),
    Text::new("junio", "juny", "June"),
    Text::new("julio", "juliol", "July"),
    Text::new("agosto", "agost", "August"),
    Text::new("septiembre", "setembre", "September"),
    Text::new("octubre", "octubre", "October"),
    Text::new("noviembre", "novembre", "November"),
    Text::new("diciembre", "desembre", "December"),
];

const WEEKDAYS: [Text; 7] = [
    Text::new("lunes", "dilluns", "Monday"),
    Text::new("martes", "dimarts", "Tuesday"),
    Text::new("miércoles", "dimecres", "Wednesday"),
    Text::new("jueves", "dijous", "Thursday"),
    Text::new("viernes", "divendres", "Friday"),
    Text::new("sábado", "dissabte", "Saturday"),
    Text::new("domingo", "diumenge", "Sunday"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Commit {
    day: Date,
    hour: usize,
    time: i64,
    person: usize,
    merge: bool,
}

/// What the chart of commits covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    Month,
    Year,
}

/// One person, for the table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Row {
    person: usize,
    total: usize,
    in_period: usize,
    first: i64,
    last: i64,
}

/// Everything counted, for what is chosen.
#[derive(Default)]
struct Counted {
    total: usize,
    active_days: usize,
    last: Option<Commit>,
    /// By day of the month, or by month.
    period: Vec<usize>,
    weekdays: [usize; 7],
    hours: [usize; 24],
    /// Of everyone, whoever is chosen.
    people: Vec<Row>,
}

pub struct StatsView {
    all: bool,
    merges: bool,
    span: Span,
    year: i16,
    month: i8,
    /// Only the commits of this one, by email: their number changes with each reading.
    person: Option<String>,
    req: Option<RequestId>,
    stale: bool,
    data: Option<(Stats, Vec<Commit>)>,
    /// Email and name of everyone, whoever has more commits first.
    names: Vec<(String, String)>,
    counted: Option<Counted>,
}

impl Default for StatsView {
    fn default() -> Self {
        let today = today();
        Self {
            all: true,
            merges: true,
            span: Span::Month,
            year: today.year(),
            month: today.month(),
            person: None,
            req: None,
            stale: true,
            data: None,
            names: Vec::new(),
            counted: None,
        }
    }
}

fn today() -> Date {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date()
}

/// The day and the hour of a commit where it was made.
fn local(time: i64, offset: i32) -> Option<(Date, usize)> {
    let offset = jiff::tz::Offset::from_seconds(offset).ok()?;
    let at = offset.to_datetime(jiff::Timestamp::from_second(time).ok()?);
    Some((at.date(), usize::try_from(at.hour()).ok()?))
}

fn in_period(day: Date, span: Span, year: i16, month: i8) -> bool {
    day.year() == year && (span == Span::Year || day.month() == month)
}

/// How many bars the period has.
fn slots(span: Span, year: i16, month: i8) -> usize {
    match span {
        Span::Year => 12,
        Span::Month => Date::new(year, month, 1)
            .map(|d| usize::try_from(d.days_in_month()).unwrap_or(31))
            .unwrap_or(31),
    }
}

fn index(number: i8) -> usize {
    usize::try_from(number - 1).unwrap_or(0)
}

fn count(
    commits: &[Commit],
    person: Option<usize>,
    merges: bool,
    (span, year, month): (Span, i16, i8),
) -> Counted {
    let mut out = Counted {
        period: vec![0; slots(span, year, month)],
        ..Counted::default()
    };
    let mut days = BTreeSet::new();
    let mut people: Vec<Row> = Vec::new();
    for c in commits.iter().filter(|c| merges || !c.merge) {
        let now = in_period(c.day, span, year, month);
        if people.len() <= c.person {
            people.resize(c.person + 1, Row::default());
        }
        let row = &mut people[c.person];
        if row.total == 0 {
            (row.person, row.first, row.last) = (c.person, c.time, c.time);
        }
        row.total += 1;
        row.in_period += usize::from(now);
        row.first = row.first.min(c.time);
        row.last = row.last.max(c.time);
        if person.is_some_and(|p| p != c.person) {
            continue;
        }
        out.total += 1;
        days.insert(c.day);
        if out.last.is_none_or(|l| l.time < c.time) {
            out.last = Some(*c);
        }
        out.weekdays[usize::try_from(c.day.weekday().to_monday_zero_offset()).unwrap_or(0)] += 1;
        out.hours[c.hour.min(23)] += 1;
        if now {
            let slot = match span {
                Span::Month => index(c.day.day()),
                Span::Year => index(c.day.month()),
            };
            out.period[slot] += 1;
        }
    }
    people.retain(|r| r.total > 0);
    people.sort_by_key(|r| (std::cmp::Reverse(r.total), std::cmp::Reverse(r.last)));
    out.active_days = days.len();
    out.people = people;
    out
}

impl StatsView {
    /// The history has changed: it is read again the next time it is looked at.
    pub fn outdated(&mut self) {
        self.stale = true;
    }

    pub fn event(&mut self, id: RequestId, event: &mut Option<RepoEvt>) -> bool {
        if Some(id) != self.req {
            return false;
        }
        self.req = None;
        let stats = match event.take() {
            Some(RepoEvt::Stats(stats)) => stats,
            other => {
                *event = other;
                return false;
            }
        };
        let commits: Vec<Commit> = stats
            .commits
            .iter()
            .filter_map(|c| {
                let (day, hour) = local(c.time, c.offset)?;
                Some(Commit {
                    day,
                    hour,
                    time: c.time,
                    person: c.person,
                    merge: c.merge,
                })
            })
            .collect();
        // The first time, the latest month with something in it.
        if self.data.is_none()
            && let Some(last) = commits.iter().map(|c| c.day).max()
        {
            (self.year, self.month) = (last.year(), last.month());
        }
        let mut names: Vec<(usize, String, String)> = stats
            .people
            .iter()
            .map(|p| (0, p.email.clone(), p.name.clone()))
            .collect();
        for c in &commits {
            names[c.person].0 += 1;
        }
        names.sort_by_key(|(count, ..)| std::cmp::Reverse(*count));
        self.names = names.into_iter().map(|(_, e, name)| (e, name)).collect();
        // Someone with nothing in the branches read now.
        if !self
            .names
            .iter()
            .any(|(e, _)| Some(e) == self.person.as_ref())
        {
            self.person = None;
        }
        self.data = Some((stats, commits));
        self.counted = None;
        true
    }

    #[cfg(test)]
    pub fn total(&self) -> Option<usize> {
        self.counted.as_ref().map(|c| c.total)
    }

    /// Goes to the previous or the next month or year.
    fn step(&mut self, forward: bool) {
        match (self.span, forward) {
            (Span::Year, true) => self.year += 1,
            (Span::Year, false) => self.year -= 1,
            (Span::Month, true) if self.month == 12 => (self.year, self.month) = (self.year + 1, 1),
            (Span::Month, true) => self.month += 1,
            (Span::Month, false) if self.month == 1 => {
                (self.year, self.month) = (self.year - 1, 12);
            }
            (Span::Month, false) => self.month -= 1,
        }
    }

    fn period_name(&self) -> String {
        match self.span {
            Span::Month => format!("{} {}", tr(MONTHS[index(self.month)]), self.year),
            Span::Year => self.year.to_string(),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, link: &UiLink<RepoCmd, RepoEvt>) {
        if self.stale {
            self.stale = false;
            self.req = Some(link.send(RepoCmd::Stats { all: self.all }));
        }
        let p = palette(ui);
        controls::view_bar(ui, |ui| {
            let before = self.all;
            let shown = |all| {
                tr(if all {
                    i18n::ALL_BRANCHES
                } else {
                    i18n::CURRENT_BRANCH
                })
            };
            Select::new(ui, "stats-branches", shown(self.all))
                .icon(&icons::BRANCH)
                .show(
                    ui,
                    &mut self.all,
                    &[
                        Choice::new(true, shown(true)),
                        Choice::new(false, shown(false)),
                    ],
                );
            self.stale |= self.all != before;
            // Everything on the page is of the one chosen here, or in the table.
            let everyone = tr(i18n::EVERYONE);
            let known = self
                .names
                .iter()
                .find(|(e, _)| Some(e) == self.person.as_ref());
            let text = known.map_or(everyone, |(_, name)| name.as_str());
            let mut choices = vec![Choice::new(None, everyone)];
            let people = self.names.iter();
            choices.extend(people.map(|(e, name)| Choice::new(Some(e.clone()), name)));
            if Select::new(ui, "stats-person", text)
                .icon(&icons::USER)
                .show(ui, &mut self.person, &choices)
            {
                self.counted = None;
            }
            ui.add_space(4.0);
            if controls::toggle(ui, &mut self.merges, tr(i18n::COUNT_MERGES)).changed() {
                self.counted = None;
            }
            if self.req.is_some() {
                ui.spinner();
            }
        });
        let Some((stats, commits)) = &self.data else {
            return;
        };
        if commits.is_empty() {
            controls::empty_state(ui, &icons::STATS, tr(i18n::NO_COMMITS), "");
            return;
        }
        let person = self.person.as_ref();
        let person = person.and_then(|e| stats.people.iter().position(|p| p.email == *e));
        let period = (self.span, self.year, self.month);
        let period_name = self.period_name();
        let counted = self
            .counted
            .get_or_insert_with(|| count(commits, person, self.merges, period));

        // `None`, nothing; `Some(true)`, forward.
        let mut step = None;
        let mut span = self.span;
        let mut chosen = None;
        let edges = commits.iter().map(|c| c.day);
        let today = today();
        let first = edges.clone().min().unwrap_or(today);
        let last = edges.max().unwrap_or(today).max(today);
        let place = |d: Date| match self.span {
            Span::Month => (d.year(), d.month()),
            Span::Year => (d.year(), 0),
        };
        let here = match self.span {
            Span::Month => (self.year, self.month),
            Span::Year => (self.year, 0),
        };
        let (can_back, can_forward) = (here > place(first), here < place(last));
        ScrollArea::vertical()
            .id_salt("stats")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(18, 16))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(12.0, 8.0);
                        tiles(ui, stats, counted);

                        controls::card(ui, |ui| {
                            ui.horizontal(|ui| {
                                let title = match self.span {
                                    Span::Month => i18n::BY_DAY,
                                    Span::Year => i18n::BY_MONTH,
                                };
                                ui.label(RichText::new(tr(title)).font(theme::semibold(14.5)));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    controls::segmented(
                                        ui,
                                        "stats-span",
                                        &mut span,
                                        &[
                                            (Span::Month, tr(i18n::MONTH)),
                                            (Span::Year, tr(i18n::YEAR)),
                                        ],
                                    );
                                    ui.add_space(6.0);
                                    for (icon, text, can, forward) in [
                                        (
                                            &icons::CHEVRON_RIGHT,
                                            i18n::NEXT_PERIOD,
                                            can_forward,
                                            true,
                                        ),
                                        (
                                            &icons::CHEVRON_LEFT,
                                            i18n::PREVIOUS_PERIOD,
                                            can_back,
                                            false,
                                        ),
                                    ] {
                                        ui.add_enabled_ui(can, |ui| {
                                            if icons::icon_button(ui, icon, tr(text)).clicked() {
                                                step = Some(forward);
                                            }
                                        });
                                        if forward {
                                            // Fixed, so the arrows don't move under the mouse.
                                            ui.add_sized(
                                                vec2(130.0, 20.0),
                                                egui::Label::new(
                                                    RichText::new(&period_name)
                                                        .font(theme::semibold(13.5)),
                                                ),
                                            );
                                        }
                                    }
                                });
                            });
                            let name = |i: usize| match self.span {
                                Span::Month => format!("{} {}", i + 1, period_name),
                                Span::Year => format!("{} {}", tr(MONTHS[i]), self.year),
                            };
                            let axis = |i: usize| match self.span {
                                Span::Month => (i + 1).to_string(),
                                Span::Year => short(MONTHS[i]),
                            };
                            let in_period: usize = counted.period.iter().sum();
                            let mut text =
                                i18n::count(in_period, i18n::COMMIT_ONE, i18n::COMMIT_MANY);
                            if let Some((i, max)) = busiest(&counted.period) {
                                let max = i18n::number(max);
                                text += &format!(" · {}: {}, {max}", tr(i18n::BUSIEST), name(i));
                            }
                            ui.label(RichText::new(text).small().color(p.muted));
                            bars(ui, "period", 190.0, &counted.period, &name, &axis);
                        });

                        let whole = tr(i18n::WHOLE_HISTORY);
                        let half = |ui: &mut Ui, title: Text, add: &mut dyn FnMut(&mut Ui)| {
                            controls::card(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(tr(title)).font(theme::semibold(14.5)));
                                    ui.label(RichText::new(whole).small().color(p.muted));
                                });
                                add(ui);
                            });
                        };
                        ui.columns(2, |cols| {
                            half(&mut cols[0], i18n::BY_WEEKDAY, &mut |ui| {
                                let name = |i: usize| tr(WEEKDAYS[i]).to_owned();
                                let axis = |i: usize| short(WEEKDAYS[i]);
                                bars(ui, "weekdays", 120.0, &counted.weekdays, &name, &axis);
                            });
                            half(&mut cols[1], i18n::BY_HOUR, &mut |ui| {
                                let name = |i: usize| format!("{i}:00 - {i}:59");
                                let axis = |i: usize| i.to_string();
                                bars(ui, "hours", 120.0, &counted.hours, &name, &axis);
                            });
                        });

                        controls::card(ui, |ui| {
                            ui.horizontal(|ui| {
                                let title = RichText::new(tr(i18n::PEOPLE));
                                ui.label(title.font(theme::semibold(14.5)));
                                let hint = RichText::new(tr(i18n::PEOPLE_HINT));
                                ui.label(hint.small().color(p.muted));
                            });
                            chosen = people(ui, stats, &counted.people, person);
                        });
                    });
            });

        if let Some(i) = chosen {
            let email = &stats.people[i].email;
            // A second click on the same one takes the filter away.
            self.person = (self.person.as_ref() != Some(email)).then(|| email.clone());
            self.counted = None;
        }
        if span != self.span {
            self.span = span;
            self.counted = None;
        }
        if let Some(forward) = step {
            self.step(forward);
            self.counted = None;
        }
    }
}

/// The first three letters.
fn short(text: Text) -> String {
    tr(text).chars().take(3).collect()
}

fn busiest(values: &[usize]) -> Option<(usize, usize)> {
    let max = values.iter().copied().max().filter(|m| *m > 0)?;
    values.iter().position(|v| *v == max).map(|i| (i, max))
}

/// The figures at the top.
fn tiles(ui: &mut Ui, stats: &Stats, counted: &Counted) {
    let p = palette(ui);
    let last = counted.last.map(|c| {
        let name = stats.people.get(c.person).map_or("", |p| p.name.as_str());
        (when(c.time), name.to_owned())
    });
    let (last, who) = last.unwrap_or_default();
    let tiles = [
        (i18n::COMMITS, i18n::number(counted.total), String::new()),
        (
            i18n::PEOPLE,
            i18n::number(counted.people.len()),
            String::new(),
        ),
        (
            i18n::ACTIVE_DAYS,
            i18n::number(counted.active_days),
            String::new(),
        ),
        (i18n::LAST_COMMIT, last, who),
    ];
    ui.columns(tiles.len(), |cols| {
        for (ui, (title, value, detail)) in cols.iter_mut().zip(tiles) {
            controls::card(ui, |ui| {
                ui.set_height(48.0);
                ui.spacing_mut().item_spacing.y = 3.0;
                let mut title = tr(title).to_owned();
                if !detail.is_empty() {
                    title += &format!(" · {detail}");
                }
                let title = RichText::new(title).small().color(p.muted);
                ui.add(egui::Label::new(title).truncate());
                let size = if detail.is_empty() { 22.0 } else { 16.0 };
                let value = RichText::new(value).font(theme::semibold(size));
                ui.add(egui::Label::new(value).truncate());
            });
        }
    });
}

/// A round number at or over `max` for the top of the axis, that halves well.
fn ceiling(max: usize) -> usize {
    let mut unit = 1;
    loop {
        for step in [2, 4, 6, 10] {
            if step * unit >= max {
                return step * unit;
            }
        }
        unit *= 10;
    }
}

/// A bar chart of one series: the scale on the left, a name under each bar and its value when the
/// mouse is over it.
fn bars(
    ui: &mut Ui,
    salt: &str,
    height: f32,
    values: &[usize],
    name: &dyn Fn(usize) -> String,
    axis: &dyn Fn(usize) -> String,
) {
    let p = palette(ui);
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| {
        let all: Vec<String> = values
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 0)
            .map(|(i, v)| format!("{}: {v}", name(i)))
            .collect();
        WidgetInfo::labeled(Role::Image, true, all.join(", "))
    });
    let painter = ui.painter();
    let small: FontId = theme::small();
    let top = ceiling(values.iter().copied().max().unwrap_or(0));
    let plot = Rect::from_min_max(rect.min + vec2(38.0, 14.0), rect.max - vec2(0.0, 20.0));
    for value in [0, top / 2, top] {
        let y = plot.bottom() - plot.height() * value as f32 / top as f32;
        let stroke = Stroke::new(1.0, p.line);
        painter.hline(plot.x_range(), y.round() - 0.5, stroke);
        let at = pos2(plot.left() - 8.0, y);
        let text = i18n::number(value);
        painter.text(at, Align2::RIGHT_CENTER, text, small.clone(), p.muted);
    }
    let slot = plot.width() / values.len().max(1) as f32;
    let width = (slot - 2.0).min(slot * 0.72).clamp(1.0, 34.0);
    // Names that would touch are left out, always the same distance apart.
    let widest = (0..values.len())
        .map(|i| {
            let galley = painter.layout_no_wrap(axis(i), small.clone(), p.muted);
            galley.size().x
        })
        .fold(0.0, f32::max);
    let every = ((widest + 6.0) / slot).ceil().max(1.0) as usize;
    let busiest = busiest(values).map(|(i, _)| i);
    let pointer = response.hover_pos();
    let hovered = pointer
        .filter(|pos| pos.x >= plot.left())
        .map(|pos| ((pos.x - plot.left()) / slot) as usize)
        .filter(|i| *i < values.len());
    for (i, value) in values.iter().enumerate() {
        let x = plot.left() + slot * (i as f32 + 0.5);
        if hovered == Some(i) {
            let column = Rect::from_x_y_ranges(x - slot / 2.0..=x + slot / 2.0, plot.y_range());
            painter.rect_filled(column, 4.0, p.hover);
        }
        let share = *value as f32 / top as f32;
        // The bars grow and shrink when what they show changes.
        let id = ui.scope_id().with((salt, i));
        let share = ui.ctx().animate_value_with_time(id, share, 0.2);
        if share > 0.0 {
            let h = (plot.height() * share).max(2.0);
            let bar = Rect::from_min_max(
                pos2(x - width / 2.0, plot.bottom() - h),
                pos2(x + width / 2.0, plot.bottom()),
            );
            let round = (width / 2.0).min(4.0) as u8;
            let corners = CornerRadius {
                nw: round,
                ne: round,
                sw: 0,
                se: 0,
            };
            let dim = hovered.is_some_and(|h| h != i);
            let color = p.accent_ink.gamma_multiply(if dim { 0.6 } else { 1.0 });
            painter.rect_filled(bar, corners, color);
            if busiest == Some(i) {
                let at = pos2(x, bar.top() - 2.0);
                let text = i18n::number(*value);
                painter.text(at, Align2::CENTER_BOTTOM, text, small.clone(), p.ink);
            }
        }
        if i % every == 0 {
            let at = pos2(x, plot.bottom() + 5.0);
            painter.text(at, Align2::CENTER_TOP, axis(i), small.clone(), p.muted);
        }
    }
    if let Some(i) = hovered {
        response.on_hover_ui_at_pointer(|ui| {
            ui.label(RichText::new(name(i)).small().color(p.muted));
            let text = i18n::count(values[i], i18n::COMMIT_ONE, i18n::COMMIT_MANY);
            ui.label(RichText::new(text).font(theme::semibold(13.5)));
        });
    }
}

/// What each person has done. Returns the one clicked.
fn people(ui: &mut Ui, stats: &Stats, rows: &[Row], chosen: Option<usize>) -> Option<usize> {
    const DATE: f32 = 128.0;
    const PERIOD: f32 = 92.0;
    let p = palette(ui);
    let mut clicked = None;
    let total: usize = rows.iter().map(|r| r.total).sum();
    let most = rows.first().map_or(1, |r| r.total).max(1);
    ui.spacing_mut().item_spacing.y = 0.0;
    let width = ui.available_width();
    // In a narrow window the first commit is the first to go.
    let with_first = width > 760.0;
    let last_x = width - DATE;
    let first_x = if with_first { last_x - DATE } else { last_x };
    let period_x = first_x - PERIOD;
    let commits_x = (width * 0.34).min(period_x - 160.0).max(120.0);
    let (header, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
    let mut titles = vec![
        (8.0, i18n::NAME),
        (commits_x, i18n::COMMITS),
        (period_x, i18n::IN_PERIOD),
        (last_x, i18n::LAST_COMMIT),
    ];
    if with_first {
        titles.push((first_x, i18n::FIRST_COMMIT));
    }
    for (x, title) in titles {
        let at = pos2(header.left() + x, header.center().y);
        let painter = ui.painter();
        painter.text(at, Align2::LEFT_CENTER, tr(title), theme::small(), p.muted);
    }
    let line = Stroke::new(1.0, p.line);
    ui.painter()
        .hline(header.x_range(), header.bottom() - 0.5, line);
    for row in rows {
        let (rect, response) = ui.allocate_exact_size(vec2(width, 42.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let Some(person) = stats.people.get(row.person) else {
            continue;
        };
        let selected = chosen == Some(row.person);
        response.widget_info(|| {
            let label = format!("{}: {}", person.name, row.total);
            WidgetInfo::selected(Role::Button, true, selected, label)
        });
        if response.clicked() {
            clicked = Some(row.person);
        }
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, 8.0, p.selection);
        } else if response.hovered() || response.has_focus() {
            painter.rect_filled(rect, 8.0, p.hover);
        }
        let y = rect.center().y;
        let x = |x: f32| rect.left() + x;
        controls::paint_avatar(painter, pos2(x(20.0), y), 12.0, &person.name, p);
        let room = commits_x - 52.0;
        let name = painter.layout_job(line_job(&person.name, theme::body(), p.ink, room));
        let email = painter.layout_job(line_job(&person.email, theme::small(), p.muted, room));
        let top = y - (name.size().y + email.size().y) / 2.0;
        let below = top + name.size().y;
        painter.galley(pos2(x(40.0), top), name, p.ink);
        painter.galley(pos2(x(40.0), below), email, p.muted);

        let percent = 100.0 * row.total as f32 / total.max(1) as f32;
        let text = format!("{} ({percent:.0} %)", i18n::number(row.total));
        let place = pos2(x(commits_x), y - 6.0);
        painter.text(place, Align2::LEFT_CENTER, text, theme::small(), p.ink);
        let track = Rect::from_min_size(
            pos2(x(commits_x), y + 6.0),
            vec2(period_x - commits_x - 24.0, 4.0),
        );
        painter.rect_filled(track, 2.0, p.line);
        let mut bar = track;
        bar.set_width((track.width() * row.total as f32 / most as f32).max(3.0));
        painter.rect_filled(bar, 2.0, p.accent_ink);

        let mut cells = vec![
            (period_x, i18n::number(row.in_period), p.ink),
            (last_x, when(row.last), p.ink),
        ];
        if with_first {
            cells.push((first_x, when(row.first), p.muted));
        }
        for (at, text, color) in cells {
            painter.text(
                pos2(x(at), y),
                Align2::LEFT_CENTER,
                text,
                theme::small(),
                color,
            );
        }
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(day: Date, hour: usize, person: usize, merge: bool) -> Commit {
        let noon = jiff::tz::Offset::UTC.to_timestamp(day.at(12, 0, 0, 0));
        Commit {
            day,
            hour,
            time: noon.unwrap().as_second(),
            person,
            merge,
        }
    }

    #[test]
    fn commits_are_counted_by_period_and_person() {
        use jiff::civil::date;
        let commits = [
            commit(date(2026, 2, 28), 9, 0, false),
            commit(date(2026, 2, 28), 9, 1, false),
            commit(date(2026, 2, 1), 23, 0, true),
            commit(date(2025, 2, 1), 0, 0, false),
        ];
        let month = (Span::Month, 2026, 2);
        let all = count(&commits, None, true, month);
        assert_eq!((all.total, all.active_days), (4, 3));
        assert_eq!(all.period.len(), 28);
        assert_eq!((all.period[27], all.period[0]), (2, 1));
        assert_eq!((all.hours[9], all.hours[23], all.hours[0]), (2, 1, 1));
        // 28 February 2026 is a Saturday.
        assert_eq!(all.weekdays[5], 3);
        assert_eq!(all.people[0].person, 0);
        assert_eq!((all.people[0].total, all.people[0].in_period), (3, 2));

        // The table keeps everyone, the rest is of the one chosen.
        let one = count(&commits, Some(1), false, (Span::Year, 2026, 2));
        assert_eq!((one.total, one.people.len()), (1, 2));
        assert_eq!(one.period, [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_day_is_the_one_of_the_author() {
        // 1970-01-01 23:30 UTC is already the 2nd two hours to the east.
        let (day, hour) = local(23 * 3600 + 1800, 7200).unwrap();
        assert_eq!((day.day(), hour), (2, 1));
    }

    #[test]
    fn the_scale_is_round() {
        for (max, top) in [
            (0, 2),
            (2, 2),
            (3, 4),
            (7, 10),
            (11, 20),
            (45, 60),
            (61, 100),
        ] {
            assert_eq!(ceiling(max), top);
        }
    }

    #[test]
    fn months_go_over_the_year() {
        let mut view = StatsView {
            year: 2026,
            month: 12,
            ..StatsView::default()
        };
        view.step(true);
        assert_eq!((view.year, view.month), (2027, 1));
        view.step(false);
        assert_eq!((view.year, view.month), (2026, 12));
        assert!(view.period_name().ends_with("2026"));
    }
}
