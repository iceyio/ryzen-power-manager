//! Canvas widgets: the round gauges, the history graphs and the small
//! line icons from the mockup.

use iced::alignment::Vertical;
use iced::mouse::{self, Cursor};
use iced::widget::canvas::{
    self, Action, Event, Frame, Geometry, LineCap, LineJoin, Path, Stroke, Text, path::Arc,
};
use iced::widget::text::Alignment;
use iced::{Color, Element, Font, Length, Point, Radians, Rectangle, Renderer, Theme, font};
use std::f32::consts::PI;

pub fn gauge_fraction(value: f32, max: f32) -> f32 {
    if max <= 0.0 {
        return 0.0;
    }
    (value / max).clamp(0.0, 1.0)
}

/// `value` rounded up to a multiple of `step`.
pub fn axis_max(value: u32, step: u32) -> u32 {
    value.div_ceil(step) * step
}

/// Axis top and tick spacing for a power limit so the plot has ~5–7 labels.
pub fn power_axis_scale(fast_max_w: u32) -> (u32, u32) {
    let step = if fast_max_w > 100 {
        25
    } else if fast_max_w > 60 {
        15
    } else if fast_max_w > 35 {
        10
    } else {
        5
    };
    (axis_max(fast_max_w, step), step)
}

pub fn ticks(min: u32, max: u32, step: u32) -> Vec<u32> {
    (min..=max).step_by(step as usize).collect()
}

/// x position of a sample `secs_ago` old; the oldest edge is `left`.
pub fn x_at(secs_ago: f32, window_secs: f32, left: f32, width: f32) -> f32 {
    left + width * (1.0 - secs_ago / window_secs)
}

/// The point whose age is closest to `secs_ago`.
pub fn nearest(points: &[(f32, f32)], secs_ago: f32) -> Option<(f32, f32)> {
    points
        .iter()
        .copied()
        .min_by(|a, b| (a.0 - secs_ago).abs().total_cmp(&(b.0 - secs_ago).abs()))
}

/// Surface colours from the mockup, for the dark and light themes.
pub struct Surfaces {
    /// Cards.
    pub panel: Color,
    /// Inputs and buttons inside cards.
    pub well: Color,
    pub border: Color,
    /// The empty part of a gauge.
    pub track: Color,
    pub grid: Color,
}

pub fn surfaces(theme: &Theme) -> Surfaces {
    let rgb = Color::from_rgb8;
    if theme.extended_palette().is_dark {
        Surfaces {
            panel: rgb(0x26, 0x27, 0x2b),
            well: rgb(0x18, 0x19, 0x1b),
            border: rgb(0x34, 0x36, 0x3b),
            track: rgb(0x3a, 0x3c, 0x41),
            grid: rgb(0x30, 0x30, 0x30),
        }
    } else {
        Surfaces {
            panel: Color::WHITE,
            well: rgb(0xf0, 0xf0, 0xf0),
            border: rgb(0xdc, 0xdc, 0xdc),
            track: rgb(0xe3, 0xe3, 0xe3),
            grid: rgb(0xe7, 0xe7, 0xe7),
        }
    }
}

pub fn secondary_text(theme: &Theme) -> Color {
    theme.palette().text.scale_alpha(0.6)
}

fn label(content: String, position: Point, size: f32, color: Color) -> Text {
    Text {
        content,
        position,
        size: size.into(),
        color,
        ..Text::default()
    }
}

/// A round 270° gauge with the value in the middle.
pub struct Gauge {
    pub value: Option<f32>,
    pub max: f32,
    pub unit: &'static str,
    pub decimals: usize,
}

