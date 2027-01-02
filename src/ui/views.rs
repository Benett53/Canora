//! Drawing: the room, the sidebar, the player bar and the pages.

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Ui, UiBuilder, Vec2, pos2, vec2,
};

use super::cards::{self, Face, Hit};
use super::glass::{self, Tone};
use super::icons::{self, Icon};
use super::picks::{LikedMap, album_liked};
use super::theme::{self, DIM, FAINT, TEXT};
use super::widgets::{self, PillStyle};
use super::{Action, App, Intent, Load, Pick, Sort, SourceKind, View, plural};
use crate::config::{Look, Repeat};
use crate::covers::Covers;
use crate::mix::Seed;
use crate::model::{Album, Artist, Playlist, Track, fold, format_length, format_time, sort_key};
use crate::player::{Command, PlayState, Sleep};
use crate::source::Favourite;

const SIDEBAR: f32 = 234.0;
/// The player floats over the pages, this high and this far from the edges.
const BAR: f32 = 78.0;
const MARGIN: f32 = 14.0;
const QUEUE: f32 = 340.0;

/// Now playing has controls of its own, except next to the lyrics.
fn has_bar(app: &App) -> bool {
    app.view != View::NowPlaying || app.config.show_lyrics || app.snap.current().is_none()
}

pub fn frame(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    backdrop(app, ui);
    let screen = ui.max_rect();
    let bar = has_bar(app);

    egui::Panel::left("sidebar")
        .exact_size(SIDEBAR)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            right: 10,
            top: 22,
            bottom: if bar { cards::FOOT as i8 } else { 14 },
        }))
        .show(ui, |ui| sidebar(app, ui, actions));

    // The queue slides in from the right.
    let mut open = app.queue_open;
    egui::Panel::right("queue")
        .exact_size(QUEUE)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(theme::black(70))
                .inner_margin(egui::Margin {
                    left: 18,
                    right: 12,
                    top: 24,
                    bottom: 0,
                }),
        )
        .show_collapsible(ui, &mut open, |ui| queue_panel(app, ui, actions));

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 34,
            right: 32,
            top: 26,
            bottom: 0,
        }))
        .show(ui, |ui| {
            // A new page fades in and settles from slightly below.
            let t = widgets::since(ui.ctx(), app.view_since, 0.28);
            if t < 1.0 {
                ui.multiply_opacity(0.15 + 0.85 * t);
                ui.add_space(12.0 * (1.0 - t));
            }
            match app.view.clone() {
                View::Home => super::home::page(app, ui, actions),
                View::Favourites => super::home::favourites_page(app, ui, actions),
                View::Mix(mix) => super::home::mix_page(app, ui, &mix, actions),
                View::Smart(id) => super::home::smart_page(app, ui, &id, actions),
                View::Albums => albums_page(app, ui, actions),
                View::Artists => artists_page(app, ui, actions),
                View::Artist(name) => artist_page(app, ui, &name, actions),
                View::Album(album) => album_page(app, ui, &album, actions),
                View::Songs => super::lists::songs_page(app, ui, actions),
                View::Playlist(playlist) => {
                    super::lists::playlist_page(app, ui, &playlist, actions)
                }
                View::AutoDj => super::lists::dj_page(app, ui, actions),
                View::Search => search_page(app, ui, actions),
                View::NowPlaying => now_playing(app, ui, actions),
                View::Settings => super::settings::page(app, ui, actions),
                View::Stats => super::stats::page(app, ui, actions),
            }
        });

    let ctx = ui.ctx().clone();
    let shown = widgets::anim(&ctx, egui::Id::new("bar-shown"), bar, 0.28);
    if shown > 0.0 {
        floating_bar(app, ui, screen, shown, actions);
    }
    selection_bar(app, &ctx, actions);
}

/// The player as a pane of glass above the page, which fades out below it.
fn floating_bar(app: &mut App, ui: &Ui, screen: Rect, shown: f32, actions: &mut Vec<Action>) {
    let down = (BAR + 2.0 * MARGIN) * (1.0 - shown);
    let rect = Rect::from_min_max(
        pos2(screen.left() + MARGIN, screen.bottom() - MARGIN - BAR),
        screen.right_bottom() - Vec2::splat(MARGIN),
    );
    // What scrolls below the bar dissolves before it gets there.
    let top = rect.top() - 30.0;
    let below = Rect::from_min_max(pos2(screen.left(), top), screen.right_bottom());
    glass::dissolve(ui, below, |t| {
        let t = (t * below.height() / 46.0).min(1.0);
        t * t * (3.0 - 2.0 * t) * shown
    });

    let rect = rect.translate(vec2(0.0, down));
    egui::Area::new(egui::Id::new("player"))
        .fixed_pos(rect.min)
        .order(egui::Order::Middle)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            ui.set_opacity(shown);
            ui.allocate_rect(rect, Sense::click_and_drag());
            widgets::shadow(ui.painter(), rect, 20.0, 120);
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(20),
                theme::mix(theme::BASE, app.accent, 0.07),
            );
            glass::pane(ui, rect, 20.0, glass::BAR);
            ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                player_bar(app, ui, actions)
            });
        });
}

/// What can be done with the selected rows, floating above the player.
fn selection_bar(app: &mut App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let count = app.selection.rows.len();
    let shown = widgets::anim(ctx, egui::Id::new("selection-bar"), count > 0, 0.18);
    if count == 0 {
        return;
    }
    let accent = app.accent;
    let in_playlist = matches!(&app.view, View::Playlist(p) if p.editable);
    let centre = if app.queue_open {
        (SIDEBAR - QUEUE) / 2.0
    } else {
        SIDEBAR / 2.0
    };
    egui::Area::new(egui::Id::new("selection"))
        .anchor(
            Align2::CENTER_BOTTOM,
            vec2(centre, -cards::FOOT - 4.0 + 14.0 * (1.0 - shown)),
        )
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            ui.multiply_opacity(shown);
            egui::Frame::NONE
                .fill(Color32::from_rgb(0x26, 0x23, 0x20))
                .stroke(egui::Stroke::new(1.0, theme::line()))
                .corner_radius(22)
                .inner_margin(egui::Margin::symmetric(16, 8))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 28,
                    spread: 0,
                    color: theme::black(140),
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new(format!("{count} selected"))
                                .font(theme::medium(13.5))
                                .color(TEXT),
                        );
                        ui.add_space(6.0);
                        for (label, intent) in [
                            ("Play", Intent::Play),
                            ("Play next", Intent::Next),
                            ("Add to queue", Intent::Append),
                        ] {
                            if widgets::chip(ui, label, false, accent).clicked() {
                                actions.push(Action::Queue(app.selection.tracks(), intent));
                                actions.push(Action::ClearSelection);
                            }
                        }
                        let source = app
                            .selection
                            .rows
                            .values()
                            .next()
                            .map(|t| t.source.clone())
                            .unwrap_or_default();
                        let playlists = app.editable_playlists(&source);
                        if let Some(a) =
                            playlist_button(ui, 30.0, &playlists, &|| app.selection_pick())
                        {
                            actions.push(a);
                            actions.push(Action::ClearSelection);
                        }
                        let all = app.selection.rows.values().all(|t| app.likes_track(t));
                        if heart_button(ui, 30.0, all, accent).clicked() {
                            actions.push(Action::LikeSelected);
                        }
                        if in_playlist
                            && widgets::icon_button(
                                ui,
                                Icon::Trash,
                                30.0,
                                DIM,
                                "Remove from playlist",
                            )
                            .clicked()
                        {
                            actions.push(Action::RemoveSelected);
                        }
                        if widgets::icon_button(ui, Icon::Close, 30.0, DIM, "Clear (Esc)").clicked()
                        {
                            actions.push(Action::ClearSelection);
                        }
                    });
                });
        });
}

/// A heart that is full when `on`.
pub(super) fn heart_button(ui: &mut Ui, size: f32, on: bool, accent: Color32) -> egui::Response {
    let (icon, color, tip) = if on {
        (Icon::Heart, accent, "Remove from favourites")
    } else {
        (Icon::HeartLine, DIM, "Add to favourites")
    };
    widgets::icon_button(ui, icon, size, color, tip)
}

pub(super) fn heart_label(on: bool) -> &'static str {
    if on {
        "Remove from favourites"
    } else {
        "Add to favourites"
    }
}

/// Adds the heart of `track` to the row of buttons.
fn track_heart(ui: &mut Ui, app: &App, track: &Track, size: f32, actions: &mut Vec<Action>) {
    let on = app.likes_track(track);
    if heart_button(ui, size, on, app.accent).clicked() {
        actions.push(Action::Like(Favourite::Track(Box::new(track.clone())), !on));
    }
}

/// The record's colours fill the room: a blurred cover behind everything,
/// darkened towards the bottom so text stays legible.
fn backdrop(app: &mut App, ui: &Ui) {
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(screen, 0.0, theme::BASE);
    let fade_in = app
        .backdrop_prev
        .as_ref()
        .map_or(1.0, |(_, since)| widgets::since(&ctx, *since, 0.9));
    if fade_in >= 1.0 {
        app.backdrop_prev = None;
    }
    let target = if app.view == View::NowPlaying {
        140.0
    } else {
        78.0
    };
    let strength = widgets::follow(&ctx, egui::Id::new("backdrop-strength"), target, 5.0);
    let aspect = screen.width() / screen.height().max(1.0);
    let uv = if aspect > 1.0 {
        let h = 1.0 / aspect;
        Rect::from_min_max(pos2(0.0, 0.5 - h / 2.0), pos2(1.0, 0.5 + h / 2.0))
    } else {
        let w = aspect;
        Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
    };
    let mut layers = Vec::new();
    if let Some((old, _)) = &app.backdrop_prev {
        layers.push((old.id(), 1.0 - fade_in));
    }
    if let Some(now) = &app.backdrop {
        layers.push((now.id(), fade_in));
    }
    let shade = if layers.is_empty() {
        // Nothing plays: a faint glow of the accent instead of plain black.
        let glow = app.accent.gamma_multiply(0.13);
        (glow, glow.gamma_multiply(0.1))
    } else {
        let dark = theme::mix(theme::BASE, Color32::TRANSPARENT, 0.12);
        (theme::black(40), dark)
    };
    glass::set_room(
        &ctx,
        glass::Room {
            screen,
            uv,
            layers: layers.clone(),
            strength,
            shade,
            accent: app.accent,
        },
    );
    let tint = |alpha: f32| Color32::from_gray(strength.round() as u8).gamma_multiply(alpha);
    for (texture, alpha) in &layers {
        painter.image(*texture, screen, uv, tint(*alpha));
    }
    widgets::vertical_gradient(&painter, screen, shade.0, shade.1);
}

// --- Sidebar -----------------------------------------------------------------

/// From the sidebar's edge to its icons, which the rest lines up with.
const EDGE: f32 = 13.0;

/// Small text in line with the icons.
fn caption(ui: &mut Ui, text: &str) {
    let job = theme::caps_job(text, 10.5, FAINT);
    indented(ui, job);
}

fn indented(ui: &mut Ui, job: egui::text::LayoutJob) {
    let galley = ui.painter().layout_job(job);
    let size = galley.size() + vec2(EDGE, 0.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .galley(rect.min + vec2(EDGE, 0.0), galley, FAINT);
}

fn sidebar(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    ui.spacing_mut().item_spacing.y = 4.0;
    // Wordmark.
    ui.horizontal(|ui| {
        ui.add_space(EDGE);
        let galley = ui
            .painter()
            .layout_no_wrap("Canora".into(), theme::serif(30.0), TEXT);
        let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
        ui.painter().galley(rect.min, galley, TEXT);
        ui.painter()
            .circle_filled(pos2(rect.right() + 5.0, rect.bottom() - 9.0), 3.2, accent);
    });
    ui.add_space(18.0);

    // Search.
    let frame = egui::Frame::NONE
        .fill(theme::white(if app.view == View::Search { 16 } else { 10 }))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(EDGE as i8, 4));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            icons::paint(ui.painter(), rect, Icon::Search, DIM);
            let edit = egui::TextEdit::singleline(&mut app.query)
                .hint_text("Search")
                .frame(egui::Frame::NONE)
                .font(theme::sans(14.0))
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(2, 6));
            let response = ui.add(edit);
            if app.focus_search {
                app.focus_search = false;
                response.request_focus();
            }
            if response.changed() {
                app.search.changed = std::time::Instant::now();
                if app.view != View::Search && !app.query.trim().is_empty() {
                    actions.push(Action::Navigate(View::Search));
                }
            }
        });
    });
    ui.add_space(20.0);

    let bottom_reserve = 46.0;
    egui::ScrollArea::vertical()
        .id_salt("sources")
        .max_height((ui.available_height() - bottom_reserve).max(40.0))
        .auto_shrink([false, true])
        .show(ui, |ui| navigation(app, ui, actions));

    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        let update = app.updater.available().is_some();
        let dot = update.then_some(accent);
        if widgets::nav_item(
            ui,
            "pages",
            Icon::Settings,
            "Settings",
            None,
            app.view == View::Settings,
            accent,
            dot,
        )
        .clicked()
        {
            actions.push(Action::Navigate(View::Settings));
        }
    });
}

