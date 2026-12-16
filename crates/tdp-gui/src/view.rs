//! The window's four tabs, laid out after mockups v9 and v12.

use crate::about;
use crate::actions::{check_label, state_label};
use crate::app::{Action, App, Dialog, Loaded, Log, Message, Section, Tab, ValueEdit, ValueKey};
use crate::edit::{self, Field, Opt as Choice};
use crate::prefs::{self, ThemePref};
use crate::widgets::{
    Chart, Gauge, HalfArc, Icon, LimitLine, SegmentedBar, Series, SeriesAxis, SeriesColor,
    SeriesKind, icon, icon_colored, icon_muted, power_axis_scale, secondary_text, surfaces,
};
use iced::widget::{
    Column, Row, button, canvas, column, container, mouse_area, opaque, pick_list, progress_bar,
    radio, responsive, row, rule, scrollable, slider, space, stack, text, text_input, toggler,
    tooltip,
};
use iced::{Alignment, Border, Color, Element, Font, Length, Shadow, Theme, Vector, font};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;
use std::time::Instant;
use tdp_core::config::{Config, Profile};
use tdp_core::cpufreq::Setting;
use tdp_core::envelope::Envelope;
use tdp_core::health::{self, Check, State};
use tdp_core::ipc::{Capabilities, Status};
use tdp_core::mode::Mode;

const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..Font::DEFAULT
};

const SEMIBOLD: Font = Font {
    weight: font::Weight::Semibold,
    ..Font::DEFAULT
};

/// Below these widths the side-by-side layouts stack.
const STATUS_NARROW: f32 = 720.0;
const BENTO_BOTTOM_HEIGHT: f32 = 440.0;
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

/// Embedded vertical scrollbar with spacing so it takes layout space instead
/// of floating over content.
fn scroll<'a>(content: impl Into<Element<'a, Message>>) -> scrollable::Scrollable<'a, Message> {
    scrollable(content).direction(scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(8)
            .scroller_width(8)
            .spacing(8),
    ))
}

fn title(label: &str) -> text::Text<'_> {
    text(label).font(BOLD).size(14)
}

fn status_title(label: &str) -> text::Text<'_> {
    text(label).font(BOLD).size(16)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let page = match app.tab {
        Tab::Status => status(app),
        Tab::Profiles => with_config(app, profiles),
        Tab::Settings => settings(app),
        Tab::About => about(app),
    };
    let mut main = column![container(page).padding(16).height(Length::Fill)].width(Length::Fill);
    if let Some(bar) = bottom_bar(app) {
        main = main.push(rule::horizontal(1)).push(bar);
    }
    let content = row![sidebar(app.tab), main]
        .width(Length::Fill)
        .height(Length::Fill);
    match &app.dialog {
        Some(d) => stack![content, opaque(dialog_layer(app, d))].into(),
        None => content.into(),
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
        Dialog::AllowPowerLimits(checks) => {
            let mut b = vec![btn("Cancel".into(), secondary_button, Message::CloseDialog)];
            if crate::app::skip_offered(checks) {
                b.push(btn(
                    "Skip".into(),
                    secondary_button,
                    Message::SkipPowerLimits,
                ));
            }
            b.push(btn("Fix".into(), primary_button, Message::AllowPowerLimits));
            (
                "Allow power limits?",
                text(
                    "This adds iomem=relaxed to your boot loader. It lets root map more \
                     physical memory through /dev/mem.",
                )
                .into(),
                b,
                520,
            )
        }
        Dialog::Logs(log) => {
            let body = match log {
                Log::Loading => text("Loading…").style(muted).into(),
                Log::Text(t) => scroll(text(t.as_str()).font(Font::MONOSPACE).size(12))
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
            "Uninstall Ryzen Power Manager?",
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

/// A section tab label with the accent underline when `on`.
fn underline_tab(label: &'static str, on: bool, msg: Message) -> Element<'static, Message> {
    let label = text(label)
        .font(SEMIBOLD)
        .size(14)
        .style(move |th: &Theme| text::Style {
            color: Some(if on {
                th.palette().text
            } else {
                secondary_text(th)
            }),
        });
    let underline = container(space().height(2))
        .width(Length::Fill)
        .style(move |th: &Theme| container::Style {
            background: on.then(|| th.palette().primary.into()),
            ..container::Style::default()
        });
    column![
        button(label)
            .padding([11, 12])
            .style(button::text)
            .on_press(msg),
        underline
    ]
    .width(Length::Shrink)
    .into()
}

fn sidebar_tab(
    tab_icon: Icon,
    label: &'static str,
    on: bool,
    msg: Message,
) -> Element<'static, Message> {
    let icon_color: fn(&Theme) -> Color = if on {
        |t| t.palette().primary
    } else {
        secondary_text
    };
    let text_color = move |t: &Theme| {
        if on {
            t.palette().primary
        } else {
            secondary_text(t)
        }
    };
    let content = column![
        icon_colored(tab_icon, 20.0, icon_color),
        text(label)
            .font(SEMIBOLD)
            .size(11)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .style(move |t: &Theme| text::Style {
                color: Some(text_color(t)),
            }),
    ]
    .width(Length::Fill)
    .spacing(4)
    .align_x(Alignment::Center);
    button(container(content).center(Length::Fill))
        .width(64)
        .height(58)
        .padding(0)
        .style(move |t: &Theme, status| {
            let background = if on {
                let alpha = if t.extended_palette().is_dark {
                    0.18
                } else {
                    0.14
                };
                Some(t.palette().primary.scale_alpha(alpha).into())
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                Some(surfaces(t).well.into())
            } else {
                None
            };
            button::Style {
                background,
                text_color: text_color(t),
                border: Border {
                    radius: 26.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            }
        })
        .on_press(msg)
        .into()
}

fn sidebar(active: Tab) -> Element<'static, Message> {
    let tab = |tab_icon: Icon, label: &'static str, t: Tab| {
        sidebar_tab(tab_icon, label, t == active, Message::Tab(t))
    };
    let pill = container(
        column![
            tab(Icon::Activity, "Status", Tab::Status),
            tab(Icon::Sliders, "Profiles", Tab::Profiles),
            tab(Icon::Gear, "Settings", Tab::Settings),
            tab(Icon::Info, "About", Tab::About),
        ]
        .spacing(4)
        .align_x(Alignment::Center),
    )
    .padding(6)
    .style(|t: &Theme| {
        let s = surfaces(t);
        container::Style {
            background: Some(s.panel.into()),
            border: Border {
                color: s.border,
                width: 1.0,
                radius: 34.0.into(),
            },
            shadow: Shadow {
                color: Color::BLACK.scale_alpha(if t.extended_palette().is_dark {
                    0.35
                } else {
                    0.08
                }),
                offset: Vector::new(0.0, 4.0),
                blur_radius: 16.0,
            },
            ..container::Style::default()
        }
    });
    container(pill)
        .center_y(Length::Fill)
        .padding(iced::Padding::ZERO.left(14).right(2))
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
            Ok(s) => apply_problem(s),
        };
        if let Some(p) = problem {
            col = col.push(card(text(p)).width(Length::Fill));
        }
        let extra = app.status.as_ref().ok().and_then(|s| {
            let e = s.last_apply.as_ref()?.extra_error.as_ref()?;
            Some(format!("Some settings failed: {e}"))
        });
        if let Some(e) = extra {
            col = col.push(card(text(e)).width(Length::Fill));
        }
        col = col.push(status_header(app, size.width < PROFILES_NARROW));
        col = col.push(readings(app, size.width));
        scroll(col).into()
    })
    .into()
}

