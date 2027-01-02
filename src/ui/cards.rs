//! Albums, artists, songs and mixes as tiles or as lines, the grids and lists
//! they are laid out in, and the buttons that switch between these layouts.

use std::sync::Arc;

use egui::scroll_area::ScrollBarVisibility;
use egui::{Color32, CornerRadius, Rect, Response, Sense, Ui, UiBuilder, Vec2, pos2, vec2};

use super::glass::{self, Tone};
use super::icons::{self, Icon};
use super::theme::{self, DIM, FAINT, TEXT};
use super::widgets;
use crate::config::Look;

/// Between tiles, in both directions, on every page.
pub const GAP: f32 = 22.0;
/// Smallest width of a tile.
pub const TILE: f32 = 164.0;
/// Above the first row, for its highlight.
const TOP: f32 = 12.0;
/// What a page leaves free at its end: the player floats there.
pub const FOOT: f32 = 106.0;
/// The same in empty rows after a list.
pub const TAIL: usize = 2;
const SMALL_GAP: f32 = 16.0;
const SMALL: f32 = 112.0;
/// Room around a scrolled page, so shadows are not cut at its edges.
const BLEED: f32 = 22.0;
/// How far the highlight of a tile reaches beyond its picture.
const PAD: f32 = 9.0;
const LINE: f32 = 62.0;

/// What a tile or line says.
#[derive(Default)]
pub struct Face<'a> {
    pub title: &'a str,
    pub sub: &'a str,
    /// Less important; left out where the rest needs the room.
    pub extra: &'a str,
    /// A portrait instead of a cover.
    pub round: bool,
    /// Heart state; `None` leaves the heart out.
    pub liked: Option<bool>,
    /// It is what plays now; the value says whether it is running.
    pub playing: Option<bool>,
    /// Songs can be selected; the value says whether this one is.
    pub selected: Option<bool>,
}

/// The parts of a tile or line that take clicks.
pub struct Hit {
    pub open: Response,
    pub play: Response,
    pub heart: Option<Response>,
    pub more: Response,
}

impl Hit {
    /// Opens the same menu by right click and from the "More" button.
    pub fn menu(&self, mut body: impl FnMut(&mut Ui)) {
        self.open.context_menu(&mut body);
        self.play.context_menu(&mut body);
        widgets::button_menu(&self.more, &mut body);
    }
}

type Art<'a> = &'a mut dyn FnMut(&Ui, Rect, f32);

/// Lines of text below the picture. A narrow tile needs one more.
fn text_lines(width: f32, small: bool) -> usize {
    if small || width > 260.0 { 2 } else { 3 }
}

/// Height of a tile of this width.
pub fn tile_height(width: f32, small: bool) -> f32 {
    if small {
        width + 8.0 + 34.0
    } else {
        let text = if text_lines(width, small) == 2 {
            40.0
        } else {
            56.0
        };
        width + 11.0 + text
    }
}

/// Room before item `i` of a row. It differs by a pixel here and there, so
/// that every item starts on a whole one and keeps its edges sharp.
pub fn before(i: usize, cell: f32, gap: f32) -> f32 {
    let start = |i: usize| ((cell + gap) * i as f32).round();
    if i == 0 {
        0.0
    } else {
        start(i) - start(i - 1) - cell
    }
}