/// Pages, playlists and sources; scrolls when the window is low.
fn navigation(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    for (icon, label, view) in [
        (Icon::Home, "Home", View::Home),
        (Icon::HeartLine, "Favourites", View::Favourites),
    ] {
        // An opened mix still belongs to Home.
        let below = matches!(app.view, View::Mix(_) | View::Stats);
        let on = app.view == view || (view == View::Home && below);
        if widgets::nav_item(ui, "pages", icon, label, None, on, accent, None).clicked() {
            actions.push(Action::Navigate(view));
        }
    }
    ui.add_space(14.0);

    caption(ui, "Library");
    ui.add_space(4.0);
    let source = app.current_source();
    let album_count = source.albums.ready().map(|a| a.len().to_string());
    let artist_count = source
        .albums
        .ready()
        .map(|_| source.artists.len().to_string());
    let albums_on = app.view == View::Albums || matches!(app.view, View::Album(_));
    if widgets::nav_item(
        ui,
        "pages",
        Icon::Albums,
        "Albums",
        album_count.as_deref(),
        albums_on,
        accent,
        app.scan.is_some().then_some(theme::DEFAULT_ACCENT),
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::Albums));
    }
    let artists_on = matches!(app.view, View::Artists | View::Artist(_));
    if widgets::nav_item(
        ui,
        "pages",
        Icon::Artists,
        "Artists",
        artist_count.as_deref(),
        artists_on,
        accent,
        None,
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::Artists));
    }
    if widgets::nav_item(
        ui,
        "pages",
        Icon::Songs,
        "Songs",
        None,
        app.view == View::Songs,
        accent,
        None,
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::Songs));
    }
    let dj_dot = app.dj.as_ref().map(|_| accent);
    if widgets::nav_item(
        ui,
        "pages",
        Icon::Radio,
        "Auto DJ",
        None,
        app.view == View::AutoDj,
        accent,
        dj_dot,
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::AutoDj));
    }
    if widgets::nav_item(
        ui,
        "pages",
        Icon::Disc,
        "Now playing",
        None,
        app.view == View::NowPlaying,
        accent,
        None,
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::NowPlaying));
    }
    ui.add_space(18.0);

    let source_id = app.current_source().id.clone();
    let playlists = match app.playlists.get(&source_id) {
        Some(Load::Ready(list)) => Some(list.clone()),
        _ => None,
    };
    ui.horizontal(|ui| {
        ui.add_space(EDGE);
        widgets::caps(ui, "Playlists", FAINT);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            let add = widgets::icon_button(ui, Icon::Plus, 22.0, DIM, "New playlist");
            widgets::button_menu(&add, |ui| {
                ui.set_min_width(190.0);
                if ui.button("New playlist…").clicked() {
                    actions.push(Action::AddToPlaylist(None, Pick::Tracks(Vec::new())));
                    ui.close();
                }
                if ui
                    .button("New automatic playlist…")
                    .on_hover_text("Fills itself with songs that fit its rules")
                    .clicked()
                {
                    actions.push(Action::Ask(super::Dialog::Smart(Default::default())));
                    ui.close();
                }
            });
        });
    });
    ui.add_space(2.0);
    for smart in &app.smart {
        let view = View::Smart(smart.id.clone());
        let on = app.view == view;
        let response = widgets::nav_item(
            ui,
            "pages",
            Icon::Sparkle,
            &smart.name,
            None,
            on,
            accent,
            None,
        );
        if response.clicked() {
            actions.push(Action::Navigate(view));
        }
        response.context_menu(|ui| {
            ui.set_min_width(150.0);
            if ui.button("Edit rules…").clicked() {
                actions.push(Action::Ask(super::Dialog::Smart(Box::new(smart.clone()))));
                ui.close();
            }
            if ui.button("Delete").clicked() {
                actions.push(Action::DeleteSmart(smart.id.clone()));
                ui.close();
            }
        });
    }
    match &playlists {
        Some(list) if list.is_empty() && !app.smart.is_empty() => {}
        Some(list) if list.is_empty() => {
            ui.add_space(2.0);
            let width = ui.available_width();
            indented(
                ui,
                theme::line_job("None yet", theme::sans(12.5), FAINT, width),
            );
            ui.add_space(4.0);
        }
        Some(list) => {
            for playlist in list.iter() {
                let on = matches!(&app.view, View::Playlist(p) if p.id == playlist.id && p.source == playlist.source);
                let count = playlist.track_count.to_string();
                let response = widgets::nav_item(
                    ui,
                    "pages",
                    Icon::Playlist,
                    &playlist.name,
                    Some(&count),
                    on,
                    accent,
                    None,
                );
                if response.clicked() {
                    actions.push(Action::Navigate(View::Playlist(playlist.clone())));
                }
                response.context_menu(|ui| {
                    ui.set_min_width(170.0);
                    if ui.button("Play").clicked() {
                        actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Play));
                        ui.close();
                    }
                    if ui.button("Shuffle").clicked() {
                        actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Shuffle));
                        ui.close();
                    }
                    if ui.button("Add to queue").clicked() {
                        actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Append));
                        ui.close();
                    }
                    if playlist.editable {
                        ui.separator();
                        if ui.button("Rename…").clicked() {
                            actions.push(Action::Ask(super::Dialog::Rename {
                                playlist: playlist.clone(),
                                name: playlist.name.clone(),
                            }));
                            ui.close();
                        }
                        if ui.button("Delete…").clicked() {
                            actions.push(Action::Ask(super::Dialog::Delete(playlist.clone())));
                            ui.close();
                        }
                    }
                });
            }
        }
        None => {
            ui.add_space(4.0);
        }
    }
    if app.sources.len() < 2 {
        return;
    }
    ui.add_space(14.0);
    caption(ui, "Sources");
    ui.add_space(4.0);
    for (i, source) in app.sources.iter().enumerate() {
        let icon = match source.kind {
            SourceKind::Local => Icon::Folder,
            SourceKind::Server(_) => Icon::Server,
        };
        let dot = match &source.albums {
            Load::Loading => Some(theme::DEFAULT_ACCENT),
            Load::Failed(_) => Some(theme::DANGER),
            _ if source.kind == SourceKind::Local && app.scan.is_some() => {
                Some(theme::DEFAULT_ACCENT)
            }
            _ => None,
        };
        let response = widgets::nav_item(
            ui,
            "sources",
            icon,
            &source.name,
            None,
            i == app.source,
            accent,
            dot,
        );
        let response = match &source.albums {
            Load::Failed(e) => response.on_hover_text(e.as_str()),
            _ => response,
        };
        if response.clicked() {
            actions.push(Action::SelectSource(i));
        }
    }
}

// --- Player bar --------------------------------------------------------------

fn player_bar(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    const COVER: f32 = 54.0;
    let full = ui.max_rect();
    let snap = app.snap.clone();
    let track = snap.current().cloned();
    let inset = (BAR - COVER) / 2.0;
    let side = ((full.width() - 300.0) / 2.0).clamp(270.0, 380.0);

    // Left: what is playing.
    let left = Rect::from_min_max(
        full.min + vec2(inset, 0.0),
        pos2(full.left() + side, full.bottom()),
    );
    let cover_rect = Rect::from_min_size(
        pos2(left.left(), left.center().y - COVER / 2.0),
        Vec2::splat(COVER),
    );
    let x = cover_rect.right() + 14.0;
    if let Some(track) = &track {
        // Everything but the cover, the artist and the button only has a menu.
        ui.interact(left, ui.id().with("bar-track"), Sense::click())
            .context_menu(|ui| playing_menu(ui, app, track, actions));
        // A new track slides in from the left.
        let enter = widgets::since(ui.ctx(), app.track_since, 0.4);
        let hover = widgets::anim(
            ui.ctx(),
            ui.id().with("bar-cover-hover"),
            ui.rect_contains_pointer(cover_rect),
            0.16,
        );
        let shown = cover_rect.expand(1.5 * hover);
        let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
        widgets::cover(ui, shown, tex, &track.album, 9.0);
        let click = ui.interact(cover_rect, ui.id().with("bar-cover"), Sense::click());
        if click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        click.context_menu(|ui| playing_menu(ui, app, track, actions));
        if click.on_hover_text("Now playing").clicked() {
            actions.push(Action::Navigate(View::NowPlaying));
        }
        let x = x - 10.0 * (1.0 - enter);
        let width = left.right() - x - 76.0;
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(enter);
        let title = painter.layout_job(theme::line_job(
            &track.title,
            theme::medium(14.5),
            TEXT,
            width,
        ));
        let artist = painter.layout_job(theme::line_job(
            &track.artist,
            theme::sans(12.5),
            cards::soft(),
            width,
        ));
        // The two buttons follow the text instead of standing far away.
        let end = x + title.size().x.max(artist.size().x) + 12.0;
        let mut buttons = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(end.min(left.right() - 64.0), left.center().y - 16.0),
                    pos2(left.right() + 4.0, left.center().y + 16.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        buttons.spacing_mut().item_spacing.x = 0.0;
        track_heart(&mut buttons, app, track, 32.0, actions);
        let playlists = app.editable_playlists(&track.source);
        actions.extend(playlist_button(&mut buttons, 32.0, &playlists, &|| {
            Pick::Tracks(vec![track.clone()])
        }));
        let top = left.center().y - (title.size().y + artist.size().y + 3.0) / 2.0;
        let artist_pos = pos2(x, top + title.size().y + 3.0);
        let artist_rect = Rect::from_min_size(artist_pos, artist.size());
        painter.galley(pos2(x, top), title, TEXT);
        painter.galley(artist_pos, artist, TEXT);
        let artist_click = ui.interact(artist_rect, ui.id().with("bar-artist"), Sense::click());
        if artist_click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        artist_click.context_menu(|ui| playing_menu(ui, app, track, actions));
        if artist_click.clicked() {
            actions.push(Action::Navigate(View::Artist(track.artist.clone())));
        }
    } else {
        let painter = ui.painter();
        painter.rect_filled(cover_rect, CornerRadius::same(9), theme::white(14));
        icons::paint(
            painter,
            cover_rect.shrink(16.0),
            Icon::Disc,
            theme::white(90),
        );
        for (text, font, color, y) in [
            ("Nothing playing", theme::medium(14.0), TEXT, -10.0),
            (
                "Press play for a mix",
                theme::sans(12.5),
                cards::soft(),
                10.0,
            ),
        ] {
            let at = pos2(x, full.center().y + y);
            painter.text(at, Align2::LEFT_CENTER, text, font, color);
        }
    }

    // Centre: transport and position.
    let centre_w = (full.width() - 2.0 * side - 20.0).clamp(260.0, 620.0);
    let centre = Rect::from_center_size(full.center(), vec2(centre_w, full.height()));
    transport(
        app,
        ui,
        pos2(centre.center().x, full.top() + 29.0),
        1.0,
        actions,
    );
    let seek_y = full.top() + 60.0;
    let time_w = 48.0;
    let bar_rect = Rect::from_min_max(
        pos2(centre.left() + time_w, seek_y - 8.0),
        pos2(centre.right() - time_w, seek_y + 8.0),
    );
    if track.is_some() {
        seek_bar(app, ui, bar_rect, 4.0, actions);
    } else {
        let line = Rect::from_center_size(bar_rect.center(), vec2(bar_rect.width(), 4.0));
        ui.painter()
            .rect_filled(line, CornerRadius::same(2), theme::white(18));
    }

    // Right: queue and volume.
    let right = Rect::from_min_max(
        pos2(full.right() - side, full.top()),
        pos2(full.right() - 22.0, full.bottom()),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(right)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            volume(app, ui, 96.0, actions);
            ui.add_space(6.0);
            extras(app, ui, actions);
        },
    );
}

/// Shuffle, back, play, forward and repeat around `at`.
fn transport(app: &App, ui: &mut Ui, at: egui::Pos2, scale: f32, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let snap = &app.snap;
    let (small, middle, large) = (32.0 * scale, 36.0 * scale, 42.0 * scale);
    let space = 10.0 * scale;
    let width = 2.0 * (small + middle) + large + 4.0 * space;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(Rect::from_center_size(at, vec2(width, large + 2.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space;
            if widgets::toggle_icon(ui, Icon::Shuffle, small, snap.shuffle, accent, "Shuffle")
                .clicked()
            {
                actions.push(Action::Player(Command::Shuffle(!snap.shuffle)));
            }
            if widgets::icon_button(ui, Icon::Previous, middle, TEXT, "Previous").clicked() {
                actions.push(Action::Player(Command::Previous));
            }
            let playing = matches!(snap.state, PlayState::Playing | PlayState::Loading);
            if widgets::play_button(ui, playing, large, accent).clicked() {
                actions.push(Action::Player(Command::Toggle));
            }
            if widgets::icon_button(ui, Icon::Next, middle, TEXT, "Next").clicked() {
                actions.push(Action::Player(Command::Next));
            }
            let (icon, tip) = match snap.repeat {
                Repeat::One => (Icon::RepeatOne, "Repeat one"),
                Repeat::All => (Icon::Repeat, "Repeat all"),
                Repeat::Off => (Icon::Repeat, "Repeat"),
            };
            if widgets::toggle_icon(ui, icon, small, snap.repeat != Repeat::Off, accent, tip)
                .clicked()
            {
                actions.push(Action::Player(Command::Repeat(snap.repeat.next())));
            }
        },
    );
}

/// The volume with its button, laid out from the right.
fn volume(app: &App, ui: &mut Ui, width: f32, actions: &mut Vec<Action>) {
    let now = app.snap.volume;
    let (response, value) = widgets::bar(ui, width, now, app.accent, 4.0);
    if let Some(v) = value {
        actions.push(Action::Player(Command::Volume(v)));
    }
    if response.hovered() {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.0 {
            actions.push(Action::Player(Command::Volume(
                (now + delta / 600.0).clamp(0.0, 1.0),
            )));
        }
    }
    let (icon, tip, to) = if now <= 0.001 {
        (Icon::Muted, "Unmute", 0.6)
    } else {
        (Icon::Volume, "Mute", 0.0)
    };
    if widgets::icon_button(ui, icon, 32.0, DIM, tip).clicked() {
        actions.push(Action::Player(Command::Volume(to)));
    }
}

/// Queue, Auto DJ and the sleep timer.
fn extras(app: &App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    if widgets::toggle_icon(ui, Icon::Queue, 32.0, app.queue_open, accent, "Queue").clicked() {
        actions.push(Action::ToggleQueue);
    }
    let tip = match &app.dj {
        Some(dj) => format!("Auto DJ: {} (click to stop)", dj.seed.label()),
        None => "Auto DJ".to_string(),
    };
    if widgets::toggle_icon(ui, Icon::Radio, 32.0, app.dj.is_some(), accent, &tip).clicked() {
        actions.push(if app.dj.is_some() {
            Action::StopDj
        } else {
            Action::Navigate(View::AutoDj)
        });
    }
    sleep_button(ui, app.snap.sleep, accent, actions);
}

/// The moon: stops the music later.
fn sleep_button(ui: &mut Ui, sleep: Option<Sleep>, accent: Color32, actions: &mut Vec<Action>) {
    let tip = match sleep {
        None => "Sleep timer".to_string(),
        Some(Sleep::EndOfTrack) => "Stops after this track".into(),
        Some(Sleep::In(left)) => format!("Stops in {} min", (left / 60.0).ceil().max(1.0)),
    };
    let button = widgets::toggle_icon(ui, Icon::Moon, 32.0, sleep.is_some(), accent, &tip);
    widgets::button_menu(&button, |ui| {
        ui.set_min_width(160.0);
        let mut choose = |ui: &mut Ui, label: &str, value: Option<Sleep>| {
            if ui.button(label).clicked() {
                actions.push(Action::Sleep(value));
                ui.close();
            }
        };
        if sleep.is_some() {
            choose(ui, "Turn off", None);
            ui.separator();
        }
        for minutes in [15, 30, 45, 60, 90] {
            let seconds = f64::from(minutes) * 60.0;
            choose(
                ui,
                &format!("In {minutes} minutes"),
                Some(Sleep::In(seconds)),
            );
        }
        choose(ui, "After this track", Some(Sleep::EndOfTrack));
    });
}

/// Position bar with the elapsed and total time on either side.
fn seek_bar(app: &mut App, ui: &mut Ui, rect: Rect, thick: f32, actions: &mut Vec<Action>) {
    let snap = &app.snap;
    let duration = snap.duration.max(0.0);
    let fraction = if duration > 0.0 {
        (snap.position / duration) as f32
    } else {
        0.0
    };
    let mut shown_position = snap.position;
    let response = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            let (response, value) = widgets::bar(
                ui,
                rect.width(),
                app.seek_drag.unwrap_or(fraction),
                app.accent,
                thick,
            );
            if let Some(v) = value {
                app.seek_drag = Some(v);
                shown_position = f64::from(v) * duration;
            }
            response
        })
        .inner;
    if response.drag_stopped() || response.clicked() {
        if let Some(v) = app.seek_drag.take()
            && duration > 0.0
        {
            actions.push(Action::Player(Command::Seek(f64::from(v) * duration)));
        }
    } else if !response.dragged() && !response.is_pointer_button_down_on() {
        app.seek_drag = None;
    }
    let painter = ui.painter();
    let font = theme::mono(11.0);
    painter.text(
        pos2(rect.left() - 10.0, rect.center().y),
        Align2::RIGHT_CENTER,
        format_time(shown_position),
        font.clone(),
        DIM,
    );
    painter.text(
        pos2(rect.right() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        format_time(duration),
        font,
        FAINT,
    );
}

