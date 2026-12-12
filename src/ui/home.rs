//! The page the window opens with: suggestions from the listener's own
//! library. Also the lists behind them: a mix, favourites, and automatic
//! playlists with the form for their rules.

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Ui, UiBuilder, Vec2, pos2, vec2,
};

use super::icons::{self, Icon};
use super::lists;
use super::picks::{MixPage, Stored};
use super::theme::{self, DIM, FAINT, TEXT};
use super::views::{self, Row, RowExtra};
use super::widgets::{self, PillStyle};
use super::{Action, App, Dialog, Intent, Load, Pick, View, plural};
use crate::discover::{Mix, NewArtist, Suggested};
use crate::history;
use crate::model::{Album, Track, format_length};
use crate::smart::{Order, Played, Smart};

const GAP: f32 = 22.0;
const ROW: f32 = 50.0;

fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

pub fn page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let source = app.current_source();
    let id = source.id.clone();
    let detail = format!("Picked from {} by what you play", source.name);
    let stored = match app.home.get(&id) {
        Some(Load::Ready(s)) => Some(s.clone()),
        _ => None,
    };
    let ready = stored.as_ref().is_some_and(|s| !s.home.pool.is_empty());
    let (_, hour) = history::local_time();
    views::header(app, ui, greeting(hour), &detail, actions, |_| {});
    if !views::source_status(app, ui, actions) {
        return;
    }
    let albums = app.current_source().albums.ready().cloned();
    if albums.as_ref().is_none_or(|a| a.is_empty()) {
        views::no_music(app, ui, actions);
        return;
    }
    let Some(stored) = stored else {
        match app.home.get(&id) {
            Some(Load::Failed(e)) => {
                let e = e.clone();
                views::empty(ui, "No suggestions right now", &e);
                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    let icon = Some(Icon::Refresh);
                    if widgets::pill(ui, "Try again", icon, PillStyle::Outline, accent).clicked() {
                        actions.push(Action::NewHome);
                    }
                });
            }
            _ => {
                ui.add_space(40.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(egui::RichText::new("Looking through your music…").color(DIM));
                });
            }
        }
        return;
    };
    egui::ScrollArea::vertical()
        .id_salt("home")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if ready {
                for_you(app, ui, &stored, actions);
                ui.add_space(30.0);
            }
            if stored.home.learning && !app.config.taste_asked {
                taste_question(app, ui, &stored, actions);
                ui.add_space(30.0);
            }
            sections(app, ui, &id, &stored, albums.as_deref(), actions);
            ui.add_space(34.0);
        });
}

/// The wide card at the top: one click, and something good plays.
fn for_you(app: &mut App, ui: &mut Ui, stored: &Stored, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let width = ui.available_width() - 6.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 148.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let ctx = ui.ctx().clone();
    let hover = widgets::anim(
        &ctx,
        response.id.with("hover"),
        response.contains_pointer(),
        0.2,
    );
    let base = theme::mix(theme::BASE, accent, 0.2 + 0.05 * hover);
    ui.painter().rect_filled(rect, CornerRadius::same(16), base);

    // A row of covers from the mix on the right, fading into the card.
    let mut covers: Vec<(&str, Option<&str>)> = Vec::new();
    for t in &stored.home.pool {
        let cover = t.cover.as_deref();
        if cover.is_some() && !covers.iter().any(|c| c.1 == cover) {
            covers.push((&t.source, cover));
            if covers.len() == 5 {
                break;
            }
        }
    }
    let size = 104.0;
    let shown = (((width - 500.0) / 78.0).floor().max(0.0) as usize).min(covers.len());
    for (n, (source, cover)) in covers.into_iter().take(shown).enumerate().rev() {
        let x = rect.right() - 22.0 - size - 78.0 * n as f32;
        let at = Rect::from_min_size(
            pos2(x, rect.center().y - size / 2.0 - 3.0 * hover),
            Vec2::splat(size),
        );
        widgets::shadow(ui.painter(), at, 8.0, 120);
        let tex = app.covers.get(source, cover, false);
        widgets::cover(ui, at, tex, cover.unwrap_or(""), 8.0);
    }

    let disc = Rect::from_center_size(pos2(rect.left() + 64.0, rect.center().y), Vec2::splat(68.0));
    ui.painter()
        .circle_filled(disc.center(), 34.0 + 1.5 * hover, accent);
    icons::paint(
        ui.painter(),
        disc.shrink(21.0).translate(vec2(2.0, 0.0)),
        Icon::Play,
        theme::on(accent),
    );
    let x = disc.right() + 24.0;
    let text_w = 310.0;
    let title = ui.painter().layout_job(theme::line_job(
        "Play something for me",
        theme::serif(28.0),
        TEXT,
        text_w,
    ));
    let detail = if stored.home.learning {
        "Gets better with every song you play"
    } else {
        "Favourites and songs you have not heard yet"
    };
    let detail = ui.painter().layout_job(theme::line_job(
        detail,
        theme::sans(13.0),
        theme::white(190),
        text_w,
    ));
    let top = rect.center().y - (title.size().y + detail.size().y + 4.0) / 2.0;
    let detail_y = top + title.size().y + 4.0;
    ui.painter().galley(pos2(x, top), title, TEXT);
    ui.painter()
        .galley(pos2(x, detail_y), detail, theme::white(190));
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        actions.push(Action::PlayForYou);
    }
}

