//! Pages built around lists: every song, a playlist, and the Auto DJ, plus
//! the small windows that ask for a playlist name or a confirmation.

use std::sync::Arc;

use egui::{Align, CornerRadius, Layout, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::cards::{self, GAP};
use super::glass;
use super::home::{SECTION, section_title};
use super::icons::{self, Icon};
use super::theme::{self, DIM, FAINT, TEXT};
use super::views::{self, Row, RowExtra};
use super::widgets::{self, PillStyle};
use super::{Action, App, Dialog, Edit, Intent, Load, Pick, SongSort, plural};
use crate::config::Look;
use crate::mix::Seed;
use crate::model::{Matcher, Playlist, Track, fold, format_length, sort_key};

/// Tracks a click in the song list queues, counted from the clicked one.
const PLAY_WINDOW: usize = 500;
const ROW: f32 = 50.0;

/// Source, list identity, order and filter the shown order was made for.
pub type OrderKey = (String, usize, SongSort, String);

// --- Songs -----------------------------------------------------------------------

fn song_order(songs: &[Track], sort: SongSort, filter: &str) -> Vec<u32> {
    let matcher = Matcher::new(filter);
    let mut order: Vec<u32> = if matcher.is_empty() {
        (0..songs.len() as u32).collect()
    } else {
        songs
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                matcher
                    .score(&fold(&format!(
                        "{} \u{1} {} \u{1} {}",
                        t.title, t.artist, t.album
                    )))
                    .is_some()
            })
            .map(|(i, _)| i as u32)
            .collect()
    };
    let track = |i: &u32| &songs[*i as usize];
    match sort {
        SongSort::Title => order.sort_by_cached_key(|i| {
            let t = track(i);
            (sort_key(&t.title), sort_key(&t.artist))
        }),
        SongSort::Artist => order.sort_by_cached_key(|i| {
            let t = track(i);
            (
                sort_key(&t.artist),
                t.year,
                sort_key(&t.album),
                t.disc_no,
                t.track_no,
            )
        }),
        SongSort::Album => order.sort_by_cached_key(|i| {
            let t = track(i);
            (sort_key(&t.album), t.disc_no, t.track_no)
        }),
        SongSort::Year => order.sort_by_cached_key(|i| {
            let t = track(i);
            (
                std::cmp::Reverse(t.year),
                sort_key(&t.album),
                t.disc_no,
                t.track_no,
            )
        }),
        // Newest first; a stable sort keeps albums together within a day.
        SongSort::Added => order.sort_by_key(|i| std::cmp::Reverse(track(i).added / 86_400)),
    }
    order
}