fn hardware_names(
    about_rows: &[(&'static str, String)],
    status: Option<&Status>,
) -> (Option<String>, Option<String>) {
    let find = |key: &str| {
        about_rows
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    };
    let cpu = find("Processor");
    let gpu = find("Graphics");
    if cpu.is_some() || gpu.is_some() {
        return (cpu, gpu);
    }
    status
        .filter(|s| !s.cpu_model.is_empty())
        .map_or((None, None), |s| {
            let (c, g) = about::split_model(&s.cpu_model);
            ((!c.is_empty()).then_some(c), g)
        })
}

fn mode_options(cfg: &Config, status: &Status) -> (Vec<Opt<Option<String>>>, Opt<Option<String>>) {
    let auto = Opt {
        value: None,
        label: if status.mode == Mode::Auto {
            format!("Auto ({})", edit::display_name(&status.active_profile))
        } else {
            "Auto".into()
        },
    };
    let options = std::iter::once(auto.clone())
        .chain(edit::ordered_names(cfg).into_iter().map(|name| Opt {
            value: Some(name.to_string()),
            label: edit::display_name(name),
        }))
        .collect();
    let selected = match status.mode {
        Mode::Auto => auto,
        Mode::Manual => Opt {
            value: Some(status.active_profile.clone()),
            label: edit::display_name(&status.active_profile),
        },
    };
    (options, selected)
}

fn status_header(app: &App, narrow: bool) -> Element<'_, Message> {
    let st = app.status.as_ref().ok();
    let (cpu, gpu) = hardware_names(&app.about, st);
    let mut identity = Column::new().spacing(4);
    if let Some(c) = cpu {
        identity = identity.push(text(c).font(BOLD).size(30));
    }
    if let Some(g) = gpu {
        identity = identity.push(text(g).font(SEMIBOLD).size(16).style(muted));
    }
    let picker: Element<'_, Message> = if let (Some(s), Ok(l)) = (st, app.loaded.as_ref()) {
        let (options, selected) = mode_options(&l.cfg, s);
        pick_list(options, Some(selected), |o: Opt<Option<String>>| {
            match o.value {
                None => Message::ModeAuto,
                Some(p) => Message::PickManual(p),
            }
        })
        .font(SEMIBOLD)
        .text_size(15)
        .padding([10, 16])
        .style(pick_style)
        .into()
    } else {
        let label = st.map_or_else(
            || "–".into(),
            |s| {
                if s.mode == Mode::Auto {
                    format!("Auto ({})", edit::display_name(&s.active_profile))
                } else {
                    edit::display_name(&s.active_profile)
                }
            },
        );
        disabled_pick(label)
    };
    let header: Element<'_, Message> = if narrow {
        column![identity, picker].spacing(10).into()
    } else {
        row![identity, space::horizontal(), picker]
            .spacing(16)
            .align_y(Alignment::Center)
            .into()
    };
    container(header)
        .padding([12, 4])
        .width(Length::Fill)
        .into()
}

