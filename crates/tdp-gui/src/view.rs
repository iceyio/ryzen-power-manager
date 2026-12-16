//! The window's four tabs, laid out after mockups v9 and v12.

use crate::about;
use crate::actions::{check_label, state_label};
use crate::app::{Action, App, Dialog, Loaded, Log, Message, Tab};
use crate::edit::{self, Field};
use crate::prefs::ThemePref;
use crate::widgets::{
    Gauge, Graph, Icon, icon, icon_colored, icon_muted, power_axis_scale, secondary_text, surfaces,
};
use iced::widget::{
    Column, Row, button, canvas, column, container, mouse_area, opaque, pick_list, radio,
    responsive, row, rule, scrollable, slider, space, stack, text, text_input, tooltip,
};
use iced::{Alignment, Border, Color, Element, Font, Length, Theme, font};
use std::fmt;
use std::time::Instant;
use tdp_core::config::{Config, Profile};
use tdp_core::envelope::Envelope;
use tdp_core::health::{self, Check, State};
use tdp_core::mode::Mode;

const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..Font::DEFAULT
};

/// Below these widths the side-by-side layouts stack.
const STATUS_NARROW: f32 = 720.0;
/// Below this the four gauges wrap into a 2×2 grid.
const STATUS_GAUGES_NARROW: f32 = 760.0;
const PROFILES_NARROW: f32 = 640.0;
const SETTINGS_NARROW: f32 = 520.0;

/// A pick list entry: the value it sends and the text it shows.
#[derive(Debug, Clone, PartialEq)]
struct Opt<T> {
    value: T,
    label: String,
}

impl<T> fmt::Display for Opt<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn profile_opt(name: &str) -> Opt<String> {
    Opt {
        value: name.to_string(),
        label: edit::display_name(name),
    }
}

fn profile_opts(cfg: &Config) -> Vec<Opt<String>> {
    edit::ordered_names(cfg)
        .into_iter()
        .map(profile_opt)
        .collect()
}

fn muted(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(secondary_text(theme)),
    }
}

fn outline(color: Color) -> Border {
    Border {
        color,
        width: 1.0,
        radius: 6.0.into(),
    }
}

/// Buttons other than Save: the input background with a border.
fn secondary_button(t: &Theme, status: button::Status) -> button::Style {
    let s = surfaces(t);
    let p = t.palette();
    let (text_color, border) = match status {
        button::Status::Disabled => (secondary_text(t), s.border),
        button::Status::Hovered | button::Status::Pressed => (p.text, p.primary),
        button::Status::Active => (p.text, s.border),
    };
    button::Style {
        background: Some(s.well.into()),
        text_color,
        border: outline(border),
        ..button::Style::default()
    }
}

fn primary_button(t: &Theme, status: button::Status) -> button::Style {
    button::Style {
        text_color: Color::WHITE,
        border: outline(Color::TRANSPARENT),
        ..button::primary(t, status)
    }
}

/// The confirm button of a dialog that destroys something.
fn danger_button(t: &Theme, status: button::Status) -> button::Style {
    button::Style {
        text_color: Color::WHITE,
        border: outline(Color::TRANSPARENT),
        ..button::danger(t, status)
    }
}

fn pick_style(t: &Theme, status: pick_list::Status) -> pick_list::Style {
    let s = surfaces(t);
    let border = match status {
        pick_list::Status::Active => s.border,
        _ => t.palette().primary,
    };
    pick_list::Style {
        text_color: t.palette().text,
        placeholder_color: secondary_text(t),
        handle_color: secondary_text(t),
        background: s.well.into(),
        border: outline(border),
    }
}

fn pick<'a, T>(
    options: Vec<Opt<T>>,
    selected: Opt<T>,
    on_select: impl Fn(Opt<T>) -> Message + 'a,
) -> Element<'a, Message>
where
    T: Clone + PartialEq + 'a,
{
    pick_list(options, Some(selected), on_select)
        .style(pick_style)
        .into()
}

