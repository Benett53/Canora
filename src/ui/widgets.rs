//! Hand-drawn widgets. Each is a handful of shapes, which keeps frames
//! cheap and gives full control over the look.

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{
    Align2, Color32, CornerRadius, Painter, Rect, Response, Sense, Stroke, TextureId, Ui, Vec2,
    pos2, vec2,
};

use super::icons::{self, Icon};
use super::theme::{self, DIM, FAINT, TEXT};
use crate::config::fnv;

/// A square icon button without a frame; hover shows a soft disc.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, color: Color32, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        if hovered {
            ui.painter()
                .circle_filled(rect.center(), size * 0.5, theme::hover());
        }
        let tint = if hovered { TEXT } else { color };
        icons::paint(ui.painter(), rect.shrink(size * 0.24), icon, tint);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// A toggle icon: accent when on, with a small dot underneath.
pub fn toggle_icon(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    on: bool,
    accent: Color32,
    tooltip: &str,
) -> Response {
    let response = icon_button(ui, icon, size, if on { accent } else { DIM }, tooltip);
    if on {
        let r = response.rect;
        ui.painter()
            .circle_filled(pos2(r.center().x, r.bottom() - 1.0), 1.8, accent);
    }
    response
}

/// The round play/pause button.
pub fn play_button(ui: &mut Ui, playing: bool, size: f32, accent: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let grow = if response.hovered() { 1.0 } else { 0.0 };
        let fill = if response.is_pointer_button_down_on() {
            theme::mix(accent, Color32::BLACK, 0.15)
        } else {
            accent
        };
        ui.painter()
            .circle_filled(rect.center(), size * 0.5 + grow, fill);
        let icon = if playing { Icon::Pause } else { Icon::Play };
        let inner = rect.shrink(size * 0.29);
        // The triangle's visual centre sits right of its box.
        let inner = if playing {
            inner
        } else {
            inner.translate(vec2(size * 0.03, 0.0))
        };
        icons::paint(ui.painter(), inner, icon, theme::on(accent));
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillStyle {
    Primary,
    Outline,
    Ghost,
}

pub fn pill(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    style: PillStyle,
    accent: Color32,
) -> Response {
    let font = theme::medium(13.5);
    // Placeholder colour: the fill decides the text colour below.
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = vec2(galley.size().x + icon_w + 34.0, 38.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let (fill, stroke, text) = match style {
            PillStyle::Primary => (
                if hovered {
                    theme::mix(accent, Color32::WHITE, 0.1)
                } else {
                    accent
                },
                Stroke::NONE,
                theme::on(accent),
            ),
            PillStyle::Outline => (
                if hovered {
                    theme::hover()
                } else {
                    Color32::TRANSPARENT
                },
                Stroke::new(1.0, theme::white(60)),
                TEXT,
            ),
            PillStyle::Ghost => (
                if hovered {
                    theme::hover()
                } else {
                    theme::surface()
                },
                Stroke::NONE,
                TEXT,
            ),
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(19),
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let mut x = rect.left() + 17.0;
        if let Some(icon) = icon {
            icons::paint(
                painter,
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(15.0)),
                icon,
                text,
            );
            x += icon_w;
        }
        painter.galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
        let _ = text;
    }
    response
}

/// A small selectable chip, used for sort orders and options.
pub fn chip(ui: &mut Ui, label: &str, selected: bool, accent: Color32) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), theme::sans(12.5), Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 22.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, color) = if selected {
            (
                accent.gamma_multiply(0.22),
                theme::mix(accent, Color32::WHITE, 0.35),
            )
        } else if response.hovered() {
            (theme::hover(), TEXT)
        } else {
            (Color32::TRANSPARENT, DIM)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
        if !selected {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(14),
                Stroke::new(1.0, theme::white(22)),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter().galley(
            pos2(rect.left() + 11.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }
    response
}

/// A thin horizontal bar for position or volume. Returns the response and,
/// while the user drags or clicks, the fraction under the pointer.
pub fn bar(
    ui: &mut Ui,
    width: f32,
    fraction: f32,
    accent: Color32,
    thick: f32,
) -> (Response, Option<f32>) {
    let height = 18.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
    let mut value = None;
    if let Some(pointer) = response.interact_pointer_pos() {
        value = Some(((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
    }
    if ui.is_rect_visible(rect) {
        let shown = value.unwrap_or(fraction).clamp(0.0, 1.0);
        let active = response.hovered() || response.dragged();
        let t = if active { thick + 2.0 } else { thick };
        let y = rect.center().y;
        let track = Rect::from_min_max(
            pos2(rect.left(), y - t / 2.0),
            pos2(rect.right(), y + t / 2.0),
        );
        let painter = ui.painter();
        painter.rect_filled(track, CornerRadius::same(4), theme::white(34));
        let filled = Rect::from_min_max(
            track.min,
            pos2(track.left() + track.width() * shown, track.bottom()),
        );
        let fill = if active {
            accent
        } else {
            theme::mix(accent, TEXT, 0.25)
        };
        painter.rect_filled(filled, CornerRadius::same(4), fill);
        if active {
            painter.circle_filled(pos2(filled.right(), y), 6.5, TEXT);
        }
    }
    (response, value)
}

/// Sidebar entry. `selected` draws the accent marker.
pub fn nav_item(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    detail: Option<&str>,
    selected: bool,
    accent: Color32,
    dot: Option<Color32>,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, CornerRadius::same(8), theme::white(14));
            painter.rect_filled(
                Rect::from_min_size(pos2(rect.left(), rect.top() + 9.0), vec2(3.0, 16.0)),
                CornerRadius::same(2),
                accent,
            );
        } else if response.hovered() {
            painter.rect_filled(rect, CornerRadius::same(8), theme::white(8));
        }
        let color = if selected {
            TEXT
        } else {
            theme::mix(DIM, TEXT, 0.25)
        };
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), Vec2::splat(17.0)),
            icon,
            if selected { accent } else { color },
        );
        let right_reserve = if detail.is_some() { 46.0 } else { 12.0 };
        let galley = painter.layout_job(theme::line_job(
            label,
            theme::sans(14.0),
            color,
            rect.width() - 42.0 - right_reserve,
        ));
        painter.galley(
            pos2(rect.left() + 40.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if let Some(detail) = detail {
            painter.text(
                pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                detail,
                theme::mono(11.0),
                FAINT,
            );
        }
        if let Some(dot) = dot {
            painter.circle_filled(pos2(rect.left() + 29.0, rect.center().y + 6.0), 3.0, dot);
        }
    }
    response
}

/// A square cover with rounded corners, or a generated placeholder.
pub fn cover(ui: &Ui, rect: Rect, texture: Option<TextureId>, seed: &str, radius: f32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    match texture {
        Some(id) => {
            egui::Image::new((id, rect.size()))
                .corner_radius(CornerRadius::same(radius as u8))
                .paint_at(ui, rect);
        }
        None => placeholder(ui.painter(), rect, seed, radius),
    }
}

/// Deep two-tone gradient from the album name plus its initial, so albums
/// without art still look deliberate and stay distinguishable.
pub fn placeholder(painter: &Painter, rect: Rect, seed: &str, radius: f32) {
    let hash = fnv(seed.as_bytes());
    let hue = (hash % 360) as f32;
    let a = hsl(hue, 0.32, 0.22);
    let b = hsl((hue + 40.0) % 360.0, 0.38, 0.11);
    painter.rect_filled(rect, CornerRadius::same(radius as u8), b);
    // Diagonal wash, inset so it stays inside the rounded corners.
    let inner = rect.shrink(radius * 0.3);
    let mut mesh = Mesh::default();
    let c = [a, theme::mix(a, b, 0.5), b, theme::mix(a, b, 0.5)];
    let corners = [
        inner.left_top(),
        inner.right_top(),
        inner.right_bottom(),
        inner.left_bottom(),
    ];
    for (pos, color) in corners.iter().zip(c) {
        mesh.vertices.push(Vertex {
            pos: *pos,
            uv: WHITE_UV,
            color,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(mesh);
    let initial: String = seed
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "·".into());
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        theme::serif(rect.height() * 0.42),
        theme::white(70),
    );
}

fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let f = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

/// Vertical gradient over `rect`.
pub fn vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    for (pos, color) in [
        (rect.left_top(), top),
        (rect.right_top(), top),
        (rect.right_bottom(), bottom),
        (rect.left_bottom(), bottom),
    ] {
        mesh.vertices.push(Vertex {
            pos,
            uv: WHITE_UV,
            color,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(mesh);
}

/// Soft drop shadow under a cover.
pub fn shadow(painter: &Painter, rect: Rect, radius: f32, strength: u8) {
    let shadow = egui::epaint::Shadow {
        offset: [0, 14],
        blur: 44,
        spread: 0,
        color: theme::black(strength),
    };
    painter.add(shadow.as_shape(rect, CornerRadius::same(radius as u8)));
}

/// A section label in spaced capitals.
pub fn caps(ui: &mut Ui, text: &str, color: Color32) {
    let galley = ui.painter().layout_job(theme::caps_job(text, 10.5, color));
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
}

/// A hairline across the available width.
pub fn hairline(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::white(16));
}
