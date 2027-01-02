//! Playlists of local files, kept as extended M3U files (`.m3u8`) so other
//! players can open them too.

use std::path::{Path, PathBuf};

use crate::config;
use crate::model::Track;

/// One line of a playlist: a file, with what `#EXTINF` said about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration: f64,
}

pub fn dir() -> PathBuf {
    config::config_dir().join("playlists")
}

/// Files Canora treats as playlists.
pub fn is_playlist(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("m3u8") || e.eq_ignore_ascii_case("m3u"))
}

/// A playlist id is a bare file name in [`dir`]; anything that could point
/// elsewhere is refused.
pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && !id.contains('/')
        && !id.contains('\0')
        && is_playlist(Path::new(id))
}

/// The playlist name shown for a file: its name without the extension.
pub fn name_of(id: &str) -> String {
    Path::new(id)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| id.to_string())
}

/// A file name for a playlist called `name`: no slashes, no leading dot,
/// no control characters, not overly long.
pub fn file_name(name: &str) -> String {
    let mut clean: String = name
        .trim()
        .chars()
        .map(|c| if c == '/' || c.is_control() { ' ' } else { c })
        .collect();
    clean = clean.trim().trim_start_matches('.').trim().to_string();
    if clean.is_empty() {
        clean = "Playlist".into();
    }
    // Leave room for the extension and a counter within 255 bytes.
    while clean.len() > 200 {
        clean.pop();
    }
    format!("{clean}.m3u8")
}

pub fn parse(text: &str, base: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    let mut info: Option<(f64, Option<String>, Option<String>)> = None;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (length, title) = rest.split_once(',').unwrap_or((rest, ""));
            let length = length
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<f64>().ok())
                .filter(|n| *n > 0.0)
                .unwrap_or(0.0);
            let title = title.trim();
            let (artist, title) = match title.split_once(" - ") {
                Some((a, t)) => (Some(a.trim().to_string()), t.trim().to_string()),
                None => (None, title.to_string()),
            };
            info = Some((length, (!title.is_empty()).then_some(title), artist));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // URLs and other schemes are not local files.
        let path = if let Some(p) = line.strip_prefix("file://") {
            PathBuf::from(percent_decode(p))
        } else if line.contains("://") {
            info = None;
            continue;
        } else {
            let p = PathBuf::from(line);
            if p.is_absolute() { p } else { base.join(p) }
        };
        let (duration, title, artist) = info.take().unwrap_or((0.0, None, None));
        items.push(Item {
            path,
            title,
            artist,
            duration,
        });
    }
    items
}

pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

pub fn write(tracks: &[Track]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for t in tracks {
        let clean = |s: &str| s.replace(['\n', '\r'], " ");
        let length = if t.duration > 0.0 {
            t.duration.round() as i64
        } else {
            -1
        };
        if t.artist.is_empty() {
            out.push_str(&format!("#EXTINF:{length},{}\n", clean(&t.title)));
        } else {
            out.push_str(&format!(
                "#EXTINF:{length},{} - {}\n",
                clean(&t.artist),
                clean(&t.title)
            ));
        }
        out.push_str(&clean(&t.id));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_extended_and_plain_lines() {
        let text = "#EXTM3U\n#EXTINF:201,Marlow Vane - Opening\n/m/a/1.flac\n\
                    relative/2.mp3\nhttp://radio.example/stream\n\
                    file:///m/b/s%C3%A9.ogg\n";
        let items = parse(text, Path::new("/lists"));
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title.as_deref(), Some("Opening"));
        assert_eq!(items[0].artist.as_deref(), Some("Marlow Vane"));
        assert_eq!(items[0].duration, 201.0);
        assert_eq!(items[1].path, PathBuf::from("/lists/relative/2.mp3"));
        assert_eq!(items[1].title, None);
        assert_eq!(items[2].path, PathBuf::from("/m/b/sé.ogg"));
    }

    #[test]
    fn writing_and_reading_round_trips() {
        let tracks = vec![Track {
            id: "/m/a/1.flac".into(),
            title: "One\nTwo".into(),
            artist: "A".into(),
            duration: 99.6,
            ..Default::default()
        }];
        let text = write(&tracks);
        assert!(text.starts_with("#EXTM3U\n#EXTINF:100,A - One Two\n"));
        let items = parse(&text, Path::new("/"));
        assert_eq!(items[0].path, PathBuf::from("/m/a/1.flac"));
    }

    #[test]
    fn names_are_safe_file_names() {
        assert_eq!(file_name(" Road/trip "), "Road trip.m3u8");
        assert_eq!(file_name("..hidden"), "hidden.m3u8");
        assert_eq!(file_name("   "), "Playlist.m3u8");
        assert!(is_safe_id("Road trip.m3u8"));
        assert!(!is_safe_id("../x.m3u8"));
        assert!(!is_safe_id(".x.m3u8"));
        assert!(!is_safe_id("x.txt"));
        assert_eq!(name_of("Road trip.m3u8"), "Road trip");
    }
}