/// Looks like a pick list that cannot be opened.
fn disabled_pick(label: String) -> Element<'static, Message> {
    container(
        row![text(label).style(muted), icon_muted(Icon::Caret, 12.0)]
            .spacing(16)
            .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .style(|t: &Theme| {
        let s = surfaces(t);
        container::Style {
            background: Some(s.well.into()),
            border: outline(s.border),
            ..container::Style::default()
        }
    })
    .into()
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> container::Container<'a, Message> {
    container(content).padding(14).style(|t: &Theme| {
        let s = surfaces(t);
        container::Style {
            background: Some(s.panel.into()),
            border: Border {
                radius: 8.0.into(),
                ..outline(s.border)
            },
            ..container::Style::default()
        }
    })
}

/// Side by side, or stacked when `narrow`.
fn pair<'a>(
    a: Element<'a, Message>,
    b: Element<'a, Message>,
    narrow: bool,
) -> Element<'a, Message> {
    if narrow {
        column![a, b].spacing(12).into()
    } else {
        row![a, b].spacing(12).into()
    }
}

fn title(label: &str) -> text::Text<'_> {
    text(label).font(BOLD).size(14)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let page = match app.tab {
        Tab::Status => status(app),
        Tab::Profiles => with_config(app, profiles),
        Tab::Settings => settings(app),
        Tab::About => about(app),
    };
    let mut col = column![
        tab_bar(app.tab),
        rule::horizontal(1),
        container(page).padding(16).height(Length::Fill)
    ];
    if let Some(bar) = bottom_bar(app) {
        col = col.push(rule::horizontal(1)).push(bar);
    }
    match &app.dialog {
        Some(d) => stack![col, opaque(dialog_layer(app, d))].into(),
        None => col.into(),
    }
}

/// A dimmed backdrop with the dialog card in the middle. Clicking the
/// backdrop closes it; the card itself takes its own clicks.
fn dialog_layer<'a>(app: &'a App, d: &'a Dialog) -> Element<'a, Message> {
    let on = |m: Message| (!app.locked()).then_some(m);
    let btn = |label: String, style: fn(&Theme, button::Status) -> button::Style, m| {
        Element::from(button(text(label)).style(style).on_press_maybe(on(m)))
    };
    let (head, body, buttons, width): (_, Element<'a, Message>, _, _) = match d {
        Dialog::Repair(checks) => {
            let n = checks.as_deref().map_or(0, |c| health::problems(c).len());
            let mut b = vec![btn("Close".into(), secondary_button, Message::CloseDialog)];
            if n > 0 {
                let label = if n == 1 {
                    "Fix 1 problem".into()
                } else {
                    format!("Fix {n} problems")
                };
                b.push(btn(label, primary_button, Message::Fix));
            }
            ("Repair", repair_rows(checks.as_deref()), b, 520)
        }
        Dialog::Logs(log) => {
            let body = match log {
                Log::Loading => text("Loading…").style(muted).into(),
                Log::Text(t) => scrollable(text(t.as_str()).font(Font::MONOSPACE).size(12))
                    .height(300)
                    .width(Length::Fill)
                    .into(),
                Log::Unavailable => text("Logs unavailable").into(),
            };
            let mut b = vec![];
            if matches!(log, Log::Text(_)) {
                b.push(btn("Copy".into(), secondary_button, Message::CopyLogs));
            }
            b.push(btn("Close".into(), primary_button, Message::CloseDialog));
            ("Logs", body, b, 720)
        }
        Dialog::Uninstall => (
            "Uninstall Ryzen TDP Manager?",
            text("This removes the app, the service and your settings.").into(),
            vec![
                btn("Cancel".into(), secondary_button, Message::CloseDialog),
                btn(
                    "Uninstall".into(),
                    danger_button,
                    Message::Action(Action::Uninstall),
                ),
            ],
            520,
        ),
        Dialog::Reset => (
            "Reset all settings?",
            text("Your profiles and settings go back to the defaults.").into(),
            vec![
                btn("Cancel".into(), secondary_button, Message::CloseDialog),
                btn(
                    "Reset".into(),
                    danger_button,
                    Message::Action(Action::Reset),
                ),
            ],
            520,
        ),
    };
    let mut col = column![text(head).font(BOLD).size(16), body].spacing(14);
    if let Some(n) = &app.dialog_notice {
        col = col.push(text(n.as_str()));
    }
    col = col.push(row![space::horizontal()].extend(buttons).spacing(10));
    let backdrop = container(opaque(card(col).padding(20).width(width)))
        .center(Length::Fill)
        .style(|_: &Theme| container::Style {
            background: Some(Color::BLACK.scale_alpha(0.5).into()),
            ..container::Style::default()
        });
    mouse_area(backdrop).on_press(Message::CloseDialog).into()
}

