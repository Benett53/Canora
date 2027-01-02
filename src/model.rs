//! Types shared by every source: local files and servers alike.

use serde::{Deserialize, Serialize};

/// The id of the local library source. Servers use their configured id.
pub const LOCAL_SOURCE: &str = "local";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    /// Kilobits per second of the original file; `0` when unknown.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bitrate: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bit_depth: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub channels: u32,
    /// MusicBrainz recording id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
    /// When the track joined the library, in seconds since 1970; `0` when unknown.
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub added: u64,
    /// Plays the server has counted.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub plays: u32,
    /// ReplayGain in dB and the highest sample, where the server knows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak: Option<f64>,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn is_zero64(v: &u64) -> bool {
    *v == 0
}

/// A playlist as its source lists it; the tracks are loaded separately.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Playlist {
    pub id: String,
    pub source: String,
    pub name: String,
    pub track_count: u32,
    pub duration: f64,
    pub cover: Option<String>,
    /// `false` for playlists someone else owns on the server.
    pub editable: bool,
}

/// Seconds since 1970 of an ISO 8601 time such as `2024-03-01T18:20:05.123Z`.
/// Time zones other than UTC are taken as UTC; a day either way does not
/// matter for "recently added".
pub fn parse_date(text: &str) -> u64 {
    let num = |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse().ok() };
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else {
        return 0;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return 0;
    }
    let (h, min, s) = (
        num(11..13).unwrap_or(0),
        num(14..16).unwrap_or(0),
        num(17..19).unwrap_or(0),
    );
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + h * 3600 + min * 60 + s).max(0) as u64
}

/// What the user marked as a favourite in one source.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Liked {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
}

impl Album {
    /// Text the search looks at, folded.
    pub fn haystack(&self) -> String {
        fold(&format!("{} \u{1} {}", self.title, self.artist))
    }

    pub fn decade(&self) -> u32 {
        self.year / 10 * 10
    }
}

impl Track {
    /// "FLAC · 24 bit · 96 kHz · 2304 kbps", leaving out what is unknown.
    pub fn quality(&self) -> String {
        audio_line(
            self.format.as_deref(),
            self.bit_depth,
            self.sample_rate,
            self.bitrate,
        )
    }
}

pub fn audio_line(format: Option<&str>, bit_depth: u32, sample_rate: u32, bitrate: u32) -> String {
    let mut parts = Vec::new();
    if let Some(f) = format.filter(|f| !f.is_empty()) {
        parts.push(f.to_uppercase());
    }
    if bit_depth > 0 {
        parts.push(format!("{bit_depth} bit"));
    }
    if sample_rate > 0 {
        let khz = f64::from(sample_rate) / 1000.0;
        parts.push(if khz.fract() == 0.0 {
            format!("{khz:.0} kHz")
        } else {
            format!("{khz:.1} kHz")
        });
    }
    if bitrate > 0 {
        parts.push(format!("{bitrate} kbps"));
    }
    parts.join(" · ")
}

// --- Search --------------------------------------------------------------------

/// Lower case without accents, so "sigur ros" finds "Sigur Rós".
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        for lower in c.to_lowercase() {
            match strip_accent(lower) {
                Some(s) => out.push_str(s),
                None => out.push(lower),
            }
        }
    }
    out
}

fn strip_accent(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ț' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'þ' => "th",
        _ => return None,
    })
}

/// A typed query: every word has to turn up somewhere, exactly or with a
/// small typo.
pub struct Matcher {
    words: Vec<String>,
}