/// A picture with text below it. A pane of glass rises behind it under the
/// pointer and stays while it plays or is selected. `None` while it is out
/// of view.
pub fn tile(
    ui: &mut Ui,
    accent: Color32,
    width: f32,
    small: bool,
    face: &Face,
    art: Art,
) -> Option<Hit> {
    let height = tile_height(width, small);
    let (rect, open) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let side = width;
    let still = Rect::from_min_size(rect.min, Vec2::splat(side));
    let scale = (side / 150.0).clamp(0.72, 1.0);
    let disc = 42.0 * scale;
    let button = 32.0 * scale;
    // On a portrait the buttons sit on the circle, not in its empty corners.
    let inset = if face.round { side * 0.146 } else { 0.0 };
    let edge = if face.round { 2.0 } else { 9.0 * scale };
    let corner = |size: f32| (inset + edge + size / 2.0).min(side / 2.0);

    let play_home = Rect::from_center_size(
        still.right_bottom() - Vec2::splat(corner(disc) - inset * 0.35),
        Vec2::splat(disc),
    );
    let play = ui.interact(play_home, open.id.with("play"), Sense::click());
    let more_id = open.id.with("more");
    let hovered = open.contains_pointer()
        || widgets::menu_open(&open)
        || egui::Popup::is_id_open(ui.ctx(), more_id.with("popup"));
    let ctx = ui.ctx().clone();
    let lift = widgets::anim(&ctx, open.id.with("lift"), hovered, 0.2);
    let radius = if face.round {
        (side / 2.0).min(255.0)
    } else if small {
        7.0
    } else {
        9.0
    };
    let selected = face.selected == Some(true);
    let marked = selected || face.playing.is_some();
    let back = if marked { 1.0 } else { lift };
    if back > 0.0 {
        let tone = Tone {
            hover: lift,
            tint: if marked { 0.7 } else { 0.0 },
            clear: false,
        };
        let reach = if small { PAD - 2.0 } else { PAD };
        ui.scope(|ui| {
            ui.multiply_opacity(back);
            glass::pane(ui, rect.expand(reach), 15.0, tone);
        });
    }
    let picture = still;
    art(ui, picture, radius);
    if lift > 0.0 {
        let veil = theme::black((54.0 * lift) as u8);
        ui.painter()
            .rect_filled(picture, CornerRadius::same(radius as u8), veil);
        let over = widgets::anim(&ctx, open.id.with("over"), play.hovered(), 0.14);
        let at = play_home.translate(vec2(0.0, 8.0 * (1.0 - lift)));
        let fill = theme::mix(accent, Color32::WHITE, 0.12 * over).gamma_multiply(lift);
        let r = disc / 2.0 * (0.8 + 0.2 * lift) * (1.0 + 0.06 * over);
        let inside = ui
            .painter()
            .with_clip_rect(picture.intersect(ui.clip_rect()));
        widgets::shadow(&inside, at, disc / 2.0, (110.0 * lift) as u8);
        ui.painter().circle_filled(at.center(), r, fill);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(at.center() + vec2(1.5, 0.0), Vec2::splat(disc * 0.38)),
            Icon::Play,
            theme::on(accent).gamma_multiply(lift),
        );
    }
    let more = widgets::overlay_button(
        ui,
        Rect::from_center_size(
            picture.right_top() + vec2(-corner(button), corner(button)),
            Vec2::splat(button),
        ),
        more_id,
        Icon::More,
        lift,
        theme::black(150),
        "More",
    );
    let heart = face.liked.map(|on| {
        let at = Rect::from_center_size(
            picture.left_top() + Vec2::splat(corner(button)),
            Vec2::splat(button),
        );
        heart(ui, at, &open, on, lift, accent, theme::black(150))
    });
    if let Some(on) = face.selected {
        let at = picture.left_bottom() + vec2(18.0, -18.0);
        tick(ui, at, on, accent);
    } else if let Some(running) = face.playing {
        let at = Rect::from_min_size(picture.left_bottom() + vec2(8.0, -34.0), Vec2::splat(26.0));
        ui.painter()
            .rect_filled(at, CornerRadius::same(7), theme::black(165));
        widgets::playing_bars(ui, at.shrink(7.0), accent, running);
    }

    let (title_font, sub_font) = if small {
        (theme::medium(12.5), theme::sans(11.5))
    } else {
        (theme::medium(13.5), theme::sans(12.5))
    };
    let title_color = if face.playing.is_some() {
        theme::mix(accent, TEXT, 0.3)
    } else {
        TEXT
    };
    let dim = if small { DIM } else { soft() };
    let painter = ui.painter();
    let text_w = side;
    let lines = |text: &str, font: &egui::FontId, color, rows| {
        let mut job = theme::block_job(text, font.clone(), color, text_w, rows);
        if face.round {
            job.halign = egui::Align::Center;
        }
        painter.layout_job(job)
    };
    // What a long title takes, the rest goes without.
    let all = text_lines(width, small);
    let rows = all - 1;
    let title = lines(face.title, &title_font, title_color, rows);
    let both = format!("{} · {}", face.sub, face.extra);
    let left = all - title.rows.len();
    let joined = (!face.extra.is_empty())
        .then(|| lines(&both, &sub_font, dim, 1))
        .filter(|g| !g.elided);
    let sub = match joined {
        Some(joined) if left == 1 => joined,
        _ if face.extra.is_empty() || left == 1 => lines(face.sub, &sub_font, dim, left),
        _ => lines(face.sub, &sub_font, dim, 1),
    };
    let last = (left == 2 && !face.extra.is_empty()).then(|| lines(face.extra, &sub_font, dim, 1));
    let elided = title.elided || sub.elided || last.as_ref().is_some_and(|g| g.elided);
    let x = if face.round {
        picture.center().x
    } else {
        picture.left()
    };
    let y = picture.bottom() + if small { 8.0 } else { 11.0 };
    let sub_y = y + title.size().y + 1.0;
    painter.galley(pos2(x, y), title, title_color);
    let last_y = sub_y + sub.size().y;
    painter.galley(pos2(x, sub_y), sub, dim);
    if let Some(last) = last {
        painter.galley(pos2(x, last_y), last, dim);
    }
    if open.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let open = if elided {
        open.on_hover_text(format!("{}\n{}", face.title, face.sub))
    } else {
        open
    };
    Some(Hit {
        open,
        play,
        heart,
        more,
    })
}