/// Asked once, while there is no history to go by.
fn taste_question(app: &mut App, ui: &mut Ui, stored: &Stored, actions: &mut Vec<Action>) {
    let accent = app.accent;
    egui::Frame::NONE
        .fill(theme::white(8))
        .corner_radius(16)
        .inner_margin(egui::Margin::symmetric(22, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width() - 6.0);
            lists::title(ui, "Who do you like?");
            ui.label(
                egui::RichText::new(
                    "Pick a few artists, and the suggestions start from them. \
                     You can change this later with the heart on an artist's page.",
                )
                .font(theme::sans(13.0))
                .color(DIM),
            );
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for name in stored.home.known.iter().take(36) {
                    let on = app.likes_artist(name);
                    if widgets::chip(ui, name, on, accent).clicked() {
                        actions.push(Action::LikeArtist(name.clone(), !on));
                    }
                }
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let any = !app.config.favourite_artists.is_empty();
                ui.add_enabled_ui(any, |ui| {
                    if widgets::pill(ui, "Done", Some(Icon::Check), PillStyle::Primary, accent)
                        .clicked()
                    {
                        app.config.taste_asked = true;
                        app.save_config();
                        actions.push(Action::NewHome);
                    }
                });
                if widgets::pill(ui, "Not now", None, PillStyle::Ghost, accent).clicked() {
                    app.config.taste_asked = true;
                    app.save_config();
                }
            });
        });
}