pub fn songs_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let source_name = app.current_source().name.clone();
    let source_id = app.current_source().id.clone();
    let songs = match app.current_songs() {
        Some(Load::Ready(t)) => Ok(Some(t.clone())),
        Some(Load::Failed(e)) => Err(e.clone()),
        _ => Ok(None),
    };
    let detail = match &songs {
        Ok(Some(t)) => format!("{} {} · {source_name}", t.len(), plural(t.len(), "song")),
        _ => source_name.clone(),
    };
    let has_added = matches!(&songs, Ok(Some(t)) if t.iter().any(|t| t.added > 0));
    let mut sort = app.song_sort;
    if sort == SongSort::Added && !matches!(songs, Ok(None)) && !has_added {
        sort = SongSort::Artist;
    }
    let mut look = app.config.songs_look;
    let all = [
        (SongSort::Title, "Title"),
        (SongSort::Artist, "Artist"),
        (SongSort::Album, "Album"),
        (SongSort::Year, "Year"),
        (SongSort::Added, "Recently added"),
    ];
    let all = &all[..if has_added { 5 } else { 4 }];
    let labels: Vec<&str> = all.iter().map(|(_, label)| *label).collect();
    let fits = cards::chips_fit(ui, &labels);
    let mut chips = |ui: &mut Ui, (s, label): &(SongSort, &str)| {
        if widgets::chip(ui, label, sort == *s, accent).clicked() {
            sort = *s;
        }
    };
    views::header(app, ui, "Songs", &detail, actions, |ui| {
        look = cards::layout_switch(ui, accent, look).unwrap_or(look);
        if fits {
            ui.add_space(8.0);
            all.iter().rev().for_each(|s| chips(ui, s));
        }
    });
    if !fits {
        ui.horizontal_wrapped(|ui| all.iter().for_each(|s| chips(ui, s)));
        ui.add_space(14.0);
    }
    app.set_look(|c| &mut c.songs_look, look);
    app.song_sort = sort;

    let songs = match songs {
        Err(e) => {
            views::empty(ui, "Could not load the songs", &e);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                if widgets::pill(
                    ui,
                    "Try again",
                    Some(Icon::Refresh),
                    PillStyle::Soft,
                    accent,
                )
                .clicked()
                {
                    app.songs.remove(&source_id);
                }
            });
            return;
        }
        Ok(None) => {
            ui.add_space(40.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new("Loading songs…").color(DIM));
            });
            return;
        }
        Ok(Some(songs)) => songs,
    };
    if songs.is_empty() {
        views::empty(ui, "No songs", "This source has no music yet.");
        return;
    }

    // Filter field and the shuffle button.
    ui.horizontal(|ui| {
        egui::Frame::NONE
            .fill(theme::white(10))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(10, 2))
            .show(ui, |ui| {
                ui.set_width(300.0);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    icons::paint(ui.painter(), rect, Icon::Search, FAINT);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.song_filter)
                            .hint_text("Filter songs")
                            .frame(egui::Frame::NONE)
                            .font(theme::sans(13.5))
                            .desired_width(f32::INFINITY)
                            .margin(egui::Margin::symmetric(2, 6)),
                    );
                });
            });
    });
    ui.add_space(12.0);

    let list = format!("songs {sort:?} {}", app.song_filter);
    let key: OrderKey = (
        source_id,
        Arc::as_ptr(&songs) as usize,
        app.song_sort,
        app.song_filter.trim().to_string(),
    );
    let order = match &app.song_order {
        Some((k, order)) if *k == key => order.clone(),
        _ => {
            let order = Arc::new(song_order(&songs, key.2, &key.3));
            app.song_order = Some((key, order.clone()));
            // Sorting made thousands of short-lived keys; give that back.
            crate::library::release_memory();
            order
        }
    };
    if order.is_empty() {
        ui.label(egui::RichText::new("No song matches the filter.").color(DIM));
        return;
    }
    let play = |i: usize| {
        let end = (i + PLAY_WINDOW).min(order.len());
        let tracks = order[i..end]
            .iter()
            .map(|&k| songs[k as usize].clone())
            .collect();
        Action::PlayTracks(tracks, 0)
    };
    let at = |k: usize| songs[order[k] as usize].clone();
    let row = |index: usize| Row {
        list: &list,
        index,
        at: &at,
    };
    if look != Look::List {
        let small = look == Look::Small;
        cards::grid(ui, "song-tiles", order.len(), small, |ui, i, size| {
            let track = &songs[order[i] as usize];
            views::track_tile(app, ui, track, size, small, &|| play(i), row(i), actions);
        });
        return;
    }
    cards::rows(ui, "songs", ROW, order.len(), |ui, i| {
        let track = &songs[order[i] as usize];
        views::track_row(
            app,
            ui,
            track,
            "",
            true,
            true,
            &|| play(i),
            RowExtra::Plain,
            row(i),
            actions,
        );
    });
}

// --- Playlist ------------------------------------------------------------------------