// --- Page furniture ------------------------------------------------------------

/// Big serif page title with a line of detail and optional back button.
pub(super) fn header(
    app: &App,
    ui: &mut Ui,
    title: &str,
    detail: &str,
    actions: &mut Vec<Action>,
    extra: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        if app.can_go_back() && !matches!(app.view, View::Home | View::Albums | View::Artists) {
            if widgets::icon_button(ui, Icon::Back, 34.0, DIM, "Back").clicked() {
                actions.push(Action::Back);
            }
            ui.add_space(4.0);
        }
        ui.vertical(|ui| {
            // Buttons stand to the right of most titles.
            let beside = match app.view {
                View::Search => 0.0,
                View::Home => 150.0,
                View::Albums | View::Artists | View::Songs => cards::SWITCH + 20.0,
                _ => 260.0,
            };
            let width = (ui.available_width() - beside).max(200.0);
            let galley = theme::heading(ui.painter(), title, 36.0, width);
            let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(rect.min, galley, TEXT);
            if !detail.is_empty() {
                ui.label(
                    egui::RichText::new(detail)
                        .font(theme::sans(13.0))
                        .color(DIM),
                );
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), extra);
    });
    ui.add_space(12.0);
}

pub(super) fn empty(ui: &mut Ui, title: &str, detail: &str) -> egui::Response {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(title)
                .font(theme::serif(26.0))
                .color(TEXT),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(detail)
                .font(theme::sans(13.5))
                .color(DIM),
        );
    })
    .response
}

fn sorted(albums: &Arc<Vec<Album>>, sort: Sort) -> Arc<Vec<Album>> {
    match sort {
        // The sources already deliver this order, or nearly.
        Sort::Artist => {
            let key = |a: &Album| sort_key(&a.artist);
            if albums.is_sorted_by_key(key) {
                return albums.clone();
            }
            let mut v = albums.as_ref().clone();
            v.sort_by_cached_key(key);
            Arc::new(v)
        }
        Sort::Title => {
            let mut v = albums.as_ref().clone();
            v.sort_by_cached_key(|a| sort_key(&a.title));
            Arc::new(v)
        }
        Sort::Year => {
            let mut v = albums.as_ref().clone();
            v.sort_by(|a, b| b.year.cmp(&a.year).then_with(|| a.title.cmp(&b.title)));
            Arc::new(v)
        }
    }
}

pub(super) fn source_status(app: &App, ui: &mut Ui, actions: &mut Vec<Action>) -> bool {
    let index = app.source;
    let source = app.current_source();
    match &source.albums {
        Load::Ready(_) => true,
        Load::Loading | Load::Idle => {
            ui.add_space(40.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new(format!("Loading {}…", source.name)).color(DIM));
            });
            false
        }
        Load::Failed(e) => {
            empty(ui, "Could not reach the server", e);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                if widgets::pill(
                    ui,
                    "Try again",
                    Some(Icon::Refresh),
                    PillStyle::Soft,
                    app.accent,
                )
                .clicked()
                {
                    actions.push(Action::RetryAlbums(index));
                }
            });
            false
        }
    }
}

// --- Albums ----------------------------------------------------------------------

fn albums_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let source = app.current_source();
    let detail = match source.albums.ready() {
        Some(a) => format!("{} {} · {}", a.len(), plural(a.len(), "album"), source.name),
        None => source.name.clone(),
    };
    let mut sort = app.sort;
    let mut look = app.config.albums_look;
    let accent = app.accent;
    let all = [
        (Sort::Artist, "Artist"),
        (Sort::Title, "Title"),
        (Sort::Year, "Year"),
    ];
    let fits = cards::chips_fit(ui, &all.map(|(_, label)| label));
    let mut chips = |ui: &mut Ui, (s, label): (Sort, &str)| {
        if widgets::chip(ui, label, sort == s, accent).clicked() {
            sort = s;
        }
    };
    header(app, ui, "Albums", &detail, actions, |ui| {
        look = cards::layout_switch(ui, accent, look).unwrap_or(look);
        if fits {
            ui.add_space(8.0);
            all.into_iter().rev().for_each(|s| chips(ui, s));
        }
    });
    if !fits {
        ui.horizontal_wrapped(|ui| all.into_iter().for_each(|s| chips(ui, s)));
        ui.add_space(14.0);
    }
    app.set_look(|c| &mut c.albums_look, look);
    app.sort = sort;
    if !source_status(app, ui, actions) {
        return;
    }
    let albums = app
        .current_source()
        .albums
        .ready()
        .cloned()
        .unwrap_or_default();
    if albums.is_empty() {
        no_music(app, ui, actions);
        return;
    }
    // Sorting thousands of albums every frame would be wasted work.
    let key = (app.source, app.sort, Arc::as_ptr(&albums) as usize);
    let (albums, marks) = match &app.sorted {
        Some((k, list, marks)) if *k == key => (list.clone(), marks.clone()),
        _ => {
            let list = sorted(&albums, app.sort);
            let marks = match app.sort {
                Sort::Artist => cards::initials(list.iter().map(|a| sort_key(&a.artist))),
                Sort::Title => cards::initials(list.iter().map(|a| sort_key(&a.title))),
                Sort::Year => Default::default(),
            };
            app.sorted = Some((key, list.clone(), marks.clone()));
            (list, marks)
        }
    };
    let playlists = app.editable_playlists(&app.current_source().id.clone());
    album_grid(
        ui,
        &mut app.covers,
        &app.liked,
        accent,
        &albums,
        look,
        "grid",
        &marks,
        &playlists,
        actions,
    );
}

