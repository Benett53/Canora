//! Icons drawn as vector shapes: crisp at any scale, no image files, no icon
//! font. Coordinates are in a unit square mapped onto the target rect.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Previous,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Queue,
    Volume,
    Muted,
    Search,
    Settings,
    Albums,
    Artists,
    Disc,
    Folder,
    Server,
    Plus,
    Up,
    Minus,
    Undo,
    Close,
    Back,
    Refresh,
    Lyrics,
    Info,
    Songs,
    Playlist,
    Radio,
    Grip,
    Edit,
    Trash,
    More,
    AddTo,
    Home,
    Heart,
    HeartLine,
    /// Automatic playlists.
    Sparkle,
    Moon,
    Forward,
    Check,
    /// Small tiles.
    Grid,
    List,
    Stats,
}

struct Canvas<'a> {
    painter: &'a Painter,
    rect: Rect,
    color: Color32,
}

impl Canvas<'_> {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(
            self.rect.left() + x * self.rect.width(),
            self.rect.top() + y * self.rect.height(),
        )
    }
    fn len(&self, v: f32) -> f32 {
        v * self.rect.width()
    }
    fn stroke(&self, width: f32) -> Stroke {
        Stroke::new(self.len(width).max(1.2), self.color)
    }
    fn line(&self, points: &[(f32, f32)], width: f32) {
        let pts: Vec<Pos2> = points.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.painter.add(Shape::line(pts, self.stroke(width)));
    }
    fn fill(&self, points: &[(f32, f32)]) {
        let pts: Vec<Pos2> = points.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.painter
            .add(Shape::convex_polygon(pts, self.color, Stroke::NONE));
    }
    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        self.painter.rect_filled(
            Rect::from_min_max(self.p(x0, y0), self.p(x1, y1)),
            self.len(r),
            self.color,
        );
    }
    fn rect_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, width: f32) {
        self.painter.rect_stroke(
            Rect::from_min_max(self.p(x0, y0), self.p(x1, y1)),
            self.len(r),
            self.stroke(width),
            egui::StrokeKind::Middle,
        );
    }
    fn circle(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_filled(self.p(x, y), self.len(r), self.color);
    }
    fn ring(&self, x: f32, y: f32, r: f32, width: f32) {
        self.painter
            .circle_stroke(self.p(x, y), self.len(r), self.stroke(width));
    }
    /// Arc from angle `a0` to `a1` (radians, 0 = right, clockwise on screen).
    fn arc(&self, x: f32, y: f32, r: f32, a0: f32, a1: f32, width: f32) {
        let steps = 18;
        let pts: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                (x + r * a.cos(), y + r * a.sin())
            })
            .collect();
        self.line(&pts, width);
    }
    fn arrow_head(&self, tip: (f32, f32), dir: (f32, f32), size: f32) {
        let (dx, dy) = dir;
        let n = (dx * dx + dy * dy).sqrt().max(1e-6);
        let (dx, dy) = (dx / n, dy / n);
        let (px, py) = (-dy, dx);
        self.fill(&[
            tip,
            (
                tip.0 - dx * size + px * size * 0.6,
                tip.1 - dy * size + py * size * 0.6,
            ),
            (
                tip.0 - dx * size - px * size * 0.6,
                tip.1 - dy * size - py * size * 0.6,
            ),
        ]);
    }
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let rect = Rect::from_center_size(rect.center(), vec2(side, side));
    let c = Canvas {
        painter,
        rect,
        color,
    };
    const W: f32 = 0.085;
    match icon {
        Icon::Play => c.fill(&[(0.3, 0.18), (0.82, 0.5), (0.3, 0.82)]),
        Icon::Previous => {
            c.rect(0.2, 0.24, 0.3, 0.76, 0.03);
            c.fill(&[(0.8, 0.22), (0.8, 0.78), (0.32, 0.5)]);
        }
        Icon::Next => {
            c.rect(0.7, 0.24, 0.8, 0.76, 0.03);
            c.fill(&[(0.2, 0.22), (0.2, 0.78), (0.68, 0.5)]);
        }
        Icon::Shuffle => {
            c.line(&[(0.12, 0.3), (0.32, 0.3), (0.62, 0.7), (0.78, 0.7)], W);
            c.line(&[(0.12, 0.7), (0.32, 0.7), (0.62, 0.3), (0.78, 0.3)], W);
            c.arrow_head((0.92, 0.3), (1.0, 0.0), 0.15);
            c.arrow_head((0.92, 0.7), (1.0, 0.0), 0.15);
        }
        Icon::Repeat | Icon::RepeatOne => {
            c.line(&[(0.16, 0.6), (0.16, 0.3), (0.68, 0.3)], W);
            c.line(&[(0.84, 0.4), (0.84, 0.7), (0.32, 0.7)], W);
            c.arrow_head((0.9, 0.3), (1.0, 0.0), 0.22);
            c.arrow_head((0.1, 0.7), (-1.0, 0.0), 0.22);
            if icon == Icon::RepeatOne {
                c.line(&[(0.44, 0.46), (0.52, 0.41), (0.52, 0.6)], 0.075);
            }
        }
        Icon::Queue => {
            c.rect(0.16, 0.24, 0.84, 0.32, 0.04);
            c.rect(0.16, 0.46, 0.84, 0.54, 0.04);
            c.rect(0.16, 0.68, 0.56, 0.76, 0.04);
            c.fill(&[(0.66, 0.62), (0.66, 0.84), (0.86, 0.73)]);
        }
        Icon::Volume | Icon::Muted => {
            c.fill(&[
                (0.12, 0.38),
                (0.28, 0.38),
                (0.48, 0.2),
                (0.48, 0.8),
                (0.28, 0.62),
                (0.12, 0.62),
            ]);
            if icon == Icon::Muted {
                c.line(&[(0.62, 0.38), (0.86, 0.62)], W);
                c.line(&[(0.86, 0.38), (0.62, 0.62)], W);
            } else {
                c.arc(0.48, 0.5, 0.16, -0.9, 0.9, W);
                c.arc(0.48, 0.5, 0.32, -0.9, 0.9, W);
            }
        }
        Icon::Search => {
            c.ring(0.43, 0.43, 0.24, W);
            c.line(&[(0.61, 0.61), (0.84, 0.84)], 0.1);
        }
        Icon::Settings => {
            c.ring(0.5, 0.5, 0.17, W);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                c.line(
                    &[
                        (0.5 + 0.27 * a.cos(), 0.5 + 0.27 * a.sin()),
                        (0.5 + 0.38 * a.cos(), 0.5 + 0.38 * a.sin()),
                    ],
                    0.12,
                );
            }
            c.ring(0.5, 0.5, 0.29, 0.06);
        }
        Icon::Grid => {
            for x in [0.14, 0.415, 0.69] {
                for y in [0.14, 0.415, 0.69] {
                    c.rect(x, y, x + 0.17, y + 0.17, 0.04);
                }
            }
        }
        Icon::Stats => {
            for (x, top) in [(0.16, 0.5), (0.42, 0.18), (0.68, 0.36)] {
                c.rect(x, top, x + 0.16, 0.84, 0.05);
            }
        }
        Icon::List => {
            for y in [0.2, 0.46, 0.72] {
                c.rect(0.12, y, 0.22, y + 0.09, 0.04);
                c.rect(0.32, y, 0.88, y + 0.09, 0.04);
            }
        }
        Icon::Albums => {
            c.rect_line(0.16, 0.16, 0.46, 0.46, 0.06, W);
            c.rect_line(0.54, 0.16, 0.84, 0.46, 0.06, W);
            c.rect_line(0.16, 0.54, 0.46, 0.84, 0.06, W);
            c.rect_line(0.54, 0.54, 0.84, 0.84, 0.06, W);
        }
        Icon::Artists => {
            c.ring(0.5, 0.34, 0.15, W);
            c.arc(0.5, 0.86, 0.3, -std::f32::consts::PI, 0.0, W);
        }
        Icon::Disc => {
            c.ring(0.5, 0.5, 0.36, W);
            c.ring(0.5, 0.5, 0.13, 0.07);
            c.arc(0.5, 0.5, 0.25, -2.8, -1.7, 0.06);
            c.arc(0.5, 0.5, 0.25, 0.35, 1.45, 0.06);
        }
        Icon::Folder => {
            c.line(
                &[
                    (0.14, 0.3),
                    (0.4, 0.3),
                    (0.48, 0.38),
                    (0.86, 0.38),
                    (0.86, 0.76),
                    (0.14, 0.76),
                    (0.14, 0.3),
                ],
                W,
            );
        }
        Icon::Server => {
            c.rect_line(0.16, 0.2, 0.84, 0.46, 0.06, W);
            c.rect_line(0.16, 0.54, 0.84, 0.8, 0.06, W);
            c.circle(0.3, 0.33, 0.045);
            c.circle(0.3, 0.67, 0.045);
        }
        Icon::Up => {
            c.line(&[(0.5, 0.87), (0.5, 0.14)], W);
            c.line(&[(0.18, 0.46), (0.5, 0.14), (0.82, 0.46)], W);
        }
        Icon::Minus => c.line(&[(0.15, 0.5), (0.85, 0.5)], W),
        Icon::Undo => {
            c.line(&[(0.38, 0.12), (0.13, 0.37), (0.38, 0.62)], W);
            c.line(
                &[
                    (0.15, 0.37),
                    (0.57, 0.37),
                    (0.73, 0.41),
                    (0.84, 0.53),
                    (0.87, 0.68),
                    (0.87, 0.85),
                ],
                W,
            );
        }
        Icon::Plus => {
            c.line(&[(0.5, 0.2), (0.5, 0.8)], W);
            c.line(&[(0.2, 0.5), (0.8, 0.5)], W);
        }
        Icon::Close => {
            c.line(&[(0.26, 0.26), (0.74, 0.74)], W);
            c.line(&[(0.74, 0.26), (0.26, 0.74)], W);
        }
        Icon::Back => c.line(&[(0.62, 0.2), (0.32, 0.5), (0.62, 0.8)], 0.1),
        Icon::Lyrics => {
            c.line(&[(0.14, 0.26), (0.62, 0.26)], W);
            c.line(&[(0.14, 0.46), (0.52, 0.46)], W);
            c.line(&[(0.14, 0.66), (0.4, 0.66)], W);
            // A note beside the lines.
            c.line(&[(0.8, 0.22), (0.8, 0.7)], W);
            c.line(&[(0.8, 0.22), (0.9, 0.3)], W);
            c.circle(0.72, 0.72, 0.09);
        }
        Icon::Info => {
            c.ring(0.5, 0.5, 0.36, W);
            c.circle(0.5, 0.33, 0.045);
            c.line(&[(0.5, 0.46), (0.5, 0.7)], W);
        }
        Icon::Songs => {
            c.line(&[(0.62, 0.18), (0.62, 0.7)], W);
            c.line(&[(0.62, 0.18), (0.8, 0.3), (0.8, 0.42)], W);
            c.circle(0.5, 0.72, 0.13);
        }
        Icon::Playlist => {
            c.line(&[(0.14, 0.24), (0.62, 0.24)], W);
            c.line(&[(0.14, 0.44), (0.62, 0.44)], W);
            c.line(&[(0.14, 0.64), (0.42, 0.64)], W);
            c.line(&[(0.14, 0.84), (0.42, 0.84)], W);
            c.line(&[(0.78, 0.4), (0.78, 0.78)], W);
            c.line(&[(0.78, 0.4), (0.9, 0.48)], W);
            c.circle(0.7, 0.8, 0.09);
        }
        Icon::Radio => {
            c.circle(0.5, 0.5, 0.08);
            c.arc(0.5, 0.5, 0.2, -0.8, 0.8, W);
            c.arc(
                0.5,
                0.5,
                0.2,
                std::f32::consts::PI - 0.8,
                std::f32::consts::PI + 0.8,
                W,
            );
            c.arc(0.5, 0.5, 0.36, -0.75, 0.75, W);
            c.arc(
                0.5,
                0.5,
                0.36,
                std::f32::consts::PI - 0.75,
                std::f32::consts::PI + 0.75,
                W,
            );
        }
        Icon::Grip => {
            for y in [0.3, 0.5, 0.7] {
                c.circle(0.38, y, 0.055);
                c.circle(0.62, y, 0.055);
            }
        }
        Icon::Edit => {
            c.line(
                &[
                    (0.22, 0.78),
                    (0.3, 0.56),
                    (0.66, 0.2),
                    (0.8, 0.34),
                    (0.44, 0.7),
                    (0.22, 0.78),
                ],
                W,
            );
            c.line(&[(0.58, 0.28), (0.72, 0.42)], 0.06);
        }
        Icon::Trash => {
            c.line(&[(0.18, 0.28), (0.82, 0.28)], W);
            c.line(
                &[(0.4, 0.28), (0.42, 0.18), (0.58, 0.18), (0.6, 0.28)],
                0.07,
            );
            c.line(&[(0.26, 0.28), (0.3, 0.84), (0.7, 0.84), (0.74, 0.28)], W);
            c.line(&[(0.44, 0.42), (0.44, 0.7)], 0.06);
            c.line(&[(0.56, 0.42), (0.56, 0.7)], 0.06);
        }
        Icon::More => {
            for x in [0.2, 0.5, 0.8] {
                c.circle(x, 0.5, 0.085);
            }
        }
        Icon::Home => {
            c.line(&[(0.1, 0.5), (0.5, 0.14), (0.9, 0.5)], W);
            c.line(&[(0.22, 0.42), (0.22, 0.86), (0.78, 0.86), (0.78, 0.42)], W);
            c.line(&[(0.42, 0.86), (0.42, 0.6), (0.58, 0.6), (0.58, 0.86)], W);
        }
        Icon::Heart | Icon::HeartLine => {
            // Starts at the tip below, from where all of the outline is seen.
            let points: Vec<(f32, f32)> = (0..=40)
                .map(|i| {
                    let t = std::f32::consts::PI + i as f32 / 40.0 * std::f32::consts::TAU;
                    let x = 16.0 * t.sin().powi(3);
                    let y = 13.0 * t.cos()
                        - 5.0 * (2.0 * t).cos()
                        - 2.0 * (3.0 * t).cos()
                        - (4.0 * t).cos();
                    (0.5 + x * 0.025, 0.46 - y * 0.025)
                })
                .collect();
            if icon == Icon::Heart {
                c.fill(&points[..40]);
            } else {
                c.line(&points, W);
            }
        }
        Icon::Sparkle => {
            for (x, y, r) in [(0.42, 0.56, 0.36), (0.8, 0.22, 0.17)] {
                let n = 0.24 * r;
                c.fill(&[(x, y - r), (x + n, y), (x, y + r), (x - n, y)]);
                c.fill(&[(x - r, y), (x, y - n), (x + r, y), (x, y + n)]);
            }
        }
        Icon::Moon => {
            // A circle with a smaller one cut out of its upper right.
            use std::f32::consts::{FRAC_PI_4, TAU};
            let arc = |x: f32, y: f32, r: f32, from: f32, to: f32| {
                (0..=20).map(move |i| {
                    let a = from + (to - from) * i as f32 / 20.0;
                    (x + r * a.cos(), y + r * a.sin())
                })
            };
            let outer = arc(0.46, 0.54, 0.36, 0.907 - FRAC_PI_4, TAU - 0.907 - FRAC_PI_4);
            let inner = arc(
                0.66,
                0.34,
                0.29,
                3.0 * FRAC_PI_4 + 1.358,
                3.0 * FRAC_PI_4 - 1.358,
            );
            let points: Vec<(f32, f32)> = outer.chain(inner).collect();
            c.line(&points, W);
        }
        Icon::Forward => c.line(&[(0.38, 0.2), (0.68, 0.5), (0.38, 0.8)], 0.1),
        Icon::Check => c.line(&[(0.2, 0.52), (0.42, 0.74), (0.82, 0.28)], 0.12),
        // A list with a plus at its end.
        Icon::AddTo => {
            c.line(&[(0.1, 0.25), (0.82, 0.25)], W);
            c.line(&[(0.1, 0.5), (0.5, 0.5)], W);
            c.line(&[(0.1, 0.75), (0.4, 0.75)], W);
            c.line(&[(0.74, 0.46), (0.74, 0.94)], W);
            c.line(&[(0.5, 0.7), (0.98, 0.7)], W);
        }
        Icon::Refresh => {
            c.arc(0.5, 0.5, 0.28, -1.2, 4.2, W);
            let a: f32 = -1.2;
            c.arrow_head(
                (0.5 + 0.28 * a.cos() + 0.06, 0.5 + 0.28 * a.sin() + 0.02),
                (1.0, 0.45),
                0.15,
            );
        }
    }
}