impl<Message> canvas::Program<Message> for Gauge {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        const WIDTH: f32 = 14.0;
        let mut frame = Frame::new(renderer, bounds.size());
        let center = frame.center();
        let radius = (frame.width().min(frame.height()) / 2.0 - WIDTH).max(1.0);
        let start = 0.75 * PI; // 135°, bottom left
        let sweep = 1.5 * PI; // 270°
        let arc = |to: f32| {
            Path::new(|b| {
                b.arc(Arc {
                    center,
                    radius,
                    start_angle: Radians(start),
                    end_angle: Radians(start + to),
                });
            })
        };
        let stroke = |color| Stroke {
            width: WIDTH,
            line_cap: LineCap::Round,
            ..Stroke::default().with_color(color)
        };
        frame.stroke(&arc(sweep), stroke(surfaces(theme).track));
        if let Some(v) = self.value {
            let frac = gauge_fraction(v, self.max);
            if frac > 0.0 {
                frame.stroke(&arc(sweep * frac), stroke(theme.palette().primary));
            }
        }
        let value = self
            .value
            .map_or_else(|| "–".to_string(), |v| format!("{v:.*}", self.decimals));
        frame.fill_text(Text {
            align_x: Alignment::Center,
            align_y: Vertical::Center,
            font: Font {
                weight: font::Weight::Bold,
                ..Font::default()
            },
            ..label(value, center, 36.0, theme.palette().text)
        });
        frame.fill_text(Text {
            align_x: Alignment::Center,
            align_y: Vertical::Top,
            ..label(
                self.unit.into(),
                Point::new(center.x, center.y + 24.0),
                13.0,
                secondary_text(theme),
            )
        });
        vec![frame.into_geometry()]
    }
}

/// Five minutes of history. Hovering shows the
/// value under the cursor.
pub struct Graph {
    /// `(seconds ago, value)`.
    pub points: Vec<(f32, f32)>,
    pub y_min: u32,
    pub y_max: u32,
    pub step: u32,
    pub unit: &'static str,
}

const WINDOW_SECS: f32 = 300.0;

const LEFT: f32 = 34.0;
const TOP: f32 = 8.0;
const BOTTOM: f32 = 8.0;
const RIGHT: f32 = 8.0;

impl Graph {
    #[expect(clippy::cast_precision_loss, reason = "axis values are small")]
    fn draw_axes(&self, frame: &mut Frame, width: f32, height: f32, theme: &Theme) {
        let grid = surfaces(theme).grid;
        let muted = secondary_text(theme);
        for t in ticks(self.y_min, self.y_max, self.step) {
            let y = self.y_at(t as f32, TOP, height);
            frame.stroke(
                &Path::line(Point::new(LEFT, y), Point::new(LEFT + width, y)),
                Stroke::default().with_color(grid).with_width(1.0),
            );
            frame.fill_text(Text {
                align_x: Alignment::Right,
                align_y: Vertical::Center,
                ..label(t.to_string(), Point::new(LEFT - 6.0, y), 11.0, muted)
            });
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "axis values are small")]
    fn y_at(&self, v: f32, top: f32, height: f32) -> f32 {
        let (lo, hi) = (self.y_min as f32, self.y_max as f32);
        top + height * (1.0 - ((v - lo) / (hi - lo).max(1.0)).clamp(0.0, 1.0))
    }
}

/// "12 s ago" or "2 min 5 s ago".
pub fn ago(secs: f32) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "ages are 0..300 s"
    )]
    let n = secs.round().max(0.0) as u32;
    if n < 60 {
        format!("{n} s ago")
    } else {
        format!("{} min {} s ago", n / 60, n % 60)
    }
}

impl<Message> canvas::Program<Message> for Graph {
    /// The cursor's x inside the graph, while hovering.
    type State = Option<f32>;

    fn update(
        &self,
        state: &mut Option<f32>,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Message>> {
        let Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) = event
        else {
            return None;
        };
        let x = cursor.position_in(bounds).map(|p| p.x);
        (x != *state).then(|| {
            *state = x;
            Action::request_redraw()
        })
    }