/// The Repair checks, one row each; problems in the accent color.
fn repair_rows(checks: Option<&[(Check, State)]>) -> Element<'_, Message> {
    let Some(checks) = checks else {
        return text("Checking…").style(muted).into();
    };
    Column::with_children(checks.iter().map(|(c, s)| {
        let mut state = text(state_label(*c, s));
        if *s == State::Problem {
            state = state.style(|t: &Theme| text::Style {
                color: Some(t.palette().primary),
            });
        }
        row![text(check_label(*c)), space::horizontal(), state].into()
    }))
    .spacing(10)
    .into()
}

fn tab_bar(active: Tab) -> Element<'static, Message> {
    let tab = |label: &'static str, t: Tab| -> Element<'static, Message> {
        let on = t == active;
        let label = text(label).style(move |th: &Theme| text::Style {
            color: Some(if on {
                th.palette().text
            } else {
                secondary_text(th)
            }),
        });
        let underline =
            container(space().height(2))
                .width(Length::Fill)
                .style(move |th: &Theme| container::Style {
                    background: on.then(|| th.palette().primary.into()),
                    ..container::Style::default()
                });
        column![
            button(label)
                .padding([8, 16])
                .style(button::text)
                .on_press(Message::Tab(t)),
            underline
        ]
        .width(Length::Shrink)
        .into()
    };
    row![
        tab("Status", Tab::Status),
        tab("Profiles", Tab::Profiles),
        tab("Settings", Tab::Settings),
        tab("About", Tab::About)
    ]
    .spacing(4)
    .padding([0, 16])
    .into()
}

fn bottom_bar(app: &App) -> Option<Element<'_, Message>> {
    let bar =
        |left: String, buttons: Vec<Element<'static, Message>>| -> Element<'static, Message> {
            row![text(left).style(muted), space::horizontal()]
                .extend(buttons)
                .spacing(10)
                .padding([12, 16])
                .align_y(Alignment::Center)
                .into()
        };
    if app.confirm_close {
        return Some(bar(
            "Discard unsaved changes and close?".into(),
            vec![
                button("Cancel")
                    .style(secondary_button)
                    .on_press(Message::ConfirmClose(false))
                    .into(),
                button("Close")
                    .style(primary_button)
                    .on_press(Message::ConfirmClose(true))
                    .into(),
            ],
        ));
    }
    if matches!(app.tab, Tab::Status | Tab::About) || (!app.is_dirty() && app.notice.is_none()) {
        return None;
    }
    let left = app
        .notice
        .clone()
        .unwrap_or_else(|| "Unsaved changes".into());
    let buttons = if app.is_dirty() {
        vec![
            button("Discard")
                .style(secondary_button)
                .on_press_maybe((!app.locked()).then_some(Message::Discard))
                .into(),
            button("Save")
                .style(primary_button)
                .on_press_maybe((!app.locked()).then_some(Message::Save))
                .into(),
        ]
    } else {
        vec![]
    };
    Some(bar(left, buttons))
}

fn with_config<'a>(
    app: &'a App,
    page: fn(&'a App, &'a Loaded, &'a Config) -> Element<'a, Message>,
) -> Element<'a, Message> {
    match (&app.loaded, app.config()) {
        (Ok(loaded), Some(cfg)) => page(app, loaded, cfg),
        (Err(e), _) => column![
            text(e.as_str()),
            button("Reload")
                .style(secondary_button)
                .on_press(Message::Reload)
        ]
        .spacing(12)
        .into(),
        (Ok(_), None) => space().into(),
    }
}