/// `text`, or nothing when it would say nothing.
pub fn some(known: bool, text: impl FnOnce() -> String) -> String {
    if known { text() } else { String::new() }
}

/// Secondary text on glass; a fixed grey would vanish on a bright pane.
pub fn soft() -> Color32 {
    theme::white(158)
}

/// A heart over a picture or a line: always there when set, else on hover.
fn heart(
    ui: &Ui,
    at: Rect,
    owner: &Response,
    on: bool,
    shown: f32,
    accent: Color32,
    back: Color32,
) -> Response {
    let icon = if on { Icon::Heart } else { Icon::HeartLine };
    let shown = if on { 1.0 } else { shown };
    let label = super::views::heart_label(on);
    let id = owner.id.with("heart");
    let response = widgets::overlay_button(ui, at, id, icon, shown, back, label);
    if on {
        // Over the grey one: favourites carry the accent.
        icons::paint(ui.painter(), at.shrink(at.width() * 0.26), icon, accent);
    }
    response
}

/// The mark of a song that can be selected.
pub fn tick(ui: &Ui, at: egui::Pos2, on: bool, accent: Color32) {
    let painter = ui.painter();
    if on {
        painter.circle_filled(at, 9.0, accent);
        icons::paint(
            painter,
            Rect::from_center_size(at, Vec2::splat(11.0)),
            Icon::Check,
            theme::on(accent),
        );
    } else {
        painter.circle_filled(at, 9.0, theme::black(130));
        painter.circle_stroke(at, 8.5, egui::Stroke::new(1.5, theme::white(150)));
    }
}

/// One line of a list. `columns` are shown from the right, each with its
/// width, as far as there is room for them.
pub fn line(
    ui: &mut Ui,
    accent: Color32,
    face: &Face,
    columns: &[(String, f32)],
    art: Art,
) -> Option<Hit> {
    let width = ui.available_width();
    let (rect, open) = ui.allocate_exact_size(vec2(width, LINE), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    // The cover lines up with the page, the highlight reaches beyond it.
    let rect = rect.expand2(vec2(10.0, 0.0));
    let more_id = open.id.with("more");
    let hovered = open.contains_pointer()
        || widgets::menu_open(&open)
        || egui::Popup::is_id_open(ui.ctx(), more_id.with("popup"));
    let hover = widgets::anim(ui.ctx(), open.id.with("hover"), hovered, 0.14);
    if hover > 0.0 {
        let row = rect.shrink2(vec2(0.0, 1.0));
        let tone = Tone {
            hover,
            ..Default::default()
        };
        ui.scope(|ui| {
            ui.multiply_opacity(hover);
            glass::pane(ui, row, 12.0, tone);
        });
    }
    let picture = Rect::from_center_size(
        pos2(rect.left() + 10.0 + 23.0, rect.center().y),
        Vec2::splat(46.0),
    );
    let radius = if face.round { 23.0 } else { 6.0 };
    art(ui, picture, radius);
    let play = ui.interact(picture, open.id.with("play"), Sense::click());
    if hover > 0.0 {
        ui.painter().rect_filled(
            picture,
            CornerRadius::same(radius as u8),
            theme::black(130).gamma_multiply(hover),
        );
        let over = widgets::anim(ui.ctx(), open.id.with("over"), play.hovered(), 0.14);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(picture.center() + vec2(1.0, 0.0), Vec2::splat(16.0)),
            Icon::Play,
            theme::mix(TEXT, accent, over).gamma_multiply(hover),
        );
    }
    let at =
        |x: f32| Rect::from_center_size(pos2(rect.right() - x, rect.center().y), Vec2::splat(30.0));
    let more = widgets::overlay_button(
        ui,
        at(24.0),
        more_id,
        Icon::More,
        0.45 + 0.55 * hover,
        Color32::TRANSPARENT,
        "More",
    );
    let heart = face
        .liked
        .map(|on| heart(ui, at(58.0), &open, on, hover, accent, Color32::TRANSPARENT));

    let x = picture.right() + 14.0;
    let mut right = rect.right() - 86.0;
    // The name keeps at least this much of the line.
    let name = (rect.width() * 0.36).max(220.0);
    for (text, wide) in columns {
        if right - wide - x < name {
            break;
        }
        let cell =
            ui.painter()
                .layout_job(theme::line_job(text, theme::sans(12.5), DIM, wide - 16.0));
        let pos = pos2(right - wide, rect.center().y - cell.size().y / 2.0);
        ui.painter().galley(pos, cell, DIM);
        right -= wide;
    }
    let text_w = (right - x - 16.0).max(60.0);
    let title = ui.painter().layout_job(theme::line_job(
        face.title,
        theme::medium(14.0),
        TEXT,
        text_w,
    ));
    let sub = ui
        .painter()
        .layout_job(theme::line_job(face.sub, theme::sans(12.5), DIM, text_w));
    let top = rect.center().y - (title.size().y + sub.size().y + 2.0) / 2.0;
    let sub_y = top + title.size().y + 2.0;
    ui.painter().galley(pos2(x, top), title, TEXT);
    ui.painter().galley(pos2(x, sub_y), sub, DIM);
    if open.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    Some(Hit {
        open,
        play,
        heart,
        more,
    })
}