fn readings(app: &App, width: f32) -> Element<'_, Message> {
    let now = Instant::now();
    let narrow = width < STATUS_NARROW;
    column![
        power_hero_card(app, now, narrow),
        bento_bottom(app, now, narrow)
    ]
    .spacing(12)
    .into()
}

fn active_profile(app: &App) -> Option<&Profile> {
    let name = &app.status.as_ref().ok()?.active_profile;
    app.loaded.as_ref().ok()?.cfg.profiles.get(name)
}

fn big_readout<'a>(
    value: Option<f32>,
    decimals: usize,
    unit: &'static str,
) -> Element<'a, Message> {
    let num = value.map_or_else(|| "–".to_string(), |v| format!("{v:.decimals$}"));
    row![
        text(num).font(BOLD).size(28),
        text(unit).style(muted).size(14)
    ]
    .spacing(4)
    .align_y(Alignment::End)
    .into()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "watts are small non-negative numbers"
)]
fn shared_power_axis(app: &App, bat_pts: &[(f32, f32)], bat_val: Option<f32>) -> (u32, u32) {
    let base_w = app.loaded.as_ref().map_or(30, |l| l.env.fast_max_w);
    let bat_peak = bat_pts.iter().map(|(_, v)| *v).fold(0.0_f32, f32::max);
    let ceil = if bat_pts.is_empty() && bat_val.is_none() {
        base_w
    } else {
        base_w.max(bat_peak.ceil() as u32).max(35)
    };
    power_axis_scale(ceil)
}

#[expect(clippy::cast_precision_loss, reason = "watts are small")]
fn power_hero_card(app: &App, now: Instant, narrow: bool) -> Element<'_, Message> {
    let st = app.status.as_ref().ok();
    let profile = active_profile(app);
    let power_val = st.and(app.power.fresh(now));
    let power_pts = if st.is_some() {
        app.power.points(now)
    } else {
        vec![]
    };
    let bat_val = app.battery_w.fresh(now);
    let bat_pts = app.battery_w.points(now);
    let (w_max, w_step) = shared_power_axis(app, &bat_pts, bat_val);
    let (lim_a, lim_b) = profile.map_or((None, None), |p| {
        (Some(p.stapm_w as f32), Some(p.fast_w as f32))
    });

    let metric_block = |label_text: &'static str,
                        secondary: bool,
                        val: Option<f32>,
                        a: Option<f32>,
                        b: Option<f32>| {
        column![
            status_title(label_text),
            big_readout(val, 1, "W"),
            canvas(SegmentedBar {
                value: val,
                max: w_max as f32,
                segments: 20,
                secondary,
                limit_a: a,
                limit_b: b,
            })
            .width(Length::Fill)
            .height(18),
        ]
        .spacing(6)
    };

    let left = column![
        metric_block("Power Usage", false, power_val, lim_a, lim_b),
        metric_block("Battery Draw", true, bat_val, None, None),
    ]
    .spacing(16);

    let mut limit_lines = Vec::new();
    if let Some(p) = profile {
        limit_lines.push(LimitLine {
            value: p.stapm_w as f32,
            tag: Some(format!("{} W", p.stapm_w)),
            faint: false,
        });
        limit_lines.push(LimitLine {
            value: p.fast_w as f32,
            tag: Some(format!("{} W", p.fast_w)),
            faint: true,
        });
    }

    let chart = canvas(Chart {
        y_min: 0,
        y_max: w_max,
        step: w_step,
        right_axis: None,
        limit_lines,
        series: vec![
            Series {
                points: power_pts,
                kind: SeriesKind::Area { fill_alpha: 0.18 },
                color: SeriesColor::Primary,
                axis: SeriesAxis::Left,
                unit: "W",
                decimals: 1,
            },
            Series {
                points: bat_pts,
                kind: SeriesKind::Line,
                color: SeriesColor::Secondary,
                axis: SeriesAxis::Left,
                unit: "W",
                decimals: 1,
            },
        ],
    });

    if narrow {
        card(column![left, chart.width(Length::Fill).height(220)].spacing(12))
            .width(Length::Fill)
            .into()
    } else {
        card(
            row![
                left.width(265).height(Length::Fill),
                chart.width(Length::Fill).height(Length::Fill)
            ]
            .spacing(16)
            .height(240),
        )
        .width(Length::Fill)
        .into()
    }
}