fn status(app: &App) -> Element<'_, Message> {
    responsive(move |size| {
        let mut col = Column::new().spacing(12);
        if let Some(n) = &app.notice {
            col = col.push(card(text(n.as_str())).width(Length::Fill));
        }
        let problem = match &app.status {
            Err(e) => Some(e.clone()),
            Ok(s) => s
                .last_apply
                .as_ref()
                .and_then(|a| a.error.as_ref())
                .map(|e| format!("Applying the profile failed: {e}")),
        };
        if let Some(p) = problem {
            col = col.push(card(text(p)).width(Length::Fill));
        }
        col = col.push(mode_row(app));
        col = col.push(readings(app, size.width));
        scrollable(col).into()
    })
    .into()
}

fn mode_row(app: &App) -> Element<'_, Message> {
    let st = app.status.as_ref().ok();
    let mode = st.map(|s| s.mode);
    let active = st.map(|s| s.active_profile.as_str());
    let picker: Element<'_, Message> = match (st, app.loaded.as_ref()) {
        (Some(s), Ok(l)) if s.mode == Mode::Manual => pick(
            profile_opts(&l.cfg),
            profile_opt(&s.active_profile),
            |o: Opt<String>| Message::PickManual(o.value),
        ),
        _ => disabled_pick(active.map_or_else(|| "–".into(), edit::display_name)),
    };
    let to_msg = |m: Mode| match m {
        Mode::Auto => Message::ModeAuto,
        Mode::Manual => Message::ModeManual,
    };
    card(
        row![
            title("Mode"),
            radio("Auto", Mode::Auto, mode, to_msg),
            radio("Manual", Mode::Manual, mode, to_msg),
            picker
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .into()
}

fn readings(app: &App, width: f32) -> Element<'_, Message> {
    let now = Instant::now();
    let gauges = if width < STATUS_GAUGES_NARROW {
        grid(status_gauges(app, now), false)
    } else {
        Row::with_children(status_gauges(app, now))
            .spacing(12)
            .into()
    };
    column![gauges, grid(status_graphs(app, now), width < STATUS_NARROW)]
        .spacing(12)
        .into()
}

/// The power axis top and step for the chip's boost limit.
fn power_axis(app: &App) -> (u32, u32) {
    power_axis_scale(app.loaded.as_ref().map_or(30, |l| l.env.fast_max_w))
}

#[expect(clippy::cast_precision_loss, reason = "watts are small")]
fn status_gauges(app: &App, now: Instant) -> [Element<'_, Message>; 4] {
    let st = app.status.as_ref().ok();
    let gauge = |label, g: Gauge| -> Element<'_, Message> {
        card(column![title(label), canvas(g).width(Length::Fill).height(190)].spacing(4))
            .width(Length::Fill)
            .into()
    };
    [
        gauge(
            "Temperature",
            Gauge {
                value: app.temp.fresh(now),
                max: 100.0,
                unit: "°C",
                decimals: 0,
            },
        ),
        gauge(
            "Power usage",
            Gauge {
                value: st.and(app.power.fresh(now)),
                max: power_axis(app).0 as f32,
                unit: "Watts",
                decimals: 1,
            },
        ),
        gauge(
            "CPU clock",
            Gauge {
                value: app.clock.fresh(now),
                max: app.max_clock_ghz.unwrap_or(4.0),
                unit: "GHz",
                decimals: 1,
            },
        ),
        gauge(
            "CPU usage",
            Gauge {
                value: app.usage.fresh(now),
                max: 100.0,
                unit: "%",
                decimals: 0,
            },
        ),
    ]
}

