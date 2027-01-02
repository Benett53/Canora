//! The listening statistics: totals, the last weeks day by day, and what was
//! played most.

use egui::{Align2, Color32, CornerRadius, Rect, Sense, Ui, pos2, vec2};

use super::cards;
use super::glass::{self, Tone};
use super::home::{self, SECTION};
use super::theme::{self, DIM, FAINT, TEXT};
use super::views;
use super::widgets;
use super::{Action, App, plural};
use crate::discover::{NewArtist, Suggested};
use crate::history;
use crate::model::{Album, format_length};
use crate::stats::{self, DayBar, Played, Stats};

pub fn page(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let detail = format!(
        "What you played from {} · counted on this computer only",
        app.current_source().name
    );
    views::header(app, ui, "Statistics", &detail, actions, |_| {});
    let stats = app.stats();
    if stats.plays == 0 {
        let hint = if app.config.keep_history {
            "Play some music; songs count once they have been heard."
        } else {
            "The listening history is switched off in the settings."
        };
        views::empty(ui, "Nothing to count yet", hint);
        return;
    }
    cards::scroll(ui, "stats", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        totals(app, ui, &stats);
        ui.add_space(SECTION);
        if !stats.days.is_empty() {
            days(ui, &stats, app.accent);
            ui.add_space(SECTION);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (lately, label) in [(false, "All time"), (true, "Lately")] {
                let on = app.stats_lately == lately;
                let chip = widgets::chip(ui, label, on, app.accent);
                let chip = if lately {
                    chip.on_hover_text("The last weeks count most")
                } else {
                    chip
                };
                if chip.clicked() {
                    app.stats_lately = lately;
                }
            }
        });
        ui.add_space(22.0);
        most_played(app, ui, &stats, actions);
        genres(ui, &stats, app.accent);
    });
}

/// How often, or how long ago.
fn reason<T>(app: &App, played: &Played<T>) -> String {
    if !app.stats_lately {
        let n = played.plays;
        return format!("{n} {}", plural(n as usize, "play"));
    }
    match history::now().saturating_sub(played.last) / 86_400 {
        0 => "Played in the last 24 hours".into(),
        1 => "Played a day ago".into(),
        n => format!("Played {n} days ago"),
    }
}

fn most_played(app: &mut App, ui: &mut Ui, stats: &Stats, actions: &mut Vec<Action>) {
    let source = app.current_source().id.clone();
    let artists: Vec<NewArtist> = stats
        .top_artists
        .iter()
        .map(|played| NewArtist {
            name: played.what.0.clone(),
            cover: played.what.1.clone(),
            reason: reason(app, played),
        })
        .collect();
    home::shelf(
        app,
        ui,
        "Artists",
        artists.len(),
        cards::TILE,
        &mut |app, ui, i, size, actions| {
            home::artist_card(app, ui, &source, &artists[i], size, actions);
        },
        actions,
    );
    let songs: Vec<Suggested> = stats
        .top_songs
        .iter()
        .map(|played| Suggested {
            track: played.what.clone(),
            reason: reason(app, played),
        })
        .collect();
    let detail = if app.stats_lately {
        "What you played most in the last weeks"
    } else {
        "What you played most"
    };
    home::songs(app, ui, "Songs", detail, &songs, actions);
    let Some(albums) = app.current_source().albums.ready().cloned() else {
        return;
    };
    let top: Vec<Album> = stats
        .top_albums
        .iter()
        .filter_map(|played| albums.iter().find(|a| a.id == played.what).cloned())
        .collect();
    if !top.is_empty() {
        home::album_shelf(app, ui, "Albums", &top, actions);
    }
}

fn totals(app: &App, ui: &mut Ui, stats: &Stats) {
    let source = app.current_source();
    let all_songs: u32 = source
        .albums
        .ready()
        .map_or(0, |albums| albums.iter().map(|a| a.track_count).sum());
    let days = stats.seconds / 86_400.0;
    let figures = [
        (grouped(stats.plays), "songs played".to_string()),
        (
            format_length(stats.seconds),
            if days >= 1.0 {
                format!("of music, {days:.1} days")
            } else {
                "of music".to_string()
            },
        ),
        (
            grouped(stats.songs as u64),
            if all_songs > 0 {
                format!("of {} songs heard", grouped(u64::from(all_songs)))
            } else {
                "different songs".to_string()
            },
        ),
        (
            grouped(stats.artists as u64),
            format!("{} heard", plural(stats.artists, "artist")),
        ),
    ];
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 112.0), Sense::hover());
    let tone = Tone {
        tint: 0.3,
        clear: true,
        ..Default::default()
    };
    glass::pane(ui, rect, 18.0, tone);
    let cell = (width - 2.0 * 26.0) / figures.len() as f32;
    for (n, (value, label)) in figures.into_iter().enumerate() {
        let x = rect.left() + 26.0 + cell * n as f32;
        let room = cell - 14.0;
        let value = theme::heading(ui.painter(), &value, 32.0, room);
        let label = ui.painter().layout_job(theme::line_job(
            &label,
            theme::sans(12.5),
            cards::soft(),
            room,
        ));
        let top = rect.center().y - (value.size().y + label.size().y + 2.0) / 2.0;
        let below = top + value.size().y + 2.0;
        ui.painter().galley(pos2(x, top), value, TEXT);
        ui.painter().galley(pos2(x, below), label, TEXT);
    }
}