fn bento_bottom(app: &App, now: Instant, narrow: bool) -> Element<'_, Message> {
    let profile = active_profile(app);
    let cpu = cpu_card(app, profile, now, narrow);
    let temp = temperature_card(app, profile, now, narrow);
    let igpu = igpu_card(app, now, narrow);
    if narrow {
        column![cpu, temp, igpu].spacing(12).into()
    } else {
        let right_stack = column![temp, igpu]
            .spacing(12)
            .width(Length::FillPortion(92))
            .height(Length::Fill);
        row![cpu, right_stack]
            .spacing(12)
            .height(Length::Fixed(BENTO_BOTTOM_HEIGHT))
            .into()
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "clock GHz values are small positive numbers"
)]
fn cpu_card<'a>(
    app: &'a App,
    profile: Option<&Profile>,
    now: Instant,
    narrow: bool,
) -> Element<'a, Message> {
    let clock_val = app.clock.fresh(now);
    let usage_val = app.usage.fresh(now);
    let max_clock = app.max_clock_ghz.unwrap_or(4.0);
    let clock_axis = max_clock.ceil().max(1.0) as u32;
    let clock_cap = profile
        .and_then(|p| p.max_clock_mhz)
        .map(|m| m as f32 / 1000.0);

    let clock_gauge = canvas(Gauge {
        value: clock_val,
        max: max_clock,
        unit: "GHz",
        decimals: 1,
        limit: clock_cap,
        compact: true,
    })
    .width(Length::FillPortion(1))
    .height(140);

    let usage_block = column![
        row![
            text("CPU usage").style(muted).size(14),
            space::horizontal(),
            big_readout(usage_val, 0, "%")
        ]
        .align_y(Alignment::Center),
        canvas(SegmentedBar {
            value: usage_val,
            max: 100.0,
            segments: 16,
            secondary: false,
            limit_a: None,
            limit_b: None,
        })
        .width(Length::Fill)
        .height(22)
    ]
    .spacing(8)
    .width(Length::FillPortion(1));

    let cpu_chart = canvas(Chart {
        y_min: 0,
        y_max: 100,
        step: 25,
        right_axis: Some((0, clock_axis, 1)),
        limit_lines: vec![],
        series: vec![
            Series {
                points: app.usage.points(now),
                kind: SeriesKind::Bars { fill_alpha: 0.28 },
                color: SeriesColor::Primary,
                axis: SeriesAxis::Left,
                unit: "%",
                decimals: 0,
            },
            Series {
                points: app.clock.points(now),
                kind: SeriesKind::Step,
                color: SeriesColor::Primary,
                axis: SeriesAxis::Right,
                unit: "GHz",
                decimals: 1,
            },
        ],
    })
    .width(Length::Fill)
    .height(if narrow {
        Length::Fixed(200.0)
    } else {
        Length::Fill
    });

    card(
        column![
            status_title("CPU"),
            row![clock_gauge, usage_block]
                .spacing(12)
                .align_y(Alignment::Center),
            cpu_chart
        ]
        .spacing(12),
    )
    .width(if narrow {
        Length::Fill
    } else {
        Length::FillPortion(108)
    })
    .height(if narrow { Length::Shrink } else { Length::Fill })
    .into()
}

#[expect(clippy::cast_precision_loss, reason = "temperature °C fits in f32")]
fn temperature_card<'a>(
    app: &'a App,
    profile: Option<&Profile>,
    now: Instant,
    narrow: bool,
) -> Element<'a, Message> {
    let temp_val = app.temp.fresh(now);
    let temp_limits = profile
        .map(|p| {
            vec![LimitLine {
                value: p.temp_c as f32,
                tag: Some(format!("{}°", p.temp_c)),
                faint: false,
            }]
        })
        .unwrap_or_default();
    let temp_chart = canvas(Chart {
        y_min: 20,
        y_max: 100,
        step: 20,
        right_axis: None,
        limit_lines: temp_limits,
        series: vec![Series {
            points: app.temp.points(now),
            kind: SeriesKind::Area { fill_alpha: 0.22 },
            color: SeriesColor::Primary,
            axis: SeriesAxis::Left,
            unit: "°C",
            decimals: 0,
        }],
    })
    .width(Length::Fill)
    .height(if narrow {
        Length::Fixed(160.0)
    } else {
        Length::Fill
    });

    card(
        column![
            row![
                status_title("Temperature"),
                space::horizontal(),
                big_readout(temp_val, 0, "°C")
            ]
            .align_y(Alignment::Center),
            temp_chart
        ]
        .spacing(8),
    )
    .width(Length::Fill)
    .height(if narrow {
        Length::Shrink
    } else {
        Length::FillPortion(57)
    })
    .into()
}

