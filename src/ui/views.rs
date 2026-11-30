//! Drawing: the room, the sidebar, the player bar and the pages.

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Ui, UiBuilder, Vec2, pos2, vec2,
};

use super::icons::{self, Icon};
use super::theme::{self, DIM, FAINT, TEXT};
use super::widgets::{self, PillStyle};
use super::{Action, App, Intent, Load, Sort, SourceKind, View, plural};
use crate::config::Repeat;
use crate::covers::Covers;
use crate::model::{Album, Artist, Track, format_length, format_time};
use crate::player::{Command, PlayState};

const SIDEBAR: f32 = 238.0;
const BAR: f32 = 94.0;
const QUEUE: f32 = 340.0;

pub fn frame(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    backdrop(app, ui);

    egui::Panel::bottom("player")
        .exact_size(BAR)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(theme::black(120)))
        .show(ui, |ui| player_bar(app, ui, actions));

    egui::Panel::left("sidebar")
        .exact_size(SIDEBAR)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(theme::black(64))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 14,
                    top: 22,
                    bottom: 14,
                }),
        )
        .show(ui, |ui| sidebar(app, ui, actions));

    if app.queue_open {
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
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| queue_panel(app, ui, actions));
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 40,
            right: 30,
            top: 26,
            bottom: 0,
        }))
        .show(ui, |ui| match app.view.clone() {
            View::Albums => albums_page(app, ui, actions),
            View::Artists => artists_page(app, ui, actions),
            View::Artist(name) => artist_page(app, ui, &name, actions),
            View::Album(album) => album_page(app, ui, &album, actions),
            View::Search => search_page(app, ui, actions),
            View::NowPlaying => now_playing(app, ui, actions),
            View::Settings => super::settings::page(app, ui, actions),
        });
}

/// The record's colours fill the room: a blurred cover behind everything,
/// darkened towards the bottom so text stays legible.
fn backdrop(app: &mut App, ui: &Ui) {
    let ctx = ui.ctx();
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(screen, 0.0, theme::BASE);
    let track = app.snap.current().cloned();
    if let Some(track) = track
        && let Some(ambience) = app.covers.ambience(&track.source, track.cover.as_deref())
    {
        let aspect = screen.width() / screen.height().max(1.0);
        let uv = if aspect > 1.0 {
            let h = 1.0 / aspect;
            Rect::from_min_max(pos2(0.0, 0.5 - h / 2.0), pos2(1.0, 0.5 + h / 2.0))
        } else {
            let w = aspect;
            Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
        };
        let strength = if app.view == View::NowPlaying {
            150
        } else {
            92
        };
        painter.image(
            ambience.backdrop.id(),
            screen,
            uv,
            Color32::from_gray(strength),
        );
        widgets::vertical_gradient(
            &painter,
            screen,
            theme::black(40),
            theme::mix(theme::BASE, Color32::TRANSPARENT, 0.12),
        );
    }
}

// --- Sidebar -----------------------------------------------------------------

