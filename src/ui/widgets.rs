//! Hand-drawn widgets. Each is a handful of shapes, which keeps frames
//! cheap and gives full control over the look.

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{
    Align2, Color32, CornerRadius, Id, Painter, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2,
};

use super::icons::{self, Icon};
use super::theme::{self, DIM, FAINT, TEXT};
use crate::config::fnv;
use crate::covers::Art;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static CALM: AtomicBool = AtomicBool::new(false);

/// Reduced motion: transitions finish at once.
pub fn set_calm(calm: bool) {
    CALM.store(calm, Ordering::Relaxed);
}

pub fn calm() -> bool {
    CALM.load(Ordering::Relaxed)
}

/// 0 → 1 as `on` becomes true, eased out; back again when it turns false.
pub fn anim(ctx: &egui::Context, id: Id, on: bool, seconds: f32) -> f32 {
    let seconds = if calm() { 0.0 } else { seconds };
    ctx.animate_bool_with_time_and_easing(id, on, seconds, egui::emath::easing::cubic_out)
}

/// A value that glides towards `target`, fast at first and settling softly.
/// `speed` is roughly the inverse of the time constant in seconds.
pub fn follow(ctx: &egui::Context, id: Id, target: f32, speed: f32) -> f32 {
    if calm() {
        ctx.data_mut(|d| d.insert_temp(id, target));
        return target;
    }
    let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.1);
    let current = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || target));
    let next = current + (target - current) * (1.0 - (-dt * speed).exp());
    let next = if (target - next).abs() < 0.25 {
        target
    } else {
        ctx.request_repaint();
        next
    };
    ctx.data_mut(|d| d.insert_temp(id, next));
    next
}

/// Progress of a transition that started at `since`, eased out.
pub fn since(ctx: &egui::Context, since: std::time::Instant, seconds: f32) -> f32 {
    if calm() {
        return 1.0;
    }
    let t = (since.elapsed().as_secs_f32() / seconds).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    egui::emath::easing::cubic_out(t)
}

/// A square icon button without a frame; hover fades in a soft disc.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, color: Color32, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let ctx = ui.ctx();
        let hover = anim(ctx, response.id.with("hover"), response.hovered(), 0.16);
        let press = anim(
            ctx,
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            0.08,
        );
        if hover > 0.0 {
            ui.painter().circle_filled(
                rect.center(),
                size * 0.5 * (0.72 + 0.28 * hover),
                theme::hover().gamma_multiply(hover),
            );
        }
        let tint = theme::mix(color, TEXT, hover);
        icons::paint(
            ui.painter(),
            rect.shrink(size * (0.24 + 0.04 * press)),
            icon,
            tint,
        );
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// A small round button laid over a row or a card. It always takes clicks in
/// `rect`; `shown` (0 to 1) is how visible it is.
pub fn overlay_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    shown: f32,
    back: Color32,
    tooltip: &str,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    if shown > 0.0 {
        let hover = anim(ui.ctx(), id.with("hover"), response.hovered(), 0.14);
        let radius = rect.width() * 0.5;
        ui.painter()
            .circle_filled(rect.center(), radius, back.gamma_multiply(shown));
        ui.painter().circle_filled(
            rect.center(),
            radius,
            theme::hover().gamma_multiply(hover * shown),
        );
        icons::paint(
            ui.painter(),
            rect.shrink(rect.width() * 0.26),
            icon,
            theme::mix(DIM, TEXT, hover).gamma_multiply(shown),
        );
    }
    response.on_hover_text(tooltip)
}

/// Whether a menu belonging to `response` is open.
pub fn menu_open(response: &Response) -> bool {
    egui::Popup::is_id_open(&response.ctx, egui::Popup::default_response_id(response))
}

/// A menu below a button; left and right click both open it.
pub fn button_menu(button: &Response, content: impl FnOnce(&mut Ui)) {
    let toggle = button.clicked() || button.secondary_clicked();
    egui::Popup::menu(button)
        .open_memory(toggle.then_some(egui::SetOpenCommand::Toggle))
        .gap(4.0)
        .show(content);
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
    let id = ui.next_auto_id();
    let t = anim(ui.ctx(), id.with("on"), on, 0.2);
    let response = icon_button(ui, icon, size, theme::mix(DIM, accent, t), tooltip);
    if t > 0.0 {
        let r = response.rect;
        ui.painter().circle_filled(
            pos2(r.center().x, r.bottom() - 1.0),
            1.8 * t,
            accent.gamma_multiply(t),
        );
    }
    response
}