    fn draw(
        &self,
        state: &Option<f32>,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let width = (frame.width() - LEFT - RIGHT).max(1.0);
        let height = (frame.height() - TOP - BOTTOM).max(1.0);
        let palette = theme.palette();
        let muted = secondary_text(theme);

        self.draw_axes(&mut frame, width, height, theme);

        let at = |(ago, v): (f32, f32)| {
            Point::new(
                x_at(ago, WINDOW_SECS, LEFT, width),
                self.y_at(v, TOP, height),
            )
        };
        if self.points.len() > 1 {
            let line = Path::new(|b| {
                let mut pts = self.points.iter().copied().map(at);
                if let Some(first) = pts.next() {
                    b.move_to(first);
                    pts.for_each(|p| b.line_to(p));
                }
            });
            frame.stroke(
                &line,
                Stroke {
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                        .with_color(palette.primary)
                        .with_width(2.0)
                },
            );
        }

        let hovered = state
            .filter(|x| (LEFT..=LEFT + width).contains(x))
            .and_then(|x| nearest(&self.points, (1.0 - (x - LEFT) / width) * WINDOW_SECS));
        if let Some(p) = hovered {
            let pos = at(p);
            frame.stroke(
                &Path::line(Point::new(pos.x, TOP), Point::new(pos.x, TOP + height)),
                Stroke::default().with_color(muted).with_width(1.0),
            );
            frame.fill(&Path::circle(pos, 4.0), palette.primary);
            let text = format!("{:.1} {} · {}", p.1, self.unit, ago(p.0));
            let right_half = pos.x > LEFT + width / 2.0;
            frame.fill_text(Text {
                align_x: if right_half {
                    Alignment::Right
                } else {
                    Alignment::Left
                },
                ..label(
                    text,
                    Point::new(pos.x + if right_half { -8.0 } else { 8.0 }, TOP + 2.0),
                    12.0,
                    palette.text,
                )
            });
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _: &Option<f32>,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Pen,
    Trash,
    Plus,
    /// The filled down arrow of a dropdown.
    Caret,
    Wrench,
    Restart,
    Log,
    Chip,
    ResetArrow,
}

/// The wrench's open jaw: a 270° arc.
const WRENCH_HEAD: &[(f32, f32)] = &[
    (20.0, 8.5),
    (19.7, 10.2),
    (18.7, 11.7),
    (17.2, 12.7),
    (15.5, 13.0),
    (13.8, 12.7),
    (12.3, 11.7),
    (11.3, 10.2),
    (11.0, 8.5),
    (11.3, 6.8),
    (12.3, 5.3),
    (13.8, 4.3),
    (15.5, 4.0),
];

/// A clockwise circular arrow's body.
const RESTART_ARC: &[(f32, f32)] = &[
    (20.0, 12.0),
    (19.4, 15.1),
    (17.7, 17.7),
    (15.1, 19.4),
    (12.0, 20.0),
    (8.9, 19.4),
    (6.3, 17.7),
    (4.6, 15.1),
    (4.0, 12.0),
    (4.6, 8.9),
    (6.3, 6.3),
    (8.9, 4.6),
    (12.0, 4.0),
    (15.1, 4.6),
    (17.7, 6.3),
];

/// An anticlockwise circular arrow's body.
const RESET_ARC: &[(f32, f32)] = &[
    (4.0, 12.0),
    (4.6, 15.1),
    (6.3, 17.7),
    (8.9, 19.4),
    (12.0, 20.0),
    (15.1, 19.4),
    (17.7, 17.7),
    (19.4, 15.1),
    (20.0, 12.0),
    (19.4, 8.9),
    (17.7, 6.3),
    (15.1, 4.6),
    (12.0, 4.0),
    (8.9, 4.6),
    (6.3, 6.3),
];

impl Icon {
    /// The mockup's SVG paths as polylines in a 24×24 box.
    fn lines(self) -> &'static [&'static [(f32, f32)]] {
        match self {
            Icon::Plus => &[&[(12.0, 5.0), (12.0, 19.0)], &[(5.0, 12.0), (19.0, 12.0)]],
            Icon::Caret => &[&[(6.0, 9.0), (18.0, 9.0), (12.0, 16.0), (6.0, 9.0)]],
            Icon::Pen => &[
                &[
                    (4.0, 20.0),
                    (8.0, 20.0),
                    (19.0, 9.0),
                    (15.0, 5.0),
                    (4.0, 16.0),
                    (4.0, 20.0),
                ],
                &[(13.5, 6.5), (17.5, 10.5)],
            ],
            Icon::Trash => &[
                &[(4.0, 7.0), (20.0, 7.0)],
                &[(9.0, 7.0), (9.0, 4.0), (15.0, 4.0), (15.0, 7.0)],
                &[(6.0, 7.0), (7.0, 20.0), (17.0, 20.0), (18.0, 7.0)],
                &[(10.0, 11.0), (10.0, 17.0)],
                &[(14.0, 11.0), (14.0, 17.0)],
            ],
            Icon::Wrench => &[WRENCH_HEAD, &[(5.0, 19.0), (12.3, 11.7)]],
            Icon::Restart => &[RESTART_ARC, &[(20.0, 4.0), (20.0, 9.0), (15.0, 9.0)]],
            Icon::ResetArrow => &[RESET_ARC, &[(4.0, 4.0), (4.0, 9.0), (9.0, 9.0)]],
            Icon::Log => &[
                &[
                    (6.0, 3.0),
                    (15.0, 3.0),
                    (19.0, 7.0),
                    (19.0, 21.0),
                    (6.0, 21.0),
                    (6.0, 3.0),
                ],
                &[(15.0, 3.0), (15.0, 7.0), (19.0, 7.0)],
                &[(9.0, 11.0), (16.0, 11.0)],
                &[(9.0, 15.0), (16.0, 15.0)],
                &[(9.0, 19.0), (13.0, 19.0)],
            ],
            Icon::Chip => &[
                &[
                    (7.0, 7.0),
                    (17.0, 7.0),
                    (17.0, 17.0),
                    (7.0, 17.0),
                    (7.0, 7.0),
                ],
                &[
                    (10.0, 10.0),
                    (14.0, 10.0),
                    (14.0, 14.0),
                    (10.0, 14.0),
                    (10.0, 10.0),
                ],
                &[(9.0, 3.0), (9.0, 7.0)],
                &[(15.0, 3.0), (15.0, 7.0)],
                &[(9.0, 17.0), (9.0, 21.0)],
                &[(15.0, 17.0), (15.0, 21.0)],
                &[(3.0, 9.0), (7.0, 9.0)],
                &[(3.0, 15.0), (7.0, 15.0)],
                &[(17.0, 9.0), (21.0, 9.0)],
                &[(17.0, 15.0), (21.0, 15.0)],
            ],
        }
    }
}

/// The icon and its colour.
struct IconProgram(Icon, fn(&Theme) -> Color);

impl<Message> canvas::Program<Message> for IconProgram {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = frame.width().min(frame.height()) / 24.0;
        let path = Path::new(|b| {
            for line in self.0.lines() {
                for (i, &(x, y)) in line.iter().enumerate() {
                    let p = Point::new(x * s, y * s);
                    if i == 0 { b.move_to(p) } else { b.line_to(p) }
                }
            }
        });
        let color = (self.1)(theme);
        if self.0 == Icon::Caret {
            frame.fill(&path, color);
            return vec![frame.into_geometry()];
        }
        frame.stroke(
            &path,
            Stroke {
                width: 2.0 * s,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default().with_color(color)
            },
        );
        vec![frame.into_geometry()]
    }
}