pub fn playlist_page(app: &mut App, ui: &mut Ui, playlist: &Playlist, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let key = (playlist.source.clone(), playlist.id.clone());
    let saving = app.pending_playlists.contains_key(&key);
    let change = app.playlist_changes.get(&key);
    let failed = change.is_some_and(|c| c.error.is_some());
    let changed = change.is_some();
    let tracks = match app.playlist_tracks.get(&key) {
        Some(Load::Ready(t)) => Ok(Some(t.clone())),
        Some(Load::Failed(e)) => Err(e.clone()),
        _ => Ok(None),
    };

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
        mosaic(
            app,
            ui,
            rect,
            &playlist.source,
            &playlist.name,
            playlist.cover.as_deref(),
            tracks
                .as_ref()
                .ok()
                .and_then(|t| t.as_ref())
                .map(|t| t.as_slice()),
            true,
        );
        ui.add_space(30.0);
        ui.vertical(|ui| {
            ui.set_min_height(size);
            ui.add_space(12.0);
            widgets::caps(ui, "Playlist", FAINT);
            ui.add_space(6.0);
            let width = ui.available_width() - 20.0;
            let galley = ui.painter().layout_job(theme::block_job(
                &playlist.name,
                theme::serif(44.0),
                TEXT,
                width,
                2,
            ));
            let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(rect.min, galley, TEXT);
            ui.add_space(4.0);
            let (count, length) = match &tracks {
                Ok(Some(t)) => (t.len(), t.iter().map(|t| t.duration).sum::<f64>()),
                _ => (playlist.track_count as usize, playlist.duration),
            };
            let mut meta = vec![format!("{count} {}", plural(count, "track"))];
            if length > 0.0 {
                meta.push(format_length(length));
            }
            if !playlist.editable {
                meta.push("shared with you".into());
            }
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(meta.join("  ·  "))
                        .font(theme::sans(13.0))
                        .color(DIM),
                );
                if saving || changed {
                    let (status, color) = if saving {
                        ("Saving…", accent)
                    } else if failed {
                        ("Not saved", theme::DANGER)
                    } else {
                        ("Saved", accent)
                    };
                    ui.label(egui::RichText::new("·").color(FAINT));
                    if !saving && !failed {
                        let (check, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                        icons::paint(ui.painter(), check, Icon::Check, color);
                    }
                    ui.label(
                        egui::RichText::new(status)
                            .font(theme::medium(13.0))
                            .color(color),
                    );
                }
            });
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if widgets::pill(ui, "Play", Some(Icon::Play), PillStyle::Primary, accent).clicked()
                {
                    actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Play));
                }
                if widgets::pill(ui, "Shuffle", Some(Icon::Shuffle), PillStyle::Soft, accent)
                    .clicked()
                {
                    actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Shuffle));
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
                    actions.push(Action::PlayPlaylist(playlist.clone(), Intent::Append));
                }
                if playlist.editable {
                    ui.add_space(4.0);
                    if widgets::icon_button(ui, Icon::Edit, 34.0, DIM, "Rename").clicked() {
                        actions.push(Action::Ask(Dialog::Rename {
                            playlist: playlist.clone(),
                            name: playlist.name.clone(),
                        }));
                    }
                    if widgets::icon_button(ui, Icon::Trash, 34.0, DIM, "Delete").clicked() {
                        actions.push(Action::Ask(Dialog::Delete(playlist.clone())));
                    }
                }
            });
        });
    });
    ui.add_space(12.0);
    if let Some(change) = app.playlist_changes.get(&key) {
        let (bar, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
        glass::pane(
            ui,
            bar,
            12.0,
            glass::Tone {
                hover: 0.35,
                tint: 0.12,
                ..Default::default()
            },
        );
        let message = change.message();
        let actionable = !saving && (failed || !matches!(change.edit, Edit::Restore(_)));
        let text = ui.painter().layout_job(theme::line_job(
            &message,
            theme::medium(14.0),
            if failed { theme::DANGER } else { TEXT },
            bar.width() - if actionable { 140.0 } else { 32.0 },
        ));
        ui.painter().galley(
            pos2(bar.left() + 16.0, bar.center().y - text.size().y * 0.5),
            text,
            TEXT,
        );
        response.on_hover_text(message);
        if actionable {
            let (label, icon) = if failed {
                ("Retry", Icon::Refresh)
            } else {
                ("Undo", Icon::Undo)
            };
            let mut buttons = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar.shrink(8.0))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            if widgets::pill(&mut buttons, label, Some(icon), PillStyle::Soft, accent).clicked() {
                actions.push(Action::UndoOrRetry(playlist.clone()));
            }
        }
        ui.add_space(6.0);
    }

    let tracks = match tracks {
        Ok(Some(t)) => t,
        Ok(None) => {
            ui.spinner();
            return;
        }
        Err(e) => {
            ui.label(
                egui::RichText::new(format!("Could not load the playlist: {e}"))
                    .color(theme::DANGER),
            );
            return;
        }
    };
    if tracks.is_empty() {
        views::empty(
            ui,
            "Nothing here yet",
            "Add songs and albums with “Add to playlist” in their menu.",
        );
        return;
    }

    let editable = playlist.editable;
    let mut list_top = None;
    let clip = ui.available_rect_before_wrap();
    let list = format!("playlist {}", playlist.id);
    egui::ScrollArea::vertical()
        .id_salt(("playlist", &playlist.id))
        .auto_shrink([false, false])
        .show_rows(ui, ROW, tracks.len(), |ui, range| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for i in range {
                let track = &tracks[i];
                ui.horizontal(|ui| {
                    if editable {
                        // A grip to drag the row to another place.
                        let (grip, response) =
                            ui.allocate_exact_size(vec2(24.0, ROW), Sense::drag());
                        list_top.get_or_insert(grip.top() - i as f32 * ROW);
                        let row_hovered = ui.rect_contains_pointer(Rect::from_min_size(
                            grip.min,
                            vec2(ui.available_width() + 24.0, ROW),
                        ));
                        if response.drag_started() {
                            app.dragging = Some(i);
                        }
                        if response.hovered() || response.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        if row_hovered || app.dragging == Some(i) {
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(grip.center(), Vec2::splat(16.0)),
                                Icon::Grip,
                                if app.dragging == Some(i) { TEXT } else { FAINT },
                            );
                        }
                    }
                    let play = || Action::PlayTracks(tracks.to_vec(), i);
                    let extra = if editable {
                        RowExtra::Playlist(playlist, i)
                    } else {
                        RowExtra::Plain
                    };
                    let number = (i + 1).to_string();
                    let row = Row {
                        list: &list,
                        index: i,
                        at: &|k| tracks[k].clone(),
                    };
                    views::track_row(
                        app, ui, track, &number, true, true, &play, extra, row, actions,
                    );
                });
            }
            if app.dragging.is_some() {
                views::scroll_at_edges(ui, clip);
            }
        });

    if let Some(from) = app.dragging
        && let Some(to) = views::drop_line(ui, list_top, ROW, tracks.len(), clip, accent)
    {
        app.dragging = None;
        // Dropping below itself shifts everything up by one.
        let to = if to > from { to - 1 } else { to };
        if to != from {
            actions.push(Action::EditPlaylist(playlist.clone(), Edit::Move(from, to)));
        }
    }
}