fn sidebar(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    // Wordmark.
    ui.horizontal(|ui| {
        ui.add_space(6.0);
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
        .inner_margin(egui::Margin::symmetric(10, 4));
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

    widgets::caps(ui, "Library", FAINT);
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
        Icon::Albums,
        "Albums",
        album_count.as_deref(),
        albums_on,
        accent,
        None,
    )
    .clicked()
    {
        actions.push(Action::Navigate(View::Albums));
    }
    let artists_on = matches!(app.view, View::Artists | View::Artist(_));
    if widgets::nav_item(
        ui,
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

    widgets::caps(ui, "Sources", FAINT);
    ui.add_space(4.0);
    let bottom_reserve = 46.0;
    let height = (ui.available_height() - bottom_reserve).max(40.0);
    egui::ScrollArea::vertical()
        .id_salt("sources")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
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
                let response =
                    widgets::nav_item(ui, icon, &source.name, None, i == app.source, accent, dot);
                let response = match &source.albums {
                    Load::Failed(e) => response.on_hover_text(e.as_str()),
                    _ => response,
                };
                if response.clicked() {
                    actions.push(Action::SelectSource(i));
                }
            }
        });

    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        let update = app.updater.available().is_some();
        let dot = update.then_some(accent);
        if widgets::nav_item(
            ui,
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

// --- Player bar --------------------------------------------------------------

fn player_bar(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let full = ui.max_rect();
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_min_size(full.min, vec2(full.width(), 1.0)),
        0.0,
        theme::white(14),
    );
    let accent = app.accent;
    let snap = app.snap.clone();
    let track = snap.current().cloned();

    // Left: what is playing.
    let left = Rect::from_min_max(
        full.min + vec2(20.0, 0.0),
        pos2(full.left() + 330.0, full.bottom()),
    );
    if let Some(track) = &track {
        let cover_rect =
            Rect::from_min_size(pos2(left.left(), left.center().y - 30.0), Vec2::splat(60.0));
        let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
        widgets::cover(ui, cover_rect, tex, &track.album, 6.0);
        let click = ui.interact(cover_rect, ui.id().with("bar-cover"), Sense::click());
        if click.on_hover_text("Now playing").clicked() {
            actions.push(Action::Navigate(View::NowPlaying));
        }
        let x = cover_rect.right() + 14.0;
        let width = left.right() - x - 8.0;
        let painter = ui.painter();
        let title = painter.layout_job(theme::line_job(
            &track.title,
            theme::medium(14.5),
            TEXT,
            width,
        ));
        let artist = painter.layout_job(theme::line_job(
            &track.artist,
            theme::sans(12.5),
            DIM,
            width,
        ));
        let top = left.center().y - (title.size().y + artist.size().y + 3.0) / 2.0;
        let artist_pos = pos2(x, top + title.size().y + 3.0);
        let artist_rect = Rect::from_min_size(artist_pos, artist.size());
        painter.galley(pos2(x, top), title, TEXT);
        painter.galley(artist_pos, artist, DIM);
        let artist_click = ui.interact(artist_rect, ui.id().with("bar-artist"), Sense::click());
        if artist_click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if artist_click.clicked() {
            actions.push(Action::Navigate(View::Artist(track.artist.clone())));
        }
    } else {
        ui.painter().text(
            pos2(left.left(), left.center().y),
            Align2::LEFT_CENTER,
            "Nothing playing",
            theme::sans(13.5),
            FAINT,
        );
    }

    // Centre: transport and position.
    let centre_w = (full.width() - 330.0 - 300.0).clamp(260.0, 640.0);
    let centre = Rect::from_center_size(
        pos2(full.center().x + 15.0, full.center().y),
        vec2(centre_w, full.height()),
    );
    let controls = Rect::from_center_size(
        pos2(centre.center().x, full.top() + 32.0),
        vec2(250.0, 42.0),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if widgets::toggle_icon(ui, Icon::Shuffle, 32.0, snap.shuffle, accent, "Shuffle")
                .clicked()
            {
                actions.push(Action::Player(Command::Shuffle(!snap.shuffle)));
            }
            if widgets::icon_button(ui, Icon::Previous, 36.0, TEXT, "Previous").clicked() {
                actions.push(Action::Player(Command::Previous));
            }
            let playing = matches!(snap.state, PlayState::Playing | PlayState::Loading);
            if widgets::play_button(ui, playing, 42.0, accent).clicked() {
                actions.push(Action::Player(Command::Toggle));
            }
            if widgets::icon_button(ui, Icon::Next, 36.0, TEXT, "Next").clicked() {
                actions.push(Action::Player(Command::Next));
            }
            let (icon, tip) = match snap.repeat {
                Repeat::One => (Icon::RepeatOne, "Repeat one"),
                Repeat::All => (Icon::Repeat, "Repeat all"),
                Repeat::Off => (Icon::Repeat, "Repeat"),
            };
            if widgets::toggle_icon(ui, icon, 32.0, snap.repeat != Repeat::Off, accent, tip)
                .clicked()
            {
                actions.push(Action::Player(Command::Repeat(snap.repeat.next())));
            }
        },
    );

    let seek_y = full.top() + 70.0;
    let time_w = 50.0;
    let bar_rect = Rect::from_min_max(
        pos2(centre.left() + time_w, seek_y - 9.0),
        pos2(centre.right() - time_w, seek_y + 9.0),
    );
    seek_bar(app, ui, bar_rect, 4.0, actions);

    // Right: queue and volume.
    let right = Rect::from_min_max(
        pos2(full.right() - 290.0, full.top()),
        pos2(full.right() - 22.0, full.bottom()),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(right)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (response, value) = widgets::bar(ui, 104.0, snap.volume, accent, 4.0);
            if let Some(v) = value {
                actions.push(Action::Player(Command::Volume(v)));
            }
            if response.hovered() {
                let delta = ui.input(|i| i.smooth_scroll_delta.y);
                if delta.abs() > 0.0 {
                    actions.push(Action::Player(Command::Volume(
                        (snap.volume + delta / 600.0).clamp(0.0, 1.0),
                    )));
                }
            }
            let muted = snap.volume <= 0.001;
            let icon = if muted { Icon::Muted } else { Icon::Volume };
            if widgets::icon_button(ui, icon, 32.0, DIM, if muted { "Unmute" } else { "Mute" })
                .clicked()
            {
                actions.push(Action::Player(Command::Volume(if muted {
                    0.6
                } else {
                    0.0
                })));
            }
            ui.add_space(6.0);
            if widgets::toggle_icon(ui, Icon::Queue, 32.0, app.queue_open, accent, "Queue")
                .clicked()
            {
                actions.push(Action::ToggleQueue);
            }
        },
    );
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
fn header(
    app: &App,
    ui: &mut Ui,
    title: &str,
    detail: &str,
    actions: &mut Vec<Action>,
    extra: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        if app.can_go_back() && !matches!(app.view, View::Albums | View::Artists) {
            if widgets::icon_button(ui, Icon::Back, 34.0, DIM, "Back").clicked() {
                actions.push(Action::Back);
            }
            ui.add_space(4.0);
        }
        ui.vertical(|ui| {
            let width = ui.available_width() - 260.0;
            let galley = ui.painter().layout_job(theme::line_job(
                title,
                theme::serif(40.0),
                TEXT,
                width.max(200.0),
            ));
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
    ui.add_space(18.0);
}

fn empty(ui: &mut Ui, title: &str, detail: &str) -> egui::Response {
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
        // The sources already deliver this order.
        Sort::Artist => albums.clone(),
        Sort::Title => {
            let mut v = albums.as_ref().clone();
            v.sort_by_cached_key(|a| crate::model::sort_key(&a.title));
            Arc::new(v)
        }
        Sort::Year => {
            let mut v = albums.as_ref().clone();
            v.sort_by(|a, b| b.year.cmp(&a.year).then_with(|| a.title.cmp(&b.title)));
            Arc::new(v)
        }
    }
}

fn source_status(app: &App, ui: &mut Ui, actions: &mut Vec<Action>) -> bool {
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
                    PillStyle::Outline,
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
    let accent = app.accent;
    header(app, ui, "Albums", &detail, actions, |ui| {
        for (s, label) in [
            (Sort::Year, "Year"),
            (Sort::Title, "Title"),
            (Sort::Artist, "Artist"),
        ] {
            if widgets::chip(ui, label, sort == s, accent).clicked() {
                sort = s;
            }
        }
    });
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
        return;
    }
    // Sorting thousands of albums every frame would be wasted work.
    let key = (app.source, app.sort, Arc::as_ptr(&albums) as usize);
    let albums = match &app.sorted {
        Some((k, list)) if *k == key => list.clone(),
        _ => {
            let list = sorted(&albums, app.sort);
            app.sorted = Some((key, list.clone()));
            list
        }
    };
    album_grid(ui, &mut app.covers, accent, &albums, "grid", actions);
}