fn status_graphs(app: &App, now: Instant) -> [Element<'_, Message>; 4] {
    let st = app.status.as_ref().ok();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a clock of a few GHz, rounded up"
    )]
    let clock_axis = app.max_clock_ghz.unwrap_or(4.0).ceil().max(1.0) as u32;
    let (power_max, power_step) = power_axis(app);
    let graph = |label, g: Graph| -> Element<'_, Message> {
        card(column![title(label), canvas(g).width(Length::Fill).height(180)].spacing(4))
            .width(Length::Fill)
            .into()
    };
    [
        graph(
            "Temperature",
            Graph {
                points: app.temp.points(now),
                y_min: 20,
                y_max: 100,
                step: 20,
                unit: "°C",
            },
        ),
        graph(
            "Power usage",
            Graph {
                points: if st.is_some() {
                    app.power.points(now)
                } else {
                    vec![]
                },
                y_min: 0,
                y_max: power_max,
                step: power_step,
                unit: "W",
            },
        ),
        graph(
            "CPU clock",
            Graph {
                points: app.clock.points(now),
                y_min: 0,
                y_max: clock_axis,
                step: 1,
                unit: "GHz",
            },
        ),
        graph(
            "CPU usage",
            Graph {
                points: app.usage.points(now),
                y_min: 0,
                y_max: 100,
                step: 25,
                unit: "%",
            },
        ),
    ]
}

/// Four cards as a 2×2 grid, or one column when `narrow`.
fn grid(cards: [Element<'_, Message>; 4], narrow: bool) -> Element<'_, Message> {
    let [a, b, c, d] = cards;
    column![pair(a, b, narrow), pair(c, d, narrow)]
        .spacing(12)
        .into()
}

fn profiles<'a>(app: &'a App, loaded: &'a Loaded, cfg: &'a Config) -> Element<'a, Message> {
    responsive(move |size| {
        let narrow = size.width < PROFILES_NARROW;
        let new = button(
            row![icon(Icon::Plus, 14.0), text("New")]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([4, 10])
        .style(secondary_button)
        .on_press(Message::New);
        let header = row![title("Profiles"), space::horizontal(), new]
            .align_y(Alignment::Center)
            .padding([4, 4]);
        let items = edit::ordered_names(cfg)
            .into_iter()
            .map(|name| profile_row(app, cfg, name));
        let list = card(
            column![
                header,
                rule::horizontal(1),
                scrollable(Column::with_children(items).spacing(2)).height(Length::Fill)
            ]
            .spacing(6),
        )
        .padding(6);
        let editor = card(match cfg.profiles.get(&app.selected) {
            Some(p) => editor(&app.selected, p, &loaded.env, &app.stock),
            None => space().into(),
        })
        .width(Length::Fill);
        if narrow {
            scrollable(column![list.width(Length::Fill).height(220), editor].spacing(12)).into()
        } else {
            row![list.width(250), scrollable(editor)].spacing(12).into()
        }
    })
    .into()
}

fn profile_row<'a>(app: &'a App, cfg: &'a Config, name: &'a str) -> Element<'a, Message> {
    if let Some((old, value)) = &app.renaming
        && old == name
    {
        return text_input("", value)
            .id(crate::app::RENAME_ID)
            .on_input(Message::RenameText)
            .on_submit(Message::RenameCommit)
            .padding([6, 10])
            .into();
    }
    let mut content = row![text(edit::display_name(name)), space::horizontal()]
        .spacing(4)
        .align_y(Alignment::Center);
    if !edit::is_builtin(name) {
        let icon_button = |i| button(icon(i, 15.0)).padding(5).style(button::text);
        content = content.push(icon_button(Icon::Pen).on_press(Message::StartRename(name.into())));
        let blocked = edit::roles(cfg, name)
            .first()
            .map(|r| edit::role_message(*r))
            .or_else(|| app.pinned_message(name));
        content = content.push(match blocked {
            None => Element::from(icon_button(Icon::Trash).on_press(Message::Delete(name.into()))),
            Some(why) => tooltip(
                icon_button(Icon::Trash),
                container(text(why))
                    .padding(6)
                    .style(container::rounded_box),
                tooltip::Position::Top,
            )
            .into(),
        });
    }
    let selected = app.selected == name;
    button(content)
        .width(Length::Fill)
        .padding([4, 10])
        .style(move |t: &Theme, s| {
            let mut style = button::text(t, s);
            if selected {
                style.background = Some(surfaces(t).well.into());
            }
            style.border.radius = 6.0.into();
            style
        })
        .on_press(Message::Select(name.into()))
        .into()
}

