//! The window's three tabs, laid out after mockup v9.

use crate::app::{App, Loaded, Message, Tab};
use crate::edit::{self, Field};
use crate::prefs::ThemePref;
use crate::widgets::{Gauge, Graph, Icon, axis_max, icon, secondary_text};
use iced::widget::{
    Column, button, canvas, column, container, pick_list, radio, row, rule, scrollable, slider,
    space, text, text_input, tooltip,
};
use iced::{Alignment, Border, Element, Font, Length, Theme, font};
use std::fmt;
use std::time::Instant;
use tdp_core::config::{Config, Profile};
use tdp_core::envelope::Envelope;
use tdp_core::mode::Mode;

const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..Font::DEFAULT
};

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
    cfg.profiles.keys().map(|k| profile_opt(k)).collect()
}

fn muted(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(secondary_text(theme)),
    }
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> container::Container<'a, Message> {
    container(content).padding(14).style(|t: &Theme| {
        let p = t.extended_palette();
        container::Style {
            background: Some(p.background.weakest.color.into()),
            border: Border {
                color: p.background.weak.color,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        }
    })
}

/// Looks like a pick list that cannot be opened.
fn disabled_pick(label: String) -> Element<'static, Message> {
    container(text(label).style(muted))
        .padding([5, 10])
        .style(|t: &Theme| container::Style {
            border: Border {
                color: t.extended_palette().background.weak.color,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

fn title(label: &str) -> text::Text<'_> {
    text(label).font(BOLD).size(14)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let page = match app.tab {
        Tab::Status => status(app),
        Tab::Profiles => with_config(app, profiles),
        Tab::Settings => with_config(app, settings),
    };
    let mut col = column![
        tab_bar(app.tab),
        rule::horizontal(1),
        container(page).padding(16).height(Length::Fill)
    ];
    if let Some(bar) = bottom_bar(app) {
        col = col.push(rule::horizontal(1)).push(bar);
    }
    col.into()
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
        tab("Settings", Tab::Settings)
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
                    .style(button::secondary)
                    .on_press(Message::ConfirmClose(false))
                    .into(),
                button("Close")
                    .style(button::primary)
                    .on_press(Message::ConfirmClose(true))
                    .into(),
            ],
        ));
    }
    if app.tab == Tab::Status || (!app.is_dirty() && app.notice.is_none()) {
        return None;
    }
    let left = app.notice.clone().unwrap_or_else(|| {
        if app.needs_comment_warning() {
            "Saving replaces the comments in config.toml".into()
        } else {
            "Unsaved changes".into()
        }
    });
    let buttons = if app.is_dirty() {
        vec![
            button("Discard")
                .style(button::secondary)
                .on_press(Message::Discard)
                .into(),
            button("Save")
                .style(button::primary)
                .on_press_maybe((!app.saving).then_some(Message::Save))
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
                .style(button::secondary)
                .on_press(Message::Reload)
        ]
        .spacing(12)
        .into(),
        (Ok(_), None) => space().into(),
    }
}

fn status(app: &App) -> Element<'_, Message> {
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

    let st = app.status.as_ref().ok();
    let mode = st.map(|s| s.mode);
    let active = st.map(|s| s.active_profile.as_str());
    let picker: Element<'_, Message> = match (st, app.loaded.as_ref()) {
        (Some(s), Ok(l)) if s.mode == Mode::Manual => pick_list(
            profile_opts(&l.cfg),
            Some(profile_opt(&s.active_profile)),
            |o: Opt<String>| Message::PickManual(o.value),
        )
        .into(),
        _ => disabled_pick(active.map_or_else(|| "–".into(), edit::display_name)),
    };
    let to_msg = |m: Mode| match m {
        Mode::Auto => Message::ModeAuto,
        Mode::Manual => Message::ModeManual,
    };
    col = col.push(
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
        .width(Length::Fill),
    );

    col = col.push(readings(app));
    scrollable(col).into()
}

#[expect(clippy::cast_precision_loss, reason = "watts and °C are small")]
fn readings(app: &App) -> Element<'_, Message> {
    let st = app.status.as_ref().ok();
    let mut parts: Vec<Element<'_, Message>> = Vec::new();
    let fast_max = app.loaded.as_ref().map_or(30, |l| l.env.fast_max_w);
    let power_max = axis_max(fast_max, 5);
    let power_now = st.and(app.power.fresh(Instant::now()));
    let gauge = |label, g: Gauge| {
        card(column![title(label), canvas(g).width(Length::Fill).height(190)].spacing(4))
            .width(Length::Fill)
    };
    parts.push(Element::from(
        row![
            gauge(
                "Temperature",
                Gauge {
                    value: app.temp.fresh(Instant::now()),
                    max: 100.0,
                    unit: "°C",
                    decimals: 0,
                }
            ),
            gauge(
                "Power usage",
                Gauge {
                    value: power_now,
                    max: power_max as f32,
                    unit: "Watts",
                    decimals: 1,
                }
            ),
        ]
        .spacing(12),
    ));

    let now = Instant::now();
    let profile: Option<&Profile> = app.active_profile();
    let graph = |label, g: Graph| {
        card(column![title(label), canvas(g).width(Length::Fill).height(180)].spacing(4))
            .width(Length::Fill)
    };
    parts.push(Element::from(
        row![
            graph(
                "Temperature",
                Graph {
                    points: app.temp.points(now),
                    y_min: 20,
                    y_max: 100,
                    step: 20,
                    limit: profile.map(|p| p.temp_c as f32),
                    unit: "°C",
                }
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
                    step: 5,
                    limit: profile.map(|p| p.stapm_w as f32),
                    unit: "W",
                }
            ),
        ]
        .spacing(12),
    ));
    Column::with_children(parts).spacing(12).into()
}