/// Shown instead of a page while the source has no albums.
pub(super) fn no_music(app: &App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    {
        if app.current_source().kind == SourceKind::Local {
            if app.scan.is_some() {
                let n = app
                    .scan
                    .as_ref()
                    .map_or(0, |c| c.load(std::sync::atomic::Ordering::Relaxed));
                empty(ui, "Reading your music…", &format!("{n} files so far"));
            } else {
                empty(
                    ui,
                    "No music yet",
                    "Add a music folder in the settings, or connect a server.",
                );
                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    if widgets::pill(
                        ui,
                        "Open settings",
                        Some(Icon::Settings),
                        PillStyle::Primary,
                        accent,
                    )
                    .clicked()
                    {
                        actions.push(Action::Navigate(View::Settings));
                    }
                });
            }
        } else {
            empty(
                ui,
                "No albums",
                "The server has no music in its library yet.",
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn album_grid(
    ui: &mut Ui,
    covers: &mut Covers,
    liked: &LikedMap,
    accent: Color32,
    albums: &[Album],
    look: Look,
    salt: &str,
    marks: &[(char, u32)],
    playlists: &[Playlist],
    actions: &mut Vec<Action>,
) {
    if look == Look::List {
        cards::lines(ui, salt, albums.len(), marks, |ui, i| {
            actions.extend(album_line(ui, covers, liked, accent, &albums[i], playlists));
        });
        return;
    }
    let small = look == Look::Small;
    cards::grid(ui, salt, albums.len(), small, marks, |ui, i, size| {
        actions.extend(album_card(
            ui, covers, liked, accent, &albums[i], size, small, playlists,
        ));
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn album_card(
    ui: &mut Ui,
    covers: &mut Covers,
    liked: &LikedMap,
    accent: Color32,
    album: &Album,
    size: f32,
    small: bool,
    playlists: &[Playlist],
) -> Option<Action> {
    let on = album_liked(liked, album);
    let face = Face {
        title: &album.title,
        sub: &album.artist,
        extra: &cards::some(album.year > 0, || album.year.to_string()),
        liked: Some(on),
        ..Default::default()
    };
    let hit = cards::tile(ui, accent, size, small, &face, &mut |ui, rect, radius| {
        let tex = covers.get(&album.source, album.cover.as_deref(), false);
        widgets::cover(ui, rect, tex, &album.title, radius);
    })?;
    album_hit(&hit, album, on, playlists)
}

fn album_line(
    ui: &mut Ui,
    covers: &mut Covers,
    liked: &LikedMap,
    accent: Color32,
    album: &Album,
    playlists: &[Playlist],
) -> Option<Action> {
    let on = album_liked(liked, album);
    let count = album.track_count as usize;
    let columns = [
        (
            cards::some(album.duration > 0.0, || format_length(album.duration)),
            96.0,
        ),
        (
            cards::some(count > 0, || format!("{count} {}", plural(count, "song"))),
            92.0,
        ),
        (cards::some(album.year > 0, || album.year.to_string()), 72.0),
        (album.genre.clone().unwrap_or_default(), 170.0),
    ];
    let face = Face {
        title: &album.title,
        sub: &album.artist,
        liked: Some(on),
        ..Default::default()
    };
    let hit = cards::line(ui, accent, &face, &columns, &mut |ui, rect, radius| {
        let tex = covers.get(&album.source, album.cover.as_deref(), false);
        widgets::cover(ui, rect, tex, &album.title, radius);
    })?;
    album_hit(&hit, album, on, playlists)
}

/// What a click on an album's tile or line does.
fn album_hit(hit: &Hit, album: &Album, on: bool, playlists: &[Playlist]) -> Option<Action> {
    let mut action = None;
    if hit.play.clicked() {
        action = Some(Action::PlayAlbum(album.clone(), Intent::Play));
    } else if hit.heart.as_ref().is_some_and(|h| h.clicked()) {
        action = Some(Action::Like(Favourite::Album(album.clone()), !on));
    } else if hit.open.clicked() {
        action = Some(Action::Navigate(View::Album(album.clone())));
    }
    hit.menu(|ui| {
        if let Some(a) = album_menu(ui, album, on, playlists) {
            action = Some(a);
        }
    });
    action
}

fn album_menu(ui: &mut Ui, album: &Album, liked: bool, playlists: &[Playlist]) -> Option<Action> {
    let mut action = None;
    ui.set_min_width(170.0);
    for (label, intent) in [
        ("Play", Intent::Play),
        ("Shuffle", Intent::Shuffle),
        ("Play next", Intent::Next),
        ("Add to queue", Intent::Append),
    ] {
        if ui.button(label).clicked() {
            action = Some(Action::PlayAlbum(album.clone(), intent));
            ui.close();
        }
    }
    if let Some(a) = playlist_menu(ui, playlists, || Pick::Album(album.clone())) {
        action = Some(a);
    }
    if ui.button(heart_label(liked)).clicked() {
        action = Some(Action::Like(Favourite::Album(album.clone()), !liked));
        ui.close();
    }
    ui.separator();
    if ui.button("Go to artist").clicked() {
        action = Some(Action::Navigate(View::Artist(album.artist.clone())));
        ui.close();
    }
    action
}

/// "Add to playlist" with the playlists that can take it.
pub(super) fn playlist_menu(
    ui: &mut Ui,
    playlists: &[Playlist],
    pick: impl Fn() -> Pick,
) -> Option<Action> {
    let mut action = None;
    ui.menu_button("Add to playlist", |ui| {
        action = playlist_choices(ui, playlists, &pick);
    });
    action
}

/// A new playlist or one of `playlists`.
fn playlist_choices(
    ui: &mut Ui,
    playlists: &[Playlist],
    pick: &dyn Fn() -> Pick,
) -> Option<Action> {
    let mut action = None;
    ui.set_min_width(180.0);
    if ui.button("New playlist…").clicked() {
        action = Some(Action::AddToPlaylist(None, pick()));
        ui.close();
    }
    if !playlists.is_empty() {
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for playlist in playlists {
                    if ui.button(&playlist.name).clicked() {
                        action = Some(Action::AddToPlaylist(Some(playlist.clone()), pick()));
                        ui.close();
                    }
                }
            });
    }
    action
}

/// The "Add to playlist" button with its list of playlists.
fn playlist_button(
    ui: &mut Ui,
    size: f32,
    playlists: &[Playlist],
    pick: &dyn Fn() -> Pick,
) -> Option<Action> {
    let mut action = None;
    let button = widgets::icon_button(ui, Icon::AddTo, size, DIM, "Add to playlist");
    widgets::button_menu(&button, |ui| action = playlist_choices(ui, playlists, pick));
    action
}

pub(super) fn artist_menu(ui: &mut Ui, name: &str, playlists: &[Playlist]) -> Option<Action> {
    let mut action = None;
    ui.set_min_width(170.0);
    for (label, intent) in [
        ("Play all", Intent::Play),
        ("Shuffle", Intent::Shuffle),
        ("Play next", Intent::Next),
        ("Add to queue", Intent::Append),
    ] {
        if ui.button(label).clicked() {
            action = Some(Action::PlayArtist(name.to_string(), intent));
            ui.close();
        }
    }
    if let Some(a) = playlist_menu(ui, playlists, || Pick::Artist(name.to_string())) {
        action = Some(a);
    }
    ui.separator();
    if ui.button("Artist mix").clicked() {
        action = Some(Action::StartDj(Seed::Artist(name.to_string())));
        ui.close();
    }
    action
}

// --- Album -------------------------------------------------------------------------

fn album_page(app: &mut App, ui: &mut Ui, album: &Album, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let key = (album.source.clone(), album.id.clone());
    let tracks = match app.tracks.get(&key) {
        Some(Load::Ready(t)) => Some(t.clone()),
        _ => None,
    };
    cards::scroll(ui, &format!("album {}", album.id), |ui| {
        if app.can_go_back() {
            if widgets::icon_button(ui, Icon::Back, 34.0, DIM, "Back").clicked() {
                actions.push(Action::Back);
            }
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            let size = 236.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            let tex = app
                .covers
                .get(&album.source, album.cover.as_deref(), true)
                .or_else(|| app.covers.get(&album.source, album.cover.as_deref(), false));
            widgets::shadow(ui.painter(), rect, 10.0, 170);
            widgets::cover(ui, rect, tex, &album.title, 10.0);
            ui.add_space(30.0);
            ui.vertical(|ui| {
                ui.set_min_height(size);
                ui.add_space(14.0);
                widgets::caps(ui, "Album", FAINT);
                ui.add_space(6.0);
                let width = ui.available_width() - 20.0;
                let galley = ui.painter().layout_job(theme::block_job(
                    &album.title,
                    theme::serif(44.0),
                    TEXT,
                    width,
                    2,
                ));
                let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                ui.painter().galley(rect.min, galley, TEXT);
                ui.add_space(4.0);
                let artist = ui.add(
                    egui::Label::new(
                        egui::RichText::new(&album.artist)
                            .font(theme::medium(17.0))
                            .color(theme::mix(accent, TEXT, 0.45)),
                    )
                    .sense(Sense::click()),
                );
                if artist.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if artist.clicked() {
                    actions.push(Action::Navigate(View::Artist(album.artist.clone())));
                }
                let (count, length) = match &tracks {
                    Some(t) => (t.len(), t.iter().map(|t| t.duration).sum::<f64>()),
                    None => (album.track_count as usize, album.duration),
                };
                let mut meta = Vec::new();
                if album.year > 0 {
                    meta.push(album.year.to_string());
                }
                if count > 0 {
                    meta.push(format!("{count} {}", plural(count, "track")));
                }
                if length > 0.0 {
                    meta.push(format_length(length));
                }
                ui.label(
                    egui::RichText::new(meta.join("  ·  "))
                        .font(theme::sans(13.0))
                        .color(DIM),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if widgets::pill(ui, "Play", Some(Icon::Play), PillStyle::Primary, accent)
                        .clicked()
                    {
                        actions.push(Action::PlayAlbum(album.clone(), Intent::Play));
                    }
                    if widgets::pill(ui, "Shuffle", Some(Icon::Shuffle), PillStyle::Soft, accent)
                        .clicked()
                    {
                        actions.push(Action::PlayAlbum(album.clone(), Intent::Shuffle));
                    }
                    if widgets::pill(
                        ui,
                        "Add to queue",
                        Some(Icon::Plus),
                        PillStyle::Ghost,
                        accent,
                    )
                    .clicked()
                    {
                        actions.push(Action::PlayAlbum(album.clone(), Intent::Append));
                    }
                    let on = app.likes_album(album);
                    if heart_button(ui, 34.0, on, accent).clicked() {
                        actions.push(Action::Like(Favourite::Album(album.clone()), !on));
                    }
                    let playlists = app.editable_playlists(&album.source);
                    actions.extend(playlist_button(ui, 34.0, &playlists, &|| {
                        Pick::Album(album.clone())
                    }));
                });
            });
        });
        ui.add_space(30.0);
        match app.tracks.get(&key) {
            Some(Load::Ready(tracks)) => {
                let tracks = tracks.clone();
                let discs = tracks.iter().map(|t| t.disc_no).max().unwrap_or(0) > 1;
                let mut last_disc = 0;
                for (i, track) in tracks.iter().enumerate() {
                    if discs && track.disc_no != last_disc {
                        last_disc = track.disc_no;
                        ui.add_space(if i == 0 { 0.0 } else { 14.0 });
                        widgets::caps(ui, &format!("Disc {}", track.disc_no), FAINT);
                        ui.add_space(4.0);
                    }
                    let show_artist = !track.artist.eq_ignore_ascii_case(&album.artist);
                    let number = if track.track_no > 0 {
                        track.track_no.to_string()
                    } else {
                        (i + 1).to_string()
                    };
                    let play = || Action::PlayTracks(tracks.to_vec(), i);
                    track_row(
                        app,
                        ui,
                        track,
                        &number,
                        show_artist,
                        false,
                        &play,
                        RowExtra::Plain,
                        Row {
                            list: &album.id,
                            index: i,
                            at: &|k| tracks[k].clone(),
                        },
                        actions,
                    );
                }
            }
            Some(Load::Failed(e)) => {
                ui.label(
                    egui::RichText::new(format!("Could not load the tracks: {e}"))
                        .color(theme::DANGER),
                );
            }
            _ => {
                ui.spinner();
            }
        }
        let others: Vec<Album> = albums_by(app, &album.artist)
            .into_iter()
            .filter(|a| a.id != album.id)
            .collect();
        if !others.is_empty() {
            ui.add_space(40.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let title = format!("More by {}", album.artist);
            super::home::album_shelf(app, ui, &title, &others, actions);
        }
        ui.add_space(14.0);
    });
}

/// Extra entries a row's menu gets where it is shown.
pub(super) enum RowExtra<'a> {
    Plain,
    /// The row is entry `.1` of an editable playlist.
    Playlist(&'a Playlist, usize),
    /// The row is this entry of the queue.
    Queue(usize),
    /// Not a row: the playing track, in the player bar and Now playing.
    Playing,
}

/// Where a row stands in its list, for selecting several.
pub(super) struct Row<'a> {
    /// Names the list as it is shown now.
    pub list: &'a str,
    pub index: usize,
    /// The track of any other row.
    pub at: &'a dyn Fn(usize) -> Track,
}

/// The menu of a track, the same wherever the track is shown.
pub(super) fn track_menu(
    ui: &mut Ui,
    app: &App,
    track: &Track,
    play: &dyn Fn() -> Action,
    extra: &RowExtra,
    actions: &mut Vec<Action>,
) {
    let entry = |ui: &mut Ui, label: &str| {
        let clicked = ui.button(label).clicked();
        if clicked {
            ui.close();
        }
        clicked
    };
    ui.set_min_width(170.0);
    if !matches!(extra, RowExtra::Playing) {
        if entry(ui, "Play") {
            actions.push(play());
        }
        // In the queue this moves the track instead of adding it twice.
        let current = matches!(extra, RowExtra::Queue(i) if app.snap.index == Some(*i));
        if !current && entry(ui, "Play next") {
            if let RowExtra::Queue(i) = extra {
                actions.push(Action::Player(Command::Remove(*i)));
            }
            actions.push(Action::Queue(vec![track.clone()], Intent::Next));
        }
        if !matches!(extra, RowExtra::Queue(_)) && entry(ui, "Add to queue") {
            actions.push(Action::Queue(vec![track.clone()], Intent::Append));
        }
    }
    let playlists = app.editable_playlists(&track.source);
    actions.extend(playlist_menu(ui, &playlists, || {
        Pick::Tracks(vec![track.clone()])
    }));
    let on = app.likes_track(track);
    if entry(ui, heart_label(on)) {
        actions.push(Action::Like(Favourite::Track(Box::new(track.clone())), !on));
    }
    match extra {
        RowExtra::Playlist(playlist, index) => {
            if entry(ui, "Remove from playlist") {
                actions.push(Action::EditPlaylist(
                    (*playlist).clone(),
                    super::Edit::Remove(*index),
                ));
            }
        }
        RowExtra::Queue(index) => {
            if entry(ui, "Remove from queue") {
                actions.push(Action::Player(Command::Remove(*index)));
            }
        }
        RowExtra::Plain | RowExtra::Playing => {}
    }
    ui.separator();
    if entry(ui, "Auto DJ from this song") {
        actions.push(Action::StartDj(Seed::Track(Box::new(track.clone()))));
    }
    // A file from outside the library has no pages.
    let has_pages = !track.album_id.is_empty();
    if has_pages && entry(ui, "Go to album") {
        actions.push(Action::GoToAlbum(track.clone()));
    }
    let people = crate::discover::people(&track.artist, &track.title);
    if has_pages && people.len() > 1 {
        ui.menu_button("Go to artist", |ui| {
            for name in people {
                if ui.button(name).clicked() {
                    actions.push(Action::Navigate(View::Artist(name.to_string())));
                    ui.close();
                }
            }
        });
    } else if has_pages && entry(ui, "Go to artist") {
        actions.push(Action::Navigate(View::Artist(track.artist.clone())));
    }
    if entry(ui, "Details") {
        actions.push(Action::Details(track.clone()));
    }
}

/// One row of a track list. Clicking does what `play` returns.
#[allow(clippy::too_many_arguments)]
pub(super) fn track_row(
    app: &mut App,
    ui: &mut Ui,
    track: &Track,
    number: &str,
    show_artist: bool,
    show_album: bool,
    play: &dyn Fn() -> Action,
    extra: RowExtra,
    row: Row,
    actions: &mut Vec<Action>,
) {
    let accent = app.accent;
    let width = ui.available_width();
    let height = if show_artist || show_album {
        50.0
    } else {
        42.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    // The cover lines up with the page, the highlight reaches beyond it.
    let outside = show_album && !matches!(extra, RowExtra::Playlist(..));
    let rect = rect.expand2(vec2(if outside { 12.0 } else { 0.0 }, 0.0));
    let rect = if let RowExtra::Playlist(playlist, index) = &extra {
        let key = (playlist.source.clone(), playlist.id.clone());
        let offset = app
            .playlist_changes
            .get(&key)
            .filter(|c| c.error.is_none())
            .map_or(0.0, |change| {
                let remaining = 1.0 - widgets::since(ui.ctx(), change.started, 0.225);
                (change.previous_row(*index) as f32 - *index as f32) * height * remaining
            });
        let mut row_rect = rect.translate(vec2(0.0, offset));
        row_rect.max.x -= 66.0;
        if ui.is_rect_visible(row_rect) {
            let button = |icon, x, hint| {
                widgets::overlay_button(
                    ui,
                    Rect::from_center_size(
                        pos2(row_rect.right() + x, row_rect.center().y),
                        Vec2::splat(32.0),
                    ),
                    response.id.with(icon as u8),
                    icon,
                    0.82,
                    Color32::TRANSPARENT,
                    hint,
                )
                .clicked()
            };
            if *index > 0 && button(Icon::Up, 16.0, "Move up") {
                actions.push(Action::EditPlaylist(
                    (*playlist).clone(),
                    super::Edit::Move(*index, *index - 1),
                ));
            }
            if button(Icon::Minus, 50.0, "Remove from playlist") {
                actions.push(Action::EditPlaylist(
                    (*playlist).clone(),
                    super::Edit::Remove(*index),
                ));
            }
        }
        row_rect
    } else {
        rect
    };
    let response = ui.interact(rect, response.id.with("row"), Sense::click());
    let selecting = app.selection.active(row.list);
    let modifiers = ui.input(|i| i.modifiers);
    if response.clicked() {
        if modifiers.shift {
            app.selection.extend(row.list, row.index, row.at);
        } else if modifiers.command || selecting {
            app.selection.toggle(row.list, row.index, track.clone());
        } else {
            actions.push(play());
        }
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    let selected = app.selection.has(row.list, row.index);
    let more_id = response.id.with("more");
    let hovered = response.contains_pointer()
        || widgets::menu_open(&response)
        || egui::Popup::is_id_open(ui.ctx(), more_id.with("popup"));
    let hover = widgets::anim(ui.ctx(), response.id.with("hover"), hovered, 0.14);
    {
        let current = app
            .snap
            .current()
            .is_some_and(|c| c.id == track.id && c.source == track.source);
        let playing = current && app.snap.state == PlayState::Playing;
        let painter = ui.painter();
        if current || selected {
            let strength = if selected { 0.16 } else { 0.08 };
            painter.rect_filled(rect, CornerRadius::same(8), accent.gamma_multiply(strength));
        }
        if hover > 0.0 {
            painter.rect_filled(
                rect,
                CornerRadius::same(8),
                theme::white(9).gamma_multiply(hover),
            );
        }
        let mut x = rect.left() + 12.0;
        let tick = |ui: &Ui, at: egui::Pos2| {
            let painter = ui.painter();
            if selected {
                painter.circle_filled(at, 9.0, accent);
                icons::paint(
                    painter,
                    Rect::from_center_size(at, Vec2::splat(11.0)),
                    Icon::Check,
                    theme::on(accent),
                );
            } else {
                painter.circle_stroke(at, 8.5, egui::Stroke::new(1.5, theme::white(120)));
            }
        };
        if show_album {
            let cover = Rect::from_min_size(pos2(x, rect.center().y - 17.0), Vec2::splat(34.0));
            let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
            widgets::cover(ui, cover, tex, &track.album, 4.0);
            if selecting {
                ui.painter()
                    .rect_filled(cover, CornerRadius::same(4), theme::black(150));
                tick(ui, cover.center());
            }
            x += 48.0;
        } else {
            let number_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(28.0, height));
            if selecting {
                tick(ui, number_rect.center());
            } else if current {
                widgets::playing_bars(
                    ui,
                    Rect::from_center_size(number_rect.center(), Vec2::splat(13.0)),
                    accent,
                    playing,
                );
            } else if response.hovered() {
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(number_rect.center(), Vec2::splat(13.0)),
                    Icon::Play,
                    TEXT,
                );
            } else {
                ui.painter().text(
                    number_rect.center(),
                    Align2::CENTER_CENTER,
                    number,
                    theme::mono(12.0),
                    FAINT,
                );
            }
            x += 42.0;
        }
        let painter = ui.painter();
        // A wide list has the album and the year in columns of their own.
        let table = (show_album && rect.width() >= 780.0).then(|| {
            let room = rect.right() - 168.0 - x;
            let year = if room >= 560.0 { 64.0 } else { 0.0 };
            (x + (room - year) * 0.56, rect.right() - 168.0 - year, year)
        });
        // The buttons need room only while they show.
        let buttons = if app.likes_track(track) { 1.0 } else { hover };
        let right = match table {
            Some((album, ..)) => album - 12.0,
            None => rect.right() - egui::lerp(62.0..=160.0, buttons),
        };
        let text_w = (right - x - 12.0).max(40.0);
        if let Some((left, end, year)) = table {
            let job = theme::line_job(&track.album, theme::sans(13.0), DIM, end - left - 16.0);
            let album = painter.layout_job(job);
            let at = Rect::from_min_size(
                pos2(left, rect.center().y - album.size().y / 2.0),
                album.size(),
            );
            let link = ui.interact(at, response.id.with("album"), Sense::click());
            let color = if link.hovered() { TEXT } else { DIM };
            if link.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                let y = at.bottom() - 1.0;
                painter.hline(at.x_range(), y, egui::Stroke::new(1.0, theme::white(90)));
            }
            painter.galley_with_override_text_color(at.min, album, color);
            if link.clicked() && !selecting {
                actions.push(Action::GoToAlbum(track.clone()));
            }
            if year > 0.0 && track.year > 0 {
                painter.text(
                    pos2(end, rect.center().y),
                    Align2::LEFT_CENTER,
                    track.year,
                    theme::mono(12.0),
                    FAINT,
                );
            }
        }
        let title_color = if current {
            theme::mix(accent, TEXT, 0.25)
        } else {
            TEXT
        };
        let title = painter.layout_job(theme::line_job(
            &track.title,
            theme::medium(14.0),
            title_color,
            text_w,
        ));
        let sub = match (show_artist, show_album) {
            (_, true) if table.is_some() => Some(track.artist.clone()),
            (_, true) => Some(format!("{} · {}", track.artist, track.album)),
            (true, false) => Some(track.artist.clone()),
            _ => None,
        };
        match sub {
            Some(sub) => {
                let sub = painter.layout_job(theme::line_job(&sub, theme::sans(12.5), DIM, text_w));
                let top = rect.center().y - (title.size().y + sub.size().y + 2.0) / 2.0;
                let sub_y = top + title.size().y + 2.0;
                painter.galley(pos2(x, top), title, title_color);
                painter.galley(pos2(x, sub_y), sub, DIM);
            }
            None => painter.galley(
                pos2(x, rect.center().y - title.size().y / 2.0),
                title,
                title_color,
            ),
        }
        if track.duration > 0.0 {
            painter.text(
                pos2(rect.right() - 12.0, rect.center().y),
                Align2::RIGHT_CENTER,
                format_time(track.duration),
                theme::mono(12.0),
                FAINT,
            );
        }
    }
    // The heart, adding to the queue and the menu, next to the length.
    let at =
        |x: f32| Rect::from_center_size(pos2(rect.right() - x, rect.center().y), Vec2::splat(30.0));
    let clear = Color32::TRANSPARENT;
    let liked = app.likes_track(track);
    let (heart, heart_shown) = if liked {
        (Icon::Heart, 1.0)
    } else {
        (Icon::HeartLine, hover)
    };
    let heart_id = response.id.with("heart");
    let heart_at = at(142.0);
    let heart = widgets::overlay_button(
        ui,
        heart_at,
        heart_id,
        heart,
        heart_shown,
        clear,
        heart_label(liked),
    );
    if liked {
        // Over the grey one: favourites carry the accent.
        icons::paint(ui.painter(), heart_at.shrink(7.8), Icon::Heart, accent);
    }
    if heart.clicked() {
        actions.push(Action::Like(
            Favourite::Track(Box::new(track.clone())),
            !liked,
        ));
    }
    let add_id = response.id.with("add");
    if widgets::overlay_button(
        ui,
        at(110.0),
        add_id,
        Icon::Plus,
        hover,
        clear,
        "Add to queue",
    )
    .clicked()
    {
        actions.push(Action::Queue(vec![track.clone()], Intent::Append));
    }
    let more = widgets::overlay_button(ui, at(78.0), more_id, Icon::More, hover, clear, "More");
    let mut select = false;
    let mut menu = |ui: &mut Ui| {
        track_menu(ui, app, track, play, &extra, actions);
        let label = if selected { "Deselect" } else { "Select" };
        let hint = "Ctrl and Shift with a click do the same";
        if ui.button(label).on_hover_text(hint).clicked() {
            select = true;
            ui.close();
        }
    };
    response.context_menu(&mut menu);
    widgets::button_menu(&more, &mut menu);
    if select {
        app.selection.toggle(row.list, row.index, track.clone());
    }
}