fn igpu_card(app: &App, now: Instant, narrow: bool) -> Element<'_, Message> {
    let gpu_val = app.gpu_usage.fresh(now);
    let gpu_clock = app
        .gpu_clock_fresh(now)
        .map_or_else(|| "–".to_string(), |c| format!("{c:.1} GHz"));
    let half_arc = canvas(HalfArc {
        value: gpu_val,
        max: 100.0,
        unit: "%",
        decimals: 0,
        secondary: true,
    })
    .width(148)
    .height(if narrow {
        Length::Fixed(112.0)
    } else {
        Length::Fill
    });
    let gpu_chart = canvas(Chart {
        y_min: 0,
        y_max: 100,
        step: 50,
        right_axis: None,
        limit_lines: vec![],
        series: vec![Series {
            points: app.gpu_usage.points(now),
            kind: SeriesKind::Area { fill_alpha: 0.20 },
            color: SeriesColor::Secondary,
            axis: SeriesAxis::Left,
            unit: "%",
            decimals: 0,
        }],
    })
    .width(Length::Fill)
    .height(if narrow {
        Length::Fixed(112.0)
    } else {
        Length::Fill
    });

    card(
        column![
            row![
                status_title("iGPU"),
                space::horizontal(),
                text(gpu_clock).style(muted).size(14)
            ]
            .align_y(Alignment::Center),
            row![half_arc, gpu_chart]
                .spacing(12)
                .align_y(Alignment::Center)
                .height(if narrow { Length::Shrink } else { Length::Fill })
        ]
        .spacing(8),
    )
    .width(Length::Fill)
    .height(if narrow {
        Length::Shrink
    } else {
        Length::FillPortion(43)
    })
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
                scroll(Column::with_children(items).spacing(2)).height(Length::Fill)
            ]
            .spacing(6),
        )
        .padding(6);
        let editor = card(match cfg.profiles.get(&app.selected) {
            Some(p) => editor(app, &app.selected, p, loaded.env),
            None => space().into(),
        })
        .width(Length::Fill);
        if narrow {
            scroll(column![list.width(Length::Fill).height(220), editor].spacing(12)).into()
        } else {
            row![list.width(250), scroll(editor)].spacing(12).into()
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

fn editor<'a>(app: &'a App, name: &'a str, p: &'a Profile, env: Envelope) -> Element<'a, Message> {
    let mut head = row![
        text(edit::display_name(name)).font(BOLD).size(20),
        space::horizontal()
    ]
    .align_y(Alignment::Center);
    if edit::changed_from_default(name, p, &app.stock) {
        head = head.push(
            button("Reset to default")
                .style(secondary_button)
                .on_press(Message::Reset),
        );
    }
    let sections = visible_sections(&app.status);
    let current = if sections.contains(&app.section) {
        app.section
    } else {
        Section::Power
    };
    let mut col = column![head].spacing(12);
    if sections.len() > 1 {
        col = col.push(Row::with_children(sections.iter().map(|s| {
            let label = match s {
                Section::Power => "Power",
                Section::Cpu => "CPU",
                Section::Graphics => "Graphics",
            };
            underline_tab(label, *s == current, Message::Section(*s))
        })));
    }
    let st = app.status.as_ref().ok();
    let edit = app.value_edit.as_ref();
    col.push(match (current, st) {
        (Section::Cpu, Some(st)) => cpu_rows(p, env, st, edit),
        (Section::Graphics, Some(st)) => gfx_rows(p, env, &st.capabilities, edit),
        _ => power_rows(p, env, st, edit),
    })
    .into()
}

/// Shown at the right of the Power section when the limits are not applied
/// for lack of access.
pub fn access_label(s: &Status) -> Option<&'static str> {
    s.limits_unavailable()
        .then(|| s.power_access?.label())
        .flatten()
}

/// The Status tab's failed-apply card; a failure for lack of access is
/// explained by the Power section's label instead.
pub fn apply_problem(s: &Status) -> Option<String> {
    if s.limits_unavailable() {
        return None;
    }
    let e = s.last_apply.as_ref()?.error.as_ref()?;
    Some(format!("Applying the profile failed: {e}"))
}

/// The editor's sections that have at least one row on this machine.
pub fn visible_sections(status: &Result<Status, String>) -> Vec<Section> {
    let mut v = vec![Section::Power];
    if let Ok(s) = status {
        let c = &s.capabilities;
        let cpu = &c.cpu;
        if !cpu.power_modes.is_empty()
            || !cpu.energy_prefs.is_empty()
            || !cpu.governors.is_empty()
            || cpu.boost
            || cpu.clock_mhz.is_some()
            || c.undervolt
        {
            v.push(Section::Cpu);
        }
        if c.gfx_clock {
            v.push(Section::Graphics);
        }
    }
    v
}

/// "Managed by TLP, asusd": the tools in `Setting` order, each once.
pub fn lock_label(locks: &BTreeMap<Setting, String>) -> Option<String> {
    let mut tools: Vec<&str> = Vec::new();
    for t in locks.values() {
        if !tools.contains(&t.as_str()) {
            tools.push(t);
        }
    }
    (!tools.is_empty()).then(|| format!("Managed by {}", tools.join(", ")))
}

/// "−10" with a real minus sign.
pub fn undervolt_text(n: i32) -> String {
    if n < 0 {
        format!("\u{2212}{}", n.unsigned_abs())
    } else {
        n.to_string()
    }
}

/// The grey line at the top of a section, e.g. "Managed by TLP".
fn section_note(note: Option<String>) -> Option<Element<'static, Message>> {
    note.map(|n| row![space::horizontal(), text(n).style(muted)].into())
}

/// Label, control and value; the label greys out when `enabled` is false.
fn setting_row<'a>(
    label: Element<'a, Message>,
    control: Element<'a, Message>,
    value: Element<'a, Message>,
) -> Element<'a, Message> {
    row![
        container(label).width(190),
        control,
        container(value).width(100).align_x(Alignment::End)
    ]
    .spacing(14)
    .align_y(Alignment::Center)
    .into()
}

fn plain_value<'a>(s: impl Into<String>) -> Element<'a, Message> {
    text(s.into()).into()
}

/// A number you can type, applied as you type; `shown` is the current value
/// without its unit.
fn value_box<'a>(
    edit: Option<&'a ValueEdit>,
    key: ValueKey,
    shown: String,
    unit: &'static str,
) -> Element<'a, Message> {
    let current = match edit {
        Some(e) if e.key == key => e.text.clone(),
        _ => shown,
    };
    row![
        text_input("", &current)
            .on_input(move |t| Message::ValueText(key, t))
            .on_submit(Message::ValueCommit)
            .width(58)
            .padding([3, 6])
            .align_x(Alignment::End),
        text(unit).width(34)
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

fn label(s: &str, enabled: bool) -> Element<'_, Message> {
    if enabled {
        text(s).into()
    } else {
        text(s).style(muted).into()
    }
}