impl Matcher {
    pub fn new(query: &str) -> Self {
        Self {
            words: fold(query)
                .split(|c: char| c.is_whitespace())
                .filter(|w| !w.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Higher is better; `None` when a word is missing. `haystack` must come
    /// from [`fold`].
    pub fn score(&self, haystack: &str) -> Option<u32> {
        let mut total = 0;
        for word in &self.words {
            total += word_score(word, haystack)?;
        }
        Some(total)
    }
}

fn word_score(word: &str, haystack: &str) -> Option<u32> {
    if let Some(at) = haystack.find(word) {
        let starts_word = at == 0
            || !haystack[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        return Some(if starts_word { 4 } else { 2 });
    }
    let len = word.chars().count();
    if len < 4 {
        return None;
    }
    let allowed = if len >= 8 { 2 } else { 1 };
    let word: Vec<char> = word.chars().collect();
    let close = haystack
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .any(|candidate| {
            let candidate: Vec<char> = candidate.chars().collect();
            // Compare with the whole word and with its start, so a typo in
            // a word still being typed is forgiven too.
            let prefix = &candidate[..candidate.len().min(word.len())];
            (candidate.len().abs_diff(word.len()) <= allowed
                && distance(&word, &candidate, allowed) <= allowed)
                || (prefix.len() == word.len() && distance(&word, prefix, allowed) <= allowed)
        });
    close.then_some(1)
}

/// Edit distance with swapped neighbours counting once, giving up above `max`.
fn distance(a: &[char], b: &[char], max: usize) -> usize {
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let width = b.len() + 1;
    let mut rows = vec![vec![0usize; width]; 3];
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        let (cur, prev, prev2) = (i % 3, (i + 2) % 3, (i + 1) % 3);
        rows[cur][0] = i;
        let mut best = i;
        for j in 1..width {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (rows[prev][j] + 1)
                .min(rows[cur][j - 1] + 1)
                .min(rows[prev][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(rows[prev2][j - 2] + 1);
            }
            rows[cur][j] = v;
            best = best.min(v);
        }
        if best > max {
            return max + 1;
        }
    }
    rows[a.len() % 3][b.len()]
}

// --- Lyrics --------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    /// Seconds from the start; `0.0` for every line of unsynced lyrics.
    pub time: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
    /// Lines carry times and follow the music.
    pub synced: bool,
}

impl Lyrics {
    /// The line being sung at `position`, for synced lyrics.
    pub fn current(&self, position: f64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let i = self.lines.partition_point(|l| l.time <= position);
        i.checked_sub(1)
    }

    /// Lyrics from LRC text, or plain lines when the text has no times.
    pub fn parse(text: &str) -> Option<Lyrics> {
        let mut offset = 0.0;
        let mut timed = Vec::new();
        let mut plain = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            let mut rest = line;
            let mut times = Vec::new();
            while let Some(inner) = rest.strip_prefix('[') {
                let Some(end) = inner.find(']') else { break };
                let tag = &inner[..end];
                rest = &inner[end + 1..];
                if let Some(t) = lrc_time(tag) {
                    times.push(t);
                } else if let Some(v) = tag.strip_prefix("offset:") {
                    offset = v.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
                }
            }
            if times.is_empty() {
                // Metadata tags such as [ar:...] are dropped, text kept.
                if !line.starts_with('[') {
                    plain.push(line.to_string());
                }
                continue;
            }
            let words = strip_word_times(rest.trim());
            for t in times {
                timed.push(LyricLine {
                    time: t,
                    text: words.clone(),
                });
            }
        }
        if !timed.is_empty() {
            for line in &mut timed {
                // A positive offset shows lines earlier.
                line.time = (line.time - offset).max(0.0);
            }
            timed.sort_by(|a, b| a.time.total_cmp(&b.time));
            return Some(Lyrics {
                lines: timed,
                synced: true,
            });
        }
        while plain.last().is_some_and(|l| l.is_empty()) {
            plain.pop();
        }
        let first = plain.iter().position(|l| !l.is_empty())?;
        Some(Lyrics {
            lines: plain[first..]
                .iter()
                .map(|text| LyricLine {
                    time: 0.0,
                    text: text.clone(),
                })
                .collect(),
            synced: false,
        })
    }
}

/// "mm:ss", "mm:ss.xx" or "mm:ss:xx" in seconds.
fn lrc_time(tag: &str) -> Option<f64> {
    let (m, rest) = tag.split_once(':')?;
    let minutes: u32 = m.trim().parse().ok()?;
    let rest = rest.replacen(':', ".", 1);
    let seconds: f64 = rest.trim().parse().ok()?;
    (0.0..60.0)
        .contains(&seconds)
        .then(|| f64::from(minutes) * 60.0 + seconds)
}

/// Enhanced LRC marks single words with <mm:ss.xx>; only the text is kept.
fn strip_word_times(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        match rest[start..].find('>') {
            Some(end) if lrc_time(&rest[start + 1..start + end]).is_some() => {
                out.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            _ => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Artist {
    pub name: String,
    pub album_count: usize,
    pub track_count: u32,
    /// Genre of the first album that names one.
    pub genre: Option<String>,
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
            track_count: 0,
            genre: None,
            cover: None,
        });
        entry.album_count += 1;
        entry.track_count += album.track_count;
        if entry.genre.is_none() {
            entry.genre = album.genre.clone();
        }
        if entry.cover.is_none() {
            entry.cover = album.cover.clone();
        }
    }
    let mut artists: Vec<Artist> = map.into_values().collect();
    artists.sort_by_cached_key(|a| sort_key(&a.name));
    artists
}

/// Sort key that ignores a leading "The ", case and accents.
pub fn sort_key(text: &str) -> String {
    let lower = fold(text.trim());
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
    fn times_are_formatted() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
        assert_eq!(format_length(2880.0), "48 min");
        assert_eq!(format_length(4320.0), "1 h 12 min");
    }

    #[test]
    fn folding_drops_accents() {
        assert_eq!(fold("Sigur Rós"), "sigur ros");
        assert_eq!(fold("Björk – Straße"), "bjork – strasse");
    }

    #[test]
    fn matcher_forgives_typos_and_order() {
        let hay = fold("Paranoid Android \u{1} Radiohead \u{1} OK Computer");
        assert!(Matcher::new("radiohead android").score(&hay).is_some());
        assert!(Matcher::new("radiohaed").score(&hay).is_some());
        assert!(Matcher::new("andorid").score(&hay).is_some());
        assert!(Matcher::new("radi").score(&hay).is_some());
        assert!(Matcher::new("coldplay").score(&hay).is_none());
        assert!(Matcher::new("xyz").score(&hay).is_none());
        // Whole-word hits rank above typos.
        let exact = Matcher::new("android").score(&hay).unwrap();
        let typo = Matcher::new("andorid").score(&hay).unwrap();
        assert!(exact > typo);
    }

    #[test]
    fn lrc_is_parsed() {
        let text = "[ar:Someone]\n[offset:+500]\n[00:12.50]First\n[00:05.00][01:00.00]Chorus <00:05.50>word\n\n";
        let lyrics = Lyrics::parse(text).unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.lines[0].text, "Chorus word");
        assert!((lyrics.lines[0].time - 4.5).abs() < 1e-9);
        assert_eq!(lyrics.lines[1].text, "First");
        assert_eq!(lyrics.current(0.0), None);
        assert_eq!(lyrics.current(13.0), Some(1));
        assert_eq!(lyrics.current(500.0), Some(2));
    }

