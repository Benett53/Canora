//! The local library: music folders scanned into an index.
//!
//! Tags are read in parallel. The index is cached, and a rescan only reads
//! files whose size or modification time changed, so starting with a large
//! library is quick.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::UNIX_EPOCH;

use lofty::config::ParseOptions;
use lofty::prelude::*;
use lofty::probe::Probe;
use serde::{Deserialize, Serialize};

use crate::config::{self, StreamQuality, fnv};
use crate::discover::Graph;
use crate::m3u;
use crate::mix::{self, Candidate, Rng, Seed};
use crate::model::{Album, LOCAL_SOURCE, Liked, Lyrics, Matcher, Playlist, Track, sort_key};
use crate::source::{Backend, Favourite, MediaInput, Result};

/// Formats the decoder plays. Opus is missing from it, so it is not listed.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "m4a", "m4b", "mp4", "aac", "wav", "aif", "aiff", "caf", "mka",
    "alac",
];
/// Files taken from one opening of a folder or playlist.
const MAX_OPENED: usize = 5_000;
/// Version 2 added genre, audio properties and MusicBrainz ids; version 3
/// reads years and genre lists that version 2 missed.
const INDEX_VERSION: u32 = 3;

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
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    bitrate: u32,
    #[serde(default)]
    sample_rate: u32,
    #[serde(default)]
    bit_depth: u32,
    #[serde(default)]
    channels: u32,
    #[serde(default)]
    mbid: Option<String>,
}

impl Entry {
    /// The track as the file describes it, without album page and cover.
    fn track(&self) -> Track {
        Track {
            id: self.path.to_string_lossy().into_owned(),
            source: LOCAL_SOURCE.into(),
            title: self.title.clone(),
            artist: if self.artist.is_empty() {
                "Unknown artist".into()
            } else {
                self.artist.clone()
            },
            album: self.album.clone(),
            track_no: self.track_no,
            disc_no: self.disc_no,
            duration: self.duration,
            year: self.year,
            format: self
                .path
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase()),
            genre: self.genre.clone(),
            bitrate: self.bitrate,
            sample_rate: self.sample_rate,
            bit_depth: self.bit_depth,
            channels: self.channels,
            mbid: self.mbid.clone(),
            added: self.mtime,
            ..Default::default()
        }
    }
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    entries: Vec<Entry>,
}

/// The scanned library. Every track is stored once, as its index entry;
/// albums refer to entries by position and `Track` values are made only
/// when asked for, which keeps large libraries small in memory.
#[derive(Default)]
struct Contents {
    /// Sorted by path, so a path is found by binary search.
    entries: Vec<Entry>,
    albums: Vec<Album>,
    /// Entry positions of each album, in playing order.
    members: HashMap<String, Vec<u32>>,
    /// Album position of each entry.
    album_of: Vec<u32>,
    /// Folded search text of each entry.
    search: Vec<String>,
    /// Who works with whom, made when the Auto DJ first asks.
    graph: OnceLock<Graph>,
}

/// Favourites as stored: file paths and album ids, oldest first.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct LikedFile {
    tracks: Vec<String>,
    albums: Vec<String>,
}

impl Contents {
    fn graph(&self) -> &Graph {
        self.graph.get_or_init(|| {
            Graph::new(
                self.entries
                    .iter()
                    .map(|e| (e.artist.as_str(), e.title.as_str())),
            )
        })
    }

    fn position(&self, path: &Path) -> Option<usize> {
        self.entries
            .binary_search_by(|e| e.path.as_path().cmp(path))
            .ok()
    }

    fn knows(&self, path: &Path) -> bool {
        self.position(path).is_some()
    }

    fn track(&self, i: usize) -> Option<Track> {
        let e = self.entries.get(i)?;
        let album = self.albums.get(*self.album_of.get(i)? as usize)?;
        Some(Track {
            album_id: album.id.clone(),
            // The cover is looked up lazily from the album's first file.
            cover: album.cover.clone(),
            ..e.track()
        })
    }