/// A slider that can't be moved: the value as a thin grey bar.
#[expect(clippy::cast_precision_loss, reason = "small setting values")]
fn still_slider(range: &RangeInclusive<i64>, v: i64) -> Element<'static, Message> {
    progress_bar(*range.start() as f32..=*range.end() as f32, v as f32)
        .girth(4)
        .style(|t: &Theme| progress_bar::Style {
            background: surfaces(t).border.into(),
            bar: secondary_text(t).into(),
            border: Border::default(),
        })
        .into()
}

#[expect(clippy::cast_precision_loss, reason = "watts are small")]
fn power_rows<'a>(
    p: &'a Profile,
    env: Envelope,
    st: Option<&Status>,
    edit: Option<&'a ValueEdit>,
) -> Element<'a, Message> {
    let note = st.and_then(access_label);
    let enabled = note.is_none();
    let mut col = Column::new().spacing(18);
    if let Some(note) = section_note(note.map(String::from)) {
        col = col.push(note);
    }
    col = col.push(
        canvas(Gauge {
            value: Some(p.stapm_w as f32),
            max: env.stapm_max_w as f32,
            unit: "Watts",
            decimals: 0,
            limit: None,
            compact: false,
        })
        .width(Length::Fill)
        .height(190),
    );
    for (name, f, unit) in [
        ("Power limit", Field::PowerLimit, "W"),
        ("Average power", Field::AveragePower, "W"),
        ("Boost power", Field::BoostPower, "W"),
        ("Temperature limit", Field::TempLimit, "°C"),
    ] {
        let v = edit::field_value(p, f);
        let range = edit::field_range(f, &env);
        let control = if enabled {
            slider(range, v, move |v| Message::SetField(f, v)).into()
        } else {
            still_slider(
                &(i64::from(*range.start())..=i64::from(*range.end())),
                i64::from(v),
            )
        };
        let value = if enabled {
            value_box(edit, ValueKey::Field(f), v.to_string(), unit)
        } else {
            plain_value(format!("{v} {unit}"))
        };
        col = col.push(setting_row(label(name, enabled), control, value));
    }
    let caps = st.map(|s| &s.capabilities);
    for (name, o, unit, shown) in [
        (
            "Surface temperature",
            Choice::SkinTemp,
            "°C",
            caps.is_some_and(|c| c.skin_temp),
        ),
        (
            "APU power",
            Choice::ApuPower,
            "W",
            caps.is_some_and(|c| c.apu_power),
        ),
    ] {
        if shown {
            col = col.push(opt_row(p, env, edit, name, o, unit, enabled));
        }
    }
    col.into()
}

/// A setting with a toggle: off shows "Not set". Turning it on starts at
/// the least limiting value, so nothing changes until the slider moves.
fn opt_row<'a>(
    p: &Profile,
    env: Envelope,
    edit: Option<&'a ValueEdit>,
    name: &'a str,
    o: Choice,
    unit: &'static str,
    enabled: bool,
) -> Element<'a, Message> {
    let range = edit::opt_range(o, &env);
    let start = if o == Choice::GfxMin {
        *range.start()
    } else {
        *range.end()
    };
    let value = edit::opt_value(p, o);
    let toggle = toggler(value.is_some()).on_toggle_maybe(
        enabled.then_some(move |on: bool| Message::SetOpt(o, on.then_some(start))),
    );
    let head = row![toggle, label(name, enabled)]
        .spacing(10)
        .align_y(Alignment::Center);
    let (control, shown): (Element<'a, Message>, Element<'a, Message>) = match value {
        Some(v) if enabled => (
            slider(range, v, move |v| Message::SetOpt(o, Some(v))).into(),
            value_box(edit, ValueKey::Opt(o), v.to_string(), unit),
        ),
        Some(v) => (
            still_slider(
                &(i64::from(*range.start())..=i64::from(*range.end())),
                i64::from(v),
            ),
            plain_value(format!("{v} {unit}")),
        ),
        None => (
            still_slider(
                &(i64::from(*range.start())..=i64::from(*range.end())),
                i64::from(start),
            ),
            plain_value("Not set"),
        ),
    };
    setting_row(head.into(), control, shown)
}

fn choice_opts(values: &[String]) -> Vec<Opt<String>> {
    values
        .iter()
        .map(|v| Opt {
            value: v.clone(),
            label: edit::choice_label(v),
        })
        .collect()
}

