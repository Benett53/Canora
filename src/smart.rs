//! Automatic playlists: rules instead of a list of tracks. They follow the
//! library, the listening history and the favourites.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::history::Record;
use crate::mix::Rng;
use crate::model::{Track, fold};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Played {
    #[default]
    Any,
    Never,
    /// At least once.
    Some,
    /// Five times or more.
    Often,
    /// Played before, but not in the last 60 days.
    LongAgo,
}

impl Played {
    pub const ALL: [Self; 5] = [
        Self::Any,
        Self::Never,
        Self::Some,
        Self::Often,
        Self::LongAgo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Never => "Never",
            Self::Some => "At least once",
            Self::Often => "Often",
            Self::LongAgo => "Not lately",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Order {
    /// Another selection every day.
    #[default]
    Daily,
    Added,
    MostPlayed,
    Year,
    Title,
}

impl Order {
    pub const ALL: [Self; 5] = [
        Self::Daily,
        Self::Added,
        Self::MostPlayed,
        Self::Year,
        Self::Title,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Daily => "Mixed daily",
            Self::Added => "Recently added",
            Self::MostPlayed => "Most played",
            Self::Year => "Newest first",
            Self::Title => "Title",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Smart {
    pub id: String,
    pub name: String,
    pub genre: Option<String>,
    /// Part of an artist's name; empty for any.
    pub artist: String,
    /// First and last year; `0` leaves that end open.
    pub from: u32,
    pub to: u32,
    /// Added within this many days; `0` for any time.
    pub added_days: u32,
    pub played: Played,
    pub liked: bool,
    pub order: Order,
    pub limit: u32,
}

impl Default for Smart {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            genre: None,
            artist: String::new(),
            from: 0,
            to: 0,
            added_days: 0,
            played: Played::Any,
            liked: false,
            order: Order::Daily,
            limit: 50,
        }
    }
}

impl Smart {
    /// "Rap · never played · added in the last 30 days"
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.liked {
            parts.push("favourites".to_string());
        }
        if let Some(g) = &self.genre {
            parts.push(g.clone());
        }
        if !self.artist.trim().is_empty() {
            parts.push(format!("artist “{}”", self.artist.trim()));
        }
        match (self.from, self.to) {
            (0, 0) => {}
            (f, 0) => parts.push(format!("from {f}")),
            (0, t) => parts.push(format!("until {t}")),
            (f, t) => parts.push(format!("{f}–{t}")),
        }
        match self.played {
            Played::Any => {}
            Played::Never => parts.push("never played".into()),
            Played::Some => parts.push("played".into()),
            Played::Often => parts.push("played often".into()),
            Played::LongAgo => parts.push("not played lately".into()),
        }
        if self.added_days > 0 {
            parts.push(format!("added in the last {} days", self.added_days));
        }
        if parts.is_empty() {
            parts.push("every song".into());
        }
        parts.join(" · ")
    }

    /// The tracks that fit right now. `records` may cover several sources.
    pub fn pick(
        &self,
        songs: Vec<Track>,
        records: &[Record],
        liked: &HashSet<String>,
        now: u64,
        day: u64,
    ) -> Vec<Track> {
        let source = songs.first().map(|t| t.source.clone()).unwrap_or_default();
        let known: HashMap<&str, &Record> = records
            .iter()
            .filter(|r| r.track.source == source)
            .map(|r| (r.track.id.as_str(), r))
            .collect();
        let plays = |t: &Track| known.get(t.id.as_str()).map_or(0, |r| r.plays).max(t.plays);
        let artist = fold(self.artist.trim());
        let mut found: Vec<Track> = songs
            .into_iter()
            .filter(|t| {
                (!self.liked || liked.contains(&t.id))
                    && self
                        .genre
                        .as_ref()
                        .is_none_or(|g| t.genre.as_ref().is_some_and(|x| x.eq_ignore_ascii_case(g)))
                    && (artist.is_empty()
                        || fold(&t.artist).contains(&artist)
                        || fold(&t.title).contains(&artist))
                    && (self.from == 0 || t.year >= self.from)
                    && (self.to == 0 || (t.year > 0 && t.year <= self.to))
                    && (self.added_days == 0
                        || t.added + u64::from(self.added_days) * 86_400 >= now)
                    && match self.played {
                        Played::Any => true,
                        Played::Never => plays(t) == 0,
                        Played::Some => plays(t) > 0,
                        Played::Often => plays(t) >= 5,
                        Played::LongAgo => known
                            .get(t.id.as_str())
                            .is_some_and(|r| r.plays > 0 && r.last + 60 * 86_400 < now),
                    }
            })
            .collect();
        match self.order {
            Order::Daily => {
                let mut rng =
                    Rng::seeded(crate::config::fnv(format!("{}{day}", self.id).as_bytes()));
                for i in (1..found.len()).rev() {
                    found.swap(i, (rng.next() % (i as u64 + 1)) as usize);
                }
            }
            Order::Added => found.sort_by_key(|t| std::cmp::Reverse(t.added)),
            Order::MostPlayed => found.sort_by_key(|t| std::cmp::Reverse(plays(t))),
            Order::Year => found.sort_by_key(|t| std::cmp::Reverse(t.year)),
            Order::Title => found.sort_by_cached_key(|t| crate::model::sort_key(&t.title)),
        }
        found.truncate(self.limit.max(1) as usize);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn song(id: &str, genre: &str, year: u32, added: u64) -> Track {
        Track {
            id: id.into(),
            source: "local".into(),
            title: id.into(),
            artist: format!("Artist {id}"),
            genre: Some(genre.into()),
            year,
            added,
            ..Default::default()
        }
    }

    fn ids(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn rules_combine() {
        let now = 1000 * DAY;
        let songs = vec![
            song("a", "Rap", 2021, now - DAY),
            song("b", "Rap", 2019, now - DAY),
            song("c", "Rap", 2022, now - 90 * DAY),
            song("d", "Jazz", 2022, now - DAY),
            song("e", "rap", 2023, now - DAY),
        ];
        let records = vec![Record::for_test(songs[4].clone(), 5, now - DAY)];
        let mut smart = Smart {
            genre: Some("Rap".into()),
            from: 2020,
            added_days: 30,
            order: Order::Title,
            ..Default::default()
        };
        let pick = |s: &Smart| s.pick(songs.clone(), &records, &HashSet::new(), now, 1);
        assert_eq!(ids(&pick(&smart)), ["a", "e"]);
        smart.played = Played::Never;
        assert_eq!(ids(&pick(&smart)), ["a"]);
        smart.played = Played::Often;
        assert_eq!(ids(&pick(&smart)), ["e"]);
        smart.liked = true;
        assert!(pick(&smart).is_empty());
        assert_eq!(
            smart.summary(),
            "favourites · Rap · from 2020 · played often · added in the last 30 days"
        );
    }

    #[test]
    fn the_daily_order_holds_for_a_day() {
        let songs: Vec<Track> = (0..40).map(|i| song(&i.to_string(), "Rap", 0, 0)).collect();
        let smart = Smart {
            id: "x".into(),
            limit: 10,
            ..Default::default()
        };
        let at = |now| {
            let t = smart.pick(songs.clone(), &[], &HashSet::new(), now, now / DAY);
            ids(&t).join(",")
        };
        assert_eq!(at(100 * DAY), at(100 * DAY + 5000));
        assert_ne!(at(100 * DAY), at(101 * DAY));
    }
}