fn album_grid(
    ui: &mut Ui,
    covers: &mut Covers,
    accent: Color32,
    albums: &[Album],
    salt: &str,
    actions: &mut Vec<Action>,
) {
    let width = ui.available_width() - 6.0;
    let gap = 26.0;
    let cols = ((width + gap) / (170.0 + gap)).floor().max(1.0) as usize;
    let card = ((width - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    let row_h = card + 56.0;
    let rows = albums.len().div_ceil(cols);
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows, |ui, range| {
            ui.spacing_mut().item_spacing.y = 18.0;
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let start = row * cols;
                    for album in &albums[start..(start + cols).min(albums.len())] {
                        if let Some(action) = album_card(ui, covers, accent, album, card) {
                            actions.push(action);
                        }
                    }
                });
            }
            ui.add_space(24.0);
        });
}

fn album_card(
    ui: &mut Ui,
    covers: &mut Covers,
    accent: Color32,
    album: &Album,
    size: f32,
) -> Option<Action> {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size + 56.0), Sense::click());
    let mut action = None;
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let cover_rect = Rect::from_min_size(rect.min, Vec2::splat(size));
    let hovered = response.hovered();
    let tex = covers.get(&album.source, album.cover.as_deref(), false);
    if hovered {
        widgets::shadow(ui.painter(), cover_rect, 8.0, 150);
    }
    widgets::cover(ui, cover_rect, tex, &album.title, 8.0);
    let disc = Rect::from_center_size(
        cover_rect.right_bottom() - vec2(30.0, 30.0),
        Vec2::splat(42.0),
    );
    let play = ui.interact(disc, response.id.with("play"), Sense::click());
    if hovered || play.hovered() {
        ui.painter()
            .rect_filled(cover_rect, CornerRadius::same(8), theme::black(36));
        let fill = if play.hovered() {
            theme::mix(accent, Color32::WHITE, 0.12)
        } else {
            accent
        };
        widgets::shadow(ui.painter(), disc, 21.0, 120);
        ui.painter().circle_filled(disc.center(), 21.0, fill);
        icons::paint(
            ui.painter(),
            disc.shrink(13.0).translate(vec2(1.5, 0.0)),
            Icon::Play,
            theme::on(accent),
        );
    }
    if play.clicked() {
        action = Some(Action::PlayAlbum(album.clone(), Intent::Play));
    } else if response.clicked() {
        action = Some(Action::Navigate(View::Album(album.clone())));
    }
    let painter = ui.painter();
    let title = painter.layout_job(theme::line_job(
        &album.title,
        theme::medium(13.5),
        TEXT,
        size,
    ));
    let title_h = title.size().y;
    painter.galley(pos2(rect.left(), cover_rect.bottom() + 10.0), title, TEXT);
    let sub = if album.year > 0 {
        format!("{} · {}", album.artist, album.year)
    } else {
        album.artist.clone()
    };
    let artist = painter.layout_job(theme::line_job(&sub, theme::sans(12.5), DIM, size));
    painter.galley(
        pos2(rect.left(), cover_rect.bottom() + 12.0 + title_h),
        artist,
        DIM,
    );

    response.context_menu(|ui| {
        if let Some(a) = album_menu(ui, album) {
            action = Some(a);
        }
    });
    action
}