/// How many columns of at least `least` fit into `width`, how wide each is,
/// and the gap that makes the last one end exactly at the edge.
pub fn split(width: f32, least: f32, gap: f32) -> (usize, f32, f32) {
    let cols = ((width + gap) / (least + gap)).floor().max(1.0);
    let cell = ((width - gap * (cols - 1.0)) / cols).floor();
    let rest = width - cell * cols;
    (
        cols as usize,
        cell,
        if cols > 1.0 { rest / (cols - 1.0) } else { gap },
    )
}

/// [`split`] for tiles.
pub fn columns(width: f32, small: bool) -> (usize, f32, f32) {
    if small {
        split(width, SMALL, SMALL_GAP)
    } else {
        columns_of(width, TILE)
    }
}

/// [`split`] for tiles of at least `least`, but two smaller ones rather than
/// a single huge one.
pub fn columns_of(width: f32, least: f32) -> (usize, f32, f32) {
    let half = (width - GAP) / 2.0;
    let least = if half >= 128.0 {
        least.min(half)
    } else {
        least
    };
    split(width, least, GAP)
}

/// [`columns_of`] for `count` cards: nearly a full row grows to fill it.
pub fn fill(width: f32, count: usize, least: f32) -> (usize, f32, f32) {
    let (cols, size, gap) = columns_of(width, least);
    let n = count.max(1) as f32;
    let full = ((width + GAP) / n - GAP).floor();
    if count < cols && full <= size * 1.4 {
        (cols, full, (width - full * n) / (n - 1.0).max(1.0))
    } else {
        (cols, size, gap)
    }
}

/// A scrolled page as wide as `ui`, with room around it for shadows.
pub fn scroll(ui: &mut Ui, salt: &str, body: impl FnOnce(&mut Ui)) {
    wide(ui, |ui| {
        let shown = egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(BLEED as i8, 0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add_space(TOP);
                        body(ui);
                        ui.add_space(FOOT - 30.0);
                    });
            });
        soften(ui, shown.inner_rect, shown.state.offset.y);
    });
}

/// Lets what was scrolled up and away dissolve at the upper edge.
pub fn soften(ui: &Ui, area: Rect, scrolled: f32) {
    if scrolled < 1.0 {
        return;
    }
    let mut edge = area;
    edge.set_height(26.0);
    let most = (scrolled / 26.0).min(1.0);
    glass::dissolve(ui, edge, |t| (1.0 - t) * most);
}

/// Where each initial starts in an ordered list.
pub type Initials = Arc<Vec<(char, u32)>>;

/// The initials of ordered sort keys. `#` is what comes before the letters
/// and `…` what comes after them.
pub fn initials(keys: impl Iterator<Item = String>) -> Initials {
    let mut found: Vec<(char, u32)> = Vec::new();
    for (i, key) in keys.enumerate() {
        let initial = match key.chars().next() {
            Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
            Some(c) if c > 'z' => '…',
            _ => '#',
        };
        if !found.iter().rev().any(|(c, _)| *c == initial) {
            found.push((initial, i as u32));
        }
    }
    Arc::new(found)
}

