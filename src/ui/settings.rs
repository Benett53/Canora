//! Settings: music folders, servers, playback and updates.

use egui::{Align, Layout, RichText, Ui};

use super::icons::Icon;
use super::theme::{self, DIM, FAINT, TEXT};
use super::widgets::{self, PillStyle};
use super::{Action, App, Load};
use crate::config::{ServerKind, StreamQuality};
use crate::player::Command;
use crate::{secrets, update};

fn card(ui: &mut Ui, title: &str, detail: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(theme::white(6))
        .stroke(egui::Stroke::new(1.0, theme::white(12)))
        .corner_radius(14)
        .inner_margin(egui::Margin::symmetric(22, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(theme::serif(24.0)).color(TEXT));
            if !detail.is_empty() {
                ui.label(RichText::new(detail).font(theme::sans(12.5)).color(DIM));
            }
            ui.add_space(12.0);
            body(ui);
        });
    ui.add_space(18.0);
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
            .font(theme::serif(40.0))
            .color(TEXT),
    );
    ui.add_space(18.0);
    egui::ScrollArea::vertical()
        .id_salt("settings")
        .auto_shrink([false, false])
        .show(ui, |ui| {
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
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut app.folder_input)
                            .hint_text("/path/to/music")
                            .font(theme::mono(12.5))
                            .desired_width(ui.available_width() - 250.0)
                            .margin(egui::Margin::symmetric(10, 7)),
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
                if scanning.is_none() && widgets::pill(ui, "Rescan", Some(Icon::Refresh), PillStyle::Outline, accent).clicked() {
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
                ui.add_space(10.0);
                let mut scrobble = app.config.scrobble;
                if ui.checkbox(&mut scrobble, "Report played tracks to the server (play counts, scrobbling)").changed() {
                    app.config.scrobble = scrobble;
                    actions.push(Action::Player(Command::Scrobble(scrobble)));
                    app.save_config();
                }
            });

            // Updates.
            card(ui, "About", &format!("Canora {}", update::CURRENT_VERSION), |ui| {
                let mut auto = app.config.check_updates;
                if ui.checkbox(&mut auto, "Check for updates once a day").changed() {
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
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Keys: Space play/pause · ← → seek · Ctrl+← → previous/next · Ctrl+F search · Alt+← back. Media keys work through MPRIS.")
                        .font(theme::sans(12.0))
                        .color(FAINT),
                );
            });
            ui.add_space(30.0);
        });
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
        }
        None => std::path::PathBuf::from(path),
    }
}