fn album_menu(ui: &mut Ui, album: &Album) -> Option<Action> {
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
    ui.separator();
    if ui.button("Go to artist").clicked() {
        action = Some(Action::Navigate(View::Artist(album.artist.clone())));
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
    egui::ScrollArea::vertical()
        .id_salt(("album", &album.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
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
                        if widgets::pill(
                            ui,
                            "Shuffle",
                            Some(Icon::Shuffle),
                            PillStyle::Outline,
                            accent,
                        )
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
                        if let Some(a) =
                            track_row(app, ui, track, &number, show_artist, false, &tracks, i)
                        {
                            actions.push(a);
                        }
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
            ui.add_space(30.0);
        });
}

/// One row of a track list. Clicking plays `list` from `index`.
#[allow(clippy::too_many_arguments)]
fn track_row(
    app: &mut App,
    ui: &mut Ui,
    track: &Track,
    number: &str,
    show_artist: bool,
    show_album: bool,
    list: &[Track],
    index: usize,
) -> Option<Action> {
    let accent = app.accent;
    let width = ui.available_width();
    let height = if show_artist || show_album {
        50.0
    } else {
        42.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let mut action = None;
    if response.clicked() {
        action = Some(Action::PlayTracks(list.to_vec(), index));
    }
    if ui.is_rect_visible(rect) {
        let current = app
            .snap
            .current()
            .is_some_and(|c| c.id == track.id && c.source == track.source);
        let painter = ui.painter();
        if response.hovered() {
            painter.rect_filled(rect, CornerRadius::same(8), theme::white(9));
        } else if current {
            painter.rect_filled(rect, CornerRadius::same(8), accent.gamma_multiply(0.08));
        }
        let mut x = rect.left() + 12.0;
        if show_album {
            let cover = Rect::from_min_size(pos2(x, rect.center().y - 17.0), Vec2::splat(34.0));
            let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
            widgets::cover(ui, cover, tex, &track.album, 4.0);
            x += 48.0;
        } else {
            let number_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(28.0, height));
            if current {
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(number_rect.center(), Vec2::splat(15.0)),
                    Icon::Bars,
                    accent,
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
        let right = rect.right() - 70.0;
        let text_w = (right - x - 12.0).max(40.0);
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
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                format_time(track.duration),
                theme::mono(12.0),
                FAINT,
            );
        }
    }
    response.context_menu(|ui| {
        ui.set_min_width(170.0);
        if ui.button("Play").clicked() {
            action = Some(Action::PlayTracks(list.to_vec(), index));
            ui.close();
        }
        if ui.button("Play next").clicked() {
            action = Some(Action::Queue(vec![track.clone()], Intent::Next));
            ui.close();
        }
        if ui.button("Add to queue").clicked() {
            action = Some(Action::Queue(vec![track.clone()], Intent::Append));
            ui.close();
        }
        ui.separator();
        if ui.button("Go to artist").clicked() {
            action = Some(Action::Navigate(View::Artist(track.artist.clone())));
            ui.close();
        }
    });
    action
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
    header(app, ui, "Artists", &detail, actions, |_| {});
    if !source_status(app, ui, actions) {
        return;
    }
    let artists = app.current_source().artists.clone();
    if artists.is_empty() {
        empty(ui, "No artists", "Artists appear once there are albums.");
        return;
    }
    let source = app.current_source().id.clone();
    artist_grid(ui, &mut app.covers, &source, &artists, actions);
}

fn artist_grid(
    ui: &mut Ui,
    covers: &mut Covers,
    source: &str,
    artists: &[Artist],
    actions: &mut Vec<Action>,
) {
    let width = ui.available_width() - 6.0;
    let gap = 26.0;
    let cols = ((width + gap) / (150.0 + gap)).floor().max(1.0) as usize;
    let card = ((width - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    let row_h = card + 50.0;
    let rows = artists.len().div_ceil(cols);
    egui::ScrollArea::vertical()
        .id_salt("artists")
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows, |ui, range| {
            ui.spacing_mut().item_spacing.y = 16.0;
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let start = row * cols;
                    for artist in &artists[start..(start + cols).min(artists.len())] {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(card, card + 50.0), Sense::click());
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let portrait = Rect::from_min_size(rect.min, Vec2::splat(card));
                        let tex = covers.get(source, artist.cover.as_deref(), false);
                        if response.hovered() {
                            widgets::shadow(ui.painter(), portrait, card / 2.0, 150);
                        }
                        widgets::cover(ui, portrait, tex, &artist.name, (card / 2.0).min(255.0));
                        if response.hovered() {
                            ui.painter().circle_stroke(
                                portrait.center(),
                                card / 2.0,
                                egui::Stroke::new(1.5, theme::white(60)),
                            );
                        }
                        let painter = ui.painter();
                        let name = painter.layout_job(theme::line_job(
                            &artist.name,
                            theme::medium(13.5),
                            TEXT,
                            card,
                        ));
                        let name_w = name.size().x;
                        painter.galley(
                            pos2(portrait.center().x - name_w / 2.0, portrait.bottom() + 10.0),
                            name,
                            TEXT,
                        );
                        painter.text(
                            pos2(portrait.center().x, portrait.bottom() + 38.0),
                            Align2::CENTER_CENTER,
                            format!(
                                "{} {}",
                                artist.album_count,
                                plural(artist.album_count, "album")
                            ),
                            theme::sans(12.0),
                            DIM,
                        );
                        if response.clicked() {
                            actions.push(Action::Navigate(View::Artist(artist.name.clone())));
                        }
                    }
                });
            }
            ui.add_space(24.0);
        });
}