// --- Artists -------------------------------------------------------------------------

fn artists_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let source = app.current_source();
    let detail = match source.albums.ready() {
        Some(_) => format!(
            "{} {} · {}",
            source.artists.len(),
            plural(source.artists.len(), "artist"),
            source.name
        ),
        None => source.name.clone(),
    };
    let accent = app.accent;
    let mut look = app.config.artists_look;
    header(app, ui, "Artists", &detail, actions, |ui| {
        look = cards::layout_switch(ui, accent, look).unwrap_or(look);
    });
    app.set_look(|c| &mut c.artists_look, look);
    if !source_status(app, ui, actions) {
        return;
    }
    let artists = app.current_source().artists.clone();
    let marks = app.current_source().initials.clone();
    if artists.is_empty() {
        empty(ui, "No artists", "Artists appear once there are albums.");
        return;
    }
    let source = app.current_source().id.clone();
    let playlists = app.editable_playlists(&source);
    let count = |n: usize| format!("{n} {}", plural(n, "album"));
    if look == Look::List {
        cards::lines(ui, "artists", artists.len(), &marks, |ui, i| {
            let artist = &artists[i];
            let songs = artist.track_count as usize;
            let columns = [
                (
                    cards::some(songs > 0, || format!("{songs} {}", plural(songs, "song"))),
                    110.0,
                ),
                (artist.genre.clone().unwrap_or_default(), 200.0),
            ];
            let on = app.likes_artist(&artist.name);
            let face = Face {
                title: &artist.name,
                sub: &count(artist.album_count),
                round: true,
                liked: Some(on),
                ..Default::default()
            };
            let hit = cards::line(ui, accent, &face, &columns, &mut |ui, rect, radius| {
                let tex = app.covers.get(&source, artist.cover.as_deref(), false);
                widgets::cover(ui, rect, tex, &artist.name, radius);
            });
            if let Some(hit) = hit {
                artist_hit(&hit, &artist.name, on, &playlists, actions);
            }
        });
        return;
    }
    let small = look == Look::Small;
    cards::grid(
        ui,
        "artists",
        artists.len(),
        small,
        &marks,
        |ui, i, size| {
            let artist = &artists[i];
            let portrait = Portrait {
                source: &source,
                name: &artist.name,
                cover: artist.cover.as_deref(),
                sub: &count(artist.album_count),
                extra: artist.genre.as_deref().unwrap_or_default(),
            };
            artist_tile(app, ui, &portrait, size, small, &playlists, actions);
        },
    );
}

/// An artist as a tile shows them.
pub(super) struct Portrait<'a> {
    pub source: &'a str,
    pub name: &'a str,
    pub cover: Option<&'a str>,
    pub sub: &'a str,
    pub extra: &'a str,
}

pub(super) fn artist_tile(
    app: &mut App,
    ui: &mut Ui,
    artist: &Portrait,
    size: f32,
    small: bool,
    playlists: &[Playlist],
    actions: &mut Vec<Action>,
) {
    let on = app.likes_artist(artist.name);
    let face = Face {
        title: artist.name,
        sub: artist.sub,
        extra: artist.extra,
        round: true,
        liked: Some(on),
        ..Default::default()
    };
    let accent = app.accent;
    let hit = cards::tile(ui, accent, size, small, &face, &mut |ui, rect, radius| {
        let tex = app.covers.get(artist.source, artist.cover, false);
        widgets::cover(ui, rect, tex, artist.name, radius);
    });
    if let Some(hit) = hit {
        artist_hit(&hit, artist.name, on, playlists, actions);
    }
}

fn artist_hit(hit: &Hit, name: &str, on: bool, playlists: &[Playlist], actions: &mut Vec<Action>) {
    if hit.play.clicked() {
        actions.push(Action::PlayArtist(name.to_string(), Intent::Play));
    } else if hit.heart.as_ref().is_some_and(|h| h.clicked()) {
        actions.push(Action::LikeArtist(name.to_string(), !on));
    } else if hit.open.clicked() {
        actions.push(Action::Navigate(View::Artist(name.to_string())));
    }
    hit.menu(|ui| actions.extend(artist_menu(ui, name, playlists)));
}

/// A small picture with a name at the side of a profile.
struct Side {
    title: String,
    cover: Option<String>,
    to: View,
}