/// The round play/pause button; the icon morphs between the two shapes.
pub fn play_button(ui: &mut Ui, playing: bool, size: f32, accent: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let ctx = ui.ctx();
        let hover = anim(ctx, response.id.with("hover"), response.hovered(), 0.18);
        let press = anim(
            ctx,
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            0.08,
        );
        let morph = anim(ctx, response.id.with("morph"), playing, 0.24);
        let radius = size * 0.5 * (1.0 + 0.04 * hover - 0.06 * press);
        let fill = theme::mix(
            theme::mix(accent, Color32::WHITE, 0.08 * hover),
            Color32::BLACK,
            0.15 * press,
        );
        if hover > 0.0 {
            ui.painter().circle_filled(
                rect.center(),
                radius + 5.0 * hover,
                accent.gamma_multiply(0.16 * hover),
            );
        }
        ui.painter().circle_filled(rect.center(), radius, fill);
        let inner = Rect::from_center_size(rect.center(), Vec2::splat(radius * 2.0))
            .shrink(radius * 2.0 * 0.29);
        // The triangle's visual centre sits right of its box.
        let inner = inner.translate(vec2(size * 0.03 * (1.0 - morph), 0.0));
        icons::play_pause(ui.painter(), inner, morph, theme::on(accent));
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillStyle {
    Primary,
    Soft,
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
        let ctx = ui.ctx();
        let hover = anim(ctx, response.id.with("hover"), response.hovered(), 0.16);
        let press = anim(
            ctx,
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            0.08,
        );
        let (fill, stroke, text) = match style {
            PillStyle::Primary => (
                theme::mix(accent, Color32::WHITE, 0.1 * hover),
                Stroke::NONE,
                theme::on(accent),
            ),
            PillStyle::Soft => (theme::white(20 + (14.0 * hover) as u8), Stroke::NONE, TEXT),
            PillStyle::Ghost => (
                theme::mix(theme::surface(), theme::hover(), hover),
                Stroke::NONE,
                TEXT,
            ),
        };
        let rect = rect.shrink(1.5 * press);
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
        let ctx = ui.ctx();
        let on = anim(ctx, response.id.with("on"), selected, 0.2);
        let hover = anim(ctx, response.id.with("hover"), response.hovered(), 0.14);
        let idle_fill = theme::white(12 + (10.0 * hover) as u8);
        let fill = theme::mix(idle_fill, accent.gamma_multiply(0.22), on);
        let idle_text = theme::mix(DIM, TEXT, hover);
        let color = theme::mix(idle_text, theme::mix(accent, Color32::WHITE, 0.35), on);
        ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
        ui.painter().galley(
            pos2(rect.left() + 11.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }
    response
}

/// A labelled switch. The label takes clicks as well.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str, accent: Color32) -> Response {
    let size = vec2(34.0, 20.0);
    let text = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::sans(13.5), TEXT);
    let whole = vec2(size.x + 12.0 + text.size().x, text.size().y.max(24.0));
    let (rect, mut response) = ui.allocate_exact_size(whole, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = anim(ui.ctx(), response.id.with("on"), *on, 0.16);
    let hover = anim(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered(),
        0.14,
    );
    let track = Rect::from_min_size(pos2(rect.left(), rect.center().y - size.y / 2.0), size);
    let off = theme::white(34 + (18.0 * hover) as u8);
    let knob = theme::mix(theme::white(210), theme::on(accent), t);
    ui.painter()
        .rect_filled(track, 10, theme::mix(off, accent, t));
    let x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, t);
    ui.painter()
        .circle_filled(pos2(x, track.center().y), 7.0, knob);
    let at = pos2(track.right() + 12.0, rect.center().y - text.size().y / 2.0);
    ui.painter().galley(at, text, TEXT);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let selected = *on;
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, selected, label)
    });
    response
}

/// A colour swatch for picking the accent.
pub fn swatch(ui: &mut Ui, color: Color32, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let ctx = ui.ctx();
        let on = anim(ctx, response.id.with("on"), selected, 0.2);
        let hover = anim(ctx, response.id.with("hover"), response.hovered(), 0.14);
        let r = 11.0 + 2.0 * hover - 2.0 * on;
        ui.painter().circle_filled(rect.center(), r, color);
        if on > 0.0 {
            ui.painter().circle_stroke(
                rect.center(),
                13.5,
                Stroke::new(2.0, TEXT.gamma_multiply(on)),
            );
        }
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
        let active = anim(
            ui.ctx(),
            response.id.with("active"),
            response.hovered() || response.dragged(),
            0.16,
        );
        let t = thick + 2.0 * active;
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
        let fill = theme::mix(theme::mix(accent, TEXT, 0.25), accent, active);
        painter.rect_filled(filled, CornerRadius::same(4), fill);
        if active > 0.0 {
            painter.circle_filled(pos2(filled.right(), y), 6.5 * active, TEXT);
        }
    }
    (response, value)
}