/// Up to four different album covers of some tracks, or one picture: `cover`
/// or that of the first track.
#[allow(clippy::too_many_arguments)]
pub(super) fn mosaic(
    app: &mut App,
    ui: &Ui,
    rect: Rect,
    source: &str,
    name: &str,
    cover: Option<&str>,
    tracks: Option<&[Track]>,
    large: bool,
) {
    let mut covers: Vec<&Option<String>> = Vec::new();
    if let Some(tracks) = tracks {
        for t in tracks {
            if t.cover.is_some() && !covers.contains(&&t.cover) {
                covers.push(&t.cover);
                if covers.len() == 4 {
                    break;
                }
            }
        }
    }
    if covers.len() < 4 {
        let cover = cover.or(covers.first().and_then(|c| c.as_deref()));
        let tex = large
            .then(|| app.covers.get(source, cover, true))
            .flatten()
            .or_else(|| app.covers.get(source, cover, false));
        widgets::cover(ui, rect, tex, name, 10.0);
        return;
    }
    let half = rect.width() / 2.0;
    let r = 10;
    for (n, cover) in covers.into_iter().enumerate() {
        let cell = Rect::from_min_size(
            rect.min + vec2((n % 2) as f32 * half, (n / 2) as f32 * half),
            Vec2::splat(half),
        );
        // Only the outer corners are rounded.
        let corners = match n {
            0 => CornerRadius {
                nw: r,
                ..Default::default()
            },
            1 => CornerRadius {
                ne: r,
                ..Default::default()
            },
            2 => CornerRadius {
                sw: r,
                ..Default::default()
            },
            _ => CornerRadius {
                se: r,
                ..Default::default()
            },
        };
        match app.covers.get(source, cover.as_deref(), false) {
            Some(art) => {
                let tex = art.at(cell.width() * ui.ctx().pixels_per_point());
                egui::Image::new((tex, cell.size()))
                    .corner_radius(corners)
                    .paint_at(ui, cell);
            }
            None => widgets::wash(ui.painter(), cell, &format!("{name}{n}"), 0.0, 1.0),
        }
    }
}