fn sections(
    app: &mut App,
    ui: &mut Ui,
    source: &str,
    stored: &Stored,
    albums: Option<&Vec<Album>>,
    actions: &mut Vec<Action>,
) {
    let home = &stored.home;
    let (recent, repeat) = app.lately();

    let mut mixes: Vec<(Arc<Mix>, &'static str)> = Vec::new();
    for mix in &home.mixes {
        mixes.push((Arc::new(mix.clone()), "Mix of the day"));
    }
    let list = |title: &str, detail: &str, tracks: Vec<Track>| {
        Arc::new(Mix {
            title: title.into(),
            detail: detail.into(),
            tracks,
        })
    };
    if repeat.len() >= 4 {
        let mix = list("On repeat", "What you play most", repeat.to_vec());
        mixes.push((mix, "These weeks"));
    }
    if home.rediscover.len() >= 4 {
        let mix = list(
            "Rediscover",
            "Liked, but not heard for a while",
            home.rediscover.clone(),
        );
        mixes.push((mix, "From earlier"));
    }
    if !mixes.is_empty() {
        shelf(
            app,
            ui,
            "Mixes for today",
            mixes.len(),
            178.0,
            62.0,
            &mut |app, ui, i, size, actions| {
                mix_card(app, ui, source, &mixes[i].0, mixes[i].1, size, actions)
            },
            actions,
        );
    }
    if !home.fresh.is_empty() {
        fresh(app, ui, &home.fresh, actions);
    }
    if let Some(albums) = albums {
        let played = albums_of(&recent, albums);
        if !played.is_empty() {
            album_shelf(app, ui, "Recently played", &played, actions);
        }
    }
    for (name, albums) in &home.because {
        let title = format!("Because you listen to {name}");
        album_shelf(app, ui, &title, albums, actions);
    }
    if !home.artists.is_empty() {
        let artists = &home.artists;
        shelf(
            app,
            ui,
            "Artists to get to know",
            artists.len(),
            150.0,
            56.0,
            &mut |app, ui, i, size, actions| {
                artist_card(app, ui, source, &artists[i], size, actions)
            },
            actions,
        );
    }
    if !home.albums.is_empty() {
        album_shelf(app, ui, "Albums you have not heard", &home.albums, actions);
    }
    if !home.added.is_empty() {
        album_shelf(app, ui, "Recently added", &home.added, actions);
    }
    ui.horizontal(|ui| {
        if widgets::pill(
            ui,
            "Show me something else",
            Some(Icon::Refresh),
            PillStyle::Ghost,
            app.accent,
        )
        .on_hover_text("New mixes and suggestions; otherwise they change every day")
        .clicked()
        {
            actions.push(Action::NewHome);
        }
    });
}

/// The albums some tracks are from, each once.
fn albums_of(tracks: &[Track], albums: &[Album]) -> Vec<Album> {
    let mut ids: Vec<&str> = Vec::new();
    for t in tracks {
        if !ids.contains(&t.album_id.as_str()) {
            ids.push(&t.album_id);
        }
    }
    ids.truncate(24);
    let mut found: Vec<Option<&Album>> = vec![None; ids.len()];
    for a in albums {
        if let Some(n) = ids.iter().position(|id| *id == a.id) {
            found[n] = Some(a);
        }
    }
    found.into_iter().flatten().cloned().collect()
}

type Card<'a> = &'a mut dyn FnMut(&mut App, &mut Ui, usize, f32, &mut Vec<Action>);

/// A heading with arrows and one row of cards; the arrows turn the page.
#[allow(clippy::too_many_arguments)]
fn shelf(
    app: &mut App,
    ui: &mut Ui,
    title: &str,
    count: usize,
    card: f32,
    below: f32,
    draw: Card,
    actions: &mut Vec<Action>,
) {
    let width = ui.available_width() - 6.0;
    let cols = ((width + GAP) / (card + GAP)).floor().max(1.0) as usize;
    let size = ((width - GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let first = app.shelves.get(title).copied().unwrap_or(0);
    let last = count.saturating_sub(cols);
    let first = first.min(last);
    let mut next = first;
    section_title(ui, title, width, |ui| {
        if count > cols {
            ui.add_enabled_ui(first < last, |ui| {
                if widgets::icon_button(ui, Icon::Forward, 28.0, DIM, "More").clicked() {
                    next = (first + cols).min(last);
                }
            });
            ui.add_enabled_ui(first > 0, |ui| {
                if widgets::icon_button(ui, Icon::Back, 28.0, DIM, "Back").clicked() {
                    next = first.saturating_sub(cols);
                }
            });
        }
    });
    if next != first {
        app.shelves.insert(title.to_string(), next);
        let since = egui::Id::new(("shelf-turn", title));
        ui.data_mut(|d| d.insert_temp(since, std::time::Instant::now()));
    }
    let since = ui.data(|d| d.get_temp(egui::Id::new(("shelf-turn", title))));
    let t = since.map_or(1.0, |s| widgets::since(ui.ctx(), s, 0.3));
    ui.scope(|ui| {
        if t < 1.0 {
            ui.multiply_opacity(0.2 + 0.8 * t);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let (rect, _) = ui.allocate_exact_size(vec2(0.0, size + below), Sense::hover());
            ui.add_space(-GAP);
            // Only what comes into view is drawn and asks for covers.
            if ui.is_rect_visible(rect.expand2(vec2(width, 0.0))) {
                for i in first..(first + cols).min(count) {
                    draw(app, ui, i, size, actions);
                }
            }
        });
    });
    ui.add_space(26.0);
}

fn section_title(ui: &mut Ui, title: &str, width: f32, extra: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    let galley = ui.painter().layout_job(theme::line_job(
        title,
        theme::serif(23.0),
        TEXT,
        width - 220.0,
    ));
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        TEXT,
    );
    extra(
        &mut ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::right_to_left(Align::Center)),
        ),
    );
    ui.add_space(10.0);
}

fn album_shelf(
    app: &mut App,
    ui: &mut Ui,
    title: &str,
    albums: &[Album],
    actions: &mut Vec<Action>,
) {
    let source = app.current_source().id.clone();
    let playlists = app.editable_playlists(&source);
    shelf(
        app,
        ui,
        title,
        albums.len(),
        156.0,
        56.0,
        &mut |app, ui, i, size, actions| {
            actions.extend(views::album_card(
                ui,
                &mut app.covers,
                &app.liked,
                app.accent,
                &albums[i],
                size,
                &playlists,
            ));
        },
        actions,
    );
}

