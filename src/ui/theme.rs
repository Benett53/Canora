//! Look and type.
//!
//! A warm near-black room lit by the record that is playing: the blurred
//! cover sits behind everything and its strongest colour becomes the accent.
//! Titles are set in a light serif like liner notes, labels in spaced small
//! capitals, times in a monospace so digits do not jump.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, Visuals};

pub const BASE: Color32 = Color32::from_rgb(0x0E, 0x0D, 0x0C);
pub const TEXT: Color32 = Color32::from_rgb(0xEE, 0xEA, 0xE4);
pub const DIM: Color32 = Color32::from_rgb(0x9C, 0x96, 0x8E);
pub const FAINT: Color32 = Color32::from_rgb(0x6A, 0x65, 0x5F);
pub const DANGER: Color32 = Color32::from_rgb(0xF0, 0x7A, 0x6A);
pub const OK: Color32 = Color32::from_rgb(0x7F, 0xC8, 0x8E);
/// Brass, until a cover supplies its own colour.
pub const DEFAULT_ACCENT: Color32 = Color32::from_rgb(0xD9, 0xA5, 0x5B);

pub fn white(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
}

pub fn black(alpha: u8) -> Color32 {
    Color32::from_black_alpha(alpha)
}

pub fn surface() -> Color32 {
    white(7)
}
pub fn hover() -> Color32 {
    white(13)
}
pub fn line() -> Color32 {
    white(20)
}

pub fn serif(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("serif".into()))
}
pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(
            name.to_string(),
            std::sync::Arc::new(FontData::from_static(bytes)),
        );
    };
    add(
        &mut fonts,
        "plex-sans",
        include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf"),
    );
    add(
        &mut fonts,
        "plex-sans-medium",
        include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf"),
    );
    add(
        &mut fonts,
        "plex-serif-light",
        include_bytes!("../../assets/fonts/IBMPlexSerif-Light.ttf"),
    );
    add(
        &mut fonts,
        "jetbrains-mono",
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
    );

    // egui's own fonts stay behind ours for symbols and emoji.
    let fallback: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let with = |first: &str| {
        let mut list = vec![first.to_string()];
        list.extend(fallback.iter().cloned());
        list
    };
    fonts
        .families
        .insert(FontFamily::Proportional, with("plex-sans"));
    fonts
        .families
        .insert(FontFamily::Name("medium".into()), with("plex-sans-medium"));
    fonts
        .families
        .insert(FontFamily::Name("serif".into()), with("plex-serif-light"));
    let mut mono = vec!["jetbrains-mono".to_string()];
    mono.extend(fallback.iter().cloned());
    fonts.families.insert(FontFamily::Monospace, mono);
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context, accent: Color32) {
    let mut v = Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = Color32::from_rgb(0x1A, 0x18, 0x16);
    v.extreme_bg_color = white(9);
    v.faint_bg_color = surface();
    v.window_stroke = Stroke::new(1.0, line());
    v.window_corner_radius = egui::CornerRadius::same(10);
    v.menu_corner_radius = egui::CornerRadius::same(10);
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: black(140),
    };
    v.window_shadow = v.popup_shadow;
    v.selection.bg_fill = accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, accent);
    v.hyperlink_color = accent;
    v.text_cursor.stroke = Stroke::new(1.5, accent);

    let radius = egui::CornerRadius::same(8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = Color32::TRANSPARENT;
    w.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    w.noninteractive.bg_stroke = Stroke::new(1.0, line());
    w.noninteractive.fg_stroke = Stroke::new(1.0, DIM);
    w.inactive.bg_fill = surface();
    w.inactive.weak_bg_fill = surface();
    w.inactive.bg_stroke = Stroke::new(1.0, white(16));
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = radius;
    w.hovered.bg_fill = hover();
    w.hovered.weak_bg_fill = hover();
    w.hovered.bg_stroke = Stroke::new(1.0, white(30));
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.corner_radius = radius;
    w.active.bg_fill = accent.gamma_multiply(0.3);
    w.active.weak_bg_fill = accent.gamma_multiply(0.3);
    w.active.bg_stroke = Stroke::new(1.0, accent);
    w.active.fg_stroke = Stroke::new(1.0, TEXT);
    w.active.corner_radius = radius;
    w.open = w.hovered;

    ctx.all_styles_mut(|style| {
        style.visuals = v.clone();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.spacing.menu_margin = egui::Margin::same(8);
        style.animation_time = if super::widgets::calm() { 0.0 } else { 0.16 };
        style.text_styles.insert(egui::TextStyle::Body, sans(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, sans(14.0));
        style.text_styles.insert(egui::TextStyle::Small, sans(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, mono(12.5));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, serif(28.0));
    });
}

/// A single line that ends in "…" when wider than `max_width`.
pub fn line_job(text: &str, font: FontId, color: Color32, max_width: f32) -> LayoutJob {
    let mut job = LayoutJob::single_section(
        text.to_string(),
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

/// A heading on one line, smaller where the full size does not fit.
pub fn heading(
    painter: &egui::Painter,
    text: &str,
    size: f32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let set = |size| painter.layout_job(line_job(text, serif(size), TEXT, max_width));
    for part in [1.0, 0.85, 0.72] {
        let line = set(size * part);
        if !line.elided {
            return line;
        }
    }
    set(size * 0.72)
}

/// Up to `rows` wrapped lines.
pub fn block_job(
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
    rows: usize,
) -> LayoutJob {
    let mut job = line_job(text, font, color, max_width);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = false;
    job
}

/// Spaced capitals for section labels.
pub fn caps_job(text: &str, size: f32, color: Color32) -> LayoutJob {
    LayoutJob::single_section(
        text.to_uppercase(),
        TextFormat {
            font_id: medium(size),
            color,
            extra_letter_spacing: size * 0.14,
            ..Default::default()
        },
    )
}

/// Mix two colours; `t = 0` gives `a`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    // The parts of a colour are stored multiplied by its alpha.
    Color32::from_rgba_premultiplied(
        f(a.r(), b.r()),
        f(a.g(), b.g()),
        f(a.b(), b.b()),
        f(a.a(), b.a()),
    )
}

/// Text colour that reads on top of `fill`.
pub fn on(fill: Color32) -> Color32 {
    let lum =
        0.299 * f32::from(fill.r()) + 0.587 * f32::from(fill.g()) + 0.114 * f32::from(fill.b());
    if lum > 150.0 { BASE } else { TEXT }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixing_hits_both_ends() {
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
    }

    #[test]
    fn contrast_colour_flips() {
        assert_eq!(on(Color32::WHITE), BASE);
        assert_eq!(on(Color32::BLACK), TEXT);
    }
}