/// A scrolled list of rows, with room beside them for their highlight.
pub fn rows(
    ui: &mut Ui,
    salt: &str,
    height: f32,
    count: usize,
    marks: &[(char, u32)],
    draw: impl FnMut(&mut Ui, usize),
) {
    stack(ui, salt, height, count, marks, draw);
}

fn wide(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    let rect = ui.available_rect_before_wrap().expand2(vec2(BLEED, 0.0));
    ui.scope_builder(UiBuilder::new().max_rect(rect), body);
}

/// A scrolled grid of `count` tiles. Only what is in view is drawn.
pub fn grid(
    ui: &mut Ui,
    salt: &str,
    count: usize,
    small: bool,
    marks: &[(char, u32)],
    mut draw: impl FnMut(&mut Ui, usize, f32),
) {
    let (cols, size, gap) = columns(ui.available_width(), small);
    let below = if small { 18.0 } else { GAP };
    let height = tile_height(size, small);
    let rows = count.div_ceil(cols);
    let marks: Vec<(char, u32)> = marks.iter().map(|(c, i)| (*c, i / cols as u32)).collect();
    stack(ui, salt, height + below, rows, &marks, |ui, row| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for i in row * cols..((row + 1) * cols).min(count) {
            ui.add_space(before(i - row * cols, size, gap));
            draw(ui, i, size);
        }
    });
}

/// The same for lines.
pub fn lines(
    ui: &mut Ui,
    salt: &str,
    count: usize,
    marks: &[(char, u32)],
    draw: impl FnMut(&mut Ui, usize),
) {
    stack(ui, salt, LINE, count, marks, draw);
}

/// Scrolled rows of one height, of which only those in view are drawn.
/// `marks` are the initials and the rows they start in.
fn stack(
    ui: &mut Ui,
    salt: &str,
    height: f32,
    count: usize,
    marks: &[(char, u32)],
    mut draw: impl FnMut(&mut Ui, usize),
) {
    const BOTTOM: f32 = FOOT;
    wide(ui, |ui| {
        let jump = ui.id().with((salt, "jump"));
        let mut area = egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, false]);
        let seen = ui.available_height();
        let long = TOP + height * count as f32 + BOTTOM > 3.0 * seen;
        let step = if long {
            rail_step(seen, marks.len())
        } else {
            None
        };
        if step.is_some() {
            // The initials take the place of the bar.
            area = area.scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
        }
        if let Some(row) = ui.data_mut(|d| d.remove_temp::<u32>(jump)) {
            // Just below the edge, where the page is no longer faded.
            area = area.vertical_scroll_offset((height * row as f32 - 14.0).max(0.0));
        }
        let shown = area.show_viewport(ui, |ui, view| {
            ui.set_height(TOP + height * count as f32 + BOTTOM);
            let area = ui.max_rect();
            let first = ((view.min.y - TOP) / height).floor().max(0.0) as usize;
            let last = ((view.max.y - TOP) / height).ceil().max(0.0) as usize;
            for row in first..last.min(count) {
                let top = area.top() + TOP + height * row as f32;
                let rect = Rect::from_min_max(
                    pos2(area.left() + BLEED, top),
                    pos2(area.right() - BLEED, top + height),
                );
                let place = UiBuilder::new()
                    .id_salt(row)
                    .max_rect(rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Min));
                let mut ui = ui.new_child(place);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                draw(&mut ui, row);
            }
        });
        soften(ui, shown.inner_rect, shown.state.offset.y);
        if let Some(step) = step {
            let first = (shown.state.offset.y / height).round() as u32;
            rail(ui, shown.inner_rect, step, marks, first, jump);
        }
    });
}

/// Height of an initial in [`rail`], if the page has use and room for them.
fn rail_step(height: f32, count: usize) -> Option<f32> {
    // A handful of them is no faster than the wheel.
    let step = ((height - FOOT - TOP) / count.max(1) as f32)
        .min(18.0)
        .floor();
    (count >= 8 && step >= 11.0).then_some(step)
}