fn cpu_rows<'a>(
    p: &'a Profile,
    env: Envelope,
    st: &Status,
    edit: Option<&'a ValueEdit>,
) -> Element<'a, Message> {
    let caps = &st.capabilities;
    let locked = |s: Setting| st.locks.contains_key(&s);
    let mut col = Column::new().spacing(18);
    if let Some(note) = section_note(lock_label(&st.locks)) {
        col = col.push(note);
    }
    for (name, setting, offered, current) in [
        (
            "Power mode",
            Setting::PowerMode,
            &caps.cpu.power_modes,
            &p.power_mode,
        ),
        (
            "Energy preference",
            Setting::EnergyPref,
            &caps.cpu.energy_prefs,
            &p.energy_pref,
        ),
        (
            "CPU governor",
            Setting::Governor,
            &caps.cpu.governors,
            &p.governor,
        ),
    ] {
        if offered.is_empty() {
            continue;
        }
        let value = current.clone().unwrap_or_default();
        let shown = edit::choice_label(&value);
        let control = if locked(setting) {
            disabled_pick(shown)
        } else {
            pick(
                choice_opts(offered),
                Opt {
                    value,
                    label: shown,
                },
                move |o| Message::SetChoice(setting, o.value),
            )
        };
        col = col.push(setting_row(
            label(name, !locked(setting)),
            control,
            plain_value(""),
        ));
    }
    if caps.cpu.boost {
        let on = p.boost.unwrap_or(true);
        let enabled = !locked(Setting::Boost);
        let toggle = toggler(on).on_toggle_maybe(enabled.then_some(Message::SetBoost));
        let value = if on { "On" } else { "Off" };
        col = col.push(setting_row(
            label("CPU boost", enabled),
            toggle.into(),
            plain_value(value),
        ));
    }
    if let Some((lo, hi)) = caps.cpu.clock_mhz {
        let mhz = p.max_clock_mhz.unwrap_or(hi).clamp(lo, hi);
        let enabled = !locked(Setting::MaxClock);
        let control = if enabled {
            slider(lo..=hi, mhz, Message::SetMaxClock)
                .step(100u32)
                .into()
        } else {
            still_slider(&(i64::from(lo)..=i64::from(hi)), i64::from(mhz))
        };
        let ghz = format!("{:.1}", f64::from(mhz) / 1000.0);
        let value = if enabled {
            value_box(edit, ValueKey::MaxClock, ghz, "GHz")
        } else {
            plain_value(format!("{ghz} GHz"))
        };
        col = col.push(setting_row(label("Max CPU clock", enabled), control, value));
    }
    if caps.undervolt {
        let n = p.undervolt.unwrap_or(0).clamp(env.undervolt_min, 0);
        let control = slider(env.undervolt_min..=0, n, Message::SetUndervolt).into();
        col = col.push(setting_row(
            label("Undervolt", true),
            control,
            value_box(edit, ValueKey::Undervolt, undervolt_text(n), ""),
        ));
    }
    col.into()
}

fn gfx_rows<'a>(
    p: &'a Profile,
    env: Envelope,
    caps: &Capabilities,
    edit: Option<&'a ValueEdit>,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(18);
    if caps.gfx_clock {
        col = col
            .push(opt_row(
                p,
                env,
                edit,
                "Min graphics clock",
                Choice::GfxMin,
                "MHz",
                true,
            ))
            .push(opt_row(
                p,
                env,
                edit,
                "Max graphics clock",
                Choice::GfxMax,
                "MHz",
                true,
            ));
    }
    col.into()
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
    responsive(move |size| scroll(settings_rows(app, size.width < SETTINGS_NARROW)).into()).into()
}

fn theme_row(app: &App) -> Element<'_, Message> {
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
    row![
        seg("System", ThemePref::System),
        seg("Light", ThemePref::Light),
        seg("Dark", ThemePref::Dark)
    ]
    .spacing(6)
    .into()
}

