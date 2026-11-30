//! The local library: music folders scanned into an index.
//!
//! Tags are read in parallel. The index is cached, and a rescan only reads
//! files whose size or modification time changed, so starting with a large
//! library is quick.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use lofty::config::ParseOptions;
use lofty::prelude::*;
use lofty::probe::Probe;
use serde::{Deserialize, Serialize};

use crate::config::{self, StreamQuality, fnv};
use crate::model::{Album, LOCAL_SOURCE, Track, sort_key};
use crate::source::{Backend, MediaInput, Result};

/// Formats the decoder plays. Opus is missing from it, so it is not listed.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "m4a", "m4b", "mp4", "aac", "wav", "aif", "aiff", "caf", "mka",
    "alac",
];
const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    mtime: u64,
    size: u64,
    title: String,
    artist: String,
    album: String,
    album_artist: Option<String>,
    track_no: u32,
    disc_no: u32,
    duration: f64,
    year: u32,
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Contents {
    entries: Vec<Entry>,
    albums: Vec<Album>,
    tracks_by_album: HashMap<String, Vec<Track>>,
    known: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct LocalLibrary {
    contents: RwLock<Contents>,
}

fn index_path() -> PathBuf {
    config::cache_dir().join("library.json")
}

impl LocalLibrary {
    /// The library as cached by the last scan.
    pub fn from_cache() -> Self {
        let entries = std::fs::read(index_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<IndexFile>(&b).ok())
            .filter(|f| f.version == INDEX_VERSION)
            .map(|f| f.entries)
            .unwrap_or_default();
        let library = Self::default();
        library.replace(entries);
        library
    }

    fn replace(&self, entries: Vec<Entry>) {
        let contents = build(entries);
        if let Ok(mut current) = self.contents.write() {
            *current = contents;
        }
    }

    /// Scan `folders` and swap in the result. `progress` gets the number of
    /// files looked at so far. Returns the number of tracks.
    pub fn rescan(&self, folders: &[PathBuf], progress: &(dyn Fn(usize) + Sync)) -> usize {
        let previous: HashMap<PathBuf, Entry> = self
            .contents
            .read()
            .map(|c| {
                c.entries
                    .iter()
                    .map(|e| (e.path.clone(), e.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let mut files = Vec::new();
        let mut visited = HashSet::new();
        for folder in folders {
            walk(folder, &mut files, &mut visited, 0);
        }
        files.sort();
        files.dedup();

        let done = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 8);
        let chunk = files.len().div_ceil(threads).max(1);
        let mut entries: Vec<Entry> = std::thread::scope(|scope| {
            let handles: Vec<_> = files
                .chunks(chunk)
                .map(|part| {
                    let previous = &previous;
                    let done = &done;
                    scope.spawn(move || {
                        let mut out = Vec::with_capacity(part.len());
                        for path in part {
                            if let Some(entry) = entry_for(path, previous.get(path)) {
                                out.push(entry);
                            }
                            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                            if n.is_multiple_of(200) {
                                progress(n);
                            }
                        }
                        out
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let count = entries.len();

        let file = IndexFile {
            version: INDEX_VERSION,
            entries,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = config::write_private(&index_path(), &bytes);
        }
        self.replace(file.entries);
        count
    }
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, visited: &mut HashSet<(u64, u64)>, depth: usize) {
    use std::os::unix::fs::MetadataExt;
    if depth > 24 {
        return;
    }
    // Following symlinks is allowed, loops are not.
    let Ok(meta) = std::fs::metadata(dir) else {
        return;
    };
    if !visited.insert((meta.dev(), meta.ino())) {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            walk(&path, out, visited, depth + 1);
        } else if meta.is_file() && is_audio(&path) && path.to_str().is_some() {
            out.push(path);
        }
    }
}

fn entry_for(path: &Path, previous: Option<&Entry>) -> Option<Entry> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let size = meta.len();
    if let Some(prev) = previous
        && prev.mtime == mtime
        && prev.size == size
    {
        return Some(prev.clone());
    }
    Some(read_tags(path, mtime, size))
}

fn read_tags(path: &Path, mtime: u64, size: u64) -> Entry {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut entry = Entry {
        path: path.to_path_buf(),
        mtime,
        size,
        title: stem,
        artist: String::new(),
        album: folder,
        album_artist: None,
        track_no: 0,
        disc_no: 0,
        duration: 0.0,
        year: 0,
    };

    let file = Probe::open(path)
        .map(|p| p.options(ParseOptions::new().read_cover_art(false)))
        .and_then(|p| p.guess_file_type().map_err(Into::into))
        .and_then(|p| p.read());
    let Ok(file) = file else { return entry };

    entry.duration = file.properties().duration().as_secs_f64();
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        let clean = |s: Option<std::borrow::Cow<'_, str>>| {
            s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
        };
        if let Some(title) = clean(tag.title()) {
            entry.title = title;
        }
        if let Some(artist) = clean(tag.artist()) {
            entry.artist = artist;
        }
        if let Some(album) = clean(tag.album()) {
            entry.album = album;
        }
        entry.album_artist = tag
            .get_string(ItemKey::AlbumArtist)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        entry.track_no = tag.track().unwrap_or(0);
        entry.disc_no = tag.disk().unwrap_or(0);
        entry.year = tag.date().map_or(0, |d| u32::from(d.year));
    }
    entry
}

fn build(entries: Vec<Entry>) -> Contents {
    struct Group {
        title: String,
        album_artist: Option<String>,
        artists: Vec<String>,
        tracks: Vec<Track>,
        year: u32,
    }

    let mut groups: HashMap<String, Group> = HashMap::new();
    let mut known = HashSet::with_capacity(entries.len());
    for e in &entries {
        known.insert(e.path.clone());
        // With an album artist the album is that artist's, wherever its
        // files are. Without one, a folder keeps compilations together.
        let key = match &e.album_artist {
            Some(aa) => format!("{}\u{0}{}", aa.to_lowercase(), e.album.to_lowercase()),
            None => format!(
                "{}\u{0}{}",
                e.album.to_lowercase(),
                e.path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
        };
        let id = format!("{:016x}", fnv(key.as_bytes()));
        let group = groups.entry(id.clone()).or_insert_with(|| Group {
            title: e.album.clone(),
            album_artist: e.album_artist.clone(),
            artists: Vec::new(),
            tracks: Vec::new(),
            year: 0,
        });
        if !e.artist.is_empty() && !group.artists.contains(&e.artist) {
            group.artists.push(e.artist.clone());
        }
        group.year = group.year.max(e.year);
        let path = e.path.to_string_lossy().into_owned();
        group.tracks.push(Track {
            id: path.clone(),
            source: LOCAL_SOURCE.into(),
            title: e.title.clone(),
            artist: if e.artist.is_empty() {
                "Unknown artist".into()
            } else {
                e.artist.clone()
            },
            album: e.album.clone(),
            album_id: id,
            track_no: e.track_no,
            disc_no: e.disc_no,
            duration: e.duration,
            year: e.year,
            cover: Some(path),
            format: e
                .path
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase()),
        });
    }

    let mut albums = Vec::with_capacity(groups.len());
    let mut tracks_by_album = HashMap::with_capacity(groups.len());
    for (id, mut group) in groups {
        group.tracks.sort_by(|a, b| {
            (a.disc_no, a.track_no, &a.title).cmp(&(b.disc_no, b.track_no, &b.title))
        });
        let artist = match group.album_artist {
            Some(aa) => aa,
            None => match group.artists.len() {
                0 => "Unknown artist".into(),
                1 => group.artists[0].clone(),
                _ => "Various artists".into(),
            },
        };
        // The cover is looked up lazily from the first track's tags or
        // folder; the album id points the cover loader at that file.
        let cover = group.tracks.first().and_then(|t| t.cover.clone());
        for t in &mut group.tracks {
            t.cover = cover.clone();
        }
        albums.push(Album {
            id: id.clone(),
            source: LOCAL_SOURCE.into(),
            title: group.title,
            artist,
            year: group.year,
            track_count: group.tracks.len() as u32,
            duration: group.tracks.iter().map(|t| t.duration).sum(),
            cover,
        });
        tracks_by_album.insert(id, group.tracks);
    }
    albums.sort_by_cached_key(|a| (sort_key(&a.artist), a.year, sort_key(&a.title)));

    Contents {
        entries,
        albums,
        tracks_by_album,
        known,
    }
}

/// Names a cover image in an album folder usually has.
const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart", "artwork"];
const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp"];

fn folder_image(dir: &Path) -> Option<PathBuf> {
    let mut images: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
        })
        .collect();
    images.sort();
    let named = images.iter().find(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| COVER_NAMES.iter().any(|n| s.eq_ignore_ascii_case(n)))
    });
    named.or(images.first()).cloned()
}

fn embedded_picture(path: &Path) -> Option<Vec<u8>> {
    use lofty::picture::PictureType;
    let file = Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    let picture = tag
        .get_picture_type(PictureType::CoverFront)
        .or_else(|| tag.pictures().first())?;
    Some(picture.data().to_vec())
}

impl Backend for LocalLibrary {
    fn albums(&self) -> Result<Vec<Album>> {
        Ok(self
            .contents
            .read()
            .map(|c| c.albums.clone())
            .unwrap_or_default())
    }

    fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        Ok(self
            .contents
            .read()
            .ok()
            .and_then(|c| c.tracks_by_album.get(album_id).cloned())
            .unwrap_or_default())
    }

    fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let needle = query.to_lowercase();
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        let mut found: Vec<Track> = contents
            .tracks_by_album
            .values()
            .flatten()
            .filter(|t| t.matches(&needle))
            .take(300)
            .cloned()
            .collect();
        found.sort_by_cached_key(|t| {
            (
                sort_key(&t.artist),
                sort_key(&t.album),
                t.disc_no,
                t.track_no,
            )
        });
        Ok(found)
    }

    fn cover(&self, cover: &str, _size: u32) -> Result<Vec<u8>> {
        let path = PathBuf::from(cover);
        // Only files that are part of the library are opened.
        let known = self
            .contents
            .read()
            .map(|c| c.known.contains(&path))
            .unwrap_or(false);
        if !known {
            return Err("not in the library".into());
        }
        if let Some(bytes) = embedded_picture(&path) {
            return Ok(bytes);
        }
        let image = path.parent().and_then(folder_image).ok_or("no cover")?;
        let meta = std::fs::metadata(&image).map_err(|e| e.to_string())?;
        if meta.len() > 32 * 1024 * 1024 {
            return Err("cover image too large".into());
        }
        std::fs::read(&image).map_err(|e| e.to_string())
    }

    fn open(&self, track: &Track, _quality: StreamQuality) -> Result<MediaInput> {
        let path = PathBuf::from(&track.id);
        let known = self
            .contents
            .read()
            .map(|c| c.known.contains(&path))
            .unwrap_or(false);
        if !known {
            return Err("the file is no longer in the library".into());
        }
        let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        let len = file.metadata().map(|m| m.len()).ok();
        Ok(MediaInput {
            reader: Box::new(std::io::BufReader::with_capacity(256 * 1024, file)),
            len,
            hint: track.format.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, album: &str, artist: &str, aa: Option<&str>, n: u32) -> Entry {
        Entry {
            path: PathBuf::from(path),
            mtime: 0,
            size: 0,
            title: format!("t{n}"),
            artist: artist.into(),
            album: album.into(),
            album_artist: aa.map(Into::into),
            track_no: n,
            disc_no: 1,
            duration: 100.0,
            year: 2001,
        }
    }

    #[test]
    fn groups_albums_and_names_compilations() {
        let contents = build(vec![
            entry("/m/a/2.flac", "Alpha", "X", None, 2),
            entry("/m/a/1.flac", "Alpha", "X", None, 1),
            entry("/m/c/1.flac", "Comp", "Y", None, 1),
            entry("/m/c/2.flac", "Comp", "Z", None, 2),
            entry("/m/d1/1.flac", "Big", "Q", Some("Q"), 1),
            entry("/m/d2/1.flac", "Big", "Q", Some("Q"), 2),
        ]);
        assert_eq!(contents.albums.len(), 3);
        let comp = contents.albums.iter().find(|a| a.title == "Comp").unwrap();
        assert_eq!(comp.artist, "Various artists");
        let big = contents.albums.iter().find(|a| a.title == "Big").unwrap();
        assert_eq!(big.track_count, 2);
        let alpha = contents.albums.iter().find(|a| a.title == "Alpha").unwrap();
        let tracks = &contents.tracks_by_album[&alpha.id];
        assert_eq!(tracks[0].title, "t1");
        assert_eq!(alpha.duration, 200.0);
    }

    #[test]
    fn audio_files_are_recognised() {
        assert!(is_audio(Path::new("/x/a.FLAC")));
        assert!(is_audio(Path::new("/x/a.mp3")));
        assert!(!is_audio(Path::new("/x/a.jpg")));
        assert!(!is_audio(Path::new("/x/noext")));
    }
}