/// Play (`t = 0`) turning into pause (`t = 1`): the triangle splits into two
/// halves that straighten into bars.
pub fn play_pause(painter: &Painter, rect: Rect, t: f32, color: Color32) {
    let t = t.clamp(0.0, 1.0);
    let at = |x: f32, y: f32| {
        pos2(
            rect.left() + x * rect.width(),
            rect.top() + y * rect.height(),
        )
    };
    let lerp = |a: (f32, f32), b: (f32, f32)| at(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    // Top and bottom edge of the triangle at x.
    let top = |x: f32| 0.18 + (x - 0.3) / 0.52 * 0.32;
    let bottom = |x: f32| 0.82 - (x - 0.3) / 0.52 * 0.32;
    let (split_l, split_r) = (0.565, 0.555);
    let left = [
        lerp((0.3, 0.18), (0.26, 0.2)),
        lerp((split_l, top(split_l)), (0.42, 0.2)),
        lerp((split_l, bottom(split_l)), (0.42, 0.8)),
        lerp((0.3, 0.82), (0.26, 0.8)),
    ];
    let right = [
        lerp((split_r, top(split_r)), (0.58, 0.2)),
        lerp((0.82, 0.49), (0.74, 0.2)),
        lerp((0.82, 0.51), (0.74, 0.8)),
        lerp((split_r, bottom(split_r)), (0.58, 0.8)),
    ];
    painter.add(Shape::convex_polygon(left.to_vec(), color, Stroke::NONE));
    painter.add(Shape::convex_polygon(right.to_vec(), color, Stroke::NONE));
}