/// The initials at the right edge of a long list; a press or a drag goes to
/// where they start. `first` is the row at the top.
fn rail(ui: &Ui, area: Rect, step: f32, marks: &[(char, u32)], first: u32, jump: egui::Id) {
    let room = area.height() - FOOT - TOP;
    let size = vec2(26.0, step * marks.len() as f32);
    let top = area.top() + TOP + ((room - size.y) / 2.0).round();
    let rect = Rect::from_min_size(pos2(area.right() - BLEED + 5.0, top), size);
    let response = ui.interact(rect, jump, Sense::click_and_drag());
    let under = response
        .interact_pointer_pos()
        .or(response.hover_pos())
        .map(|p| (((p.y - rect.top()) / step).max(0.0) as usize).min(marks.len() - 1));
    // Several may start in one row; the first of them stands for it.
    let now = match marks.iter().position(|(_, row)| *row >= first) {
        Some(n) if marks[n].1 == first => n,
        Some(n) => n.saturating_sub(1),
        None => marks.len() - 1,
    };
    for (n, (initial, _)) in marks.iter().enumerate() {
        let color = if under == Some(n) || now == n {
            TEXT
        } else if under.is_some() {
            DIM
        } else {
            FAINT
        };
        let at = pos2(rect.center().x, rect.top() + step * (n as f32 + 0.5));
        let font = theme::medium(if under == Some(n) { 13.0 } else { 10.0 });
        ui.painter()
            .text(at, egui::Align2::CENTER_CENTER, initial, font, color);
    }
    if let Some(n) = under {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let chosen = response.clicked() || response.is_pointer_button_down_on();
        if chosen && marks[n].1 != first {
            ui.data_mut(|d| d.insert_temp(jump, marks[n].1));
            ui.ctx().request_repaint();
        }
    }
}

/// Width of [`layout_switch`].
pub const SWITCH: f32 = 3.0 * 32.0 + 6.0;

/// Small buttons that choose how a page shows its items.
pub fn layout_switch(ui: &mut Ui, accent: Color32, now: Look) -> Option<Look> {
    let mut chosen = None;
    let (rect, response) = ui.allocate_exact_size(vec2(SWITCH, 34.0), Sense::hover());
    glass::pane(ui, rect, 12.0, Tone::default());
    let all = [
        (Look::Tiles, Icon::Albums, "Tiles"),
        (Look::Small, Icon::Grid, "Small tiles"),
        (Look::List, Icon::List, "List"),
    ];
    let cell = |n: f32| {
        Rect::from_min_size(
            rect.left_top() + vec2(3.0 + 32.0 * n, 3.0),
            vec2(32.0, 28.0),
        )
    };
    // The mark slides to the chosen button.
    let place = all.iter().position(|(l, ..)| *l == now).unwrap_or(0);
    let at = widgets::follow(
        ui.ctx(),
        response.id.with("mark"),
        32.0 * place as f32,
        16.0,
    );
    ui.painter().rect_filled(
        cell(at / 32.0),
        CornerRadius::same(9),
        accent.gamma_multiply(0.26),
    );
    for (n, (layout, icon, label)) in all.into_iter().enumerate() {
        let cell = cell(n as f32);
        let button = ui.interact(cell, response.id.with(label), Sense::click());
        let hover = widgets::anim(ui.ctx(), button.id.with("hover"), button.hovered(), 0.14);
        let color = if layout == now {
            theme::mix(accent, Color32::WHITE, 0.4)
        } else {
            theme::mix(FAINT, TEXT, 0.3 + 0.7 * hover)
        };
        let glyph = Rect::from_center_size(cell.center(), Vec2::splat(17.0));
        icons::paint(ui.painter(), glyph, icon, color);
        if button.on_hover_text(label).clicked() && layout != now {
            chosen = Some(layout);
        }
    }
    chosen
}

/// Whether these chips fit in a page's header, next to the layout switch and
/// a title of one word.
pub fn chips_fit(ui: &Ui, labels: &[&str]) -> bool {
    let wide: f32 = labels
        .iter()
        .map(|l| {
            let galley =
                ui.painter()
                    .layout_no_wrap(l.to_string(), theme::sans(12.5), Color32::PLACEHOLDER);
            galley.size().x + 22.0 + 8.0
        })
        .sum();
    wide + SWITCH + 230.0 < ui.available_width()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_are_found_once_and_in_order() {
        let names = ["(x)", "1999", "Abba", "air", "Ärzte", "The Beatles", "東京"];
        let keys = names.iter().map(|n| crate::model::sort_key(n));
        let found = initials(keys);
        assert_eq!(*found, [('#', 0), ('A', 2), ('B', 5), ('…', 6)]);
    }
}