// --- Auto DJ ---------------------------------------------------------------------------

pub fn dj_page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    let source = app.current_source();
    let detail = format!(
        "Music that keeps going, picked from {}. Choose where to start.",
        source.name
    );
    let genres = source.genres.clone();
    let decades = source.decades.clone();
    let mut artists: Vec<(String, usize)> = source
        .artists
        .iter()
        .map(|a| (a.name.clone(), a.album_count))
        .collect();
    artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    artists.truncate(24);
    let playing = app.snap.current().cloned();
    views::header(app, ui, "Auto DJ", &detail, actions, |_| {});

    if let Some(dj) = &app.dj {
        egui::Frame::NONE
            .fill(accent.gamma_multiply(0.14))
            .corner_radius(14)
            .inner_margin(egui::Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                    icons::paint(ui.painter(), rect, Icon::Radio, accent);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("Playing now")
                                .font(theme::sans(12.0))
                                .color(DIM),
                        );
                        ui.label(
                            egui::RichText::new(dj.seed.label())
                                .font(theme::medium(16.0))
                                .color(TEXT),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::pill(ui, "Stop", Some(Icon::Close), PillStyle::Soft, accent)
                            .clicked()
                        {
                            actions.push(Action::StopDj);
                        }
                    });
                });
            });
        ui.add_space(22.0);
    }
    if !views::source_status(app, ui, actions) {
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("dj")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            section_title(ui, "Start with", width, |_| {});
            let start = 1 + usize::from(playing.is_some());
            wall(ui, start, 250.0, 92.0, |ui, i, size| {
                let (title, detail, seed, icon, dj) = match &playing {
                    Some(track) if i == 1 => (
                        "Like what is playing",
                        format!("{} · {}", track.title, track.artist),
                        track.album.as_str(),
                        Icon::Disc,
                        Seed::Track(Box::new(track.clone())),
                    ),
                    _ => (
                        "Whole library",
                        "Anything, well mixed".to_string(),
                        "everything",
                        Icon::Shuffle,
                        Seed::Everything,
                    ),
                };
                if tile(ui, title, &detail, seed, size, Some(icon)).clicked() {
                    actions.push(Action::StartDj(dj));
                }
            });
            if !genres.is_empty() {
                ui.add_space(SECTION);
                section_title(ui, "Genres", width, |_| {});
                wall(ui, genres.len().min(30), 170.0, 76.0, |ui, i, size| {
                    let (genre, count) = &genres[i];
                    let detail = format!("{count} {}", plural(*count, "album"));
                    if tile(ui, genre, &detail, genre, size, None).clicked() {
                        actions.push(Action::StartDj(Seed::Genre(genre.clone())));
                    }
                });
            }
            if !decades.is_empty() {
                ui.add_space(SECTION);
                section_title(ui, "Decades", width, |_| {});
                wall(ui, decades.len(), 124.0, 60.0, |ui, i, size| {
                    let decade = decades[decades.len() - 1 - i];
                    let label = format!("{decade}s");
                    if tile(ui, &label, "", &label, size, None).clicked() {
                        actions.push(Action::StartDj(Seed::Decade(decade)));
                    }
                });
            }
            if !artists.is_empty() {
                ui.add_space(SECTION);
                section_title(ui, "Artist mixes", width, |_| {});
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                    for (name, _) in &artists {
                        if widgets::chip(ui, name, false, accent).clicked() {
                            actions.push(Action::StartDj(Seed::Artist(name.clone())));
                        }
                    }
                });
            }
            ui.add_space(30.0);
        });
}