fn mix_card(
    app: &mut App,
    ui: &mut Ui,
    source: &str,
    mix: &Arc<Mix>,
    label: &'static str,
    size: f32,
    actions: &mut Vec<Action>,
) {
    let accent = app.accent;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size + 62.0), Sense::click());
    let base = Rect::from_min_size(rect.min, Vec2::splat(size));
    let home = Rect::from_center_size(base.right_bottom() - vec2(30.0, 30.0), Vec2::splat(42.0));
    let play = ui.interact(home, response.id.with("play"), Sense::click());
    let hovered = response.contains_pointer() || widgets::menu_open(&response);
    let lift = widgets::anim(ui.ctx(), response.id.with("lift"), hovered, 0.2);
    let cover = base.translate(vec2(0.0, -4.0 * lift));
    if lift > 0.0 {
        widgets::shadow(ui.painter(), cover, 10.0, (160.0 * lift) as u8);
    }
    lists::mosaic(
        app,
        ui,
        cover,
        source,
        &mix.title,
        None,
        Some(&mix.tracks),
        false,
    );
    if lift > 0.0 {
        ui.painter().rect_filled(
            cover,
            CornerRadius::same(10),
            theme::black((40.0 * lift) as u8),
        );
        let over = widgets::anim(ui.ctx(), play.id.with("over"), play.hovered(), 0.14);
        let disc = home.translate(vec2(0.0, 8.0 * (1.0 - lift) - 4.0 * lift));
        let fill = theme::mix(accent, Color32::WHITE, 0.12 * over).gamma_multiply(lift);
        widgets::shadow(ui.painter(), disc, 21.0, (120.0 * lift) as u8);
        ui.painter()
            .circle_filled(disc.center(), 21.0 * (0.8 + 0.2 * lift), fill);
        icons::paint(
            ui.painter(),
            disc.shrink(13.0).translate(vec2(1.5, 0.0)),
            Icon::Play,
            theme::on(accent).gamma_multiply(lift),
        );
    }
    let painter = ui.painter();
    let title = painter.layout_job(theme::line_job(&mix.title, theme::medium(14.0), TEXT, size));
    let detail = painter.layout_job(theme::block_job(
        &mix.detail,
        theme::sans(12.0),
        DIM,
        size,
        2,
    ));
    let top = base.bottom() + 10.0;
    let detail_y = top + title.size().y + 2.0;
    painter.galley(pos2(rect.left(), top), title, TEXT);
    painter.galley(pos2(rect.left(), detail_y), detail, DIM);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let open = Action::Navigate(View::Mix(MixPage {
        label,
        mix: mix.clone(),
    }));
    if play.clicked() {
        actions.push(Action::Queue(mix.tracks.clone(), Intent::Play));
    } else if response.clicked() {
        actions.push(open);
    }
    response.context_menu(|ui| {
        ui.set_min_width(170.0);
        for (label, intent) in [
            ("Play", Intent::Play),
            ("Shuffle", Intent::Shuffle),
            ("Play next", Intent::Next),
            ("Add to queue", Intent::Append),
        ] {
            if ui.button(label).clicked() {
                actions.push(Action::Queue(mix.tracks.clone(), intent));
                ui.close();
            }
        }
        if ui.button("Save as playlist…").clicked() {
            actions.push(save_as_playlist(source, &mix.title, &mix.tracks));
            ui.close();
        }
    });
}

fn save_as_playlist(source: &str, name: &str, tracks: &[Track]) -> Action {
    Action::Ask(Dialog::NewPlaylist {
        source: source.to_string(),
        pick: Pick::Tracks(tracks.to_vec()),
        name: name.to_string(),
    })
}

fn artist_card(
    app: &mut App,
    ui: &mut Ui,
    source: &str,
    artist: &NewArtist,
    size: f32,
    actions: &mut Vec<Action>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size + 56.0), Sense::click());
    let portrait = Rect::from_min_size(rect.min, Vec2::splat(size));
    let tex = app.covers.get(source, artist.cover.as_deref(), false);
    let hover = widgets::anim(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered(),
        0.16,
    );
    if hover > 0.0 {
        widgets::shadow(ui.painter(), portrait, size / 2.0, (150.0 * hover) as u8);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    widgets::cover(ui, portrait, tex, &artist.name, (size / 2.0).min(255.0));
    if hover > 0.0 {
        ui.painter().circle_stroke(
            portrait.center(),
            size / 2.0,
            egui::Stroke::new(1.5, theme::white(60).gamma_multiply(hover)),
        );
    }
    let mut y = portrait.bottom() + 10.0;
    for (text, font, color) in [
        (&artist.name, theme::medium(13.5), TEXT),
        (&artist.reason, theme::sans(12.0), DIM),
    ] {
        let line = ui
            .painter()
            .layout_job(theme::line_job(text, font, color, size));
        let at = pos2(portrait.center().x - line.size().x / 2.0, y);
        y += line.size().y + 2.0;
        ui.painter().galley(at, line, color);
    }
    if response
        .on_hover_text(format!("{}\n{}", artist.name, artist.reason))
        .clicked()
    {
        actions.push(Action::Navigate(View::Artist(artist.name.clone())));
    }
}

