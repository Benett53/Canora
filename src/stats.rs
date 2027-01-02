//! What was played, in numbers.

use std::collections::HashMap;

use crate::discover::main_artist;
use crate::history::{Day, Record};
use crate::model::Track;

/// Days in the chart.
pub const DAYS: u64 = 30;

/// Something played, with how often in all and when last.
#[derive(Debug, Clone, PartialEq)]
pub struct Played<T> {
    pub what: T,
    pub plays: u32,
    pub last: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DayBar {
    pub day: u64,
    pub plays: u32,
    pub seconds: f64,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub plays: u64,
    pub seconds: f64,
    pub songs: usize,
    pub artists: usize,
    /// Most played first, by name, with a cover.
    pub top_artists: Vec<Played<(String, Option<String>)>>,
    pub top_songs: Vec<Played<Track>>,
    /// Ids of albums.
    pub top_albums: Vec<Played<String>>,
    pub genres: Vec<Played<String>>,
    /// The last [`DAYS`] days, oldest first; empty before the first count.
    pub days: Vec<DayBar>,
    /// The day counting began.
    pub since: u64,
}

struct Sum<T> {
    what: T,
    plays: u32,
    last: u64,
    weight: f32,
}

/// Adds up what the same key was played.
struct Sums<K, T>(HashMap<K, Sum<T>>);

impl<K: std::hash::Hash + Eq, T: Ord> Sums<K, T> {
    fn add(&mut self, key: K, record: &Record, weight: f32, what: impl FnOnce() -> T) {
        let sum = self.0.entry(key).or_insert_with(|| Sum {
            what: what(),
            plays: 0,
            last: 0,
            weight: 0.0,
        });
        sum.plays += record.plays;
        sum.last = sum.last.max(record.last);
        sum.weight += weight;
    }

    fn top(self, count: usize) -> Vec<Played<T>> {
        let mut all: Vec<Sum<T>> = self.0.into_values().collect();
        all.sort_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| b.last.cmp(&a.last))
                .then_with(|| a.what.cmp(&b.what))
        });
        all.into_iter()
            .take(count)
            .map(|s| Played {
                what: s.what,
                plays: s.plays,
                last: s.last,
            })
            .collect()
    }
}

/// Numbers for the songs of `source`. With `lately` the recent plays decide
/// what is on top. `now` is in seconds and `today` a day, both since 1970.
pub fn collect(
    records: &[Record],
    days: &[Day],
    source: &str,
    now: u64,
    today: u64,
    lately: bool,
) -> Stats {
    let mut stats = Stats::default();
    let mut songs = Vec::new();
    let mut artists = Sums(HashMap::new());
    let mut albums = Sums(HashMap::new());
    let mut genres = Sums(HashMap::new());
    for r in records {
        if r.plays == 0 || r.track.source != source {
            continue;
        }
        let t = &r.track;
        let weight = if lately { r.heat(now) } else { r.plays as f32 };
        stats.plays += u64::from(r.plays);
        stats.seconds += f64::from(r.plays) * t.duration.max(0.0);
        stats.songs += 1;
        songs.push((weight, r));
        let artist = main_artist(t);
        if !artist.is_empty() {
            artists.add(artist.to_lowercase(), r, weight, || {
                (artist.to_string(), t.cover.clone())
            });
        }
        if !t.album_id.is_empty() {
            albums.add(t.album_id.as_str(), r, weight, || t.album_id.clone());
        }
        if let Some(genre) = t.genre.as_deref().filter(|g| !g.is_empty()) {
            genres.add(genre.to_lowercase(), r, weight, || genre.to_string());
        }
    }
    stats.artists = artists.0.len();
    stats.top_artists = artists.top(24);
    stats.top_albums = albums.top(24);
    stats.genres = genres.top(6);
    songs.sort_by(|(a, x), (b, y)| {
        b.total_cmp(a)
            .then_with(|| y.last.cmp(&x.last))
            .then_with(|| x.track.id.cmp(&y.track.id))
    });
    stats.top_songs = songs
        .into_iter()
        .take(100)
        .map(|(_, r)| Played {
            what: r.track.clone(),
            plays: r.plays,
            last: r.last,
        })
        .collect();

    let own = || days.iter().filter(|d| d.source == source && d.day <= today);
    if let Some(since) = own().map(|d| d.day).min() {
        stats.since = since;
        let first = (today + 1).saturating_sub(DAYS);
        stats.days = (first..=today)
            .map(|day| {
                let mut bar = DayBar {
                    day,
                    ..Default::default()
                };
                for d in own().filter(|d| d.day == day) {
                    bar.plays += d.plays;
                    bar.seconds += d.seconds;
                }
                bar
            })
            .collect();
    }
    stats
}