fn artist_page(app: &mut App, ui: &mut Ui, name: &str, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let albums: Vec<Album> = app
        .current_source()
        .albums
        .ready()
        .map(|all| {
            all.iter()
                .filter(|a| a.artist.eq_ignore_ascii_case(name))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let detail = format!("{} {}", albums.len(), plural(albums.len(), "album"));
    let has = !albums.is_empty();
    let n = name.to_string();
    let mut wanted = None;
    header(app, ui, name, &detail, actions, |ui| {
        if has {
            if widgets::pill(
                ui,
                "Shuffle",
                Some(Icon::Shuffle),
                PillStyle::Outline,
                accent,
            )
            .clicked()
            {
                wanted = Some(Intent::Shuffle);
            }
            if widgets::pill(ui, "Play all", Some(Icon::Play), PillStyle::Primary, accent).clicked()
            {
                wanted = Some(Intent::Play);
            }
        }
    });
    if let Some(intent) = wanted {
        actions.push(Action::PlayArtist(n, intent));
    }
    if !source_status(app, ui, actions) {
        return;
    }
    if albums.is_empty() {
        empty(
            ui,
            "Nothing by this artist",
            "Albums in this source list someone else as their artist.",
        );
        return;
    }
    album_grid(ui, &mut app.covers, accent, &albums, "artist-grid", actions);
}

// --- Search ---------------------------------------------------------------------------

fn search_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let query = app.query.trim().to_lowercase();
    let source_name = app.current_source().name.clone();
    header(
        app,
        ui,
        "Search",
        &format!("in {source_name}"),
        actions,
        |_| {},
    );
    if query.is_empty() {
        empty(
            ui,
            "Find something to play",
            "Type a title, an artist or an album in the search field.",
        );
        return;
    }
    let accent = app.accent;
    let albums: Vec<Album> = app
        .current_source()
        .albums
        .ready()
        .map(|all| {
            all.iter()
                .filter(|a| a.matches(&query))
                .take(60)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let artists: Vec<Artist> = app
        .current_source()
        .artists
        .iter()
        .filter(|a| crate::model::contains_folded(&a.name, &query))
        .take(16)
        .cloned()
        .collect();
    egui::ScrollArea::vertical()
        .id_salt("search")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !artists.is_empty() {
                widgets::caps(ui, "Artists", FAINT);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for artist in &artists {
                        if widgets::chip(ui, &artist.name, false, accent).clicked() {
                            actions.push(Action::Navigate(View::Artist(artist.name.clone())));
                        }
                    }
                });
                ui.add_space(22.0);
            }
            if !albums.is_empty() {
                widgets::caps(ui, "Albums", FAINT);
                ui.add_space(8.0);
                let width = ui.available_width() - 6.0;
                let gap = 22.0;
                let cols = ((width + gap) / (150.0 + gap)).floor().max(1.0) as usize;
                let card = ((width - gap * (cols as f32 - 1.0)) / cols as f32).floor();
                for row in albums.chunks(cols).take(2) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for album in row {
                            if let Some(a) = album_card(ui, &mut app.covers, accent, album, card) {
                                actions.push(a);
                            }
                        }
                    });
                    ui.add_space(10.0);
                }
                ui.add_space(14.0);
            }
            widgets::caps(ui, "Tracks", FAINT);
            ui.add_space(6.0);
            match &app.search.tracks {
                Load::Ready(tracks) if tracks.is_empty() => {
                    ui.label(egui::RichText::new("No tracks match.").color(DIM));
                }
                Load::Ready(tracks) => {
                    let tracks = tracks.clone();
                    for (i, track) in tracks.iter().enumerate() {
                        if let Some(a) = track_row(app, ui, track, "", true, true, &tracks, i) {
                            actions.push(a);
                        }
                    }
                }
                Load::Failed(e) => {
                    ui.label(
                        egui::RichText::new(format!("Search failed: {e}")).color(theme::DANGER),
                    );
                }
                _ => {
                    ui.spinner();
                }
            }
            ui.add_space(30.0);
        });
}