/// Songs never played, in columns, each with why it is here.
fn fresh(app: &mut App, ui: &mut Ui, fresh: &[Suggested], actions: &mut Vec<Action>) {
    const TITLE: &str = "Not heard yet";
    let accent = app.accent;
    let width = ui.available_width() - 6.0;
    let tracks = || fresh.iter().map(|s| s.track.clone()).collect::<Vec<_>>();
    section_title(ui, TITLE, width, |ui| {
        if widgets::chip(ui, "Show all", false, accent).clicked() {
            let mix = Arc::new(Mix {
                title: TITLE.into(),
                detail: "Songs you have never played, close to what you like".into(),
                tracks: tracks(),
            });
            actions.push(Action::Navigate(View::Mix(MixPage {
                label: "Suggestions",
                mix,
            })));
        }
        ui.add_space(6.0);
        if widgets::chip(ui, "Play all", false, accent).clicked() {
            actions.push(Action::PlayTracks(tracks(), 0));
        }
    });
    let cols = ((width + GAP) / (300.0 + GAP)).floor().clamp(1.0, 4.0) as usize;
    let cell = ((width - GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    for (r, row) in fresh.chunks(cols).take(4).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (c, item) in row.iter().enumerate() {
                let index = r * cols + c;
                if suggestion(app, ui, item, cell, actions) {
                    actions.push(Action::PlayTracks(tracks(), index));
                }
            }
        });
    }
    ui.add_space(28.0);
}

/// One suggested song; `true` when it should play.
fn suggestion(
    app: &mut App,
    ui: &mut Ui,
    item: &Suggested,
    width: f32,
    actions: &mut Vec<Action>,
) -> bool {
    let accent = app.accent;
    let track = &item.track;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let more_id = response.id.with("more");
    let hovered = response.contains_pointer()
        || widgets::menu_open(&response)
        || egui::Popup::is_id_open(ui.ctx(), more_id.with("popup"));
    let hover = widgets::anim(ui.ctx(), response.id.with("hover"), hovered, 0.14);
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(10),
            theme::white(10).gamma_multiply(hover),
        );
    }
    let cover = Rect::from_min_size(
        pos2(rect.left() + 6.0, rect.center().y - 25.0),
        Vec2::splat(50.0),
    );
    let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
    widgets::cover(ui, cover, tex, &track.album, 6.0);
    let playing = app
        .snap
        .current()
        .is_some_and(|c| c.id == track.id && c.source == track.source);
    if hover > 0.0 {
        ui.painter().rect_filled(
            cover,
            CornerRadius::same(6),
            theme::black(120).gamma_multiply(hover),
        );
        icons::paint(
            ui.painter(),
            cover.shrink(15.0).translate(vec2(1.0, 0.0)),
            Icon::Play,
            TEXT.gamma_multiply(hover),
        );
    }
    let x = cover.right() + 12.0;
    let text_w = rect.right() - x - 8.0 - 66.0 * hover;
    let title_color = if playing {
        theme::mix(accent, TEXT, 0.25)
    } else {
        TEXT
    };
    let mut y = rect.top() + 7.0;
    for (text, font, color) in [
        (&track.title, theme::medium(13.5), title_color),
        (&track.artist, theme::sans(12.0), DIM),
        (
            &item.reason,
            theme::sans(11.5),
            theme::mix(accent, DIM, 0.45),
        ),
    ] {
        let line = ui
            .painter()
            .layout_job(theme::line_job(text, font, color, text_w));
        let height = line.size().y;
        ui.painter().galley(pos2(x, y), line, color);
        y += height + 1.0;
    }
    let at =
        |x: f32| Rect::from_center_size(pos2(rect.right() - x, rect.center().y), Vec2::splat(30.0));
    let on = app.likes_track(track);
    let icon = if on { Icon::Heart } else { Icon::HeartLine };
    if widgets::overlay_button(
        ui,
        at(52.0),
        response.id.with("heart"),
        icon,
        hover,
        Color32::TRANSPARENT,
        views::heart_label(on),
    )
    .clicked()
    {
        let what = crate::source::Favourite::Track(Box::new(track.clone()));
        actions.push(Action::Like(what, !on));
    }
    let more = widgets::overlay_button(
        ui,
        at(20.0),
        more_id,
        Icon::More,
        hover,
        Color32::TRANSPARENT,
        "More",
    );
    let play = || Action::PlayTracks(vec![track.clone()], 0);
    let mut menu =
        |ui: &mut Ui| views::track_menu(ui, app, track, &play, &RowExtra::Plain, actions);
    response.context_menu(&mut menu);
    widgets::button_menu(&more, &mut menu);
    response.clicked()
}

// --- Lists ------------------------------------------------------------------------