pub fn icon<'a, Message: 'a>(i: Icon, size: f32) -> Element<'a, Message> {
    icon_colored(i, size, |t| t.palette().text)
}

/// An icon in the secondary text colour.
pub fn icon_muted<'a, Message: 'a>(i: Icon, size: f32) -> Element<'a, Message> {
    icon_colored(i, size, secondary_text)
}

pub fn icon_colored<'a, Message: 'a>(
    i: Icon,
    size: f32,
    color: fn(&Theme) -> Color,
) -> Element<'a, Message> {
    canvas::Canvas::new(IconProgram(i, color))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(gauge_fraction(5.1, 25.0), 5.1 / 25.0);
        assert_eq!(
            (
                gauge_fraction(-1.0, 25.0),
                gauge_fraction(40.0, 25.0),
                gauge_fraction(1.0, 0.0)
            ),
            (0.0, 1.0, 0.0)
        );
        assert_eq!(
            (axis_max(30, 5), axis_max(54, 5), axis_max(75, 5)),
            (30, 55, 75)
        );
        assert_eq!(power_axis_scale(30), (30, 5));
        assert_eq!(power_axis_scale(54), (60, 10));
        assert_eq!(power_axis_scale(75), (75, 15));
        assert_eq!(power_axis_scale(120), (125, 25));
        assert_eq!(ticks(20, 100, 20), vec![20, 40, 60, 80, 100]);
        assert_eq!(
            (
                x_at(300.0, 300.0, 30.0, 400.0),
                x_at(0.0, 300.0, 30.0, 400.0)
            ),
            (30.0, 430.0)
        );
        assert_eq!(
            nearest(&[(10.0, 1.0), (5.0, 2.0), (0.0, 3.0)], 6.0),
            Some((5.0, 2.0))
        );
        assert_eq!(nearest(&[], 1.0), None);
    }
}