// --- Now playing ---------------------------------------------------------------------

fn now_playing(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let snap = app.snap.clone();
    let Some(track) = snap.current().cloned() else {
        empty(ui, "Nothing playing", "Pick an album or a track to start.");
        return;
    };
    let area = ui.available_rect_before_wrap().shrink2(vec2(0.0, 10.0));
    let size = (area.height() - 30.0)
        .min(area.width() * 0.46)
        .clamp(180.0, 600.0);
    let cover = Rect::from_min_size(
        pos2(area.left(), area.center().y - size / 2.0),
        Vec2::splat(size),
    );
    let tex = app
        .covers
        .get(&track.source, track.cover.as_deref(), true)
        .or_else(|| app.covers.get(&track.source, track.cover.as_deref(), false));
    widgets::shadow(ui.painter(), cover, 12.0, 200);
    widgets::cover(ui, cover, tex, &track.album, 12.0);

    let x = cover.right() + 52.0;
    let info = Rect::from_min_max(pos2(x, area.top()), pos2(area.right(), area.bottom()));
    ui.scope_builder(UiBuilder::new().max_rect(info), |ui| {
        let width = ui.available_width().min(640.0);
        ui.set_max_width(width);
        let column_h = 300.0 + 26.0 * 6.0;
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
        if album_label.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if album_label.clicked()
            && let Some(album) = app
                .sources
                .iter()
                .find(|s| s.id == track.source)
                .and_then(|s| s.albums.ready())
                .and_then(|all| all.iter().find(|a| a.id == track.album_id).cloned())
        {
            actions.push(Action::Navigate(View::Album(album)));
        }
        ui.add_space(30.0);

        let (bar_rect, _) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
        let bar_rect = bar_rect.shrink2(vec2(50.0, 0.0));
        seek_bar(app, ui, bar_rect, 5.0, actions);
        ui.add_space(18.0);

        ui.horizontal(|ui| {
            ui.add_space((width - 320.0) / 2.0);
            ui.spacing_mut().item_spacing.x = 16.0;
            if widgets::toggle_icon(ui, Icon::Shuffle, 38.0, snap.shuffle, accent, "Shuffle")
                .clicked()
            {
                actions.push(Action::Player(Command::Shuffle(!snap.shuffle)));
            }
            if widgets::icon_button(ui, Icon::Previous, 44.0, TEXT, "Previous").clicked() {
                actions.push(Action::Player(Command::Previous));
            }
            let playing = matches!(snap.state, PlayState::Playing | PlayState::Loading);
            if widgets::play_button(ui, playing, 62.0, accent).clicked() {
                actions.push(Action::Player(Command::Toggle));
            }
            if widgets::icon_button(ui, Icon::Next, 44.0, TEXT, "Next").clicked() {
                actions.push(Action::Player(Command::Next));
            }
            let icon = if snap.repeat == Repeat::One {
                Icon::RepeatOne
            } else {
                Icon::Repeat
            };
            if widgets::toggle_icon(ui, icon, 38.0, snap.repeat != Repeat::Off, accent, "Repeat")
                .clicked()
            {
                actions.push(Action::Player(Command::Repeat(snap.repeat.next())));
            }
        });
        ui.add_space(34.0);

        let index = snap.index.unwrap_or(0);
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
            for (i, t) in upcoming {
                let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(
                        rect.expand2(vec2(6.0, 1.0)),
                        CornerRadius::same(6),
                        theme::white(9),
                    );
                }
                let painter = ui.painter();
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
            }
        }
    });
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
        });
    });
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
    egui::ScrollArea::vertical()
        .id_salt("queue")
        .auto_shrink([false, false])
        .show_rows(ui, row_h, snap.queue.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let track = &snap.queue[i];
                let width = ui.available_width() - 6.0;
                let (rect, response) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
                let current = snap.index == Some(i);
                let painter = ui.painter();
                if current {
                    painter.rect_filled(rect, CornerRadius::same(8), accent.gamma_multiply(0.12));
                } else if response.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(8), theme::white(9));
                }
                let cover = Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.center().y - 19.0),
                    Vec2::splat(38.0),
                );
                let tex = app.covers.get(&track.source, track.cover.as_deref(), false);
                widgets::cover(ui, cover, tex, &track.album, 5.0);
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
                    icons::paint(ui.painter(), remove.shrink(6.0), Icon::Bars, accent);
                }
                if remove_response.clicked() {
                    actions.push(Action::Player(Command::Remove(i)));
                } else if response.clicked() {
                    actions.push(Action::Player(Command::Jump(i)));
                }
            }
        });
}