/// A mosaic, a title and what to do with the tracks.
#[allow(clippy::too_many_arguments)]
fn list_head(
    app: &mut App,
    ui: &mut Ui,
    label: &str,
    title: &str,
    detail: &str,
    source: &str,
    tracks: &Arc<Vec<Track>>,
    actions: &mut Vec<Action>,
    extra: impl FnOnce(&mut Ui, &mut Vec<Action>),
) {
    let accent = app.accent;
    if app.can_go_back() {
        if widgets::icon_button(ui, Icon::Back, 34.0, DIM, "Back").clicked() {
            actions.push(Action::Back);
        }
        ui.add_space(6.0);
    }
    ui.horizontal(|ui| {
        let size = 200.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        widgets::shadow(ui.painter(), rect, 10.0, 170);
        lists::mosaic(app, ui, rect, source, title, None, Some(tracks), true);
        ui.add_space(30.0);
        ui.vertical(|ui| {
            ui.set_min_height(size);
            ui.add_space(12.0);
            widgets::caps(ui, label, FAINT);
            ui.add_space(6.0);
            let width = ui.available_width() - 20.0;
            let galley = ui.painter().layout_job(theme::block_job(
                title,
                theme::serif(44.0),
                TEXT,
                width,
                1,
            ));
            let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(rect.min, galley, TEXT);
            ui.add_space(4.0);
            if !detail.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(detail)
                            .font(theme::sans(13.5))
                            .color(theme::mix(accent, TEXT, 0.45)),
                    )
                    .truncate(),
                );
            }
            let length: f64 = tracks.iter().map(|t| t.duration).sum();
            ui.label(
                egui::RichText::new(format!(
                    "{} {}  ·  {}",
                    tracks.len(),
                    plural(tracks.len(), "track"),
                    format_length(length)
                ))
                .font(theme::sans(13.0))
                .color(DIM),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.add_enabled_ui(!tracks.is_empty(), |ui| {
                    for (label, icon, style, intent) in [
                        ("Play", Icon::Play, PillStyle::Primary, Intent::Play),
                        (
                            "Shuffle",
                            Icon::Shuffle,
                            PillStyle::Outline,
                            Intent::Shuffle,
                        ),
                        ("Add to queue", Icon::Plus, PillStyle::Ghost, Intent::Append),
                    ] {
                        if widgets::pill(ui, label, Some(icon), style, accent).clicked() {
                            actions.push(Action::Queue(tracks.to_vec(), intent));
                        }
                    }
                });
                extra(ui, actions);
            });
        });
    });
    ui.add_space(24.0);
}

fn rows(
    app: &mut App,
    ui: &mut Ui,
    list: &str,
    tracks: &Arc<Vec<Track>>,
    actions: &mut Vec<Action>,
) {
    egui::ScrollArea::vertical()
        .id_salt(list)
        .auto_shrink([false, false])
        .show_rows(ui, ROW, tracks.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let play = || Action::PlayTracks(tracks.to_vec(), i);
                views::track_row(
                    app,
                    ui,
                    &tracks[i],
                    "",
                    true,
                    true,
                    &play,
                    RowExtra::Plain,
                    Row {
                        list,
                        index: i,
                        at: &|k| tracks[k].clone(),
                    },
                    actions,
                );
            }
        });
}

pub fn mix_page(app: &mut App, ui: &mut Ui, page: &MixPage, actions: &mut Vec<Action>) {
    let mix = &page.mix;
    let tracks = Arc::new(mix.tracks.clone());
    let source = tracks.first().map(|t| t.source.clone()).unwrap_or_default();
    list_head(
        app,
        ui,
        page.label,
        &mix.title,
        &mix.detail,
        &source,
        &tracks,
        actions,
        |ui, actions| {
            if widgets::icon_button(ui, Icon::AddTo, 34.0, DIM, "Save as playlist").clicked() {
                actions.push(save_as_playlist(&source, &mix.title, &mix.tracks));
            }
        },
    );
    rows(app, ui, &format!("mix {}", mix.title), &tracks, actions);
}

