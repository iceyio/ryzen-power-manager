//! Canvas widgets: the round gauges, the history graphs and the small
//! line icons from the mockup.

use iced::alignment::Vertical;
use iced::mouse::{self, Cursor};
use iced::widget::canvas::{
    self, Action, Event, Frame, Geometry, LineCap, LineJoin, Path, Stroke, Text, gradient,
    path::Arc,
};
use iced::widget::text::Alignment;
use iced::{Color, Element, Font, Length, Point, Radians, Rectangle, Renderer, Size, Theme, font};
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
            panel: rgb(0xfc, 0xfb, 0xf9),
            well: rgb(0xee, 0xea, 0xe3),
            border: rgb(0xdc, 0xd5, 0xcb),
            track: rgb(0xe4, 0xde, 0xd4),
            grid: rgb(0xea, 0xe5, 0xdd),
        }
    }
}

pub fn secondary_text(theme: &Theme) -> Color {
    let alpha = if theme.extended_palette().is_dark {
        0.6
    } else {
        0.64
    };
    theme.palette().text.scale_alpha(alpha)
}

/// Accent colour for secondary hardware series (battery draw, iGPU).
pub fn secondary_accent(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        Color::from_rgb8(0x5e, 0xa2, 0xff)
    } else {
        Color::from_rgb8(0x24, 0x63, 0xa8)
    }
}

/// Number of lit segments in a horizontal meter.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "segment counts and fractions are small non-negative numbers"
)]
pub fn segmented_lit_count(value: Option<f32>, max: f32, segments: usize) -> usize {
    let Some(v) = value else {
        return 0;
    };
    (gauge_fraction(v, max) * segments as f32).round() as usize
}

/// Maps a value in `[lo, hi]` to a vertical coordinate inside `top..=top+height`.
pub fn y_at(v: f32, lo: f32, hi: f32, top: f32, height: f32) -> f32 {
    top + height * (1.0 - ((v - lo) / (hi - lo).max(1e-3)).clamp(0.0, 1.0))
}

/// Converts raw `(x, y)` points into horizontal-then-vertical step vertices.
pub fn step_points(pts: impl Iterator<Item = Point>) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for p in pts {
        if let Some(prev) = out.last().copied() {
            out.push(Point::new(p.x, prev.y));
        }
        out.push(p);
    }
    out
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
    pub limit: Option<f32>,
    pub compact: bool,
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
        let width = if self.compact { 10.0 } else { 14.0 };
        let value_size = if self.compact { 24.0 } else { 36.0 };
        let unit_size = if self.compact { 11.0 } else { 13.0 };
        let unit_offset = if self.compact { 17.0 } else { 24.0 };
        let mut frame = Frame::new(renderer, bounds.size());
        let center = frame.center();
        let radius = (frame.width().min(frame.height()) / 2.0 - width).max(1.0);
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
            width,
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
        if let Some(lim) = self.limit {
            let angle = start + sweep * gauge_fraction(lim, self.max);
            let (sin, cos) = angle.sin_cos();
            let inner = radius - width * 0.65;
            let outer = radius + width * 0.65;
            let tick = Path::line(
                Point::new(center.x + inner * cos, center.y + inner * sin),
                Point::new(center.x + outer * cos, center.y + outer * sin),
            );
            frame.stroke(
                &tick,
                Stroke {
                    width: 2.0,
                    line_cap: LineCap::Round,
                    ..Stroke::default().with_color(theme.palette().text.scale_alpha(0.75))
                },
            );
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
            ..label(value, center, value_size, theme.palette().text)
        });
        frame.fill_text(Text {
            align_x: Alignment::Center,
            align_y: Vertical::Top,
            ..label(
                self.unit.into(),
                Point::new(center.x, center.y + unit_offset),
                unit_size,
                secondary_text(theme),
            )
        });
        vec![frame.into_geometry()]
    }
}