/// The wide pane about one artist: who they are, what to do with their
/// music, and `side` as far as there is room. Returns whether `side` showed.
fn profile(
    app: &mut App,
    ui: &mut Ui,
    name: &str,
    albums: &[Album],
    side: &[Side],
    actions: &mut Vec<Action>,
) -> bool {
    const PAD: f32 = 22.0;
    const ITEM: f32 = 100.0;
    let accent = app.accent;
    let source = app.current_source().id.clone();
    let linked = app.view != View::Artist(name.to_string());
    let width = ui.available_width();
    let portrait = if width < 620.0 { 104.0 } else { 152.0 };
    let sense = if linked {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, pane) = ui.allocate_exact_size(vec2(width, portrait + 2.0 * PAD), sense);
    if !ui.is_rect_visible(rect) {
        return true;
    }
    let hovered = linked && pane.contains_pointer();
    let hover = widgets::anim(ui.ctx(), pane.id.with("hover"), hovered, 0.2);
    let tone = Tone {
        hover,
        tint: 0.3,
        clear: true,
    };
    glass::pane(ui, rect, 18.0, tone);
    let round = Rect::from_min_size(rect.min + Vec2::splat(PAD), Vec2::splat(portrait));
    let cover = albums.iter().find_map(|a| a.cover.as_deref());
    let tex = app
        .covers
        .get(&source, cover, true)
        .or_else(|| app.covers.get(&source, cover, false));
    widgets::cover(ui, round, tex, name, portrait / 2.0);

    // Name, numbers and buttons, centred next to the portrait.
    let x = round.right() + 24.0;
    let room = rect.right() - PAD - x;
    let mut songs = 0;
    let mut length = 0.0;
    let mut genres: Vec<(&str, usize)> = Vec::new();
    for a in albums {
        songs += a.track_count as usize;
        length += a.duration;
        if let Some(g) = a.genre.as_deref().filter(|g| !g.is_empty()) {
            match genres.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(g)) {
                Some((_, n)) => *n += 1,
                None => genres.push((g, 1)),
            }
        }
    }
    genres.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let mut facts = vec![format!(
        "{} {}",
        albums.len(),
        plural(albums.len(), "album")
    )];
    if songs > 0 {
        facts.push(format!("{songs} {}", plural(songs, "song")));
    }
    if length > 0.0 {
        facts.push(format_length(length));
    }
    facts.extend(genres.iter().take(2).map(|(g, _)| g.to_string()));

    let text_w = room.min(470.0);
    let painter = ui.painter();
    let big = if portrait > 110.0 { 38.0 } else { 28.0 };
    let caps = painter.layout_job(theme::caps_job("Artist", 10.5, cards::soft()));
    let title = theme::heading(painter, name, big, text_w);
    let detail = loop {
        let text = facts.join(" · ");
        let font = theme::sans(13.0);
        let line = painter.layout_job(theme::line_job(&text, font, cards::soft(), text_w));
        if !line.elided || facts.len() == 1 {
            break line;
        }
        facts.pop();
    };
    let (caps_h, title_h, detail_h) = (caps.size().y, title.size().y, detail.size().y);
    let tall = portrait > 110.0;
    let used = title_h + 2.0 + detail_h + 14.0 + 38.0 + if tall { caps_h + 2.0 } else { 0.0 };
    let mut y = rect.center().y - used / 2.0;
    if tall {
        painter.galley(pos2(x, y), caps, TEXT);
        y += caps_h + 2.0;
    }
    painter.galley(pos2(x, y), title, TEXT);
    y += title_h + 2.0;
    painter.galley(pos2(x, y), detail, TEXT);
    y += detail_h + 14.0;
    let place = Rect::from_min_size(pos2(x, y), vec2(text_w, 38.0));
    let playlists = app.editable_playlists(&source);
    let on = app.likes_artist(name);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(place)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 10.0;
    let mut button = |label: &str, icon, style| {
        widgets::pill(&mut row, label, Some(icon), style, accent).clicked()
    };
    if button("Play", Icon::Play, PillStyle::Primary) {
        actions.push(Action::PlayArtist(name.to_string(), Intent::Play));
    }
    // What does not fit is still in the menu.
    if text_w > 300.0 && button("Shuffle", Icon::Shuffle, PillStyle::Soft) {
        actions.push(Action::PlayArtist(name.to_string(), Intent::Shuffle));
    }
    if text_w > 425.0 && button("Artist mix", Icon::Radio, PillStyle::Soft) {
        actions.push(Action::StartDj(Seed::Artist(name.to_string())));
    }
    if heart_button(&mut row, 34.0, on, accent).clicked() {
        actions.push(Action::LikeArtist(name.to_string(), !on));
    }
    let more = widgets::icon_button(&mut row, Icon::More, 34.0, DIM, "More");
    widgets::button_menu(&more, |ui| {
        actions.extend(artist_menu(ui, name, &playlists));
    });
    pane.context_menu(|ui| actions.extend(artist_menu(ui, name, &playlists)));

    // Pictures from the right edge, as many as fit.
    let free = room - text_w - 24.0;
    let fit = ((free + cards::GAP) / (ITEM + cards::GAP)).floor().max(0.0) as usize;
    let shown = fit.min(side.len());
    let top = rect.center().y - (ITEM + 26.0) / 2.0;
    for (n, item) in side.iter().take(shown).enumerate() {
        let back = (shown - n) as f32;
        let left = rect.right() - PAD - back * ITEM - (back - 1.0) * cards::GAP;
        let at = Rect::from_min_size(pos2(left, top), Vec2::splat(ITEM));
        let whole = Rect::from_min_size(at.min, vec2(ITEM, ITEM + 26.0));
        let hit = ui.interact(whole, pane.id.with(("side", n)), Sense::click());
        let lit = widgets::anim(ui.ctx(), hit.id.with("hover"), hit.hovered(), 0.16);
        let at = at.translate(vec2(0.0, -3.0 * lit));
        let radius = if matches!(item.to, View::Artist(_)) {
            ITEM / 2.0
        } else {
            7.0
        };
        widgets::shadow(ui.painter(), at, radius, (90.0 * lit) as u8);
        let tex = app.covers.get(&source, item.cover.as_deref(), false);
        widgets::cover(ui, at, tex, &item.title, radius);
        let color = theme::white(165 + (70.0 * lit) as u8);
        let label =
            ui.painter()
                .layout_job(theme::line_job(&item.title, theme::sans(12.0), color, ITEM));
        let label_x = at.center().x - label.size().x / 2.0;
        ui.painter()
            .galley(pos2(label_x, at.bottom() + 9.0), label, color);
        if hit.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if hit.on_hover_text(&item.title).clicked() {
            actions.push(Action::Navigate(item.to.clone()));
        }
    }
    if linked {
        if pane.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if pane.clicked() {
            actions.push(Action::Navigate(View::Artist(name.to_string())));
        }
    }
    shown >= side.len().min(2)
}

fn albums_by(app: &App, name: &str) -> Vec<Album> {
    let all = app.current_source().albums.ready();
    all.into_iter()
        .flat_map(|all| all.iter())
        .filter(|a| a.artist.eq_ignore_ascii_case(name))
        .cloned()
        .collect()
}

fn artist_page(app: &mut App, ui: &mut Ui, name: &str, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let albums = albums_by(app, name);
    if albums.is_empty() {
        header(app, ui, name, "", actions, |_| {});
        if source_status(app, ui, actions) {
            empty(
                ui,
                "Nothing by this artist",
                "Albums in this source list someone else as their artist.",
            );
        }
        return;
    }
    let related: Vec<String> = if app.related.0 == name {
        app.related.1.clone()
    } else {
        Vec::new()
    };
    let known = app.current_source().artists.clone();
    let side: Vec<Side> = related
        .iter()
        .filter_map(|name| {
            let artist = known.iter().find(|a| a.name.eq_ignore_ascii_case(name))?;
            Some(Side {
                title: artist.name.clone(),
                cover: artist.cover.clone(),
                to: View::Artist(artist.name.clone()),
            })
        })
        .collect();
    let playlists = app.editable_playlists(&app.current_source().id.clone());
    if app.can_go_back() {
        ui.horizontal(|ui| {
            if widgets::icon_button(ui, Icon::Back, 34.0, DIM, "Back").clicked() {
                actions.push(Action::Back);
            }
            ui.label(
                egui::RichText::new("Artist")
                    .font(theme::sans(13.0))
                    .color(DIM),
            );
        });
        ui.add_space(8.0);
    }
    cards::scroll(ui, &format!("artist {name}"), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let shown = profile(app, ui, name, &albums, &side, actions);
        if !shown {
            ui.add_space(18.0);
            widgets::caps(ui, "Related artists", FAINT);
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for other in &related {
                    if widgets::chip(ui, other, false, accent).clicked() {
                        actions.push(Action::Navigate(View::Artist(other.clone())));
                    }
                }
            });
        }
        ui.add_space(30.0);
        super::home::section_title(ui, "Albums", ui.available_width(), |_| {});
        let (cols, size, gap) = cards::columns(ui.available_width(), false);
        for row in albums.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, album) in row.iter().enumerate() {
                    ui.add_space(cards::before(i, size, gap));
                    actions.extend(album_card(
                        ui,
                        &mut app.covers,
                        &app.liked,
                        accent,
                        album,
                        size,
                        false,
                        &playlists,
                    ));
                }
            });
            ui.add_space(cards::GAP);
        }
        ui.add_space(14.0);
    });
}

fn search_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let query = app.query.trim().to_string();
    let source_name = app.current_source().name.clone();
    header(
        app,
        ui,
        "Search",
        &format!("in {source_name}"),
        actions,
        |_| {},
    );
    let accent = app.accent;
    search_filters(app, ui);
    ui.add_space(16.0);

    if query.is_empty() && !app.search.filtered() {
        let genres = app.current_source().genres.clone();
        if genres.is_empty() {
            empty(
                ui,
                "Find something to play",
                "Type a title, an artist or an album. Small typos are fine.",
            );
            return;
        }
        super::home::section_title(ui, "Browse by genre", ui.available_width(), |_| {});
        egui::ScrollArea::vertical()
            .id_salt("genres")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                    for (genre, count) in genres.iter().take(80) {
                        let label = format!("{genre}  {count}");
                        if widgets::chip(ui, &label, false, accent).clicked() {
                            app.search.genre = Some(genre.clone());
                        }
                    }
                });
                ui.add_space(cards::FOOT);
            });
        return;
    }

    let (albums, artists) = app.found(&query.to_lowercase());
    if query.is_empty() {
        // Only filters: every matching album, as a full grid.
        if albums.is_empty() {
            empty(ui, "Nothing here", "No album matches these filters.");
            return;
        }
        widgets::caps(
            ui,
            &format!("{} {}", albums.len(), plural(albums.len(), "album")),
            FAINT,
        );
        ui.add_space(8.0);
        let playlists = app.editable_playlists(&app.current_source().id.clone());
        album_grid(
            ui,
            &mut app.covers,
            &app.liked,
            accent,
            &albums,
            Look::Tiles,
            "filtered",
            &[],
            &playlists,
            actions,
        );
        return;
    }

    let tracks: Option<Vec<Track>> = match &app.search.tracks {
        Load::Ready(t) => Some(
            t.iter()
                .filter(|t| app.search.keeps(t.genre.as_deref(), t.year))
                .cloned()
                .collect(),
        ),
        _ => None,
    };
    // A new query starts every row of results at its beginning.
    let last = egui::Id::new("search-shown");
    if ui.data(|d| d.get_temp::<String>(last)).as_ref() != Some(&query) {
        ui.data_mut(|d| d.insert_temp(last, query.clone()));
        for title in [MORE_ARTISTS, ARTISTS, ALBUMS] {
            app.shelves.remove(title);
        }
    }
    cards::scroll(ui, "search", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if !artists.is_empty() && !app.search.filtered() {
            found_artists(app, ui, &query, &artists, actions);
        }
        if !albums.is_empty() {
            super::home::album_shelf(app, ui, ALBUMS, &albums, actions);
        }
        super::home::section_title(ui, "Songs", ui.available_width(), |_| {});
        match (&app.search.tracks, tracks) {
            (_, Some(tracks)) if tracks.is_empty() => {
                ui.label(egui::RichText::new("No songs match.").color(DIM));
            }
            (_, Some(tracks)) => {
                for (i, track) in tracks.iter().enumerate() {
                    let play = || Action::PlayTracks(tracks.clone(), i);
                    track_row(
                        app,
                        ui,
                        track,
                        "",
                        true,
                        true,
                        &play,
                        RowExtra::Plain,
                        Row {
                            list: &format!("search {query}"),
                            index: i,
                            at: &|k| tracks[k].clone(),
                        },
                        actions,
                    );
                }
            }
            (Load::Failed(e), None) => {
                ui.label(egui::RichText::new(format!("Search failed: {e}")).color(theme::DANGER));
            }
            _ => {
                ui.spinner();
            }
        }
        ui.add_space(30.0);
    });
}

const MORE_ARTISTS: &str = "More artists";
const ARTISTS: &str = "Artists";
const ALBUMS: &str = "Albums";

/// The artist that was searched for as a profile, the others as tiles.
fn found_artists(
    app: &mut App,
    ui: &mut Ui,
    query: &str,
    artists: &[Artist],
    actions: &mut Vec<Action>,
) {
    let query = fold(query);
    // Songs and albums share words with artists; only a name that holds the
    // whole query, or the only one found, is taken for the one meant.
    let meant = artists.len() == 1 || fold(&artists[0].name).contains(&query);
    let mut rest = artists;
    if meant {
        let name = &artists[0].name;
        let albums = albums_by(app, name);
        let side: Vec<Side> = albums
            .iter()
            .take(12)
            .map(|a| Side {
                title: a.title.clone(),
                cover: a.cover.clone(),
                to: View::Album(a.clone()),
            })
            .collect();
        profile(app, ui, name, &albums, &side, actions);
        ui.add_space(super::home::SECTION);
        rest = &artists[1..];
    }
    if rest.is_empty() {
        return;
    }
    let source = app.current_source().id.clone();
    let playlists = app.editable_playlists(&source);
    super::home::shelf(
        app,
        ui,
        if meant { MORE_ARTISTS } else { ARTISTS },
        rest.len(),
        cards::TILE,
        &mut |app, ui, i, size, actions| {
            let artist = &rest[i];
            let portrait = Portrait {
                source: &source,
                name: &artist.name,
                cover: artist.cover.as_deref(),
                sub: &format!(
                    "{} {}",
                    artist.album_count,
                    plural(artist.album_count, "album")
                ),
                extra: artist.genre.as_deref().unwrap_or_default(),
            };
            artist_tile(app, ui, &portrait, size, false, &playlists, actions);
        },
        actions,
    );
}

/// A song as a tile; `small` leaves out the glass.
#[allow(clippy::too_many_arguments)]
pub(super) fn track_tile(
    app: &mut App,
    ui: &mut Ui,
    track: &Track,
    size: f32,
    small: bool,
    play: &dyn Fn() -> Action,
    row: Row,
    actions: &mut Vec<Action>,
) {
    let accent = app.accent;
    let on = app.likes_track(track);
    let selecting = app.selection.active(row.list);
    let selected = app.selection.has(row.list, row.index);
    let current = app
        .snap
        .current()
        .is_some_and(|c| c.id == track.id && c.source == track.source);
    let face = Face {
        title: &track.title,
        sub: &track.artist,
        extra: &track.album,
        liked: Some(on),
        playing: current.then_some(app.snap.state == PlayState::Playing),
        selected: selecting.then_some(selected),
        ..Default::default()
    };
    let hit = cards::tile(ui, accent, size, small, &face, &mut |ui, rect, radius| {
        let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
        widgets::cover(ui, rect, tex, &track.album, radius);
    });
    let Some(hit) = hit else {
        return;
    };
    let modifiers = ui.input(|i| i.modifiers);
    if hit.play.clicked() {
        actions.push(play());
    } else if hit.heart.as_ref().is_some_and(|h| h.clicked()) {
        actions.push(Action::Like(Favourite::Track(Box::new(track.clone())), !on));
    } else if hit.open.clicked() {
        if modifiers.shift {
            app.selection.extend(row.list, row.index, row.at);
        } else if modifiers.command || selecting {
            app.selection.toggle(row.list, row.index, track.clone());
        } else {
            actions.push(play());
        }
    }
    let mut select = false;
    hit.menu(|ui| {
        track_menu(ui, app, track, play, &RowExtra::Plain, actions);
        let label = if selected { "Deselect" } else { "Select" };
        if ui.button(label).clicked() {
            select = true;
            ui.close();
        }
    });
    if select {
        app.selection.toggle(row.list, row.index, track.clone());
    }
}