pub fn favourites_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let source = app.current_source().id.clone();
    let name = app.current_source().name.clone();
    let (tracks, albums) = match app.liked.get(&source) {
        Some(Load::Ready(l)) => (l.tracks.clone(), l.albums.clone()),
        Some(Load::Failed(e)) => {
            let e = e.clone();
            views::header(app, ui, "Favourites", &name, actions, |_| {});
            views::empty(ui, "Could not load the favourites", &e);
            return;
        }
        _ => {
            views::header(app, ui, "Favourites", &name, actions, |_| {});
            ui.spinner();
            return;
        }
    };
    let detail = format!(
        "{} {}, {} {} · {name}",
        tracks.len(),
        plural(tracks.len(), "song"),
        albums.len(),
        plural(albums.len(), "album")
    );
    let mut show_albums = app.liked_albums;
    views::header(app, ui, "Favourites", &detail, actions, |ui| {
        for (value, label) in [(true, "Albums"), (false, "Songs")] {
            if widgets::chip(ui, label, show_albums == value, accent).clicked() {
                show_albums = value;
            }
        }
    });
    if show_albums != app.liked_albums {
        app.liked_albums = show_albums;
        app.selection = Default::default();
    }
    if show_albums {
        if albums.is_empty() {
            views::empty(
                ui,
                "No favourite albums yet",
                "The heart on an album's page puts it here.",
            );
            return;
        }
        let playlists = app.editable_playlists(&source);
        views::album_grid(
            ui,
            &mut app.covers,
            &app.liked,
            accent,
            &albums,
            "liked-albums",
            &playlists,
            actions,
        );
        return;
    }
    if tracks.is_empty() {
        views::empty(
            ui,
            "No favourite songs yet",
            "The heart next to a song puts it here. Favourites also shape the suggestions on Home.",
        );
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (label, icon, style, intent) in [
            ("Play", Icon::Play, PillStyle::Primary, Intent::Play),
            (
                "Shuffle",
                Icon::Shuffle,
                PillStyle::Outline,
                Intent::Shuffle,
            ),
        ] {
            if widgets::pill(ui, label, Some(icon), style, accent).clicked() {
                actions.push(Action::Queue(tracks.to_vec(), intent));
            }
        }
    });
    ui.add_space(16.0);
    rows(app, ui, "favourites", &tracks, actions);
}

pub fn smart_page(app: &mut App, ui: &mut Ui, id: &str, actions: &mut Vec<Action>) {
    let Some(smart) = app.smart.iter().find(|s| s.id == id).cloned() else {
        return;
    };
    let source = app.current_source().id.clone();
    let key = (source.clone(), smart.id.clone());
    let (tracks, problem) = match app.smart_tracks.get(&key) {
        Some(Load::Ready(t)) => (t.clone(), None),
        Some(Load::Failed(e)) => (Arc::default(), Some(e.clone())),
        _ => (Arc::default(), Some(String::new())),
    };
    list_head(
        app,
        ui,
        "Automatic playlist",
        &smart.name,
        &smart.summary(),
        &source,
        &tracks,
        actions,
        |ui, actions| {
            if widgets::icon_button(ui, Icon::Edit, 34.0, DIM, "Edit rules").clicked() {
                actions.push(Action::Ask(Dialog::Smart(Box::new(smart.clone()))));
            }
            if !tracks.is_empty()
                && widgets::icon_button(ui, Icon::AddTo, 34.0, DIM, "Save as a normal playlist")
                    .clicked()
            {
                actions.push(save_as_playlist(&source, &smart.name, &tracks));
            }
        },
    );
    match problem {
        Some(e) if e.is_empty() => {
            ui.spinner();
        }
        Some(e) => {
            ui.label(
                egui::RichText::new(format!("Could not load the songs: {e}")).color(theme::DANGER),
            );
        }
        None if tracks.is_empty() => {
            views::empty(ui, "Nothing fits right now", "Loosen the rules a little.");
        }
        None => rows(app, ui, &format!("smart {id}"), &tracks, actions),
    }
}

// --- The form for the rules -----------------------------------------------------------

pub enum Answer {
    Wait,
    Cancel,
    Save,
    Delete,
}

