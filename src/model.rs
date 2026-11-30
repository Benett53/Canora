//! Types shared by every source: local files and servers alike.

use serde::{Deserialize, Serialize};

/// The id of the local library source. Servers use their configured id.
pub const LOCAL_SOURCE: &str = "local";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Source-specific id: a file path for local tracks, the server's id otherwise.
    pub id: String,
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    #[serde(default)]
    pub track_no: u32,
    #[serde(default)]
    pub disc_no: u32,
    /// Seconds; `0.0` when unknown.
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub year: u32,
    /// Cover id the source understands, if any.
    #[serde(default)]
    pub cover: Option<String>,
    /// File extension or container, used as a decoder hint.
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub source: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub year: u32,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub cover: Option<String>,
}

impl Album {
    /// Lower-cased title and artist, for searching.
    pub fn matches(&self, needle: &str) -> bool {
        contains_folded(&self.title, needle) || contains_folded(&self.artist, needle)
    }
}

impl Track {
    pub fn matches(&self, needle: &str) -> bool {
        contains_folded(&self.title, needle)
            || contains_folded(&self.artist, needle)
            || contains_folded(&self.album, needle)
    }
}

/// `needle` must already be lower case.
pub fn contains_folded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        // Avoids allocating for the common case.
        return haystack
            .as_bytes()
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()));
    }
    haystack.to_lowercase().contains(needle)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Artist {
    pub name: String,
    pub album_count: usize,
    /// Cover of one of the artist's albums, used as the portrait.
    pub cover: Option<String>,
}

/// Artists derived from an album list, sorted by name.
pub fn artists_of(albums: &[Album]) -> Vec<Artist> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, Artist> = BTreeMap::new();
    for album in albums {
        let key = album.artist.to_lowercase();
        let entry = map.entry(key).or_insert_with(|| Artist {
            name: album.artist.clone(),
            album_count: 0,
            cover: None,
        });
        entry.album_count += 1;
        if entry.cover.is_none() {
            entry.cover = album.cover.clone();
        }
    }
    map.into_values().collect()
}

/// Sort key that ignores a leading "The " and case.
pub fn sort_key(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    lower
        .strip_prefix("the ")
        .map(str::to_string)
        .unwrap_or(lower)
}

pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".into();
    }
    let total = seconds as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// "48 min" or "1 h 12 min".
pub fn format_length(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as u64;
    if minutes >= 60 {
        format!("{} h {} min", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} min")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_search_ignores_case() {
        assert!(contains_folded("Kind of Blue", "blue"));
        assert!(contains_folded("Sigur Rós", "rós"));
        assert!(contains_folded("SIGUR RÓS", "rós"));
        assert!(!contains_folded("Abbey Road", "blue"));
        assert!(contains_folded("anything", ""));
    }

    #[test]
    fn times_are_formatted() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
        assert_eq!(format_length(2880.0), "48 min");
        assert_eq!(format_length(4320.0), "1 h 12 min");
    }

    #[test]
    fn sort_key_skips_the() {
        assert_eq!(sort_key("The Beatles"), "beatles");
        assert_eq!(sort_key("Theatre"), "theatre");
    }
}