#[expect(clippy::cast_precision_loss, reason = "watts are small")]
fn editor<'a>(
    name: &'a str,
    p: &'a Profile,
    env: &Envelope,
    stock: &edit::Stock,
) -> Element<'a, Message> {
    let mut head = row![
        text(edit::display_name(name)).font(BOLD).size(20),
        space::horizontal()
    ]
    .align_y(Alignment::Center);
    if edit::changed_from_default(name, p, stock) {
        head = head.push(
            button("Reset to default")
                .style(secondary_button)
                .on_press(Message::Reset),
        );
    }
    let gauge = canvas(Gauge {
        value: Some(p.stapm_w as f32),
        max: env.stapm_max_w as f32,
        unit: "Watts",
        decimals: 0,
    })
    .width(Length::Fill)
    .height(190);
    let sliders = [
        ("Power limit", Field::PowerLimit, "W"),
        ("Average power", Field::AveragePower, "W"),
        ("Boost power", Field::BoostPower, "W"),
        ("Temperature limit", Field::TempLimit, "°C"),
    ]
    .into_iter()
    .map(|(label, f, unit)| {
        let v = edit::field_value(p, f);
        row![
            text(label).width(150),
            slider(edit::field_range(f, env), v, move |v| Message::SetField(
                f, v
            )),
            text(format!("{v} {unit}"))
                .width(64)
                .align_x(Alignment::End)
        ]
        .spacing(14)
        .align_y(Alignment::Center)
        .into()
    });
    column![head, gauge, Column::with_children(sliders).spacing(18)]
        .spacing(12)
        .into()
}

fn low_battery(cfg: &Config) -> (Element<'_, Message>, Element<'_, Message>) {
    let d = &cfg.daemon;
    let off = || Opt {
        value: None,
        label: "Off".into(),
    };
    let low_opts: Vec<Opt<Option<String>>> = std::iter::once(off())
        .chain(edit::ordered_names(cfg).into_iter().map(|k| Opt {
            value: Some(k.to_string()),
            label: edit::display_name(k),
        }))
        .collect();
    let low_sel = d.low_battery_profile.as_ref().map_or_else(off, |k| Opt {
        value: Some(k.clone()),
        label: edit::display_name(k),
    });
    let low = pick(low_opts, low_sel, |o| Message::SetLowBattery(o.value));
    let pct = d.low_battery_percent.unwrap_or(20);
    let pct_opt = |n: u8| Opt {
        value: n,
        label: format!("{n} %"),
    };
    let low_at = if d.low_battery_profile.is_some() {
        pick(
            edit::choices_with(&edit::LOW_BATTERY_CHOICES, pct)
                .into_iter()
                .map(pct_opt)
                .collect(),
            pct_opt(pct),
            |o| Message::SetLowPercent(o.value),
        )
    } else {
        disabled_pick(pct_opt(pct).label)
    };
    (low, low_at)
}

fn settings(app: &App) -> Element<'_, Message> {
    responsive(move |size| scrollable(settings_rows(app, size.width < SETTINGS_NARROW)).into())
        .into()
}