    /// The track at `path`, or what the playlist said about a file that is
    /// not in the library (any more).
    fn track_or_item(&self, item: &m3u::Item) -> Track {
        if let Some(track) = self.position(&item.path).and_then(|i| self.track(i)) {
            return track;
        }
        let stem = item
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Track {
            id: item.path.to_string_lossy().into_owned(),
            source: LOCAL_SOURCE.into(),
            title: item.title.clone().unwrap_or(stem),
            artist: item.artist.clone().unwrap_or_default(),
            duration: item.duration,
            format: item
                .path
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase()),
            ..Default::default()
        }
    }

    fn summary(&self, id: &str, items: &[m3u::Item]) -> Playlist {
        let duration = items
            .iter()
            .map(|item| match self.position(&item.path) {
                Some(i) => self.entries[i].duration,
                None => item.duration,
            })
            .sum();
        let cover = items.iter().find_map(|item| {
            let i = self.position(&item.path)?;
            self.albums
                .get(*self.album_of.get(i)? as usize)?
                .cover
                .clone()
        });
        Playlist {
            id: id.to_string(),
            source: LOCAL_SOURCE.into(),
            name: m3u::name_of(id),
            track_count: items.len() as u32,
            duration,
            cover,
            editable: true,
        }
    }
}

fn read_playlist(dir: &Path, id: &str) -> Result<Vec<m3u::Item>> {
    if !m3u::is_safe_id(id) {
        return Err("not a playlist".into());
    }
    let path = dir.join(id);
    let meta = std::fs::metadata(&path).map_err(|_| "the playlist is gone")?;
    if meta.len() > 16 * 1024 * 1024 {
        return Err("the playlist file is too large".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(m3u::parse(&String::from_utf8_lossy(&bytes), dir))
}

#[derive(Default)]
pub struct LocalLibrary {
    contents: RwLock<Contents>,
    /// Where playlists live; empty means the usual folder (tests set it).
    playlist_dir: PathBuf,
    /// Held while the favourites file changes.
    liked: Mutex<()>,
}

fn index_path() -> PathBuf {
    config::cache_dir().join("library.json")
}

fn cached_entries() -> Vec<Entry> {
    let Some(file) = std::fs::read(index_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<IndexFile>(&b).ok())
        .filter(|f| f.version <= INDEX_VERSION)
    else {
        return Vec::new();
    };
    let mut entries = file.entries;
    if file.version < INDEX_VERSION {
        // Shown right away, read again by the next scan.
        for e in &mut entries {
            e.mtime = 0;
        }
    }
    entries
}

/// Hand memory freed after a scan back to the system. glibc keeps it
/// otherwise, and the process looks larger than it is.
pub fn release_memory() {
    // SAFETY: malloc_trim only walks the allocator's own free lists.
    unsafe {
        libc::malloc_trim(0);
    }
}

impl LocalLibrary {
    fn liked_path(&self) -> PathBuf {
        self.playlist_dir()
            .parent()
            .map(|p| p.join("favourites.json"))
            .unwrap_or_default()
    }

    fn read_liked(&self) -> LikedFile {
        std::fs::read(self.liked_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn playlist_dir(&self) -> PathBuf {
        if self.playlist_dir.as_os_str().is_empty() {
            m3u::dir()
        } else {
            self.playlist_dir.clone()
        }
    }

    /// The library as cached by the last scan. It is read in the background;
    /// until that is done everything that asks for its contents waits.
    pub fn from_cache() -> Arc<Self> {
        let library = Arc::new(Self::default());
        let (held, ready) = std::sync::mpsc::channel();
        let worker = library.clone();
        let _ = std::thread::Builder::new()
            .name("canora-index".into())
            .spawn(move || {
                let Ok(mut contents) = worker.contents.write() else {
                    return;
                };
                let _ = held.send(());
                let read = crate::decode::guarded(|| Ok(build(cached_entries())));
                *contents = read.unwrap_or_default();
                drop(contents);
                release_memory();
            });
        // Only until the thread has the lock.
        let _ = ready.recv();
        library
    }

    /// Whether the player may touch this file: one of the library, or music
    /// from elsewhere that was opened by hand or is part of a playlist.
    /// Devices, pipes and other kinds of files stay closed.
    fn may_read(&self, path: &Path) -> bool {
        let known = self.contents.read().is_ok_and(|c| c.knows(path));
        known || (is_audio(path) && path.metadata().is_ok_and(|m| m.is_file()))
    }

    /// The music behind files, folders and playlists someone opened, in
    /// order, and how many of them cannot be played.
    pub fn open_files(&self, paths: &[PathBuf]) -> (Vec<Track>, usize) {
        let mut files = Vec::new();
        let mut refused = 0;
        for path in paths {
            if path.is_dir() {
                let mut inside = Vec::new();
                walk(path, &mut inside, &mut HashSet::new(), 0);
                inside.sort();
                files.append(&mut inside);
            } else if m3u::is_playlist(path) {
                let base = path.parent().unwrap_or(Path::new("/"));
                let small = path
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() < 4 << 20);
                match small.then(|| std::fs::read(path)) {
                    Some(Ok(bytes)) => files.extend(
                        m3u::parse(&String::from_utf8_lossy(&bytes), base)
                            .into_iter()
                            .map(|item| item.path),
                    ),
                    _ => refused += 1,
                }
            } else {
                files.push(path.clone());
            }
        }
        files.truncate(MAX_OPENED);
        let mut tracks = Vec::with_capacity(files.len());
        for path in files {
            let known = self.contents.read().ok().and_then(|contents| {
                let path = path.as_path();
                let there = contents.position(path).or_else(|| {
                    // The library may list it below the real folder.
                    contents.position(&path.canonicalize().ok()?)
                });
                contents.track(there?)
            });
            if known.is_some() {
                tracks.extend(known);
            } else if self.may_read(&path)
                && path.to_str().is_some()
                && let Some(entry) = entry_for(&path, None)
            {
                let cover = Some(path.to_string_lossy().into_owned());
                tracks.push(Track {
                    cover,
                    ..entry.track()
                });
            } else {
                refused += 1;
            }
        }
        (tracks, refused)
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
        let mut files = Vec::new();
        let mut visited = HashSet::new();
        for folder in folders {
            walk(folder, &mut files, &mut visited, 0);
        }
        files.sort();
        files.dedup();

        let done = AtomicUsize::new(0);
        let read = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 8);
        let chunk = files.len().div_ceil(threads).max(1);
        let (mut entries, before) = {
            // Unchanged files are taken from the current index; reading it
            // in place avoids a second copy of the whole library.
            let Ok(current) = self.contents.read() else {
                return 0;
            };
            let previous: HashMap<&Path, &Entry> = current
                .entries
                .iter()
                .map(|e| (e.path.as_path(), e))
                .collect();
            let entries: Vec<Entry> = std::thread::scope(|scope| {
                let handles: Vec<_> = files
                    .chunks(chunk)
                    .map(|part| {
                        let (previous, done, read) = (&previous, &done, &read);
                        scope.spawn(move || {
                            let mut out = Vec::with_capacity(part.len());
                            for path in part {
                                let old = previous.get(path.as_path()).copied();
                                if let Some(entry) = entry_for(path, old) {
                                    if old.is_none_or(|o| {
                                        (o.mtime, o.size) != (entry.mtime, entry.size)
                                    }) {
                                        read.fetch_add(1, Ordering::Relaxed);
                                    }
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
            (entries, current.entries.len())
        };
        drop(files);
        let count = entries.len();
        // Nothing new, changed or gone: keep what is there.
        if read.load(Ordering::Relaxed) == 0 && count == before {
            return count;
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));

        let file = IndexFile {
            version: INDEX_VERSION,
            entries,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = config::write_private(&index_path(), &bytes);
        }
        self.replace(file.entries);
        release_memory();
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
    // A file the tag reader cannot cope with is listed by its name.
    let tags = crate::decode::guarded(|| Ok(read_tags(path, mtime, size)));
    Some(tags.unwrap_or_else(|_| bare_entry(path, mtime, size)))
}

/// What the path alone says about a file.
fn bare_entry(path: &Path, mtime: u64, size: u64) -> Entry {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Entry {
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
        genre: None,
        bitrate: 0,
        sample_rate: 0,
        bit_depth: 0,
        channels: 0,
        mbid: None,
    }
}

fn read_tags(path: &Path, mtime: u64, size: u64) -> Entry {
    let mut entry = bare_entry(path, mtime, size);
    let file = Probe::open(path)
        .map(|p| p.options(ParseOptions::new().read_cover_art(false)))
        .and_then(|p| p.guess_file_type().map_err(Into::into))
        .and_then(|p| p.read());
    let Ok(file) = file else { return entry };

    let properties = file.properties();
    entry.duration = properties.duration().as_secs_f64();
    entry.bitrate = properties.audio_bitrate().unwrap_or(0);
    entry.sample_rate = properties.sample_rate().unwrap_or(0);
    entry.bit_depth = properties.bit_depth().map_or(0, u32::from);
    entry.channels = properties.channels().map_or(0, u32::from);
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
        entry.year = file
            .tags()
            .iter()
            .find_map(|t| t.date())
            .map(|d| u32::from(d.year))
            .unwrap_or_else(|| full_date_year(path));
        entry.genre = clean(tag.genre()).map(|g| tidy_genre(&g));
        entry.mbid = tag
            .get_string(ItemKey::MusicBrainzRecordingId)
            .map(|s| s.trim().to_string())
            .filter(|s| is_mbid(s));
    }
    entry
}

/// The year of an ID3v2.3 tag that holds a full date. lofty drops those while
/// converting the tag to version 2.4, so they are read without converting.
fn full_date_year(path: &Path) -> u32 {
    let mp3 = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    if !mp3 {
        return 0;
    }
    let options = ParseOptions::new()
        .read_cover_art(false)
        .read_properties(false)
        .implicit_conversions(false);
    Probe::open(path)
        .map(|p| p.options(options))
        .and_then(|p| p.guess_file_type().map_err(Into::into))
        .and_then(|p| p.read())
        .ok()
        .and_then(|f| f.tags().iter().find_map(|t| t.date()))
        .map_or(0, |d| u32::from(d.year))
}

/// Genres arrive as "(17)Rock", "Rock\0Pop" or "Rap, Music, Hip-Hop"; keep the
/// first name that says something.
fn tidy_genre(genre: &str) -> String {
    let first = genre
        .split(['\0', ';', '/', ','])
        .map(str::trim)
        .find(|g| !g.is_empty() && !g.eq_ignore_ascii_case("music"))
        .unwrap_or(genre.trim());
    let name = first
        .trim_start_matches(|c: char| c == '(' || c.is_ascii_digit() || c == ')')
        .trim();
    let name = if name.is_empty() { first } else { name };
    name.chars().take(60).collect()
}

pub fn is_mbid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn build(mut entries: Vec<Entry>) -> Contents {
    struct Group {
        title: String,
        album_artist: Option<String>,
        artists: Vec<String>,
        members: Vec<u32>,
        year: u32,
        genres: HashMap<String, usize>,
    }

    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.dedup_by(|a, b| a.path == b.path);
    let mut groups: HashMap<String, Group> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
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
        let group = groups.entry(id).or_insert_with(|| Group {
            title: e.album.clone(),
            album_artist: e.album_artist.clone(),
            artists: Vec::new(),
            members: Vec::new(),
            year: 0,
            genres: HashMap::new(),
        });
        if !e.artist.is_empty() && !group.artists.contains(&e.artist) {
            group.artists.push(e.artist.clone());
        }
        group.year = group.year.max(e.year);
        if let Some(genre) = &e.genre {
            *group.genres.entry(genre.clone()).or_default() += 1;
        }
        group.members.push(i as u32);
    }

    let mut albums: Vec<(Album, Vec<u32>)> = Vec::with_capacity(groups.len());
    for (id, mut group) in groups {
        group.members.sort_by(|&a, &b| {
            let (a, b) = (&entries[a as usize], &entries[b as usize]);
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
        // The album's first file leads the cover loader to tags or folder.
        let cover = group
            .members
            .first()
            .map(|&i| entries[i as usize].path.to_string_lossy().into_owned());
        // The genre most of the album's tracks carry.
        let genre = group
            .genres
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(g, _)| g);
        let duration = group
            .members
            .iter()
            .map(|&i| entries[i as usize].duration)
            .sum();
        albums.push((
            Album {
                id,
                source: LOCAL_SOURCE.into(),
                title: group.title,
                artist,
                year: group.year,
                track_count: group.members.len() as u32,
                duration,
                cover,
                genre,
            },
            group.members,
        ));
    }
    albums.sort_by_cached_key(|(a, _)| (sort_key(&a.artist), a.year, sort_key(&a.title)));

    let mut album_of = vec![0u32; entries.len()];
    let mut members = HashMap::with_capacity(albums.len());
    let mut list = Vec::with_capacity(albums.len());
    for (n, (album, m)) in albums.into_iter().enumerate() {
        for &i in &m {
            album_of[i as usize] = n as u32;
        }
        members.insert(album.id.clone(), m);
        list.push(album);
    }
    let search = entries
        .iter()
        .map(|e| crate::model::fold(&format!("{} \u{1} {} \u{1} {}", e.title, e.artist, e.album)))
        .collect();
    Contents {
        entries,
        albums: list,
        members,
        album_of,
        search,
        graph: OnceLock::new(),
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
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        Ok(contents
            .members
            .get(album_id)
            .map(|m| {
                m.iter()
                    .filter_map(|&i| contents.track(i as usize))
                    .collect()
            })
            .unwrap_or_default())
    }

    fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let matcher = Matcher::new(query);
        if matcher.is_empty() {
            return Ok(Vec::new());
        }
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        let mut scored: Vec<(u32, usize)> = contents
            .search
            .iter()
            .enumerate()
            .filter_map(|(i, hay)| matcher.score(hay).map(|s| (s, i)))
            .collect();
        // Best matches first, then the library order.
        let order = |i: usize| {
            let e = &contents.entries[i];
            let album = contents.album_of[i];
            (album, e.disc_no, e.track_no)
        };
        scored.sort_by_key(|&(score, i)| (std::cmp::Reverse(score), order(i)));
        Ok(scored
            .into_iter()
            .take(300)
            .filter_map(|(_, i)| contents.track(i))
            .collect())
    }

    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>> {
        let path = PathBuf::from(&track.id);
        if !self.may_read(&path) {
            return Ok(None);
        }
        // A .lrc file next to the track wins over lyrics in the tags.
        for ext in ["lrc", "LRC"] {
            let side = path.with_extension(ext);
            if let Ok(meta) = std::fs::metadata(&side)
                && meta.is_file()
                && meta.len() < 1024 * 1024
                && let Ok(bytes) = std::fs::read(&side)
                && let Some(lyrics) = Lyrics::parse(&String::from_utf8_lossy(&bytes))
            {
                return Ok(Some(lyrics));
            }
        }
        let Ok(file) = Probe::open(&path)
            .map(|p| p.options(ParseOptions::new().read_cover_art(false)))
            .and_then(|p| p.guess_file_type().map_err(Into::into))
            .and_then(|p| p.read())
        else {
            return Ok(None);
        };
        let text = file
            .tags()
            .iter()
            .find_map(|tag| tag.get_string(ItemKey::Lyrics).map(str::to_string));
        Ok(text.and_then(|t| Lyrics::parse(&t)))
    }

    fn cover(&self, cover: &str, _size: u32) -> Result<Vec<u8>> {
        let path = PathBuf::from(cover);
        if !self.may_read(&path) {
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
        if !self.may_read(&path) {
            return Err("the file is not there any more".into());
        }
        let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        let len = file.metadata().map(|m| m.len()).ok();
        Ok(MediaInput {
            reader: Box::new(std::io::BufReader::with_capacity(256 * 1024, file)),
            len,
            hint: track.format.clone(),
        })
    }

    fn songs(&self) -> Result<Vec<Track>> {
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        // Album order, then disc and track: the order the library shows.
        Ok(contents
            .albums
            .iter()
            .filter_map(|a| contents.members.get(&a.id))
            .flatten()
            .filter_map(|&i| contents.track(i as usize))
            .collect())
    }

    fn related(&self, artist: &str) -> Vec<String> {
        let Ok(contents) = self.contents.read() else {
            return Vec::new();
        };
        let graph = contents.graph();
        let names = graph.closest(artist, 60);
        // Only those with albums of their own have a page to open.
        let pages: HashMap<String, &str> = contents
            .albums
            .iter()
            .map(|a| (a.artist.to_lowercase(), a.artist.as_str()))
            .collect();
        names
            .iter()
            .filter_map(|n| pages.get(&n.to_lowercase()).map(|a| a.to_string()))
            .take(18)
            .collect()
    }

    fn mix(&self, seed: &Seed, count: usize, avoid: &HashSet<String>) -> Result<Vec<Track>> {
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        // Collaborators tell styles apart that share a genre.
        let graph = matches!(seed, Seed::Artist(_) | Seed::Track(_)).then(|| contents.graph());
        let near = graph.map(|g| {
            g.nearness(&match seed {
                Seed::Artist(name) => g.people(name, ""),
                Seed::Track(t) => g.people(&t.artist, &t.title),
                _ => Vec::new(),
            })
        });
        let closeness = |i: usize| match (graph, &near) {
            (Some(g), Some(near)) => g
                .credits(i)
                .iter()
                .enumerate()
                // A guest counts less than the one who leads the song.
                .map(|(n, &p)| near[p as usize] * if n == 0 { 1.0 } else { 0.6 })
                .fold(0.0f32, f32::max),
            _ => 0.0,
        };
        // For an artist mix: the genres the artist plays, by share.
        let mut artist_genres: HashMap<String, f64> = HashMap::new();
        if let Seed::Artist(name) = seed {
            let mut total: f64 = 0.0;
            for e in &contents.entries {
                if e.artist.eq_ignore_ascii_case(name)
                    || e.album_artist
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(name))
                {
                    if let Some(g) = &e.genre {
                        *artist_genres.entry(g.to_lowercase()).or_default() += 1.0;
                    }
                    total += 1.0;
                }
            }
            for share in artist_genres.values_mut() {
                *share /= total.max(1.0);
            }
        }
        let mut candidates = Vec::new();
        let mut positions = Vec::new();
        // Candidates that merely share a genre, with how much of it.
        let mut loose: Vec<(usize, f64)> = Vec::new();
        for (i, e) in contents.entries.iter().enumerate() {
            let id = e.path.to_string_lossy();
            if avoid.contains(id.as_ref()) {
                continue;
            }
            let weight = match seed {
                Seed::Everything => 1.0,
                Seed::Genre(g) => {
                    if e.genre
                        .as_deref()
                        .is_some_and(|x| x.eq_ignore_ascii_case(g))
                    {
                        1.0
                    } else {
                        0.0
                    }
                }
                Seed::Decade(d) => {
                    if e.year > 0 && e.year / 10 * 10 == *d {
                        1.0
                    } else {
                        0.0
                    }
                }
                Seed::Artist(name) => {
                    let own = e.artist.eq_ignore_ascii_case(name)
                        || e.album_artist
                            .as_deref()
                            .is_some_and(|a| a.eq_ignore_ascii_case(name));
                    if own {
                        3.0
                    } else {
                        let genre = e
                            .genre
                            .as_ref()
                            .and_then(|g| artist_genres.get(&g.to_lowercase()))
                            .copied()
                            .unwrap_or(0.0);
                        loose.push((candidates.len(), genre));
                        3.0 * f64::from(closeness(i))
                    }
                }
                Seed::Track(t) if t.id == id => 0.0,
                Seed::Track(t) => {
                    let like = mix::likeness(t, &id, &e.artist, e.genre.as_deref(), e.year);
                    loose.push((candidates.len(), like));
                    3.0 * f64::from(closeness(i))
                }
            };
            if weight > 0.0 || loose.last().is_some_and(|l| l.0 == candidates.len()) {
                candidates.push(Candidate {
                    weight,
                    artist: &e.artist,
                });
                positions.push(i);
            }
        }
        // Thousands of songs can share a genre. Together they get a small part
        // of the mix when there is enough that is closer.
        let close: f64 = candidates.iter().map(|c| c.weight).sum();
        let sum: f64 = loose.iter().map(|l| l.1).sum();
        let scale = if close > 60.0 {
            (0.15 * close / sum.max(1e-9)).min(1.0)
        } else {
            1.0
        };
        for (k, w) in loose {
            candidates[k].weight += w * scale;
        }
        let picked = mix::choose(&candidates, count, &mut Rng::new());
        Ok(picked
            .into_iter()
            .filter_map(|k| contents.track(positions[k]))
            .collect())
    }

    fn playlists(&self) -> Result<Vec<Playlist>> {
        let dir = self.playlist_dir();
        let Ok(read) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut ids: Vec<String> = read
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| m3u::is_safe_id(name))
            .collect();
        ids.sort_by_cached_key(|id| id.to_lowercase());
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        Ok(ids
            .iter()
            .filter_map(|id| Some(contents.summary(id, &read_playlist(&dir, id).ok()?)))
            .collect())
    }

    fn playlist_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let items = read_playlist(&self.playlist_dir(), id)?;
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        Ok(items
            .iter()
            .map(|item| contents.track_or_item(item))
            .collect())
    }

    fn save_playlist(&self, id: Option<&str>, name: &str, tracks: &[Track]) -> Result<Playlist> {
        if let Some(id) = id
            && !m3u::is_safe_id(id)
        {
            return Err("not a playlist".into());
        }
        let dir = self.playlist_dir();
        config::private_dir(&dir).map_err(|e| format!("the playlist folder: {e}"))?;
        // Keep the file name when the name stays; otherwise find a free one.
        let wanted = m3u::file_name(name);
        let new_id = match id {
            Some(current) if m3u::name_of(current) == m3u::name_of(&wanted) => current.to_string(),
            _ => {
                let stem = m3u::name_of(&wanted);
                let mut candidate = wanted.clone();
                let mut n = 2;
                while dir.join(&candidate).exists() && Some(candidate.as_str()) != id {
                    candidate = format!("{stem} ({n}).m3u8");
                    n += 1;
                }
                candidate
            }
        };
        let tracks: Vec<Track> = tracks
            .iter()
            .filter(|t| t.source == LOCAL_SOURCE)
            .cloned()
            .collect();
        config::write_private(&dir.join(&new_id), m3u::write(&tracks).as_bytes())
            .map_err(|e| format!("the playlist could not be written: {e}"))?;
        if let Some(old) = id
            && old != new_id
        {
            let _ = std::fs::remove_file(dir.join(old));
        }
        let items = read_playlist(&dir, &new_id)?;
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        Ok(contents.summary(&new_id, &items))
    }

    fn liked(&self) -> Result<Liked> {
        let file = self.read_liked();
        let contents = self.contents.read().map_err(|_| "library unavailable")?;
        let albums: HashMap<&str, &Album> =
            contents.albums.iter().map(|a| (a.id.as_str(), a)).collect();
        Ok(Liked {
            tracks: file
                .tracks
                .iter()
                .rev()
                .filter_map(|p| contents.track(contents.position(Path::new(p))?))
                .collect(),
            albums: file
                .albums
                .iter()
                .rev()
                .filter_map(|id| albums.get(id.as_str()).map(|a| (*a).clone()))
                .collect(),
        })
    }

    fn set_liked(&self, what: &Favourite, on: bool) -> Result<()> {
        let _guard = self.liked.lock().map_err(|_| "favourites unavailable")?;
        let mut file = self.read_liked();
        let (list, id) = match what {
            Favourite::Track(t) => (&mut file.tracks, &t.id),
            Favourite::Album(a) => (&mut file.albums, &a.id),
        };
        list.retain(|x| x != id);
        if on {
            list.push(id.clone());
        }
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        config::write_private(&self.liked_path(), &bytes)
            .map_err(|e| format!("the favourites could not be saved: {e}"))
    }

    fn delete_playlist(&self, id: &str) -> Result<()> {
        if !m3u::is_safe_id(id) {
            return Err("not a playlist".into());
        }
        std::fs::remove_file(self.playlist_dir().join(id)).map_err(|e| e.to_string())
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
            genre: Some("Jazz".into()),
            bitrate: 900,
            sample_rate: 44100,
            bit_depth: 16,
            channels: 2,
            mbid: None,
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
        let tracks: Vec<Track> = contents.members[&alpha.id]
            .iter()
            .filter_map(|&i| contents.track(i as usize))
            .collect();
        assert_eq!(tracks[0].title, "t1");
        assert_eq!(tracks[0].album_id, alpha.id);
        assert_eq!(tracks[1].cover, alpha.cover);
        assert!(contents.knows(Path::new("/m/c/2.flac")));
        assert!(!contents.knows(Path::new("/m/c/3.flac")));
        assert_eq!(alpha.duration, 200.0);
        assert_eq!(alpha.genre.as_deref(), Some("Jazz"));
        assert_eq!(contents.search.len(), 6);
    }

    #[test]
    fn genres_are_tidied() {
        assert_eq!(tidy_genre("(17)Rock"), "Rock");
        assert_eq!(tidy_genre("Rock\0Pop"), "Rock");
        assert_eq!(tidy_genre("Hip-Hop; Rap"), "Hip-Hop");
        assert_eq!(tidy_genre("(17)"), "(17)");
        assert_eq!(tidy_genre("Music, Hip-Hop, Rap"), "Hip-Hop");
        assert_eq!(tidy_genre("Music"), "Music");
    }

    #[test]
    fn opens_files_folders_and_playlists() {
        let dir = std::env::temp_dir().join(format!("canora-open-{}", config::random_hex(12)));
        let sub = dir.join("album");
        std::fs::create_dir_all(&sub).unwrap();
        for name in ["b.mp3", "a.flac", "cover.jpg"] {
            std::fs::write(sub.join(name), b"not audio").unwrap();
        }
        let list = dir.join("list.m3u");
        std::fs::write(
            &list,
            "album/b.mp3\nhttps://example.org/x.mp3\nalbum/gone.mp3\n",
        )
        .unwrap();
        let known = sub.join("a.flac");
        let library = LocalLibrary::default();
        library.replace(vec![entry(known.to_str().unwrap(), "A", "B", None, 1)]);

        let (tracks, refused) =
            library.open_files(&[sub.clone(), list, sub.join("cover.jpg"), dir.join("no.ogg")]);
        let names: Vec<&str> = tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(names, ["t1", "b", "b"]);
        // The missing song of the playlist, the picture and the missing file.
        assert_eq!(refused, 3);
        assert!(!tracks[0].album_id.is_empty());
        assert!(tracks[1].album_id.is_empty());
        assert!(library.open(&tracks[1], StreamQuality::Original).is_ok());
        // Only music files are read, and only real ones.
        for path in ["/dev/zero", "/etc/hostname", dir.to_str().unwrap()] {
            let track = Track {
                id: path.into(),
                ..Default::default()
            };
            assert!(library.open(&track, StreamQuality::Original).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lyrics_come_from_a_sidecar_file() {
        let dir = std::env::temp_dir().join(format!("canora-lrc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("song.mp3");
        std::fs::write(&song, b"not audio").unwrap();
        std::fs::write(dir.join("song.lrc"), "[00:01.00]Hello\n[00:02.00]World").unwrap();
        let library = LocalLibrary::default();
        let mut e = entry(song.to_str().unwrap(), "A", "B", None, 1);
        e.path = song.clone();
        library.replace(vec![e]);
        let track = Track {
            id: song.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let lyrics = library.lyrics(&track).unwrap().unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines[1].text, "World");
        // Files outside the library are not read.
        let other = Track {
            id: dir.join("other.mp3").to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(library.lyrics(&other).unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn playlists_are_saved_renamed_and_deleted() {
        let dir = std::env::temp_dir().join(format!("canora-pl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let library = LocalLibrary {
            playlist_dir: dir.clone(),
            ..Default::default()
        };
        library.replace(vec![
            entry("/m/a/1.flac", "Alpha", "X", None, 1),
            entry("/m/a/2.flac", "Alpha", "X", None, 2),
        ]);
        let tracks = library.songs().unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(library.playlists().unwrap().is_empty());

        let created = library.save_playlist(None, "Road/trip", &tracks).unwrap();
        assert_eq!(created.id, "Road trip.m3u8");
        assert_eq!(created.track_count, 2);
        assert_eq!(created.duration, 200.0);
        // The same name again gets its own file.
        let second = library
            .save_playlist(None, "Road trip", &tracks[..1])
            .unwrap();
        assert_eq!(second.id, "Road trip (2).m3u8");

        let renamed = library
            .save_playlist(Some(&created.id), "Night", &tracks[1..])
            .unwrap();
        assert_eq!(renamed.id, "Night.m3u8");
        assert!(!dir.join("Road trip.m3u8").exists());
        let back = library.playlist_tracks(&renamed.id).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].title, "t2");

        // A file that left the library keeps its place in the list.
        std::fs::write(dir.join("Gone.m3u8"), "#EXTINF:30,Y - Lost\n/m/z/9.flac\n").unwrap();
        let gone = library.playlist_tracks("Gone.m3u8").unwrap();
        assert_eq!(gone[0].title, "Lost");
        assert_eq!(gone[0].artist, "Y");

        let names: Vec<String> = library
            .playlists()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["Gone", "Night", "Road trip (2)"]);
        library.delete_playlist("Night.m3u8").unwrap();
        assert!(library.delete_playlist("../escape.m3u8").is_err());
        assert!(library.playlist_tracks("../x.m3u8").is_err());
        assert_eq!(library.playlists().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mixes_follow_the_seed() {
        let library = LocalLibrary::default();
        let mut a = entry("/m/a/1.flac", "A", "X", None, 1);
        a.genre = Some("Jazz".into());
        let mut b = entry("/m/b/1.flac", "B", "Y", None, 1);
        b.genre = Some("Metal".into());
        b.year = 1985;
        let mut c = entry("/m/c/1.flac", "C", "Z", None, 1);
        c.genre = Some("Jazz".into());
        library.replace(vec![a, b, c]);
        let none = HashSet::new();
        let jazz = library.mix(&Seed::Genre("jazz".into()), 10, &none).unwrap();
        assert_eq!(jazz.len(), 2);
        assert!(jazz.iter().all(|t| t.genre.as_deref() == Some("Jazz")));
        let eighties = library.mix(&Seed::Decade(1980), 10, &none).unwrap();
        assert_eq!(eighties.len(), 1);
        let avoid: HashSet<String> = ["/m/a/1.flac".to_string()].into();
        let rest = library.mix(&Seed::Everything, 10, &avoid).unwrap();
        assert_eq!(rest.len(), 2);
        let like = library
            .mix(&Seed::Track(Box::new(jazz[0].clone())), 10, &none)
            .unwrap();
        assert_eq!(like.len(), 1);
        assert_ne!(like[0].id, jazz[0].id);
    }

    #[test]
    fn audio_files_are_recognised() {
        assert!(is_audio(Path::new("/x/a.FLAC")));
        assert!(is_audio(Path::new("/x/a.mp3")));
        assert!(!is_audio(Path::new("/x/a.jpg")));
        assert!(!is_audio(Path::new("/x/noext")));
    }
}
