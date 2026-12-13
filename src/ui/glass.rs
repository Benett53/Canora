//! Glass: panes that bend the light of the room behind them.
//!
//! The room is a blurred cover already, so a pane needs no blur of its own.
//! It shows the same picture again, brighter and slightly magnified, with a
//! sheen at the top, a lit rim and a glow under the pointer.

use std::f32::consts::FRAC_PI_2;

use egui::epaint::{Mesh, PathShape, PathStroke, Vertex, WHITE_UV};
use egui::{Color32, Id, Painter, Pos2, Rect, TextureId, Ui, Vec2, pos2, vec2};

use super::{theme, widgets};

/// Rows in each rounded corner.
const ARC: usize = 6;
/// Largest distance between two points of the surface.
const STEP: f32 = 46.0;

/// What lies behind the panes, set once per frame.
#[derive(Clone)]
pub struct Room {
    pub screen: Rect,
    /// The part of the pictures that covers the screen.
    pub uv: Rect,
    /// Pictures and how visible each is, back to front.
    pub layers: Vec<(TextureId, f32)>,
    /// Brightness of the pictures, 0 to 255.
    pub strength: f32,
    pub accent: Color32,
}

fn room_id() -> Id {
    Id::new("glass-room")
}

pub fn set_room(ctx: &egui::Context, room: Room) {
    ctx.data_mut(|d| d.insert_temp(room_id(), room));
}

/// How a pane looks.
#[derive(Clone, Copy, Default)]
pub struct Tone {
    /// 0 to 1: raised and brighter under the pointer.
    pub hover: f32,
    /// 0 to 1: how much of the accent colour is in the glass.
    pub tint: f32,
}

pub fn pane(ui: &Ui, rect: Rect, radius: f32, tone: Tone) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let Some(room) = ui.data(|d| d.get_temp::<Room>(room_id())) else {
        return;
    };
    let pointer = if widgets::calm() {
        None
    } else {
        ui.ctx()
            .pointer_hover_pos()
            .filter(|p| rect.expand(150.0).contains(*p) && ui.clip_rect().contains(*p))
    };
    let painter = ui.painter();
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    drop_shadow(painter, rect, radius, tone.hover);

    let surface = Surface::new(rect, radius);
    // The room, seen through the pane.
    let depth = ((rect.center().y - room.screen.top()) / room.screen.height()).clamp(0.0, 1.0);
    let light = room.strength * (1.12 + 0.16 * tone.hover) * (1.0 - 0.42 * depth);
    for (texture, alpha) in &room.layers {
        let gray = Color32::from_gray(light.clamp(0.0, 190.0) as u8).gamma_multiply(*alpha);
        painter.add(surface.mesh(*texture, |p| {
            let seen = rect.center() + (p - rect.center()) * 0.8;
            let x = (seen.x - room.screen.left()) / room.screen.width().max(1.0);
            let y = (seen.y - room.screen.top()) / room.screen.height().max(1.0);
            let uv = pos2(
                egui::lerp(room.uv.x_range(), x),
                egui::lerp(room.uv.y_range(), y),
            );
            (uv, gray)
        }));
    }
    // Colour and light on its surface.
    let accent = room.accent;
    let bare = if room.layers.is_empty() { 1.0 } else { 0.0 };
    painter.add(surface.mesh(TextureId::default(), |p| {
        let v = (p.y - rect.top()) / rect.height().max(1.0);
        let u = (p.x - rect.left()) / rect.width().max(1.0);
        let sheen = 20.0 * (1.0 - v).powi(3) + 7.0 * v.powi(4);
        let glow = pointer.map_or(0.0, |at| 20.0 * falloff(at, p, 130.0));
        let white = 9.0 + 5.0 * bare + sheen + glow + 7.0 * tone.hover;
        let tint = tone.tint * (0.34 - 0.16 * u) + bare * (0.1 - 0.05 * v);
        let color = accent.gamma_multiply(tint);
        (WHITE_UV, add(color, theme::white(white as u8)))
    }));
    // The rim catches light at the top left and a little at the bottom right.
    let hover = tone.hover;
    let stroke = PathStroke::new_uv(1.0, move |_, p| {
        let v = ((p.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        let u = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let edge = 80.0 * (1.0 - v).powi(2) * (1.0 - 0.55 * u) + 34.0 * v.powi(3) * u;
        let glow = pointer.map_or(0.0, |at| 110.0 * falloff(at, p, 90.0));
        theme::white((22.0 + edge + glow + 16.0 * hover).min(220.0) as u8)
    });
    painter.add(PathShape {
        points: outline(rect.shrink(0.5), radius - 0.5),
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke,
    });
}

/// A rounded rectangle coloured by `color`, given the place from 0 to 1.
pub fn gradient(rect: Rect, radius: f32, color: impl Fn(f32, f32) -> Color32) -> Mesh {
    Surface::new(rect, radius).mesh(TextureId::default(), |p| {
        let at = (p - rect.min) / rect.size().max(Vec2::splat(1.0));
        (WHITE_UV, color(at.x, at.y))
    })
}

/// A soft shadow that grows as the pane rises.
fn drop_shadow(painter: &Painter, rect: Rect, radius: f32, hover: f32) {
    let shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 22,
        spread: 0,
        color: theme::black((46.0 + 50.0 * hover) as u8),
    };
    painter.add(shadow.as_shape(rect, egui::CornerRadius::same(radius as u8)));
}