/// `count` cards in rows that fill the width.
fn wall(
    ui: &mut Ui,
    count: usize,
    least: f32,
    height: f32,
    mut draw: impl FnMut(&mut Ui, usize, Vec2),
) {
    let (cols, size, gap) = cards::fill(ui.available_width(), count, least);
    for row in 0..count.div_ceil(cols) {
        if row > 0 {
            ui.add_space(GAP);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for i in row * cols..((row + 1) * cols).min(count) {
                ui.add_space(cards::before(i - row * cols, size, gap));
                draw(ui, i, vec2(size, height));
            }
        });
    }
}

/// A coloured card that starts something; lifts a little on hover.
fn tile(
    ui: &mut Ui,
    title: &str,
    detail: &str,
    seed: &str,
    size: Vec2,
    icon: Option<Icon>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let lift = widgets::anim(ui.ctx(), response.id.with("lift"), response.hovered(), 0.18);
    let shown = rect.translate(vec2(0.0, -3.0 * lift));
    if lift > 0.0 {
        widgets::shadow(ui.painter(), shown, 12.0, (130.0 * lift) as u8);
    }
    widgets::wash(ui.painter(), shown, seed, 12.0, 1.35 + 0.25 * lift);
    let painter = ui.painter();
    let mut x = shown.left() + 16.0;
    if let Some(icon) = icon {
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 11.0, shown.center().y), Vec2::splat(22.0)),
            icon,
            theme::white(220),
        );
        x += 34.0;
    }
    let width = shown.right() - x - 12.0;
    let title_g = painter.layout_job(theme::line_job(title, theme::medium(15.0), TEXT, width));
    if detail.is_empty() {
        painter.galley(
            pos2(x, shown.center().y - title_g.size().y / 2.0),
            title_g,
            TEXT,
        );
    } else {
        let detail_g = painter.layout_job(theme::line_job(
            detail,
            theme::sans(12.0),
            theme::white(170),
            width,
        ));
        let top = shown.center().y - (title_g.size().y + detail_g.size().y + 2.0) / 2.0;
        let detail_y = top + title_g.size().y + 2.0;
        painter.galley(pos2(x, top), title_g, TEXT);
        painter.galley(pos2(x, detail_y), detail_g, theme::white(170));
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

// --- Dialogs -----------------------------------------------------------------------------

/// The open dialog, if any; its answer becomes an action.
pub fn dialog(app: &mut App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let genres = app.current_source().genres.clone();
    let Some(dialog) = &mut app.dialog else {
        return;
    };
    let accent = app.accent;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("dialog"))
        .frame(
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(0x1C, 0x1A, 0x18))
                .stroke(egui::Stroke::new(1.0, theme::line()))
                .corner_radius(16)
                .inner_margin(egui::Margin::same(24)),
        )
        .show(ctx, |ui| {
            let wide = matches!(dialog, Dialog::Smart(_));
            ui.set_width(if wide { 520.0 } else { 380.0 });
            match dialog {
                Dialog::NewPlaylist { source, pick, name } => {
                    let count = match pick {
                        Pick::Tracks(t) => t.len(),
                        _ => 0,
                    };
                    let detail = match pick {
                        Pick::Album(a) => format!("With the album “{}”.", a.title),
                        Pick::Albums(a) if !a.is_empty() => {
                            format!(
                                "With {} {} by {}.",
                                a.len(),
                                plural(a.len(), "album"),
                                a[0].artist
                            )
                        }
                        Pick::Tracks(_) if count > 0 => {
                            format!("With {count} {}.", plural(count, "track"))
                        }
                        _ => "Empty for now; add songs from their menu.".into(),
                    };
                    if let Some(name) = name_form(
                        ui,
                        "New playlist",
                        &detail,
                        name,
                        "Create",
                        accent,
                        &mut close,
                    ) {
                        actions.push(Action::CreatePlaylist(source.clone(), name, pick.clone()));
                        close = true;
                    }
                }
                Dialog::Rename { playlist, name } => {
                    if let Some(name) = name_form(
                        ui,
                        "Rename playlist",
                        "",
                        name,
                        "Rename",
                        accent,
                        &mut close,
                    ) {
                        actions.push(Action::EditPlaylist(playlist.clone(), Edit::Rename(name)));
                        close = true;
                    }
                }
                Dialog::Smart(smart) => match super::home::smart_form(ui, smart, &genres, accent) {
                    super::home::Answer::Wait => {}
                    super::home::Answer::Cancel => close = true,
                    super::home::Answer::Save => {
                        actions.push(Action::SaveSmart(smart.clone()));
                        close = true;
                    }
                    super::home::Answer::Delete => {
                        actions.push(Action::DeleteSmart(smart.id.clone()));
                        close = true;
                    }
                },
                Dialog::Delete(playlist) => {
                    title(ui, "Delete playlist?");
                    ui.label(
                        egui::RichText::new(format!(
                            "“{}” will be removed. The songs themselves stay.",
                            playlist.name
                        ))
                        .font(theme::sans(13.5))
                        .color(DIM),
                    );
                    ui.add_space(20.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if widgets::pill(
                            ui,
                            "Delete",
                            Some(Icon::Trash),
                            PillStyle::Primary,
                            theme::DANGER,
                        )
                        .clicked()
                        {
                            actions.push(Action::DeletePlaylist(playlist.clone()));
                            close = true;
                        }
                        if widgets::pill(ui, "Cancel", None, PillStyle::Ghost, accent).clicked() {
                            close = true;
                        }
                    });
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
    if close || modal.should_close() {
        app.dialog = None;
    }
}

pub(super) fn title(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(theme::medium(19.0))
            .color(TEXT),
    );
    ui.add_space(6.0);
}

/// A name field with a confirm button; returns the name once confirmed.
fn name_form(
    ui: &mut Ui,
    heading: &str,
    detail: &str,
    name: &mut String,
    confirm: &str,
    accent: egui::Color32,
    cancel: &mut bool,
) -> Option<String> {
    title(ui, heading);
    if !detail.is_empty() {
        ui.label(
            egui::RichText::new(detail)
                .font(theme::sans(13.0))
                .color(DIM),
        );
    }
    ui.add_space(14.0);
    let field = egui::Frame::NONE
        .fill(theme::white(12))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("Name")
                    .frame(egui::Frame::NONE)
                    .font(theme::sans(15.0))
                    .desired_width(f32::INFINITY)
                    .char_limit(120)
                    .margin(egui::Margin::symmetric(2, 7)),
            )
        })
        .inner;
    if !field.has_focus() && !field.lost_focus() {
        field.request_focus();
    }
    let valid = !name.trim().is_empty();
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let mut done = valid && entered;
    ui.add_space(20.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_enabled_ui(valid, |ui| {
            if widgets::pill(ui, confirm, None, PillStyle::Primary, accent).clicked() {
                done = true;
            }
        });
        if widgets::pill(ui, "Cancel", None, PillStyle::Ghost, accent).clicked() {
            *cancel = true;
        }
    });
    done.then(|| name.trim().to_string())
}
