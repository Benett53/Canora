//! Settings: music folders, servers, playback and updates.

use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};

use super::icons::Icon;
use super::theme::{self, DIM, FAINT, TEXT};
use super::widgets::{self, PillStyle};
use super::{Action, App, Load};
use crate::config::{ServerKind, StreamQuality};
use crate::eq::{BANDS, PRESETS, RANGE};
use crate::player::Command;
use crate::{secrets, update};

fn card(ui: &mut Ui, title: &str, detail: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(theme::white(9))
        .corner_radius(14)
        .inner_margin(egui::Margin::symmetric(22, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(theme::medium(18.0)).color(TEXT));
            if !detail.is_empty() {
                ui.label(RichText::new(detail).font(theme::sans(12.5)).color(DIM));
            }
            ui.add_space(12.0);
            body(ui);
        });
    ui.add_space(18.0);
}

/// The keyboard shortcuts, in as many columns as fit.
fn keys(ui: &mut Ui) {
    const ROW: f32 = 32.0;
    let all: [(&[&str], &str); 12] = [
        (&["Space"], "Play or pause"),
        (&["←", "→"], "Ten seconds back or ahead"),
        (&["Ctrl", "←"], "Previous song"),
        (&["Ctrl", "→"], "Next song"),
        (&["Ctrl", "↑"], "Louder"),
        (&["Ctrl", "↓"], "Quieter"),
        (&["Ctrl", "F"], "Search"),
        (&["L"], "Lyrics"),
        (&["Alt", "←"], "Previous page"),
        (&["Esc"], "Close, or end a selection"),
        (&["Shift", "Click"], "Select up to this song"),
        (&["Ctrl", "Q"], "Quit"),
    ];
    let width = ui.available_width();
    let cols = if width > 560.0 { 2 } else { 1 };
    let rows = all.len().div_ceil(cols);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, ROW * rows as f32), egui::Sense::hover());
    let cell = width / cols as f32;
    for (i, (caps, what)) in all.into_iter().enumerate() {
        let left = rect.left() + cell * (i / rows) as f32;
        let y = rect.top() + ROW * ((i % rows) as f32 + 0.5);
        let mut x = left;
        for cap in caps {
            let text = ui
                .painter()
                .layout_no_wrap(cap.to_string(), theme::mono(11.5), DIM);
            let size = egui::vec2((text.size().x + 14.0).max(24.0), 22.0);
            let place = egui::Rect::from_min_size(egui::pos2(x, y - 11.0), size);
            ui.painter().rect_filled(place, 6, theme::white(18));
            let at = place.center() - text.size() / 2.0;
            ui.painter().galley(at, text, DIM);
            x = place.right() + 5.0;
        }
        ui.painter().text(
            egui::pos2(left + 112.0, y),
            egui::Align2::LEFT_CENTER,
            what,
            theme::sans(13.0),
            TEXT,
        );
    }
}

fn field(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    password: bool,
) -> egui::Response {
    ui.label(RichText::new(label).font(theme::sans(12.5)).color(DIM));
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .password(password)
            .font(theme::sans(14.0))
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 7)),
    );
    ui.add_space(6.0);
    response
}