fn scale_row(app: &App) -> Element<'_, Message> {
    let cur = app.prefs.scale_percent();
    let mut choices = prefs::SCALE_CHOICES.to_vec();
    if !choices.contains(&cur) {
        choices.push(cur);
        choices.sort_unstable();
    }
    let opt = |n: u16| Opt {
        value: n,
        label: format!("{n}%"),
    };
    pick(choices.into_iter().map(opt).collect(), opt(cur), |o| {
        Message::SetScale(o.value)
    })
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
    let theme = theme_row(app);
    let start_at_login = toggler(app.autostart.unwrap_or(false))
        .on_toggle_maybe(app.autostart.map(|_| Message::SetAutostart));
    let mut general = vec![
        field("Theme", theme),
        field("Scale", scale_row(app)),
        field("Start at login", start_at_login.into()),
    ];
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
    scroll(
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
    use super::*;
    use crate::app::Section;
    use std::collections::BTreeMap;
    use tdp_core::access::PowerAccess;
    use tdp_core::cpufreq::Setting;
    use tdp_core::ipc::Status;

    fn status(gfx: bool, power_modes: &[&str], eprefs: &[&str]) -> Status {
        let v = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        Status {
            mode: Mode::Auto,
            active_profile: "balanced".into(),
            on_ac: Some(true),
            cpu_model: String::new(),
            cpu_class: tdp_core::cpu::CpuClass::U,
            dry_run: false,
            last_apply: None,
            apply_pending: false,
            info: None,
            info_error: None,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities {
                cpu: tdp_core::cpufreq::CpuCaps {
                    driver: None,
                    power_modes: v(power_modes),
                    energy_prefs: v(eprefs),
                    governors: v(&["ondemand", "performance"]),
                    boost: true,
                    clock_mhz: Some((1400, 3700)),
                },
                gfx_clock: gfx,
                ..Default::default()
            },
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: BTreeMap::new(),
            power_access: Some(PowerAccess::Available),
        }
    }

    #[test]
    fn access_labels() {
        let with = |a, err: Option<&str>| {
            let mut s = status(false, &[], &[]);
            s.power_access = Some(a);
            s.last_apply = Some(tdp_core::ipc::ApplyRecord {
                error: err.map(Into::into),
                ..Default::default()
            });
            s
        };
        let sb = with(PowerAccess::SecureBoot, None);
        assert_eq!(access_label(&sb), Some("Blocked by Secure Boot"));
        let failed = with(PowerAccess::RestartPending, Some("boom"));
        assert_eq!(access_label(&failed), Some("Restart to enable"));
        assert_eq!(apply_problem(&failed), None, "the label explains it");
        let failed = with(PowerAccess::NotSetUp, Some("boom"));
        assert_eq!(access_label(&failed), Some("Run Repair to enable"));
        assert_eq!(apply_problem(&failed), None);
        // Limits that apply without access need no label.
        let works = with(PowerAccess::NotSetUp, None);
        assert_eq!(access_label(&works), None);
        assert_eq!(apply_problem(&works), None);
        let plain = with(PowerAccess::Available, Some("boom"));
        assert_eq!(access_label(&plain), None);
        assert_eq!(
            apply_problem(&plain).as_deref(),
            Some("Applying the profile failed: boom")
        );
    }

    #[test]
    fn visible_sections_follow_capabilities() {
        let picasso = Ok(status(true, &[], &[]));
        assert_eq!(
            visible_sections(&picasso),
            [Section::Power, Section::Cpu, Section::Graphics]
        );
        let phoenix = Ok(status(false, &["balanced"], &["power"]));
        assert_eq!(visible_sections(&phoenix), [Section::Power, Section::Cpu]);
        assert_eq!(visible_sections(&Err("down".into())), [Section::Power]);
        let mut bare = status(false, &[], &[]);
        bare.capabilities.cpu = tdp_core::cpufreq::CpuCaps::default();
        assert_eq!(visible_sections(&Ok(bare)), [Section::Power]);
    }

    #[test]
    fn lock_label_joins_tools() {
        let mut locks = BTreeMap::new();
        assert_eq!(lock_label(&locks), None);
        locks.insert(Setting::PowerMode, "asusd".to_string());
        locks.insert(Setting::Governor, "TLP".to_string());
        locks.insert(Setting::Boost, "TLP".to_string());
        assert_eq!(lock_label(&locks).as_deref(), Some("Managed by TLP, asusd"));
    }

    #[test]
    fn undervolt_text_uses_a_real_minus() {
        assert_eq!(undervolt_text(-10), "\u{2212}10");
        assert_eq!(undervolt_text(0), "0");
    }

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
            // About keeps its "SMU access" row and the ryzen_smu credit.
            let smu = if name == "about.rs" { "" } else { "smu" };
            for lit in literals {
                let l = lit.to_lowercase();
                for banned in [
                    "stapm", "ppt", "tctl", "package", "built-in", "●", "✓", "🔒", smu,
                ] {
                    assert!(
                        banned.is_empty() || !l.contains(banned),
                        "{name} UI text {lit:?} contains {banned:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn mode_options_auto_and_manual() {
        let cfg = Config::parse(tdp_core::config::DEFAULT_CONFIG_TOML).unwrap();
        let auto_status = status(false, &[], &[]);
        let (opts, sel) = mode_options(&cfg, &auto_status);
        assert_eq!(sel.value, None);
        assert_eq!(sel.label, "Auto (Balanced)");
        assert_eq!(opts[0], sel);
        assert!(opts.iter().any(|o| o.value.as_deref() == Some("silent")));
        assert!(opts.iter().any(|o| o.value.as_deref() == Some("balanced")));
        assert!(
            opts.iter()
                .any(|o| o.value.as_deref() == Some("performance"))
        );

        let mut manual_status = status(false, &[], &[]);
        manual_status.mode = Mode::Manual;
        manual_status.active_profile = "performance".into();
        let (opts, sel) = mode_options(&cfg, &manual_status);
        assert_eq!(opts[0].value, None);
        assert_eq!(opts[0].label, "Auto");
        assert_eq!(sel.value.as_deref(), Some("performance"));
        assert_eq!(sel.label, "Performance");
    }

    #[test]
    fn hardware_names_from_about_and_status_fallback() {
        let about_both = vec![
            ("Processor", "AMD Ryzen 5 PRO 3500U".into()),
            ("Graphics", "Radeon Vega Mobile".into()),
        ];
        assert_eq!(
            hardware_names(&about_both, None),
            (
                Some("AMD Ryzen 5 PRO 3500U".into()),
                Some("Radeon Vega Mobile".into())
            )
        );

        let about_cpu_only = vec![("Processor", "AMD Ryzen 7 5800H".into())];
        assert_eq!(
            hardware_names(&about_cpu_only, None),
            (Some("AMD Ryzen 7 5800H".into()), None)
        );

        let mut st = status(false, &[], &[]);
        st.cpu_model = "AMD Ryzen 7 7840U w/ Radeon 780M Graphics".into();
        assert_eq!(
            hardware_names(&[], Some(&st)),
            (
                Some("AMD Ryzen 7 7840U".into()),
                Some("Radeon 780M Graphics".into())
            )
        );
    }
}