/// `12345` as "12,345".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// One column for each of the last days.
fn days(ui: &mut Ui, stats: &Stats, accent: Color32) {
    const HEIGHT: f32 = 96.0;
    const ABOVE: f32 = 22.0;
    const BELOW: f32 = 24.0;
    let width = ui.available_width();
    let first = stats.days[0].day;
    let title = format!("Songs a day, last {} days", stats::DAYS);
    home::section_title(ui, &title, width, |ui| {
        if stats.since > first {
            let (_, day, month) = stats::date(stats.since);
            let text = format!("Counted since {day} {month}");
            ui.label(
                egui::RichText::new(text)
                    .font(theme::sans(12.5))
                    .color(FAINT),
            );
        }
    });
    let (rect, _) = ui.allocate_exact_size(vec2(width, ABOVE + HEIGHT + BELOW), Sense::hover());
    let base = rect.top() + ABOVE + HEIGHT;
    let slot = width / stats.days.len() as f32;
    let thick = (slot - 4.0).clamp(4.0, 24.0).round();
    let most = stats.days.iter().map(|d| d.plays).max().unwrap_or(0);
    // The latest of the best days carries its number.
    let best = stats.days.iter().rposition(|d| d.plays == most);
    let painter = ui.painter().clone();
    painter.hline(
        rect.x_range(),
        base.round() + 0.5,
        egui::Stroke::new(1.0, theme::white(24)),
    );
    for (n, bar) in stats.days.iter().enumerate() {
        let x = (rect.left() + slot * (n as f32 + 0.5)).round();
        let place = Rect::from_min_max(
            pos2(x - slot / 2.0, rect.top()),
            pos2(x + slot / 2.0, rect.bottom()),
        );
        let response = ui.interact(place, ui.id().with(("day", bar.day)), Sense::hover());
        let hovered = response.hovered();
        if bar.plays > 0 {
            let high = (HEIGHT * bar.plays as f32 / most as f32).max(4.0);
            let column = Rect::from_min_max(
                pos2(x - thick / 2.0, (base - high).round()),
                pos2(x + thick / 2.0, base.round()),
            );
            let round = CornerRadius {
                nw: 4,
                ne: 4,
                sw: 0,
                se: 0,
            };
            let color = if hovered {
                theme::mix(accent, Color32::WHITE, 0.35)
            } else {
                accent
            };
            painter.rect_filled(column, round, color);
            if best == Some(n) {
                painter.text(
                    pos2(x, column.top() - 5.0),
                    Align2::CENTER_BOTTOM,
                    bar.plays,
                    theme::mono(11.5),
                    DIM,
                );
            }
        }
        // A date every week, counted back from today.
        let back = stats.days.len() - 1 - n;
        if back.is_multiple_of(7) {
            let (_, day, month) = stats::date(bar.day);
            let (text, at) = if back == 0 {
                ("Today".to_string(), Align2::RIGHT_BOTTOM)
            } else {
                (format!("{day} {}", &month[..3]), Align2::CENTER_BOTTOM)
            };
            let x = if back == 0 { rect.right() } else { x };
            painter.text(pos2(x, rect.bottom()), at, text, theme::sans(11.5), FAINT);
        }
        response.on_hover_text_at_pointer(tip(bar));
    }
}

fn tip(bar: &DayBar) -> String {
    let (week, day, month) = stats::date(bar.day);
    let plays = bar.plays;
    if plays == 0 {
        return format!("{week} {day} {month}\nNothing played");
    }
    format!(
        "{week} {day} {month}\n{plays} {} · {}",
        plural(plays as usize, "song"),
        format_length(bar.seconds)
    )
}

/// Shares of the most played genres.
fn genres(ui: &mut Ui, stats: &Stats, accent: Color32) {
    const ROW: f32 = 30.0;
    const NAME: f32 = 170.0;
    if stats.genres.len() < 2 {
        return;
    }
    let width = ui.available_width();
    home::section_title(ui, "Genres", width, |_| {});
    let most = stats.genres.iter().map(|g| g.plays).max().unwrap_or(1);
    let long = (width - NAME - 60.0).clamp(60.0, 620.0);
    for genre in &stats.genres {
        let (rect, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
        let y = rect.center().y;
        let name = ui.painter().layout_job(theme::line_job(
            &genre.what,
            theme::sans(13.5),
            TEXT,
            NAME - 16.0,
        ));
        let at = pos2(rect.left(), y - name.size().y / 2.0);
        ui.painter().galley(at, name, TEXT);
        let share = genre.plays as f32 / most as f32;
        let left = rect.left() + NAME;
        let bar = Rect::from_min_max(
            pos2(left, y - 5.0),
            pos2(left + (long * share).max(4.0), y + 5.0),
        );
        let round = CornerRadius {
            nw: 0,
            sw: 0,
            ne: 4,
            se: 4,
        };
        ui.painter().rect_filled(bar, round, accent);
        ui.painter().text(
            pos2(bar.right() + 10.0, y),
            Align2::LEFT_CENTER,
            grouped(u64::from(genre.plays)),
            theme::mono(11.5),
            DIM,
        );
    }
    ui.add_space(SECTION);
}