    #[test]
    fn plain_lyrics_are_kept() {
        let lyrics = Lyrics::parse("\nOne\n\nTwo\n").unwrap();
        assert!(!lyrics.synced);
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.current(10.0), None);
        assert!(Lyrics::parse("  \n").is_none());
    }

    #[test]
    fn audio_line_skips_unknowns() {
        assert_eq!(
            audio_line(Some("flac"), 24, 96000, 2304),
            "FLAC · 24 bit · 96 kHz · 2304 kbps"
        );
        assert_eq!(
            audio_line(Some("mp3"), 0, 44100, 320),
            "MP3 · 44.1 kHz · 320 kbps"
        );
        assert_eq!(audio_line(None, 0, 0, 0), "");
    }

    #[test]
    fn sort_key_skips_the() {
        assert_eq!(sort_key("The Beatles"), "beatles");
        assert_eq!(sort_key("Theatre"), "theatre");
    }

    #[test]
    fn dates_become_seconds() {
        assert_eq!(parse_date("1970-01-01T00:00:00Z"), 0);
        assert_eq!(parse_date("2024-03-01T18:20:05.123Z"), 1_709_317_205);
        assert_eq!(parse_date("2000-02-29"), 951_782_400);
        assert_eq!(parse_date("garbage"), 0);
    }
}