fn profiles<'a>(app: &'a App, loaded: &'a Loaded, cfg: &'a Config) -> Element<'a, Message> {
    let new = button(
        row![icon(Icon::Plus, 14.0), text("New")]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .padding([4, 10])
    .style(button::secondary)
    .on_press(Message::New);
    let header = row![title("Profiles"), space::horizontal(), new]
        .align_y(Alignment::Center)
        .padding([4, 4]);
    let items = cfg.profiles.keys().map(|name| profile_row(app, cfg, name));
    let list = card(
        column![
            header,
            rule::horizontal(1),
            scrollable(Column::with_children(items).spacing(2)).height(Length::Fill)
        ]
        .spacing(6),
    )
    .padding(6)
    .width(250);

    let editor: Element<'a, Message> = match cfg.profiles.get(&app.selected) {
        Some(p) => editor(&app.selected, p, &loaded.env),
        None => space().into(),
    };
    row![list, card(editor).width(Length::Fill)]
        .spacing(12)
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
                style.background = Some(t.extended_palette().background.weak.color.into());
            }
            style.border.radius = 6.0.into();
            style
        })
        .on_press(Message::Select(name.into()))
        .into()
}

#[expect(clippy::cast_precision_loss, reason = "watts are small")]
fn editor<'a>(name: &'a str, p: &'a Profile, env: &Envelope) -> Element<'a, Message> {
    let mut head = row![
        text(edit::display_name(name)).font(BOLD).size(20),
        space::horizontal()
    ]
    .align_y(Alignment::Center);
    if edit::is_builtin(name) {
        head = head.push(
            button("Reset to default")
                .style(button::secondary)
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
        .chain(cfg.profiles.keys().map(|k| Opt {
            value: Some(k.clone()),
            label: edit::display_name(k),
        }))
        .collect();
    let low_sel = d.low_battery_profile.as_ref().map_or_else(off, |k| Opt {
        value: Some(k.clone()),
        label: edit::display_name(k),
    });
    let low = pick_list(low_opts, Some(low_sel), |o| Message::SetLowBattery(o.value));
    let pct = d.low_battery_percent.unwrap_or(20);
    let pct_opt = |n: u8| Opt {
        value: n,
        label: format!("{n} %"),
    };
    let low_at: Element<'_, Message> = if d.low_battery_profile.is_some() {
        pick_list(
            edit::choices_with(&edit::LOW_BATTERY_CHOICES, pct)
                .into_iter()
                .map(pct_opt)
                .collect::<Vec<_>>(),
            Some(pct_opt(pct)),
            |o| Message::SetLowPercent(o.value),
        )
        .into()
    } else {
        disabled_pick(pct_opt(pct).label)
    };
    (low.into(), low_at)
}

fn settings<'a>(app: &'a App, _loaded: &'a Loaded, cfg: &'a Config) -> Element<'a, Message> {
    let d = &cfg.daemon;
    let field = |label: &'static str, control: Element<'a, Message>| -> Element<'a, Message> {
        row![text(label).width(220), control]
            .spacing(12)
            .padding([12, 0])
            .align_y(Alignment::Center)
            .into()
    };
    let seg = |label: &'static str, t: ThemePref| {
        button(label)
            .padding([5, 14])
            .style(if app.prefs.theme == t {
                button::primary
            } else {
                button::secondary
            })
            .on_press(Message::SetTheme(t))
    };
    let theme = row![
        seg("System", ThemePref::System),
        seg("Light", ThemePref::Light),
        seg("Dark", ThemePref::Dark)
    ];
    let ac = pick_list(profile_opts(cfg), Some(profile_opt(&d.ac_profile)), |o| {
        Message::SetAc(o.value)
    });
    let battery = pick_list(
        profile_opts(cfg),
        Some(profile_opt(&d.battery_profile)),
        |o| Message::SetBattery(o.value),
    );
    let (low, low_at) = low_battery(cfg);
    let secs_opt = |n: u64| Opt {
        value: n,
        label: format!("{n} s"),
    };
    let reapply = pick_list(
        edit::choices_with(&edit::REAPPLY_CHOICES, d.reapply_interval_secs)
            .into_iter()
            .map(secs_opt)
            .collect::<Vec<_>>(),
        Some(secs_opt(d.reapply_interval_secs)),
        |o| Message::SetReapply(o.value),
    );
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
    let rows = [
        field("Theme", theme.into()),
        field("Profile on AC", ac.into()),
        field("Profile on battery", battery.into()),
        field("Profile on low battery", low),
        field("Low battery at", low_at),
        field("Reapply limits every", reapply.into()),
        field("Default mode", default_mode.into()),
    ];
    let mut col = Column::new();
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            col = col.push(rule::horizontal(1));
        }
        col = col.push(r);
    }
    scrollable(card(col).width(Length::Fill)).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ui_copy_has_no_technical_terms_or_symbols() {
        let full = include_str!("view.rs");
        let src = &full[..full.find("#[cfg(test)]").unwrap()];
        let literals: Vec<&str> = src.split('"').skip(1).step_by(2).collect();
        for lit in literals {
            let l = lit.to_lowercase();
            for banned in [
                "stapm", "ppt", "tctl", "package", "built-in", "●", "✓", "🔒",
            ] {
                assert!(!l.contains(banned), "UI text {lit:?} contains {banned:?}");
            }
        }
    }
}