fn settings_rows<'a>(app: &'a App, narrow: bool) -> Element<'a, Message> {
    let field = |label: &'static str, control: Element<'a, Message>| -> Element<'a, Message> {
        if narrow {
            column![text(label), control]
                .spacing(6)
                .padding([12, 0])
                .into()
        } else {
            row![text(label).width(220), control]
                .spacing(12)
                .padding([12, 0])
                .align_y(Alignment::Center)
                .into()
        }
    };
    let seg = |label: &'static str, t: ThemePref| {
        button(label)
            .padding([5, 14])
            .style(if app.prefs.theme == t {
                primary_button
            } else {
                secondary_button
            })
            .on_press(Message::SetTheme(t))
    };
    let theme = row![
        seg("System", ThemePref::System),
        seg("Light", ThemePref::Light),
        seg("Dark", ThemePref::Dark)
    ]
    .spacing(6);
    let mut general = vec![field("Theme", theme.into())];
    let mut power_card = None;
    if let Some(cfg) = app.config() {
        let d = &cfg.daemon;
        let default_mode = row![
            radio(
                "Auto",
                Mode::Auto,
                Some(d.default_mode),
                Message::SetDefaultMode
            ),
            radio(
                "Manual",
                Mode::Manual,
                Some(d.default_mode),
                Message::SetDefaultMode
            )
        ]
        .spacing(16);
        general.push(field("Mode at startup", default_mode.into()));

        let ac = pick(profile_opts(cfg), profile_opt(&d.ac_profile), |o| {
            Message::SetAc(o.value)
        });
        let battery = pick(profile_opts(cfg), profile_opt(&d.battery_profile), |o| {
            Message::SetBattery(o.value)
        });
        let (low, low_at) = low_battery(cfg);
        let secs_opt = |n: u64| Opt {
            value: n,
            label: format!("{n} s"),
        };
        let reapply = pick(
            edit::choices_with(&edit::REAPPLY_CHOICES, d.reapply_interval_secs)
                .into_iter()
                .map(secs_opt)
                .collect(),
            secs_opt(d.reapply_interval_secs),
            |o| Message::SetReapply(o.value),
        );
        power_card = Some(section(
            title("Power source"),
            vec![
                field("Plugged in", ac),
                field("On battery", battery),
                field("Low battery", low),
                field("Low battery level", low_at),
                field("Reapply every", reapply),
            ],
        ));
    } else if let Err(e) = &app.loaded {
        power_card = Some(
            card(
                column![
                    text(e.as_str()),
                    button("Reload")
                        .style(secondary_button)
                        .on_press(Message::Reload)
                ]
                .spacing(12),
            )
            .width(Length::Fill)
            .into(),
        );
    }
    let mut cols = vec![section(title("General"), general)];
    if let Some(c) = power_card {
        cols.push(c);
    }
    cols.push(action_cards(app, narrow));
    Column::with_children(cols).spacing(12).into()
}

/// Device details, then credits, as label and value rows.
fn about(app: &App) -> Element<'_, Message> {
    let field =
        |label: &'static str, value: Element<'static, Message>| -> Element<'static, Message> {
            row![text(label).width(160), value]
                .spacing(12)
                .padding([12, 0])
                .align_y(Alignment::Center)
                .into()
        };
    let device = app
        .about
        .iter()
        .map(|(l, v)| field(l, text(v.clone()).into()))
        .collect();
    let source = button(text(about::SOURCE_LABEL).style(|t: &Theme| text::Style {
        color: Some(t.palette().primary),
    }))
    .padding(0)
    .style(button::text)
    .on_press(Message::OpenSource);
    let mut credits: Vec<Element<'_, Message>> = about::CREDITS
        .iter()
        .map(|(l, v)| field(l, text(*v).into()))
        .collect();
    credits.push(field("Source", source.into()));
    scrollable(
        column![
            section(Column::new(), device),
            section(title("Credits"), credits)
        ]
        .spacing(12),
    )
    .into()
}

/// A settings card: a heading, then rows with rules between them.
fn section<'a>(
    head: impl Into<Element<'a, Message>>,
    rows: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut col = Column::new().push(head);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            col = col.push(rule::horizontal(1));
        }
        col = col.push(r);
    }
    card(col).width(Length::Fill).into()
}