fn search_filters(app: &mut App, ui: &mut Ui) {
    let accent = app.accent;
    let genres = app.current_source().genres.clone();
    let decades = app.current_source().decades.clone();
    if genres.is_empty() && decades.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
        if !genres.is_empty() {
            let label = app
                .search
                .genre
                .clone()
                .unwrap_or_else(|| "Any genre".into());
            egui::ComboBox::from_id_salt("genre-filter")
                .selected_text(egui::RichText::new(label).font(theme::sans(12.5)))
                .height(360.0)
                .width(170.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut app.search.genre, None, "Any genre");
                    for (genre, count) in genres.iter() {
                        ui.selectable_value(
                            &mut app.search.genre,
                            Some(genre.clone()),
                            format!("{genre}  ({count})"),
                        );
                    }
                });
            ui.add_space(10.0);
        }
        if !decades.is_empty() {
            if widgets::chip(ui, "Any time", app.search.decade.is_none(), accent).clicked() {
                app.search.decade = None;
            }
            for &decade in decades.iter() {
                let label = format!("{decade}s");
                let on = app.search.decade == Some(decade);
                if widgets::chip(ui, &label, on, accent).clicked() {
                    app.search.decade = if on { None } else { Some(decade) };
                }
            }
        }
    });
}

// --- Now playing ---------------------------------------------------------------------

/// The menu of the playing track.
fn playing_menu(ui: &mut Ui, app: &App, track: &Track, actions: &mut Vec<Action>) {
    let play = || Action::Player(Command::Toggle);
    track_menu(ui, app, track, &play, &RowExtra::Playing, actions);
}

fn now_playing(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let snap = app.snap.clone();
    let Some(track) = snap.current().cloned() else {
        empty(ui, "Nothing playing", "Pick an album or a track to start.");
        return;
    };
    let mut area = ui.available_rect_before_wrap().shrink2(vec2(0.0, 10.0));
    let lyrics_mode = app.config.show_lyrics;
    if lyrics_mode {
        area.max.y -= cards::FOOT - 10.0;
    }
    let share = if lyrics_mode { 0.38 } else { 0.46 };
    let size = (area.height() - 30.0)
        .min(area.width() * share)
        .clamp(180.0, 600.0);
    let slot = Rect::from_min_size(
        pos2(area.left(), area.center().y - size / 2.0),
        Vec2::splat(size),
    );
    let ctx = ui.ctx().clone();
    // The record steps back a little while paused, and a new one arrives
    // with a short rise.
    let playing = matches!(snap.state, PlayState::Playing | PlayState::Loading);
    let presence = widgets::anim(&ctx, egui::Id::new("np-playing"), playing, 0.45);
    let enter = widgets::since(&ctx, app.track_since, 0.5);
    let scale = (0.93 + 0.07 * presence) * (0.97 + 0.03 * enter);
    let cover = Rect::from_center_size(
        slot.center() + vec2(0.0, 10.0 * (1.0 - enter)),
        slot.size() * scale,
    );
    let tex = app
        .covers
        .get(&track.source, track.cover.as_deref(), true)
        .or_else(|| app.covers.get(&track.source, track.cover.as_deref(), false));
    widgets::shadow(ui.painter(), cover, 12.0, (110.0 + 90.0 * presence) as u8);
    {
        let mut ui = ui.new_child(UiBuilder::new().max_rect(cover));
        ui.multiply_opacity(0.4 + 0.6 * enter);
        widgets::cover(&ui, cover, tex, &track.album, 12.0);
    }
    ui.interact(slot, ui.id().with("np-cover"), Sense::click())
        .context_menu(|ui| playing_menu(ui, app, &track, actions));

    // Lyrics and details, top right.
    let tools = Rect::from_min_size(
        pos2(area.right() - 320.0, area.top() - 6.0),
        vec2(320.0, 38.0),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(tools)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            if widgets::icon_button(ui, Icon::Info, 34.0, DIM, "Details").clicked() {
                actions.push(Action::Details(track.clone()));
            }
            if widgets::toggle_icon(ui, Icon::Lyrics, 34.0, lyrics_mode, accent, "Lyrics (L)")
                .clicked()
            {
                actions.push(Action::ToggleLyrics);
            }
            if widgets::icon_button(ui, Icon::Radio, 34.0, DIM, "Auto DJ: more like this").clicked()
            {
                actions.push(Action::StartDj(Seed::Track(Box::new(track.clone()))));
            }
            let playlists = app.editable_playlists(&track.source);
            actions.extend(playlist_button(ui, 34.0, &playlists, &|| {
                Pick::Tracks(vec![track.clone()])
            }));
            track_heart(ui, app, &track, 34.0, actions);
            if !lyrics_mode {
                ui.add_space(10.0);
                sleep_button(ui, snap.sleep, accent, actions);
                if widgets::toggle_icon(ui, Icon::Queue, 34.0, app.queue_open, accent, "Queue")
                    .clicked()
                {
                    actions.push(Action::ToggleQueue);
                }
            }
        },
    );

    let x = slot.right() + 52.0;
    // Lyrics start at the top, next to the buttons; the regular column is
    // centred and passes below them.
    let right = if lyrics_mode {
        area.right() - 90.0
    } else {
        area.right()
    };
    let info = Rect::from_min_max(pos2(x, area.top()), pos2(right, area.bottom()));
    if lyrics_mode {
        lyrics_column(app, ui, info, &track, actions);
        return;
    }
    ui.scope_builder(UiBuilder::new().max_rect(info), |ui| {
        let width = ui.available_width().min(640.0);
        ui.set_max_width(width);
        let column_h = 350.0 + 26.0 * 6.0;
        ui.add_space(((info.height() - column_h) / 2.0).max(0.0));
        let label = match snap.state {
            PlayState::Paused => "Paused",
            PlayState::Loading => "Loading",
            _ => "Now playing",
        };
        widgets::caps(ui, label, theme::mix(accent, TEXT, 0.3));
        ui.add_space(10.0);
        let galley = ui.painter().layout_job(theme::block_job(
            &track.title,
            theme::serif(50.0),
            TEXT,
            width,
            2,
        ));
        let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
        ui.painter().galley(rect.min, galley, TEXT);
        ui.add_space(6.0);
        let artist = ui.add(
            egui::Label::new(
                egui::RichText::new(&track.artist)
                    .font(theme::medium(19.0))
                    .color(theme::mix(accent, TEXT, 0.45)),
            )
            .truncate()
            .sense(Sense::click()),
        );
        if artist.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if artist.clicked() {
            actions.push(Action::Navigate(View::Artist(track.artist.clone())));
        }
        let mut meta = track.album.clone();
        if track.year > 0 {
            meta.push_str(&format!("  ·  {}", track.year));
        }
        let album_label = ui.add(
            egui::Label::new(egui::RichText::new(meta).font(theme::sans(14.0)).color(DIM))
                .truncate()
                .sense(Sense::click()),
        );
        if let Some(stream) = &snap.stream {
            let line = stream.line();
            if !line.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(line)
                            .font(theme::mono(11.5))
                            .color(FAINT),
                    )
                    .truncate(),
                );
            }
        }
        if album_label.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if album_label.clicked() {
            actions.push(Action::GoToAlbum(track.clone()));
        }
        ui.add_space(24.0);

        let (bar_rect, _) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
        let bar_rect = bar_rect.shrink2(vec2(37.0, 0.0));
        seek_bar(app, ui, bar_rect, 5.0, actions);
        ui.add_space(18.0);

        let (row, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
        transport(app, ui, row.center(), 1.45, actions);
        ui.add_space(10.0);
        let (row, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
        let row = Rect::from_center_size(row.center(), vec2(190.0, 32.0));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(row)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| volume(app, ui, 140.0, actions),
        );
        ui.add_space(26.0);

        let index = snap.index.unwrap_or(0);
        let ctx = ui.ctx().clone();
        // As many as fit below the controls, at most five.
        let fit = ((ui.available_height() - 40.0) / 34.0)
            .floor()
            .clamp(0.0, 5.0) as usize;
        let upcoming: Vec<(usize, Track)> = snap
            .queue
            .iter()
            .cloned()
            .enumerate()
            .skip(index + 1)
            .take(fit)
            .collect();
        if !upcoming.is_empty() {
            widgets::caps(ui, "Up next", FAINT);
            ui.add_space(6.0);
            // The list moves up when the queue advances.
            let shift = widgets::since(&ctx, app.track_since, 0.45);
            for (n, (i, t)) in upcoming.into_iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                let hover =
                    widgets::anim(&ctx, response.id.with("hover"), response.hovered(), 0.14);
                if hover > 0.0 {
                    ui.painter().rect_filled(
                        rect.expand2(vec2(6.0, 1.0)),
                        CornerRadius::same(6),
                        theme::white(9).gamma_multiply(hover),
                    );
                }
                let mut painter = ui.painter().clone();
                let delay = (shift * 1.6 - n as f32 * 0.15).clamp(0.0, 1.0);
                painter.multiply_opacity(delay);
                let rect = rect.translate(vec2(0.0, 8.0 * (1.0 - delay)));
                let painter = &painter;
                let line = painter.layout_job(theme::line_job(
                    &t.title,
                    theme::sans(13.5),
                    TEXT,
                    width * 0.6,
                ));
                let line_w = line.size().x;
                painter.galley(
                    pos2(rect.left(), rect.center().y - line.size().y / 2.0),
                    line,
                    TEXT,
                );
                let artist = painter.layout_job(theme::line_job(
                    &t.artist,
                    theme::sans(13.0),
                    FAINT,
                    width - line_w - 70.0,
                ));
                painter.galley(
                    pos2(
                        rect.left() + line_w + 10.0,
                        rect.center().y - artist.size().y / 2.0,
                    ),
                    artist,
                    FAINT,
                );
                painter.text(
                    rect.right_center(),
                    Align2::RIGHT_CENTER,
                    format_time(t.duration),
                    theme::mono(11.5),
                    FAINT,
                );
                if response.clicked() {
                    actions.push(Action::Player(Command::Jump(i)));
                }
                let play = || Action::Player(Command::Jump(i));
                response.context_menu(|ui| {
                    track_menu(ui, app, &t, &play, &RowExtra::Queue(i), actions)
                });
            }
        }
    });
}

// --- Lyrics ------------------------------------------------------------------------------

fn lyrics_column(app: &mut App, ui: &mut Ui, info: Rect, track: &Track, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let position = app.snap.position;
    let load = app.current_lyrics().map(|l| match l {
        Load::Ready(Some(l)) => Ok(Some(l.clone())),
        Load::Ready(None) => Ok(None),
        Load::Failed(e) => Err(e.clone()),
        _ => Ok(Some(Arc::new(crate::model::Lyrics {
            lines: Vec::new(),
            synced: false,
        }))),
    });
    let loading = matches!(&load, Some(Ok(Some(l))) if l.lines.is_empty());
    ui.scope_builder(UiBuilder::new().max_rect(info), |ui| {
        let width = ui.available_width().min(640.0);
        ui.set_max_width(width);
        ui.add_space(8.0);
        let label = match &load {
            Some(Ok(Some(l))) if l.synced => "Lyrics",
            Some(Ok(Some(l))) if !l.lines.is_empty() => "Lyrics · not timed",
            _ => "Lyrics",
        };
        widgets::caps(ui, label, theme::mix(accent, TEXT, 0.3));
        ui.add_space(8.0);
        let title = ui.painter().layout_job(theme::line_job(
            &track.title,
            theme::serif(32.0),
            TEXT,
            width,
        ));
        let (rect, _) = ui.allocate_exact_size(title.size(), Sense::hover());
        ui.painter().galley(rect.min, title, TEXT);
        ui.label(
            egui::RichText::new(&track.artist)
                .font(theme::medium(15.0))
                .color(theme::mix(accent, TEXT, 0.45)),
        );
        ui.add_space(18.0);
        let area = Rect::from_min_max(
            ui.cursor().min,
            pos2(ui.cursor().min.x + width, info.bottom()),
        );
        match load {
            None => {}
            Some(Err(e)) => {
                ui.label(
                    egui::RichText::new(format!("Could not load lyrics: {e}")).color(theme::DANGER),
                );
            }
            Some(Ok(None)) => {
                ui.add_space(20.0);
                ui.label(
                    egui::RichText::new("No lyrics for this track")
                        .font(theme::serif(24.0))
                        .color(DIM),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Canora reads .lrc files next to the music, lyrics in the tags, \
                         and lyrics the server provides.",
                    )
                    .font(theme::sans(13.0))
                    .color(FAINT),
                );
            }
            Some(Ok(Some(_))) if loading => {
                ui.spinner();
            }
            Some(Ok(Some(lyrics))) if lyrics.synced => {
                synced_lyrics(ui, area, &lyrics, position, accent, actions);
            }
            Some(Ok(Some(lyrics))) => {
                egui::ScrollArea::vertical()
                    .id_salt(("plain-lyrics", &track.id))
                    .max_height(area.height())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for line in &lyrics.lines {
                            if line.text.is_empty() {
                                ui.add_space(12.0);
                            } else {
                                ui.label(
                                    egui::RichText::new(&line.text)
                                        .font(theme::medium(18.0))
                                        .color(theme::mix(DIM, TEXT, 0.6)),
                                );
                            }
                        }
                        ui.add_space(40.0);
                    });
            }
        }
    });
}