/// Weekday, day of the month and month of a day since 1970.
pub fn date(day: u64) -> (&'static str, u64, &'static str) {
    const WEEK: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
        "January",
        "February",
    ];
    // Years that begin in March end with the day that leap years add.
    let shifted = day + 719_468;
    let of_era = shifted % 146_097;
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let of_month = of_year - (153 * month + 2) / 5 + 1;
    (
        WEEK[(day % 7) as usize],
        of_month,
        MONTHS[(month as usize).min(11)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LOCAL_SOURCE;

    fn track(id: &str, artist: &str, album: &str) -> Track {
        Track {
            id: id.into(),
            source: LOCAL_SOURCE.into(),
            artist: artist.into(),
            album_id: album.into(),
            genre: Some("Jazz".into()),
            duration: 120.0,
            ..Default::default()
        }
    }

    #[test]
    fn sums_up_by_artist_album_and_genre() {
        let month = 30 * 86_400;
        let now = 100 * month;
        let records = [
            Record::for_test(track("a", "Ada", "x"), 5, now - 6 * month),
            Record::for_test(track("b", "Bo", "y"), 2, now),
            Record::for_test(track("c", "ada feat. Cy", "x"), 1, now - month),
            Record::for_test(
                Track {
                    source: "server".into(),
                    ..track("d", "Dee", "z")
                },
                9,
                now,
            ),
        ];
        let all = collect(&records, &[], LOCAL_SOURCE, now, 3_000, false);
        assert_eq!((all.plays, all.songs, all.artists), (8, 3, 2));
        assert_eq!(all.seconds, 960.0);
        assert_eq!(all.top_artists[0].what.0, "Ada");
        assert_eq!(all.top_artists[0].plays, 6);
        assert_eq!(all.top_albums[0].what, "x");
        assert_eq!(all.genres.len(), 1);
        assert!(all.days.is_empty());

        let lately = collect(&records, &[], LOCAL_SOURCE, now, 3_000, true);
        assert_eq!(lately.top_artists[0].what.0, "Bo");
        assert_eq!(lately.top_songs[0].what.id, "b");
    }

    #[test]
    fn days_fill_the_chart() {
        let day = |day, source: &str, plays| Day {
            day,
            source: source.into(),
            plays,
            seconds: 60.0,
        };
        let days = [
            day(900, LOCAL_SOURCE, 1),
            day(1_000, LOCAL_SOURCE, 3),
            day(1_000, "server", 8),
        ];
        let stats = collect(&[], &days, LOCAL_SOURCE, 0, 1_001, false);
        assert_eq!(stats.since, 900);
        assert_eq!(stats.days.len(), DAYS as usize);
        assert_eq!(stats.days[0].day, 972);
        assert_eq!(stats.days[28].plays, 3);
        assert_eq!(stats.days[29].plays, 0);
    }

    #[test]
    fn dates_are_right() {
        assert_eq!(date(0), ("Thu", 1, "January"));
        assert_eq!(date(19_782), ("Thu", 29, "February"));
        assert_eq!(date(20_820), ("Sat", 2, "January"));
    }
}