/// A 180° semi-circular gauge with the value inside.
pub struct HalfArc {
    pub value: Option<f32>,
    pub max: f32,
    pub unit: &'static str,
    pub decimals: usize,
    pub secondary: bool,
}

impl<Message> canvas::Program<Message> for HalfArc {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        const WIDTH: f32 = 10.0;
        let mut frame = Frame::new(renderer, bounds.size());
        let radius = ((frame.width() / 2.0 - WIDTH).min(frame.height() - WIDTH - 14.0)).max(1.0);
        let center = Point::new(
            frame.width() / 2.0,
            (frame.height() - 14.0).max(radius + WIDTH),
        );
        let start = PI;
        let sweep = PI;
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
        let accent = if self.secondary {
            secondary_accent(theme)
        } else {
            theme.palette().primary
        };
        if let Some(v) = self.value {
            let frac = gauge_fraction(v, self.max);
            if frac > 0.0 {
                frame.stroke(&arc(sweep * frac), stroke(accent));
            }
        }
        let value = self
            .value
            .map_or_else(|| "–".to_string(), |v| format!("{v:.*}", self.decimals));
        frame.fill_text(Text {
            align_x: Alignment::Center,
            align_y: Vertical::Bottom,
            font: Font {
                weight: font::Weight::Bold,
                ..Font::default()
            },
            ..label(
                value,
                Point::new(center.x, center.y - 4.0),
                22.0,
                theme.palette().text,
            )
        });
        frame.fill_text(Text {
            align_x: Alignment::Center,
            align_y: Vertical::Top,
            ..label(
                self.unit.into(),
                Point::new(center.x, center.y),
                11.0,
                secondary_text(theme),
            )
        });
        vec![frame.into_geometry()]
    }
}

/// A horizontal segmented bar with optional limit notches.
pub struct SegmentedBar {
    pub value: Option<f32>,
    pub max: f32,
    pub segments: usize,
    pub secondary: bool,
    pub limit_a: Option<f32>,
    pub limit_b: Option<f32>,
}

impl<Message> canvas::Program<Message> for SegmentedBar {
    type State = ();

    #[expect(clippy::cast_precision_loss, reason = "segment counts are small")]
    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let segs = self.segments.max(1);
        let gap = 3.0;
        let total_w = frame.width().max(1.0);
        let seg_w = ((total_w - gap * (segs - 1) as f32) / segs as f32).max(1.0);
        let bar_y = 3.0;
        let bar_h = (frame.height() - 6.0).max(4.0);
        let lit = segmented_lit_count(self.value, self.max, segs);
        let on_color = if self.secondary {
            secondary_accent(theme)
        } else {
            theme.palette().primary
        };
        let off_color = surfaces(theme).track;

        for i in 0..segs {
            let x = i as f32 * (seg_w + gap);
            let color = if i < lit { on_color } else { off_color };
            frame.fill_rectangle(Point::new(x, bar_y), Size::new(seg_w, bar_h), color);
        }