/// Timed lyrics: the sung line stays at the same height, lit; the others
/// glide past and fade towards the edges. A click on a line seeks there.
fn synced_lyrics(
    ui: &mut Ui,
    area: Rect,
    lyrics: &crate::model::Lyrics,
    position: f64,
    accent: Color32,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let id = egui::Id::new("synced-lyrics");
    let font = theme::medium(24.0);
    let gap = 16.0;
    let painter = ui.painter().with_clip_rect(area);
    // Lines a bit early read better than lines late.
    let current = lyrics.current(position + 0.2);
    let galleys: Vec<_> = lyrics
        .lines
        .iter()
        .map(|l| {
            let text = if l.text.is_empty() {
                "♪"
            } else {
                l.text.as_str()
            };
            painter.layout_job(theme::block_job(
                text,
                font.clone(),
                Color32::PLACEHOLDER,
                area.width(),
                4,
            ))
        })
        .collect();
    let mut tops = Vec::with_capacity(galleys.len());
    let mut y = 0.0;
    for g in &galleys {
        tops.push(y);
        y += g.size().y + gap;
    }
    let anchor = area.height() * 0.36;
    let focus = current.unwrap_or(0);
    let target = tops.get(focus).copied().unwrap_or(0.0)
        + galleys.get(focus).map_or(0.0, |g| g.size().y / 2.0)
        - anchor;
    let offset = widgets::follow(&ctx, id.with("offset"), target, 7.0);
    let response = ui.allocate_rect(area, Sense::click());
    let pointer = response.hover_pos();
    for (i, galley) in galleys.into_iter().enumerate() {
        let top = area.top() + tops[i] - offset;
        let h = galley.size().y;
        if top + h < area.top() || top > area.bottom() {
            continue;
        }
        let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), h));
        let lit = widgets::anim(&ctx, id.with(("line", i)), Some(i) == current, 0.35);
        let hovered = pointer.is_some_and(|p| rect.expand2(vec2(0.0, gap / 2.0)).contains(p));
        // Fade out towards both edges of the area.
        let edge = ((top - area.top()) / 70.0)
            .min((area.bottom() - top - h) / 90.0)
            .clamp(0.0, 1.0);
        let past = current.is_some_and(|c| i < c);
        let rest = if past { 0.28 } else { 0.4 };
        let strength = (rest + (1.0 - rest) * lit).max(if hovered { 0.7 } else { 0.0 });
        let color = theme::mix(TEXT, theme::mix(accent, TEXT, 0.75), lit * 0.35)
            .gamma_multiply(strength * edge);
        painter.galley(rect.min + vec2(6.0 * lit, 0.0), galley, color);
        if hovered && response.clicked() {
            actions.push(Action::Player(Command::Seek(lyrics.lines[i].time)));
        }
    }
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

// --- Details -----------------------------------------------------------------------------

/// Everything known about a track, in a small window.
pub fn details_window(app: &mut App, ctx: &egui::Context) {
    let Some(track) = app.details.clone() else {
        return;
    };
    let mut open = true;
    let source_name = app
        .sources
        .iter()
        .find(|s| s.id == track.source)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let playing_this = app
        .snap
        .current()
        .is_some_and(|c| c.id == track.id && c.source == track.source);
    let stream = if playing_this {
        app.snap.stream.clone()
    } else {
        None
    };
    egui::Window::new("Details")
        .id(egui::Id::new("track-details"))
        .title_bar(false)
        .frame(
            egui::Frame::window(&ctx.global_style())
                .inner_margin(egui::Margin::symmetric(24, 20))
                .corner_radius(14),
        )
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -30.0))
        .default_width(460.0)
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&track.title)
                            .font(theme::serif(28.0))
                            .color(TEXT),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, 30.0, DIM, "Close").clicked() {
                        open = false;
                    }
                });
            });
            ui.label(
                egui::RichText::new(format!("{} · {}", track.artist, track.album))
                    .font(theme::sans(13.0))
                    .color(DIM),
            );
            ui.add_space(12.0);
            let mut rows: Vec<(&str, String)> = Vec::new();
            if track.track_no > 0 {
                let mut n = track.track_no.to_string();
                if track.disc_no > 1 {
                    n = format!("{n} (disc {})", track.disc_no);
                }
                rows.push(("Track", n));
            }
            if track.year > 0 {
                rows.push(("Year", track.year.to_string()));
            }
            if let Some(g) = &track.genre {
                rows.push(("Genre", g.clone()));
            }
            if track.duration > 0.0 {
                rows.push(("Length", format_time(track.duration)));
            }
            let file = track.quality();
            if !file.is_empty() {
                rows.push(("File", file));
            }
            if track.channels > 0 {
                let ch = match track.channels {
                    1 => "mono".to_string(),
                    2 => "stereo".to_string(),
                    n => format!("{n} channels"),
                };
                rows.push(("Channels", ch));
            }
            if let Some(stream) = &stream {
                let line = stream.line();
                if Some(&line) != rows.iter().find(|r| r.0 == "File").map(|r| &r.1) {
                    rows.push(("Playing as", line));
                }
            }
            rows.push(("Source", source_name.clone()));
            egui::Grid::new("details-grid")
                .num_columns(2)
                .spacing(vec2(18.0, 8.0))
                .show(ui, |ui| {
                    for (label, value) in rows {
                        ui.label(
                            egui::RichText::new(label)
                                .font(theme::sans(12.5))
                                .color(FAINT),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(value)
                                    .font(theme::sans(13.5))
                                    .color(TEXT),
                            )
                            .wrap(),
                        );
                        ui.end_row();
                    }
                    if let Some(mbid) = &track.mbid {
                        ui.label(
                            egui::RichText::new("MusicBrainz")
                                .font(theme::sans(12.5))
                                .color(FAINT),
                        );
                        let link = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(mbid)
                                        .font(theme::mono(12.0))
                                        .color(theme::mix(app.accent, TEXT, 0.35)),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text("Open on musicbrainz.org");
                        if link.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if link.clicked() && crate::library::is_mbid(mbid) {
                            open_external(&format!("https://musicbrainz.org/recording/{mbid}"));
                        }
                        ui.end_row();
                    }
                    if track.source == crate::model::LOCAL_SOURCE {
                        ui.label(
                            egui::RichText::new("Path")
                                .font(theme::sans(12.5))
                                .color(FAINT),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&track.id)
                                    .font(theme::mono(11.5))
                                    .color(DIM),
                            )
                            .wrap(),
                        );
                        ui.end_row();
                    }
                });
            if track.source == crate::model::LOCAL_SOURCE {
                ui.add_space(12.0);
                let folder = std::path::Path::new(&track.id)
                    .parent()
                    .map(|p| p.to_path_buf());
                if let Some(folder) = folder
                    && widgets::pill(
                        ui,
                        "Open folder",
                        Some(Icon::Folder),
                        PillStyle::Ghost,
                        app.accent,
                    )
                    .clicked()
                {
                    open_external(&folder.to_string_lossy());
                }
            }
        });
    if !open {
        app.details = None;
    }
}

/// Hand a web address or folder to the desktop.
fn open_external(target: &str) {
    let child = std::process::Command::new("xdg-open")
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        // Reaped in the background so no zombie is left behind.
        std::thread::spawn(move || child.wait());
    }
}

// --- Queue ------------------------------------------------------------------------------

fn queue_panel(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let snap = app.snap.clone();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Queue")
                .font(theme::serif(28.0))
                .color(TEXT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, 30.0, DIM, "Close").clicked() {
                actions.push(Action::ToggleQueue);
            }
            if !snap.queue.is_empty() && widgets::chip(ui, "Clear", false, accent).clicked() {
                actions.push(Action::Player(Command::Clear));
            }
            if !snap.queue.is_empty()
                && widgets::chip(ui, "Save", false, accent)
                    .on_hover_text("Save the queue as a playlist")
                    .clicked()
            {
                actions.push(Action::AddToPlaylist(None, Pick::Queue));
            }
        });
    });
    if let Some(dj) = &app.dj {
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(accent.gamma_multiply(0.14))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    icons::paint(ui.painter(), rect, Icon::Radio, accent);
                    ui.label(
                        egui::RichText::new(format!("Auto DJ · {}", dj.seed.label()))
                            .font(theme::medium(12.5))
                            .color(TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::chip(ui, "Stop", false, accent).clicked() {
                            actions.push(Action::StopDj);
                        }
                    });
                });
            });
    }
    let total: f64 = snap.queue.iter().map(|t| t.duration).sum();
    ui.label(
        egui::RichText::new(format!(
            "{} {} · {}",
            snap.queue.len(),
            plural(snap.queue.len(), "track"),
            format_length(total)
        ))
        .font(theme::sans(12.5))
        .color(DIM),
    );
    ui.add_space(12.0);
    if snap.queue.is_empty() {
        ui.add_space(30.0);
        ui.label(egui::RichText::new("The queue is empty.").color(DIM));
        return;
    }
    let row_h = 52.0;
    let mut list_top = None;
    let mut clip = ui.available_rect_before_wrap();
    clip.max.y -= cards::FOOT - 20.0;
    egui::ScrollArea::vertical()
        .id_salt("queue")
        .auto_shrink([false, false])
        .show_rows(ui, row_h, snap.queue.len() + cards::TAIL, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range.start..range.end.min(snap.queue.len()) {
                let track = &snap.queue[i];
                let width = ui.available_width() - 6.0;
                let (rect, response) =
                    ui.allocate_exact_size(vec2(width, row_h), Sense::click_and_drag());
                list_top.get_or_insert(rect.top() - i as f32 * row_h);
                if response.drag_started_by(egui::PointerButton::Primary) {
                    app.queue_drag = Some(i);
                }
                let dragged = app.queue_drag == Some(i);
                let current = snap.index == Some(i);
                let hover = widgets::anim(
                    ui.ctx(),
                    response.id.with("hover"),
                    response.hovered(),
                    0.14,
                );
                let painter = ui.painter();
                if current {
                    painter.rect_filled(rect, CornerRadius::same(8), accent.gamma_multiply(0.12));
                }
                if hover > 0.0 {
                    painter.rect_filled(
                        rect,
                        CornerRadius::same(8),
                        theme::white(9).gamma_multiply(hover),
                    );
                }
                let cover = Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.center().y - 19.0),
                    Vec2::splat(38.0),
                );
                let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
                widgets::cover(ui, cover, tex, &track.album, 5.0);
                let grip = if dragged { 1.0 } else { hover };
                if grip > 0.0 && snap.queue.len() > 1 {
                    ui.painter().rect_filled(
                        cover,
                        CornerRadius::same(5),
                        theme::black(130).gamma_multiply(grip),
                    );
                    icons::paint(
                        ui.painter(),
                        cover.shrink(10.0),
                        Icon::Grip,
                        TEXT.gamma_multiply(grip),
                    );
                }
                let past = snap.index.is_some_and(|c| i < c);
                let x = cover.right() + 12.0;
                let text_w = rect.right() - x - 40.0;
                let color = if current {
                    theme::mix(accent, TEXT, 0.25)
                } else if past {
                    DIM
                } else {
                    TEXT
                };
                let painter = ui.painter();
                let title = painter.layout_job(theme::line_job(
                    &track.title,
                    theme::medium(13.5),
                    color,
                    text_w,
                ));
                let artist = painter.layout_job(theme::line_job(
                    &track.artist,
                    theme::sans(12.0),
                    FAINT,
                    text_w,
                ));
                let top = rect.center().y - (title.size().y + artist.size().y + 2.0) / 2.0;
                let artist_y = top + title.size().y + 2.0;
                painter.galley(pos2(x, top), title, color);
                painter.galley(pos2(x, artist_y), artist, FAINT);
                let remove = Rect::from_center_size(
                    pos2(rect.right() - 18.0, rect.center().y),
                    Vec2::splat(26.0),
                );
                let remove_response =
                    ui.interact(remove, response.id.with("remove"), Sense::click());
                if response.hovered() || remove_response.hovered() {
                    if remove_response.hovered() {
                        ui.painter()
                            .circle_filled(remove.center(), 13.0, theme::hover());
                    }
                    icons::paint(ui.painter(), remove.shrink(7.0), Icon::Close, DIM);
                } else if current {
                    widgets::playing_bars(
                        ui,
                        remove.shrink(7.0),
                        accent,
                        snap.state == PlayState::Playing,
                    );
                }
                if remove_response.clicked() {
                    actions.push(Action::Player(Command::Remove(i)));
                } else if response.clicked() {
                    actions.push(Action::Player(Command::Jump(i)));
                }
                let play = || Action::Player(Command::Jump(i));
                response.context_menu(|ui| {
                    track_menu(ui, app, track, &play, &RowExtra::Queue(i), actions)
                });
            }
            if app.queue_drag.is_some() {
                scroll_at_edges(ui, clip);
            }
        });
    if let Some(from) = app.queue_drag
        && let Some(to) = drop_line(ui, list_top, row_h, snap.queue.len(), clip, accent)
    {
        app.queue_drag = None;
        if to != from && to != from + 1 {
            actions.push(Action::Player(Command::Move { from, to }));
        }
    }
}

/// Scrolls a list while something is dragged along its upper or lower edge.
pub(super) fn scroll_at_edges(ui: &mut Ui, clip: Rect) {
    const EDGE: f32 = 44.0;
    let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let speed = if pos.y < clip.top() + EDGE {
        (clip.top() + EDGE - pos.y).min(EDGE)
    } else if pos.y > clip.bottom() - EDGE {
        -(pos.y - clip.bottom() + EDGE).min(EDGE)
    } else {
        return;
    };
    let time = ui.input(|i| i.stable_dt).min(0.05);
    ui.scroll_with_delta_animation(
        vec2(0.0, speed * 14.0 * time),
        egui::style::ScrollAnimation::none(),
    );
    ui.ctx().request_repaint();
}

/// While a row is dragged, a line shows where it will land. Returns the row
/// it goes before once it is let go.
pub(super) fn drop_line(
    ui: &Ui,
    list_top: Option<f32>,
    row: f32,
    rows: usize,
    clip: Rect,
    accent: Color32,
) -> Option<usize> {
    let (pos, released) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.any_released()));
    let (Some(top), Some(pos)) = (list_top, pos) else {
        return None;
    };
    let to = (((pos.y - top) / row).round().max(0.0) as usize).min(rows);
    let y = (top + to as f32 * row).clamp(clip.top(), clip.bottom());
    ui.painter().rect_filled(
        Rect::from_min_max(
            pos2(clip.left(), y - 1.0),
            pos2(clip.right() - 8.0, y + 1.0),
        ),
        CornerRadius::same(1),
        accent,
    );
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    released.then_some(to)
}