/// Sum of two premultiplied colours.
fn add(a: Color32, b: Color32) -> Color32 {
    let [r, g, bl, al] = a.to_array();
    let [r2, g2, b2, a2] = b.to_array();
    Color32::from_rgba_premultiplied(
        r.saturating_add(r2),
        g.saturating_add(g2),
        bl.saturating_add(b2),
        al.saturating_add(a2),
    )
}

/// 1 at `a`, fading with distance.
fn falloff(a: Pos2, b: Pos2, reach: f32) -> f32 {
    (-(a - b).length_sq() / (reach * reach)).exp()
}

/// A rounded rectangle as a grid of points, so light can vary across it.
struct Surface {
    /// Height and how far the row is inset by the corners.
    rows: Vec<(f32, f32)>,
    rect: Rect,
    cols: usize,
}

impl Surface {
    fn new(rect: Rect, radius: f32) -> Self {
        let mut rows = Vec::new();
        let corner = |k: usize| {
            let a = FRAC_PI_2 * k as f32 / ARC as f32;
            (radius * (1.0 - a.cos()), radius * (1.0 - a.sin()))
        };
        for k in 0..=ARC {
            let (down, inset) = corner(k);
            rows.push((rect.top() + down, inset));
        }
        let middle = rect.height() - 2.0 * radius;
        let steps = (middle / STEP).ceil().max(1.0) as usize;
        for k in 1..steps {
            rows.push((rect.top() + radius + middle * k as f32 / steps as f32, 0.0));
        }
        for k in (0..=ARC).rev() {
            let (up, inset) = corner(k);
            rows.push((rect.bottom() - up, inset));
        }
        let cols = (rect.width() / STEP).ceil().clamp(2.0, 60.0) as usize;
        Self { rows, rect, cols }
    }

    fn mesh(&self, texture: TextureId, look: impl Fn(Pos2) -> (Pos2, Color32)) -> Mesh {
        let mut mesh = Mesh::with_texture(texture);
        let across = self.cols + 1;
        mesh.vertices.reserve(self.rows.len() * across);
        for (y, inset) in &self.rows {
            let (left, right) = (self.rect.left() + inset, self.rect.right() - inset);
            for c in 0..across {
                let pos = pos2(egui::lerp(left..=right, c as f32 / self.cols as f32), *y);
                let (uv, color) = look(pos);
                mesh.vertices.push(Vertex { pos, uv, color });
            }
        }
        for r in 0..self.rows.len() - 1 {
            for c in 0..self.cols {
                let a = (r * across + c) as u32;
                let b = a + across as u32;
                mesh.indices
                    .extend_from_slice(&[a, a + 1, b + 1, a, b + 1, b]);
            }
        }
        mesh
    }
}

/// Points along the edge, also on the straight parts, clockwise.
fn outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    let mut points: Vec<Pos2> = Vec::new();
    let inner = rect.shrink(radius);
    let corners = [
        (inner.right_top(), -FRAC_PI_2),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), FRAC_PI_2),
        (inner.left_top(), 2.0 * FRAC_PI_2),
    ];
    let side = |points: &mut Vec<Pos2>, to: Pos2| {
        if let Some(from) = points.last().copied() {
            let steps = ((to - from).length() / STEP).ceil().max(1.0) as usize;
            for k in 1..steps {
                points.push(from + (to - from) * (k as f32 / steps as f32));
            }
        }
    };
    const SMOOTH: usize = 8;
    for (center, start) in corners {
        for k in 0..=SMOOTH {
            let a = start + FRAC_PI_2 * k as f32 / SMOOTH as f32;
            let at = center + radius * Vec2::angled(a);
            if k == 0 {
                side(&mut points, at);
            }
            points.push(at);
        }
    }
    let first = points[0];
    side(&mut points, first);
    points
}

/// A pane that fits around what `body` adds.
pub fn frame<R>(ui: &mut Ui, radius: f32, pad: Vec2, body: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    // Its height is known only afterwards, so it is drawn with the last one.
    let id = ui.next_auto_id().with("glass-frame");
    let top = ui.cursor().min;
    if let Some(height) = ui.data(|d| d.get_temp::<f32>(id)) {
        let rect = Rect::from_min_size(top, vec2(width, height));
        pane(ui, rect, radius, Tone::default());
    } else {
        ui.ctx().request_repaint();
    }
    let shown = egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(pad.x as i8, pad.y as i8))
        .show(ui, |ui| {
            ui.set_width(width - 2.0 * pad.x);
            body(ui)
        });
    let height = shown.response.rect.height();
    ui.data_mut(|d| d.insert_temp(id, height));
    shown.inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_stays_inside_its_rectangle() {
        for size in [vec2(200.0, 90.0), vec2(40.0, 40.0), vec2(1500.0, 150.0)] {
            let rect = Rect::from_min_size(pos2(10.0, 20.0), size);
            let radius = 18.0_f32.min(size.y / 2.0);
            let mesh = Surface::new(rect, radius).mesh(TextureId::default(), |p| {
                assert!(rect.expand(0.01).contains(p));
                (p, Color32::WHITE)
            });
            assert!(mesh.is_valid());
            let count = mesh.vertices.len() as u32;
            assert!(mesh.indices.iter().all(|i| *i < count));
            let points = outline(rect, radius);
            assert!(points.iter().all(|p| rect.expand(0.01).contains(*p)));
            // No two neighbours on the same spot, which would break the rim.
            assert!(points.windows(2).all(|w| (w[0] - w[1]).length() > 0.01));
        }
    }
}