/// Tiles in one row; four become 2×2 when `narrow`.
fn tiles(items: Vec<Element<'_, Message>>, narrow: bool) -> Element<'_, Message> {
    if narrow && items.len() == 4 {
        let mut it = items.into_iter();
        let mut next = || it.next().expect("four tiles");
        column![
            row![next(), next()].spacing(10),
            row![next(), next()].spacing(10)
        ]
        .spacing(10)
        .padding([8, 0])
        .into()
    } else {
        Row::with_children(items).spacing(10).padding([8, 0]).into()
    }
}

/// The Service and Hardware & reset cards.
fn action_cards(app: &App, narrow: bool) -> Element<'_, Message> {
    let on = |m: Message| (!app.locked()).then_some(m);
    let service_head = row![
        title("Service"),
        space::horizontal(),
        text(app.service_state.as_str()).style(muted)
    ]
    .padding(iced::Padding::ZERO.bottom(4))
    .align_y(Alignment::Center);
    column![
        section(
            service_head,
            vec![tiles(
                vec![
                    tile(
                        Icon::Wrench,
                        "Repair",
                        false,
                        on(Message::Action(Action::Repair))
                    ),
                    tile(
                        Icon::Restart,
                        "Restart",
                        false,
                        on(Message::Action(Action::Restart))
                    ),
                    tile(Icon::Log, "View logs", false, on(Message::ShowLogs)),
                    tile(
                        Icon::Trash,
                        "Uninstall",
                        true,
                        on(Message::ConfirmUninstall)
                    ),
                ],
                narrow
            )]
        ),
        section(
            title("Hardware & reset"),
            vec![tiles(
                vec![
                    tile(
                        Icon::Chip,
                        "Re-detect hardware",
                        false,
                        on(Message::Action(Action::Redetect))
                    ),
                    tile(
                        Icon::ResetArrow,
                        "Reset all settings",
                        true,
                        app.loaded
                            .is_ok()
                            .then(|| on(Message::ConfirmReset))
                            .flatten()
                    ),
                ],
                narrow
            )]
        ),
    ]
    .spacing(12)
    .into()
}

/// A large icon over a label. Red when it destroys something; dimmed and
/// inert without a message.
fn tile(i: Icon, label: &str, danger: bool, msg: Option<Message>) -> Element<'_, Message> {
    let accent: fn(&Theme) -> Color = if danger {
        |t| t.palette().danger
    } else {
        |t| t.palette().primary
    };
    let mut label = text(label).width(Length::Fill).align_x(Alignment::Center);
    if danger {
        label = label.style(|t: &Theme| text::Style {
            color: Some(t.palette().danger),
        });
    }
    button(
        column![icon_colored(i, 24.0, accent), label]
            .spacing(8)
            .width(Length::Fill)
            .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([16, 8])
    .style(move |t: &Theme, status| {
        let s = surfaces(t);
        let border = match status {
            button::Status::Hovered | button::Status::Pressed => accent(t),
            _ => s.border,
        };
        let mut style = button::Style {
            background: Some(s.well.into()),
            text_color: t.palette().text,
            border: Border {
                radius: 8.0.into(),
                ..outline(border)
            },
            ..button::Style::default()
        };
        if status == button::Status::Disabled {
            style.text_color = secondary_text(t);
            style.background = Some(s.panel.into());
        }
        style
    })
    .on_press_maybe(msg)
    .into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn settings_labels_are_plain() {
        let full = include_str!("view.rs");
        let src = &full[..full.find("#[cfg(test)]").unwrap()];
        for label in [
            "\"Plugged in\"",
            "\"On battery\"",
            "\"Low battery\"",
            "\"Low battery level\"",
            "\"Reapply every\"",
            "\"Mode at startup\"",
        ] {
            assert!(src.contains(label), "missing {label}");
        }
        for old in ["Profile on AC", "Default mode", "Reapply limits every"] {
            assert!(!src.contains(old), "still has {old:?}");
        }
    }

    #[test]
    fn ui_copy_has_no_technical_terms_or_symbols() {
        for (name, full) in [
            ("view.rs", include_str!("view.rs")),
            ("actions.rs", include_str!("actions.rs")),
            ("about.rs", include_str!("about.rs")),
        ] {
            let src = &full[..full.find("#[cfg(test)]").unwrap()];
            let literals: Vec<&str> = src.split('"').skip(1).step_by(2).collect();
            for lit in literals {
                let l = lit.to_lowercase();
                for banned in [
                    "stapm", "ppt", "tctl", "package", "built-in", "●", "✓", "🔒",
                ] {
                    assert!(
                        !l.contains(banned),
                        "{name} UI text {lit:?} contains {banned:?}"
                    );
                }
            }
        }
    }
}