pub fn page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let accent = app.accent;
    ui.label(
        RichText::new("Settings")
            .font(theme::serif(36.0))
            .color(TEXT),
    );
    ui.add_space(18.0);
    #[allow(unused_mut)]
    let mut area = egui::ScrollArea::vertical()
        .id_salt("settings")
        .auto_shrink([false, false]);
    // Development aid for screenshots of the lower cards.
    #[cfg(debug_assertions)]
    if let Some(y) = std::env::var("CANORA_SCROLL")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        area = area.vertical_scroll_offset(y);
    }
    let shown = area.show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(760.0));

            // Folders.
            let scanning = app.scan.as_ref().map(|c| c.load(std::sync::atomic::Ordering::Relaxed));
            let detail = match scanning {
                Some(n) => format!("Scanning… {n} files"),
                None => format!(
                    "{} {} in the library",
                    app.sources[0].albums.ready().map_or(0, |a| a.len()),
                    super::plural(app.sources[0].albums.ready().map_or(0, |a| a.len()), "album")
                ),
            };
            let mut remove_folder = None;
            let mut add_path = None;
            let mut rescan = false;
            let mut browse = false;
            card(ui, "Music folders", &detail, |ui| {
                if app.config.music_folders.is_empty() {
                    ui.label(RichText::new("No folders yet.").color(FAINT));
                }
                for (i, folder) in app.config.music_folders.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                        super::icons::paint(ui.painter(), r, Icon::Folder, DIM);
                        ui.label(RichText::new(folder.display().to_string()).font(theme::mono(12.5)).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::icon_button(ui, Icon::Close, 28.0, DIM, "Remove").clicked() {
                                remove_folder = Some(i);
                            }
                        });
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.set_min_height(38.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut app.folder_input)
                            .hint_text("/path/to/music")
                            .font(theme::mono(12.5))
                            .desired_width(ui.available_width() - 250.0)
                            .margin(egui::Margin::symmetric(12, 10)),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (widgets::pill(ui, "Add", Some(Icon::Plus), PillStyle::Ghost, accent).clicked() || enter)
                        && !app.folder_input.trim().is_empty()
                    {
                        add_path = Some(expand_home(app.folder_input.trim()));
                    }
                    if app.picker.is_some() && widgets::pill(ui, "Browse…", Some(Icon::Folder), PillStyle::Ghost, accent).clicked() {
                        browse = true;
                    }
                });
                ui.add_space(6.0);
                if scanning.is_none() && widgets::pill(ui, "Rescan", Some(Icon::Refresh), PillStyle::Ghost, accent).clicked() {
                    rescan = true;
                }
            });
            if let Some(i) = remove_folder {
                app.remove_folder(i);
            }
            if let Some(path) = add_path {
                app.add_folder(path);
            }
            if browse {
                app.pick_folder();
            }
            if rescan {
                app.rescan();
            }

            // Servers.
            let mut remove = None;
            card(
                ui,
                "Servers",
                &format!("Navidrome, Gonic, Airsonic, Ampache and other Subsonic servers, or Jellyfin. Logins are kept in the {}.", secrets::backend_name()),
                |ui| {
                    for server in &app.config.servers {
                        let state = app.sources.iter().find(|s| s.id == server.id);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                            super::icons::paint(ui.painter(), r, Icon::Server, DIM);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&server.name).font(theme::medium(14.0)).color(TEXT));
                                ui.label(
                                    RichText::new(format!("{} · {} · {}", server.kind.label(), server.username, server.url))
                                        .font(theme::sans(12.0))
                                        .color(DIM),
                                );
                                match state.map(|s| &s.albums) {
                                    Some(Load::Failed(e)) => {
                                        ui.label(RichText::new(e).font(theme::sans(12.0)).color(theme::DANGER));
                                    }
                                    Some(Load::Ready(a)) => {
                                        ui.label(RichText::new(format!("{} albums", a.len())).font(theme::sans(12.0)).color(theme::OK));
                                    }
                                    _ => {}
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::chip(ui, "Remove", false, accent).clicked() {
                                    remove = Some(server.id.clone());
                                }
                            });
                        });
                        ui.add_space(6.0);
                        widgets::hairline(ui);
                        ui.add_space(8.0);
                    }

                    match app.form.kind {
                        None => {
                            ui.horizontal(|ui| {
                                if widgets::pill(ui, "Add Navidrome / Subsonic", Some(Icon::Plus), PillStyle::Ghost, accent).clicked() {
                                    app.form.kind = Some(ServerKind::Subsonic);
                                }
                                if widgets::pill(ui, "Add Jellyfin", Some(Icon::Plus), PillStyle::Ghost, accent).clicked() {
                                    app.form.kind = Some(ServerKind::Jellyfin);
                                }
                            });
                        }
                        Some(kind) => {
                            widgets::caps(ui, kind.label(), theme::mix(accent, TEXT, 0.3));
                            ui.add_space(8.0);
                            field(ui, "Name (optional)", &mut app.form.name, "Home server", false);
                            field(ui, "Address", &mut app.form.url, "https://music.example.org", false);
                            if crate::source::is_plain_remote(app.form.url.trim()) {
                                ui.label(
                                    RichText::new("This address is unencrypted and not on your local network. Use https:// if the server supports it.")
                                        .font(theme::sans(12.0))
                                        .color(theme::DANGER),
                                );
                                ui.add_space(4.0);
                            }
                            field(ui, "User name", &mut app.form.username, "", false);
                            let pw = field(ui, "Password", &mut app.form.password, "", true);
                            let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if kind == ServerKind::Jellyfin {
                                ui.label(RichText::new("The password is used once to sign in; only the access token is kept.").font(theme::sans(12.0)).color(FAINT));
                            }
                            if let Some(e) = &app.form.error {
                                ui.label(RichText::new(e).font(theme::sans(12.5)).color(theme::DANGER));
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if app.form.busy {
                                    ui.spinner();
                                    ui.label(RichText::new("Signing in…").color(DIM));
                                } else {
                                    if widgets::pill(ui, "Connect", None, PillStyle::Primary, accent).clicked() || enter {
                                        app.connect_server();
                                    }
                                    if widgets::pill(ui, "Cancel", None, PillStyle::Ghost, accent).clicked() {
                                        app.form = Default::default();
                                    }
                                }
                            });
                        }
                    }
                },
            );
            if let Some(id) = remove {
                app.remove_server(&id);
            }

            // Playback.
            card(ui, "Playback", "", |ui| {
                ui.label(RichText::new("Streaming quality").font(theme::sans(12.5)).color(DIM));
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    for q in StreamQuality::ALL {
                        if widgets::chip(ui, q.label(), app.config.quality == q, accent).clicked() && app.config.quality != q {
                            app.config.quality = q;
                            actions.push(Action::Player(Command::Quality(q)));
                            app.save_config();
                        }
                    }
                });
                ui.label(
                    RichText::new("Original sends the file as it is. The MP3 settings let the server convert, which helps on slow connections.")
                        .font(theme::sans(12.0))
                        .color(FAINT),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("Crossfade").font(theme::sans(12.5)).color(DIM));
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    for seconds in [0, 2, 4, 6, 8, 12] {
                        let label = if seconds == 0 { "Off".to_string() } else { format!("{seconds} s") };
                        if widgets::chip(ui, &label, app.config.crossfade == seconds, accent).clicked() {
                            app.config.crossfade = seconds;
                            actions.push(Action::Player(Command::Crossfade(seconds)));
                            app.save_config();
                        }
                    }
                });
                ui.label(
                    RichText::new("Songs overlap by this much. Tracks that follow each other on an album still run through without a gap.")
                        .font(theme::sans(12.0))
                        .color(FAINT),
                );
                ui.add_space(12.0);
                let mut even = app.config.even_volume;
                if widgets::switch(ui, &mut even, "Play all songs equally loud", accent)
                    .on_hover_text("Uses ReplayGain where files or the server have it, and measures other local files. From the next song on.")
                    .changed()
                {
                    app.config.even_volume = even;
                    actions.push(Action::Player(Command::EvenVolume(even)));
                    app.save_config();
                }
                let mut scrobble = app.config.scrobble;
                if widgets::switch(ui, &mut scrobble, "Report played tracks to the server (play counts, scrobbling)", accent).changed() {
                    app.config.scrobble = scrobble;
                    actions.push(Action::Player(Command::Scrobble(scrobble)));
                    app.save_config();
                }
            });

            // Suggestions.
            card(ui, "Suggestions", "Home picks music by what you play and skip. All of it stays on this computer.", |ui| {
                let mut keep = app.config.keep_history;
                if widgets::switch(ui, &mut keep, "Remember what I play and skip", accent).changed() {
                    app.set_history(keep);
                }
                let count = app.history_len();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{count} {} remembered", super::plural(count, "song")))
                            .font(theme::sans(12.5))
                            .color(DIM),
                    );
                    ui.add_space(8.0);
                    if count > 0 && widgets::chip(ui, "Statistics", false, accent).clicked() {
                        actions.push(Action::Navigate(super::View::Stats));
                    }
                    if count > 0 && widgets::chip(ui, "Clear history", false, accent).clicked() {
                        app.clear_history();
                    }
                });
            });

            // Equaliser.
            let eq_on = app.config.eq_enabled;
            card(ui, "Equalizer", "Ten bands, applied to everything that plays. Drag a point; double-click resets it.", |ui| {
                ui.horizontal(|ui| {
                    if widgets::chip(ui, if eq_on { "On" } else { "Off" }, eq_on, accent).clicked() {
                        app.set_eq_enabled(!eq_on);
                    }
                    ui.add_space(10.0);
                    for (name, gains) in PRESETS {
                        let active = app.config.eq_gains.iter().zip(gains).all(|(a, b)| (a - b).abs() < 0.01);
                        if widgets::chip(ui, name, active && eq_on, accent).clicked() {
                            app.set_eq_gains(*gains);
                            if !eq_on {
                                app.set_eq_enabled(true);
                            }
                        }
                    }
                });
                ui.add_space(12.0);
                if let Some((band, db)) = eq_graph(ui, app.config.eq_gains, eq_on, accent) {
                    app.set_eq_gain(band, db);
                    if !eq_on {
                        app.set_eq_enabled(true);
                    }
                }
            });

            // Appearance.
            card(ui, "Appearance", "", |ui| {
                ui.label(RichText::new("Accent colour").font(theme::sans(12.5)).color(DIM));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let from_cover = app.config.accent_from_cover;
                    if widgets::chip(ui, "From the cover", from_cover, accent).clicked() {
                        app.set_accent_mode(true, None);
                    }
                    ui.add_space(8.0);
                    for rgb in SWATCHES {
                        let selected = !from_cover && app.config.accent == rgb;
                        let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                        if widgets::swatch(ui, color, selected).clicked() {
                            app.set_accent_mode(false, Some(rgb));
                        }
                    }
                    ui.add_space(6.0);
                    let mut custom = app.config.accent;
                    let picker = egui::widgets::color_picker::color_edit_button_srgb(ui, &mut custom)
                        .on_hover_text("Any colour");
                    if picker.changed() {
                        app.set_accent_mode(false, Some(custom));
                    }
                });
                ui.label(
                    RichText::new("From the cover, the window takes on the colour of the record that is playing.")
                        .font(theme::sans(12.0))
                        .color(FAINT),
                );
                ui.add_space(10.0);
                let mut calm = app.config.reduce_motion;
                if widgets::switch(ui, &mut calm, "Reduce motion", accent).changed() {
                    app.set_calm(calm);
                }
            });

            // Updates.
            card(ui, "About", &format!("Canora {}", update::CURRENT_VERSION), |ui| {
                let mut auto = app.config.check_updates;
                if widgets::switch(ui, &mut auto, "Check for updates once a day", accent).changed() {
                    app.config.check_updates = auto;
                    app.updater.set_automatic(auto);
                    app.save_config();
                }
                ui.add_space(6.0);
                let wake = {
                    let ctx = ui.ctx().clone();
                    move || ctx.request_repaint()
                };
                match app.updater.status() {
                    update::Status::Idle | update::Status::UpToDate | update::Status::Failed(_) => {
                        let status = app.updater.status();
                        ui.horizontal(|ui| {
                            if widgets::pill(ui, "Check for updates", Some(Icon::Refresh), PillStyle::Ghost, accent).clicked() {
                                app.updater.check(wake.clone());
                            }
                            match status {
                                update::Status::UpToDate => {
                                    ui.label(RichText::new("Canora is up to date.").color(theme::OK));
                                }
                                update::Status::Failed(e) => {
                                    ui.label(RichText::new(e).color(theme::DANGER));
                                }
                                _ => {}
                            }
                        });
                    }
                    update::Status::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Checking…").color(DIM));
                        });
                    }
                    update::Status::Available(release) => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("Version {} is available.", release.version)).color(TEXT));
                            if widgets::pill(ui, "Download and install", None, PillStyle::Primary, accent).clicked() {
                                app.updater.install(release.clone(), wake.clone());
                            }
                        });
                    }
                    update::Status::Downloading(got, total) => {
                        let text = match total {
                            Some(t) if t > 0 => format!("Downloading… {}%", got * 100 / t),
                            _ => format!("Downloading… {} KB", got / 1024),
                        };
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(text).color(DIM));
                        });
                    }
                    update::Status::Installing => {
                        ui.label(RichText::new("Installing, Canora restarts…").color(DIM));
                    }
                }
            });
            card(ui, "Keys", "Media keys work as well, through MPRIS.", keys);
            ui.add_space(super::cards::FOOT);
        });
    super::cards::soften(ui, shown.inner_rect, shown.state.offset.y);
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
        }
        None => std::path::PathBuf::from(path),
    }
}