/// Sidebar entry. The selected entry of a `group` gets a highlight that
/// glides from the previously selected one.
#[allow(clippy::too_many_arguments)]
pub fn nav_item(
    ui: &mut Ui,
    group: &str,
    icon: Icon,
    label: &str,
    detail: Option<&str>,
    selected: bool,
    accent: Color32,
    dot: Option<Color32>,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let ctx = ui.ctx().clone();
    let hover = anim(&ctx, response.id.with("hover"), response.hovered(), 0.14);
    let on = anim(&ctx, response.id.with("on"), selected, 0.22);
    if selected {
        let y = follow(&ctx, Id::new(("nav-highlight", group)), rect.top(), 16.0);
        let glide = Rect::from_min_size(pos2(rect.left(), y), rect.size());
        let painter = ui.painter();
        painter.rect_filled(glide, CornerRadius::same(8), theme::white(14));
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hover > 0.0 && !selected {
            painter.rect_filled(
                rect,
                CornerRadius::same(8),
                theme::white(8).gamma_multiply(hover),
            );
        }
        let idle = theme::mix(DIM, TEXT, 0.25 + 0.5 * hover);
        let color = theme::mix(idle, TEXT, on);
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), Vec2::splat(17.0)),
            icon,
            theme::mix(idle, accent, on),
        );
        let right_reserve = if detail.is_some() { 46.0 } else { 12.0 };
        let galley = painter.layout_job(theme::line_job(
            label,
            theme::sans(14.0),
            color,
            rect.width() - 42.0 - right_reserve,
        ));
        painter.galley(
            pos2(
                rect.left() + 40.0 + 2.0 * hover * (1.0 - on),
                rect.center().y - galley.size().y / 2.0,
            ),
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

/// Three bars that dance while music plays and rest when it pauses.
pub fn playing_bars(ui: &Ui, rect: Rect, color: Color32, playing: bool) {
    let ctx = ui.ctx();
    let id = Id::new("playing-bars");
    let level = anim(ctx, id, playing, 0.3);
    let time = ctx.input(|i| i.time) as f32;
    let w = rect.width() / 5.0;
    let painter = ui.painter();
    for (i, (speed, phase, rest)) in [(5.3, 0.0, 0.45), (6.7, 1.7, 0.75), (4.6, 3.1, 0.3)]
        .into_iter()
        .enumerate()
    {
        let wave = 0.5 + 0.5 * (time * speed + phase).sin() * (time * speed * 0.37 + phase).cos();
        let h = rect.height() * (rest + (0.2 + 0.8 * wave - rest) * level).clamp(0.15, 1.0);
        let x = rect.left() + w * (2.0 * i as f32);
        painter.rect_filled(
            Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + w, rect.bottom())),
            CornerRadius::same(1),
            color,
        );
    }
    if (playing || level > 0.0) && !calm() {
        // Twenty frames a second is smooth enough and keeps the CPU idle.
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

/// A square cover with rounded corners, or a generated placeholder. A cover
/// that arrives while it is on screen fades in over the placeholder.
pub fn cover(ui: &Ui, rect: Rect, art: Option<Art>, seed: &str, radius: f32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let key = Id::new(("cover-in", seed, rect.width() as i32));
    let shown = anim(ui.ctx(), key, art.is_some(), 0.35);
    if shown < 1.0 {
        placeholder(ui.painter(), rect, seed, radius);
    }
    if let Some(art) = art {
        let id = art.at(rect.width() * ui.ctx().pixels_per_point());
        egui::Image::new((id, rect.size()))
            .corner_radius(CornerRadius::same(radius as u8))
            .tint(Color32::WHITE.gamma_multiply(shown))
            .paint_at(ui, rect);
    }
}

/// Deep two-tone gradient from the album name plus its initial, so albums
/// without art still look deliberate and stay distinguishable.
pub fn placeholder(painter: &Painter, rect: Rect, seed: &str, radius: f32) {
    wash(painter, rect, seed, radius, 1.0);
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

/// The placeholder's two-tone gradient alone; `light` above 1 brightens it.
pub fn wash(painter: &Painter, rect: Rect, seed: &str, radius: f32, light: f32) {
    let hash = fnv(seed.as_bytes());
    let hue = (hash % 360) as f32;
    let a = hsl(hue, 0.32, 0.22 * light);
    let b = hsl((hue + 40.0) % 360.0, 0.38, 0.11 * light);
    let middle = theme::mix(a, b, 0.5);
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    // The rim smooths the corners, which the gradient alone leaves ragged.
    painter.rect_filled(rect, CornerRadius::same(radius as u8), middle);
    painter.add(super::glass::gradient(rect.shrink(0.5), radius, |u, v| {
        theme::mix(a, b, (u + v) / 2.0)
    }));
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