        for (lim, alpha) in [(self.limit_a, 0.85), (self.limit_b, 0.45)] {
            if let Some(l) = lim
                && self.max > 0.0
            {
                let x =
                    (gauge_fraction(l, self.max) * total_w).clamp(1.0, (total_w - 1.0).max(1.0));
                frame.stroke(
                    &Path::line(Point::new(x, 0.0), Point::new(x, frame.height())),
                    Stroke::default()
                        .with_color(theme.palette().text.scale_alpha(alpha))
                        .with_width(1.8),
                );
            }
        }
        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeriesKind {
    Line,
    Area { fill_alpha: f32 },
    Step,
    Bars { fill_alpha: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesColor {
    Primary,
    Secondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesAxis {
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct LimitLine {
    pub value: f32,
    pub tag: Option<String>,
    pub faint: bool,
}

#[derive(Debug, Clone)]
pub struct Series {
    /// `(seconds ago, value)`.
    pub points: Vec<(f32, f32)>,
    pub kind: SeriesKind,
    pub color: SeriesColor,
    pub axis: SeriesAxis,
    pub unit: &'static str,
    pub decimals: usize,
}

/// Five minutes of history with one or more series and hover crosshair.
pub struct Chart {
    pub y_min: u32,
    pub y_max: u32,
    pub step: u32,
    pub right_axis: Option<(u32, u32, u32)>,
    pub limit_lines: Vec<LimitLine>,
    pub series: Vec<Series>,
}

const WINDOW_SECS: f32 = 300.0;

const LEFT: f32 = 32.0;
const TOP: f32 = 8.0;
const BOTTOM: f32 = 8.0;
const RIGHT_PLAIN: f32 = 8.0;
const RIGHT_AXIS: f32 = 30.0;

impl Chart {
    fn right_pad(&self) -> f32 {
        if self.right_axis.is_some() {
            RIGHT_AXIS
        } else {
            RIGHT_PLAIN
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "axis values are small")]
    fn draw_axes(&self, frame: &mut Frame, width: f32, height: f32, theme: &Theme) {
        let grid = surfaces(theme).grid;
        let muted = secondary_text(theme);
        let (lo, hi) = (self.y_min as f32, self.y_max as f32);
        for t in ticks(self.y_min, self.y_max, self.step) {
            let y = y_at(t as f32, lo, hi, TOP, height);
            frame.stroke(
                &Path::line(Point::new(LEFT, y), Point::new(LEFT + width, y)),
                Stroke::default().with_color(grid).with_width(1.0),
            );
            frame.fill_text(Text {
                align_x: Alignment::Right,
                align_y: Vertical::Center,
                ..label(t.to_string(), Point::new(LEFT - 6.0, y), 10.5, muted)
            });
        }
        if let Some((r_min, r_max, r_step)) = self.right_axis {
            let (r_lo, r_hi) = (r_min as f32, r_max as f32);
            for t in ticks(r_min, r_max, r_step) {
                let y = y_at(t as f32, r_lo, r_hi, TOP, height);
                frame.fill_text(Text {
                    align_x: Alignment::Left,
                    align_y: Vertical::Center,
                    ..label(
                        t.to_string(),
                        Point::new(LEFT + width + 5.0, y),
                        10.5,
                        muted,
                    )
                });
            }
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "axis values are small")]
    fn draw_limits(&self, frame: &mut Frame, width: f32, height: f32, theme: &Theme) {
        let (lo, hi) = (self.y_min as f32, self.y_max as f32);
        let text_color = theme.palette().text;
        let muted = secondary_text(theme);
        for lim in &self.limit_lines {
            if lim.value < lo || lim.value > hi {
                continue;
            }
            let y = y_at(lim.value, lo, hi, TOP, height);
            let alpha = if lim.faint { 0.35 } else { 0.62 };
            let dash = if lim.faint { 3.0 } else { 5.0 };
            let gap = 4.0;
            let mut x = LEFT;
            while x < LEFT + width {
                let x2 = (x + dash).min(LEFT + width);
                frame.stroke(
                    &Path::line(Point::new(x, y), Point::new(x2, y)),
                    Stroke::default()
                        .with_color(text_color.scale_alpha(alpha))
                        .with_width(1.1),
                );
                x += dash + gap;
            }
            if let Some(tag) = &lim.tag {
                let ty = if y < TOP + 12.0 { y + 10.0 } else { y - 4.0 };
                frame.fill_text(Text {
                    align_x: Alignment::Right,
                    align_y: Vertical::Bottom,
                    ..label(tag.clone(), Point::new(LEFT + width - 3.0, ty), 10.0, muted)
                });
            }
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "axis and sample counts are small"
    )]
    fn bounds_for(&self, axis: SeriesAxis) -> (f32, f32) {
        match (axis, self.right_axis) {
            (SeriesAxis::Right, Some((lo, hi, _))) => (lo as f32, hi as f32),
            _ => (self.y_min as f32, self.y_max as f32),
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "sample counts are small")]
    fn draw_series(&self, frame: &mut Frame, width: f32, height: f32, theme: &Theme) {
        let bottom_y = TOP + height;
        for sr in &self.series {
            if sr.points.is_empty() {
                continue;
            }
            let (lo, hi) = self.bounds_for(sr.axis);
            let color = match sr.color {
                SeriesColor::Primary => theme.palette().primary,
                SeriesColor::Secondary => secondary_accent(theme),
            };
            let to_pt = |(ago, v): (f32, f32)| {
                Point::new(
                    x_at(ago, WINDOW_SECS, LEFT, width),
                    y_at(v, lo, hi, TOP, height),
                )
            };
            match sr.kind {
                SeriesKind::Bars { fill_alpha } => {
                    let bar_w = ((width / sr.points.len() as f32) * 0.62).max(2.0);
                    let fill = color.scale_alpha(fill_alpha);
                    for p in sr.points.iter().copied().map(to_pt) {
                        let bh = (bottom_y - p.y).max(1.5);
                        frame.fill_rectangle(
                            Point::new(p.x - bar_w / 2.0, bottom_y - bh),
                            Size::new(bar_w, bh),
                            fill,
                        );
                    }
                }
                SeriesKind::Step if sr.points.len() > 1 => {
                    let verts = step_points(sr.points.iter().copied().map(to_pt));
                    let path = Path::new(|b| {
                        let mut it = verts.iter().copied();
                        if let Some(first) = it.next() {
                            b.move_to(first);
                            it.for_each(|p| b.line_to(p));
                        }
                    });
                    frame.stroke(&path, Stroke::default().with_color(color).with_width(1.9));
                }
                SeriesKind::Area { fill_alpha } if sr.points.len() > 1 => {
                    let pts: Vec<Point> = sr.points.iter().copied().map(to_pt).collect();
                    if let (Some(first), Some(last)) = (pts.first().copied(), pts.last().copied()) {
                        let area = Path::new(|b| {
                            b.move_to(Point::new(first.x, bottom_y));
                            for p in &pts {
                                b.line_to(*p);
                            }
                            b.line_to(Point::new(last.x, bottom_y));
                            b.close();
                        });
                        frame.fill(&area, color.scale_alpha(fill_alpha));
                    }
                    let line = Path::new(|b| {
                        let mut it = pts.iter().copied();
                        if let Some(first) = it.next() {
                            b.move_to(first);
                            it.for_each(|p| b.line_to(p));
                        }
                    });
                    frame.stroke(
                        &line,
                        Stroke {
                            line_join: LineJoin::Round,
                            ..Stroke::default().with_color(color).with_width(2.0)
                        },
                    );
                }
                SeriesKind::Line | SeriesKind::Area { .. } | SeriesKind::Step
                    if sr.points.len() > 1 =>
                {
                    let line = Path::new(|b| {
                        let mut it = sr.points.iter().copied().map(to_pt);
                        if let Some(first) = it.next() {
                            b.move_to(first);
                            it.for_each(|p| b.line_to(p));
                        }
                    });
                    frame.stroke(
                        &line,
                        Stroke {
                            line_join: LineJoin::Round,
                            ..Stroke::default().with_color(color).with_width(2.0)
                        },
                    );
                }
                _ => {}
            }
        }
    }

    fn draw_hover(
        &self,
        frame: &mut Frame,
        width: f32,
        height: f32,
        theme: &Theme,
        hover_x: Option<f32>,
    ) {
        let Some(hx) = hover_x.filter(|x| (LEFT..=LEFT + width).contains(x)) else {
            return;
        };
        let target_ago = (1.0 - (hx - LEFT) / width) * WINDOW_SECS;
        let muted = secondary_text(theme);
        let mut line_x: Option<f32> = None;
        let mut parts: Vec<String> = Vec::new();

        for sr in &self.series {
            let Some(p) = nearest(&sr.points, target_ago) else {
                continue;
            };
            let (lo, hi) = self.bounds_for(sr.axis);
            let px = x_at(p.0, WINDOW_SECS, LEFT, width);
            let py = y_at(p.1, lo, hi, TOP, height);
            if line_x.is_none() {
                line_x = Some(px);
                frame.stroke(
                    &Path::line(Point::new(px, TOP), Point::new(px, TOP + height)),
                    Stroke::default().with_color(muted).with_width(1.0),
                );
            }
            let color = match sr.color {
                SeriesColor::Primary => theme.palette().primary,
                SeriesColor::Secondary => secondary_accent(theme),
            };
            frame.fill(&Path::circle(Point::new(px, py), 4.0), color);
            parts.push(format!("{:.*} {}", sr.decimals, p.1, sr.unit));
        }

        if let Some(px) = line_x {
            let text = format!("{} · {}", parts.join("  |  "), ago(target_ago));
            let right_half = px > LEFT + width / 2.0;
            frame.fill_text(Text {
                align_x: if right_half {
                    Alignment::Right
                } else {
                    Alignment::Left
                },
                ..label(
                    text,
                    Point::new(px + if right_half { -8.0 } else { 8.0 }, TOP + 2.0),
                    11.5,
                    theme.palette().text,
                )
            });
        }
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

impl<Message> canvas::Program<Message> for Chart {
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
        let width = (frame.width() - LEFT - self.right_pad()).max(1.0);
        let height = (frame.height() - TOP - BOTTOM).max(1.0);
        self.draw_axes(&mut frame, width, height, theme);
        self.draw_limits(&mut frame, width, height, theme);
        self.draw_series(&mut frame, width, height, theme);
        self.draw_hover(&mut frame, width, height, theme, *state);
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
    Activity,
    Sliders,
    Gear,
    Info,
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
            Icon::Activity => &[&[
                (2.5, 12.0),
                (6.5, 12.0),
                (9.5, 4.5),
                (14.5, 19.5),
                (17.5, 12.0),
                (21.5, 12.0),
            ]],
            Icon::Sliders => &[
                &[(3.0, 6.0), (7.0, 6.0)],
                &[(11.0, 6.0), (21.0, 6.0)],
                &[(9.0, 3.5), (9.0, 8.5)],
                &[(3.0, 12.0), (13.0, 12.0)],
                &[(17.0, 12.0), (21.0, 12.0)],
                &[(15.0, 9.5), (15.0, 14.5)],
                &[(3.0, 18.0), (8.0, 18.0)],
                &[(12.0, 18.0), (21.0, 18.0)],
                &[(10.0, 15.5), (10.0, 20.5)],
            ],
            Icon::Gear | Icon::Info => &[],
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
        let color = (self.1)(theme);
        let stroke = |width: f32| Stroke {
            width: width * s,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default().with_color(color)
        };
        match self.0 {
            Icon::Gear => {
                let center = Point::new(12.0 * s, 12.0 * s);
                let path = Path::new(|b| {
                    b.circle(center, 6.4 * s);
                    b.circle(center, 2.8 * s);
                    for i in 0..8u8 {
                        let (sin, cos) = (f32::from(i) * (PI / 4.0)).sin_cos();
                        b.move_to(Point::new(
                            6.4_f32.mul_add(cos, 12.0) * s,
                            6.4_f32.mul_add(sin, 12.0) * s,
                        ));
                        b.line_to(Point::new(
                            9.2_f32.mul_add(cos, 12.0) * s,
                            9.2_f32.mul_add(sin, 12.0) * s,
                        ));
                    }
                });
                frame.stroke(&path, stroke(1.9));
                return vec![frame.into_geometry()];
            }
            Icon::Info => {
                let path = Path::new(|b| {
                    b.circle(Point::new(12.0 * s, 12.0 * s), 9.0 * s);
                    b.move_to(Point::new(12.0 * s, 11.2 * s));
                    b.line_to(Point::new(12.0 * s, 16.2 * s));
                });
                frame.stroke(&path, stroke(2.0));
                frame.fill(
                    &Path::circle(Point::new(12.0 * s, 7.8 * s), 1.15 * s),
                    color,
                );
                return vec![frame.into_geometry()];
            }
            _ => {}
        }
        let path = Path::new(|b| {
            for line in self.0.lines() {
                for (i, &(x, y)) in line.iter().enumerate() {
                    let p = Point::new(x * s, y * s);
                    if i == 0 { b.move_to(p) } else { b.line_to(p) }
                }
            }
        });
        if self.0 == Icon::Caret {
            frame.fill(&path, color);
            return vec![frame.into_geometry()];
        }
        frame.stroke(&path, stroke(2.0));
        vec![frame.into_geometry()]
    }
}

/// The project's rounded-square lightning-bolt emblem.
struct AppIcon;

impl<Message> canvas::Program<Message> for AppIcon {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = frame.width().min(frame.height());

        let bg = Path::rounded_rectangle(Point::ORIGIN, Size::new(s, s), (s * 0.20).into());
        let grad = gradient::Linear::new(Point::ORIGIN, Point::new(s, s))
            .add_stop(0.0, Color::from_rgb8(0xff, 0x89, 0x03))
            .add_stop(1.0, Color::from_rgb8(0xfe, 0x46, 0x00));
        frame.fill(&bg, grad);

        let mut fill_poly = |pts: &[(f32, f32)]| {
            let path = Path::new(|b| {
                for (i, &(x, y)) in pts.iter().enumerate() {
                    let p = Point::new(x * s, y * s);
                    if i == 0 { b.move_to(p) } else { b.line_to(p) }
                }
                b.close();
            });
            frame.fill(&path, Color::WHITE);
        };

        fill_poly(&[
            (0.336, 0.126),
            (0.840, 0.126),
            (0.552, 0.383),
            (0.382, 0.582),
            (0.068, 0.582),
            (0.068, 0.521),
            (0.297, 0.307),
            (0.124, 0.307),
        ]);
        fill_poly(&[
            (0.611, 0.403),
            (0.932, 0.403),
            (0.932, 0.457),
            (0.322, 0.932),
            (0.459, 0.586),
        ]);

        vec![frame.into_geometry()]
    }
}

pub fn app_icon<'a, Message: 'a>(size: f32) -> Element<'a, Message> {
    canvas::Canvas::new(AppIcon)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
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
        assert_eq!(
            (
                segmented_lit_count(Some(50.0), 100.0, 20),
                segmented_lit_count(None, 100.0, 20),
                segmented_lit_count(Some(120.0), 100.0, 16)
            ),
            (10, 0, 16)
        );
        assert_eq!(y_at(20.0, 20.0, 100.0, 10.0, 80.0), 90.0);
        assert_eq!(y_at(100.0, 20.0, 100.0, 10.0, 80.0), 10.0);
        assert_eq!(
            step_points([Point::new(0.0, 10.0), Point::new(5.0, 20.0)].into_iter()),
            vec![
                Point::new(0.0, 10.0),
                Point::new(5.0, 10.0),
                Point::new(5.0, 20.0),
            ]
        );
    }

    #[test]
    fn theme_surfaces_and_secondary_accents_differ() {
        use iced::theme::Palette;
        let light = Theme::custom("Light", Palette::LIGHT);
        let dark = Theme::custom("Dark", Palette::DARK);
        let ls = surfaces(&light);
        let ds = surfaces(&dark);
        assert_ne!(ls.panel, ds.panel);
        assert_ne!(ls.well, ds.well);
        assert_ne!(ls.border, ds.border);
        assert_ne!(secondary_accent(&light), secondary_accent(&dark));
        assert_eq!(secondary_accent(&light), Color::from_rgb8(0x24, 0x63, 0xa8));
        assert_eq!(secondary_accent(&dark), Color::from_rgb8(0x5e, 0xa2, 0xff));
    }
}