/// Accent colours on offer besides the cover's own.
const SWATCHES: [[u8; 3]; 8] = [
    [0xD9, 0xA5, 0x5B],
    [0xE0, 0x7A, 0x5F],
    [0xD4, 0x6A, 0x8C],
    [0x9B, 0x7F, 0xE0],
    [0x5B, 0x9B, 0xD9],
    [0x4F, 0xB3, 0xA9],
    [0x8C, 0xBF, 0x6A],
    [0xC9, 0xB7, 0x9C],
];

/// The equaliser as a curve through ten points. Returns a band and its new
/// gain while the user drags.
fn eq_graph(ui: &mut Ui, gains: [f32; 10], enabled: bool, accent: Color32) -> Option<(usize, f32)> {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 200.0), Sense::click_and_drag());
    let plot = Rect::from_min_max(
        pos2(rect.left() + 40.0, rect.top() + 14.0),
        pos2(rect.right() - 10.0, rect.bottom() - 26.0),
    );
    let ctx = ui.ctx().clone();
    let id = response.id;
    let zero = plot.center().y;
    let half = plot.height() / 2.0;
    let x_of = |i: usize| plot.left() + (i as f32 + 0.5) * plot.width() / BANDS.len() as f32;
    let y_of = |db: f32| zero - db / RANGE * half;
    let band_at = |x: f32| {
        (((x - plot.left()) / plot.width() * BANDS.len() as f32).floor() as isize)
            .clamp(0, BANDS.len() as isize - 1) as usize
    };

    // Points glide to new values, so a preset change is visible as motion.
    let shown: Vec<f32> = gains
        .iter()
        .enumerate()
        .map(|(i, g)| widgets::follow(&ctx, id.with(("band", i)), *g, 14.0))
        .collect();

    let mut change = None;
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let active_id = id.with("active");
    if response.drag_started()
        && let Some(p) = pointer
    {
        ctx.data_mut(|d| d.insert_temp(active_id, band_at(p.x)));
    }
    let active: Option<usize> = if response.dragged() || response.drag_started() {
        ctx.data(|d| d.get_temp(active_id))
    } else {
        None
    };
    if let (Some(band), Some(p)) = (active, pointer) {
        let db = ((zero - p.y) / half * RANGE).clamp(-RANGE, RANGE);
        let db = if db.abs() < 0.4 {
            0.0
        } else {
            (db * 2.0).round() / 2.0
        };
        if (db - gains[band]).abs() > 0.01 {
            change = Some((band, db));
        }
    }
    if response.double_clicked()
        && let Some(p) = pointer
    {
        change = Some((band_at(p.x), 0.0));
    }
    if response.hovered()
        && active.is_none()
        && let Some(p) = pointer
    {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.5 {
            let band = band_at(p.x);
            let db = (gains[band] + scroll.signum() * 0.5).clamp(-RANGE, RANGE);
            change = Some((band, db));
        }
    }
    let hovered_band = pointer
        .filter(|p| plot.expand(12.0).contains(*p))
        .map(|p| band_at(p.x));

    let painter = ui.painter();
    // Grid.
    for db in [-12.0f32, -6.0, 0.0, 6.0, 12.0] {
        let y = y_of(db);
        let strong = db == 0.0;
        painter.hline(
            plot.x_range(),
            y,
            Stroke::new(1.0, theme::white(if strong { 26 } else { 10 })),
        );
        painter.text(
            pos2(rect.left() + 30.0, y),
            Align2::RIGHT_CENTER,
            if db > 0.0 {
                format!("+{db:.0}")
            } else {
                format!("{db:.0}")
            },
            theme::mono(10.0),
            FAINT,
        );
    }
    for (i, freq) in BANDS.iter().enumerate() {
        let x = x_of(i);
        painter.vline(x, plot.y_range(), Stroke::new(1.0, theme::white(8)));
        let label = if *freq >= 1000.0 {
            format!("{}k", freq / 1000.0)
        } else {
            format!("{freq}")
        };
        painter.text(
            pos2(x, plot.bottom() + 14.0),
            Align2::CENTER_CENTER,
            label,
            theme::mono(10.5),
            if hovered_band == Some(i) { TEXT } else { FAINT },
        );
    }

    // Curve through the points (Catmull-Rom), with a soft fill to 0 dB.
    let on = widgets::anim(&ctx, id.with("on"), enabled, 0.25);
    let line_color = theme::mix(theme::mix(DIM, FAINT, 0.4), accent, on);
    let points: Vec<egui::Pos2> = (0..BANDS.len())
        .map(|i| pos2(x_of(i), y_of(shown[i])))
        .collect();
    let mut curve = vec![pos2(plot.left(), points[0].y)];
    for i in 0..points.len() - 1 {
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(points.len() - 1)];
        for step in 0..12 {
            let t = step as f32 / 12.0;
            let (t2, t3) = (t * t, t * t * t);
            let f = |a: f32, b: f32, c: f32, d: f32| {
                0.5 * (2.0 * b
                    + (-a + c) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                    + (-a + 3.0 * b - 3.0 * c + d) * t3)
            };
            curve.push(pos2(f(p0.x, p1.x, p2.x, p3.x), f(p0.y, p1.y, p2.y, p3.y)));
        }
    }
    curve.push(*points.last().expect("ten bands"));
    curve.push(pos2(plot.right(), points[points.len() - 1].y));
    let mut mesh = egui::epaint::Mesh::default();
    let fill = line_color.gamma_multiply(0.16);
    for pair in curve.windows(2) {
        let base = mesh.vertices.len() as u32;
        for pos in [
            pair[0],
            pair[1],
            pos2(pair[1].x, zero),
            pos2(pair[0].x, zero),
        ] {
            mesh.colored_vertex(pos, fill);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(mesh);
    painter.add(egui::Shape::line(curve, Stroke::new(2.0, line_color)));

    for (i, p) in points.iter().enumerate() {
        let near = widgets::anim(
            &ctx,
            id.with(("knob", i)),
            active == Some(i) || (active.is_none() && hovered_band == Some(i)),
            0.14,
        );
        let r = 5.0 + 2.5 * near;
        painter.circle(*p, r, theme::BASE, Stroke::new(2.0, line_color));
        if near > 0.05 {
            let value = gains[i];
            let text = if value > 0.0 {
                format!("+{value:.1} dB")
            } else {
                format!("{value:.1} dB")
            };
            let galley = painter.layout_no_wrap(text, theme::mono(11.0), Color32::PLACEHOLDER);
            let size = galley.size() + vec2(12.0, 6.0);
            let above = p.y - 14.0 - size.y / 2.0 > plot.top() - 10.0;
            let center = if above {
                pos2(p.x, p.y - 22.0)
            } else {
                pos2(p.x, p.y + 22.0)
            };
            let label = Rect::from_center_size(center, size);
            painter.rect_filled(
                label,
                CornerRadius::same(6),
                Color32::from_rgb(0x26, 0x23, 0x20).gamma_multiply(near),
            );
            painter.galley(
                label.min + vec2(6.0, 3.0),
                galley,
                TEXT.gamma_multiply(near),
            );
        }
    }
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    change
}