pub fn smart_form(
    ui: &mut Ui,
    smart: &mut Smart,
    genres: &[(String, usize)],
    accent: Color32,
) -> Answer {
    let new = smart.id.is_empty();
    lists::title(
        ui,
        if new {
            "New automatic playlist"
        } else {
            "Edit automatic playlist"
        },
    );
    ui.label(
        egui::RichText::new("Fills itself with the songs that fit all of these rules.")
            .font(theme::sans(13.0))
            .color(DIM),
    );
    ui.add_space(14.0);
    let field = |ui: &mut Ui, text: &mut String, hint: &str, width: f32| {
        egui::Frame::NONE
            .fill(theme::white(12))
            .corner_radius(9)
            .inner_margin(egui::Margin::symmetric(10, 1))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .hint_text(hint)
                        .frame(egui::Frame::NONE)
                        .font(theme::sans(13.5))
                        .desired_width(width)
                        .char_limit(120)
                        .margin(egui::Margin::symmetric(2, 6)),
                )
            })
            .inner
    };
    let line = |ui: &mut Ui, label: &str, content: &mut dyn FnMut(&mut Ui)| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(84.0, 32.0), Sense::hover());
            ui.painter().text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                label,
                theme::sans(12.5),
                DIM,
            );
            ui.spacing_mut().item_spacing.x = 6.0;
            content(ui);
        });
        ui.add_space(6.0);
    };
    line(ui, "Name", &mut |ui| {
        let name = field(ui, &mut smart.name, "Rap I have not heard", 384.0);
        if smart.name.is_empty() && ui.memory(|m| m.focused().is_none()) {
            name.request_focus();
        }
    });
    line(ui, "Genre", &mut |ui| {
        let shown = smart.genre.clone().unwrap_or_else(|| "Any genre".into());
        egui::ComboBox::from_id_salt("smart-genre")
            .selected_text(shown)
            .width(220.0)
            .height(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut smart.genre, None, "Any genre");
                for (genre, _) in genres {
                    ui.selectable_value(&mut smart.genre, Some(genre.clone()), genre);
                }
            });
    });
    line(ui, "Artist", &mut |ui| {
        field(ui, &mut smart.artist, "Any artist", 384.0);
    });
    line(ui, "Years", &mut |ui| {
        year_field(ui, &mut smart.from, "from");
        ui.label(egui::RichText::new("to").color(FAINT));
        year_field(ui, &mut smart.to, "now");
    });
    line(ui, "Added", &mut |ui| {
        for (days, label) in [
            (0, "Any time"),
            (7, "7 days"),
            (30, "30 days"),
            (90, "90 days"),
            (365, "1 year"),
        ] {
            if widgets::chip(ui, label, smart.added_days == days, accent).clicked() {
                smart.added_days = days;
            }
        }
    });
    line(ui, "Played", &mut |ui| {
        for played in Played::ALL {
            if widgets::chip(ui, played.label(), smart.played == played, accent).clicked() {
                smart.played = played;
            }
        }
    });
    line(ui, "Favourites", &mut |ui| {
        for (on, label) in [(false, "All songs"), (true, "Only favourites")] {
            if widgets::chip(ui, label, smart.liked == on, accent).clicked() {
                smart.liked = on;
            }
        }
    });
    line(ui, "Order", &mut |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for order in Order::ALL {
            if widgets::chip(ui, order.label(), smart.order == order, accent).clicked() {
                smart.order = order;
            }
        }
    });
    line(ui, "Songs", &mut |ui| {
        for limit in [25, 50, 100, 200, 500] {
            let label = limit.to_string();
            if widgets::chip(ui, &label, smart.limit == limit, accent).clicked() {
                smart.limit = limit;
            }
        }
    });
    ui.add_space(14.0);
    let mut answer = Answer::Wait;
    let valid = !smart.name.trim().is_empty();
    ui.horizontal(|ui| {
        if !new
            && widgets::pill(ui, "Delete", Some(Icon::Trash), PillStyle::Ghost, accent).clicked()
        {
            answer = Answer::Delete;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add_enabled_ui(valid, |ui| {
                let label = if new { "Create" } else { "Save" };
                if widgets::pill(ui, label, None, PillStyle::Primary, accent).clicked() {
                    answer = Answer::Save;
                }
            });
            if widgets::pill(ui, "Cancel", None, PillStyle::Ghost, accent).clicked() {
                answer = Answer::Cancel;
            }
        });
    });
    answer
}

/// A year, or nothing for an open end.
fn year_field(ui: &mut Ui, year: &mut u32, hint: &str) {
    let mut text = if *year == 0 {
        String::new()
    } else {
        year.to_string()
    };
    egui::Frame::NONE
        .fill(theme::white(12))
        .corner_radius(9)
        .inner_margin(egui::Margin::symmetric(10, 1))
        .show(ui, |ui| {
            let edit = egui::TextEdit::singleline(&mut text)
                .hint_text(hint)
                .frame(egui::Frame::NONE)
                .font(theme::sans(13.5))
                .desired_width(56.0)
                .char_limit(4)
                .margin(egui::Margin::symmetric(2, 6));
            if ui.add(edit).changed() {
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                *year = digits.parse().unwrap_or(0);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_albums_keep_their_order_and_appear_once() {
        let track = |album: &str| Track {
            album_id: album.into(),
            ..Default::default()
        };
        let album = |id: &str| Album {
            id: id.into(),
            ..Default::default()
        };
        let found = albums_of(
            &[track("b"), track("a"), track("b"), track("gone")],
            &[album("a"), album("b"), album("c")],
        );
        let ids: Vec<&str> = found.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn greets_by_the_hour() {
        assert_eq!(greeting(8), "Good morning");
        assert_eq!(greeting(15), "Good afternoon");
        assert_eq!(greeting(2), "Good evening");
    }
}
