//! State behind the suggestions: the Home page of each source, favourites,
//! automatic playlists and the selection in track lists.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Action, App, Edit, Job, Load, Pick, View, plural};
use crate::config::{self, Config, Look};
use crate::discover::{self, Home, Mix};
use crate::history::{self, Record};
use crate::mix::{Candidate, Rng, choose};
use crate::model::{Album, LOCAL_SOURCE, Liked, Track};
use crate::player::Command;
use crate::smart::Smart;
use crate::source::Favourite;
use crate::stats::{self, Stats};

/// Statistics, and the history version, day, order and source they show.
pub(super) type ShownStats = ((u64, u64, bool, String), Arc<Stats>);

/// A Home page as kept for the rest of the day.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stored {
    day: u64,
    /// Size of the history and the library it was made from.
    records: usize,
    songs: usize,
    pub home: Home,
}

/// Favourites of one source, with their ids for quick lookups.
#[derive(Default)]
pub struct LikedSet {
    pub tracks: Arc<Vec<Track>>,
    pub albums: Arc<Vec<Album>>,
    track_ids: HashSet<String>,
    album_ids: HashSet<String>,
}

impl LikedSet {
    fn new(liked: Liked) -> Self {
        Self {
            track_ids: liked.tracks.iter().map(|t| t.id.clone()).collect(),
            album_ids: liked.albums.iter().map(|a| a.id.clone()).collect(),
            tracks: Arc::new(liked.tracks),
            albums: Arc::new(liked.albums),
        }
    }

    fn set(&mut self, what: &Favourite, on: bool) {
        match what {
            Favourite::Track(t) => {
                let list = Arc::make_mut(&mut self.tracks);
                list.retain(|x| x.id != t.id);
                if on {
                    list.insert(0, (**t).clone());
                    self.track_ids.insert(t.id.clone());
                } else {
                    self.track_ids.remove(&t.id);
                }
            }
            Favourite::Album(a) => {
                let list = Arc::make_mut(&mut self.albums);
                list.retain(|x| x.id != a.id);
                if on {
                    list.insert(0, a.clone());
                    self.album_ids.insert(a.id.clone());
                } else {
                    self.album_ids.remove(&a.id);
                }
            }
        }
    }
}

/// What was played lately, kept up to date while Home is open.
pub struct Lately {
    version: u64,
    source: String,
    pub recent: Arc<Vec<Track>>,
    pub repeat: Arc<Vec<Track>>,
}

/// Rows picked with Ctrl, Shift or "Select" in one list.
#[derive(Default)]
pub struct Selection {
    pub list: String,
    pub rows: BTreeMap<usize, Track>,
    anchor: usize,
}

impl Selection {
    pub fn active(&self, list: &str) -> bool {
        !self.rows.is_empty() && self.list == list
    }

    pub fn has(&self, list: &str, row: usize) -> bool {
        self.list == list && self.rows.contains_key(&row)
    }

    pub fn toggle(&mut self, list: &str, row: usize, track: Track) {
        if self.list != list {
            self.list = list.to_string();
            self.rows.clear();
        }
        if self.rows.remove(&row).is_none() {
            self.rows.insert(row, track);
        }
        self.anchor = row;
    }

    /// Everything from the last row clicked up to `row`.
    pub fn extend(&mut self, list: &str, row: usize, at: &dyn Fn(usize) -> Track) {
        if !self.active(list) {
            self.toggle(list, row, at(row));
            return;
        }
        for i in self.anchor.min(row)..=self.anchor.max(row) {
            self.rows.entry(i).or_insert_with(|| at(i));
        }
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.rows.values().cloned().collect()
    }
}

fn home_file(source: &str) -> PathBuf {
    // Source ids are made by Canora: "local" or "server-" and hex digits.
    config::cache_dir().join(format!("home-{source}.json"))
}

fn smart_file() -> PathBuf {
    config::config_dir().join("automatic.json")
}

pub fn load_smart() -> Vec<Smart> {
    std::fs::read(smart_file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl App {
    // --- Favourites ------------------------------------------------------------

    pub(super) fn load_liked(&mut self, index: usize) {
        let Some(id) = self.sources.get(index).map(|s| s.id.clone()) else {
            return;
        };
        let Some(backend) = self.registry.get(&id) else {
            return;
        };
        // In line with the changes, so an older list cannot undo a newer heart.
        self.run_op(move || Job::Liked {
            result: backend.liked(),
            source: id,
        });
    }

    pub(super) fn liked_loaded(&mut self, source: String, result: Result<Liked, String>) {
        let value = match result {
            Ok(liked) => Load::Ready(LikedSet::new(liked)),
            Err(e) => match self.liked.remove(&source) {
                Some(Load::Ready(old)) => Load::Ready(old),
                _ => Load::Failed(e),
            },
        };
        self.liked.insert(source, value);
    }

    pub fn likes_track(&self, track: &Track) -> bool {
        match self.liked.get(&track.source) {
            Some(Load::Ready(l)) => l.track_ids.contains(&track.id),
            _ => false,
        }
    }

    pub fn likes_album(&self, album: &Album) -> bool {
        album_liked(&self.liked, album)
    }

    /// Remembers how a page is shown, once it changed.
    pub fn set_look(&mut self, of: impl Fn(&mut Config) -> &mut Look, look: Look) {
        let saved = of(&mut self.config);
        if *saved != look {
            *saved = look;
            self.save_config();
        }
    }

    pub fn likes_artist(&self, name: &str) -> bool {
        self.config
            .favourite_artists
            .iter()
            .any(|a| a.eq_ignore_ascii_case(name))
    }

    pub(super) fn like_artist(&mut self, name: &str, on: bool) {
        self.config
            .favourite_artists
            .retain(|a| !a.eq_ignore_ascii_case(name));
        if on {
            self.config.favourite_artists.push(name.to_string());
        }
        self.save_config();
    }

    pub(super) fn like(&mut self, what: Favourite, on: bool) {
        let source = what.source().to_string();
        let Some(backend) = self.registry.get(&source) else {
            self.notify("This source is not connected.".into(), true);
            return;
        };
        // Shown at once; taken back if the source refuses.
        if let Some(Load::Ready(liked)) = self.liked.get_mut(&source) {
            liked.set(&what, on);
        }
        self.run_op(move || Job::LikeSaved {
            result: backend.set_liked(&what, on),
            what,
            on,
        });
    }

    pub(super) fn like_saved(&mut self, what: Favourite, on: bool, result: Result<(), String>) {
        if let Err(e) = result {
            if let Some(Load::Ready(liked)) = self.liked.get_mut(what.source()) {
                liked.set(&what, !on);
            }
            self.notify(format!("The favourite could not be saved: {e}"), true);
        }
    }

    // --- Home --------------------------------------------------------------------

    /// Make sure the current source has a Home page from today.
    pub(super) fn check_home(&mut self) {
        let source = self.current_source().id.clone();
        let (day, _) = history::local_time();
        let fresh = match self.home.get(&source) {
            Some(Load::Loading) => true,
            Some(Load::Ready(s)) => {
                s.day == day
                    // While the listener is still unknown every song helps.
                    && !(s.home.learning && self.history.len() >= s.records + 5)
                    && self.library_grew(&source, s.songs) == Some(false)
            }
            _ => false,
        };
        if !fresh {
            self.make_home(false);
        }
    }

    /// Whether the library changed a lot since it had `songs` tracks.
    fn library_grew(&self, source: &str, songs: usize) -> Option<bool> {
        let albums = self
            .sources
            .iter()
            .find(|s| s.id == source)?
            .albums
            .ready()?;
        let now: usize = albums.iter().map(|a| a.track_count as usize).sum();
        // Some servers do not count an album's songs.
        Some(now > 0 && now.abs_diff(songs) > songs / 20)
    }

    /// Put together the suggestions; `again` asks for different ones.
    pub(super) fn make_home(&mut self, again: bool) {
        let state = self.current_source();
        let source = state.id.clone();
        let Some(albums) = state.albums.ready().cloned() else {
            return;
        };
        if albums.is_empty() || self.home_busy.contains(&source) {
            return;
        }
        let Some(backend) = self.registry.get(&source) else {
            return;
        };
        self.home_busy.insert(source.clone());
        self.home.entry(source.clone()).or_insert(Load::Loading);
        let records = self.history.records();
        let liked = match self.liked.get(&source) {
            Some(Load::Ready(l)) => Some(l.track_ids.clone()),
            _ => None,
        };
        let artists = self.config.favourite_artists.clone();
        let count: usize = albums.iter().map(|a| a.track_count as usize).sum();
        self.spawn(move || {
            let (day, _) = history::local_time();
            let path = home_file(&source);
            let grew = |s: &Stored| count > 0 && count.abs_diff(s.songs) > s.songs / 20;
            let kept = std::fs::read(&path)
                .ok()
                .filter(|_| !again)
                .and_then(|b| serde_json::from_slice::<Stored>(&b).ok())
                .filter(|s| s.day == day && !grew(s))
                .filter(|s| !(s.home.learning && records.len() >= s.records + 5));
            if let Some(stored) = kept {
                return Job::Home {
                    source,
                    result: Ok(stored),
                };
            }
            let result = backend.songs().map(|songs| {
                // At the start the favourites may still be on their way.
                let liked = liked.unwrap_or_else(|| {
                    let liked = backend.liked().unwrap_or_default();
                    liked.tracks.into_iter().map(|t| t.id).collect()
                });
                let seed = if again {
                    u64::from_le_bytes(config::random_bytes())
                } else {
                    config::fnv(format!("{source}{day}").as_bytes())
                };
                let stored = Stored {
                    day,
                    records: records.len(),
                    songs: if count > 0 { count } else { songs.len() },
                    home: discover::home(&discover::Input {
                        songs: &songs,
                        albums: &albums,
                        records: &records,
                        liked: &liked,
                        artists: &artists,
                        now: history::now(),
                        seed,
                    }),
                };
                if let Ok(bytes) = serde_json::to_vec(&stored) {
                    let _ = config::write_private(&path, &bytes);
                }
                stored
            });
            // The whole song list was in memory for a moment.
            crate::library::release_memory();
            Job::Home { source, result }
        });
    }

    pub(super) fn home_made(&mut self, source: String, result: Result<Stored, String>) {
        self.home_busy.remove(&source);
        match result {
            Ok(stored) => {
                self.shelves.clear();
                self.home.insert(source, Load::Ready(Arc::new(stored)));
            }
            Err(e) => match self.home.get(&source) {
                Some(Load::Ready(_)) => {
                    self.notify(format!("No new suggestions: {e}"), true);
                }
                _ => {
                    self.home.insert(source, Load::Failed(e));
                }
            },
        }
    }

    pub(super) fn forget_home(&mut self, source: &str) {
        self.home.remove(source);
        let _ = std::fs::remove_file(home_file(source));
    }

    /// Recently played and on repeat, remade after every play.
    pub fn lately(&mut self) -> (Arc<Vec<Track>>, Arc<Vec<Track>>) {
        let source = self.current_source().id.clone();
        let version = self.history.version();
        if let Some(l) = &self.lately
            && l.version == version
            && l.source == source
        {
            return (l.recent.clone(), l.repeat.clone());
        }
        let records = self.history.records();
        let there = |t: &Track| source != LOCAL_SOURCE || std::path::Path::new(&t.id).exists();
        let keep = |tracks: Vec<Track>| Arc::new(tracks.into_iter().filter(there).collect());
        let recent: Arc<Vec<Track>> = keep(discover::recent(&records, &source, 60));
        let repeat: Arc<Vec<Track>> =
            keep(discover::on_repeat(&records, &source, history::now(), 30));
        self.lately = Some(Lately {
            version,
            source,
            recent: recent.clone(),
            repeat: repeat.clone(),
        });
        (recent, repeat)
    }

    /// The listening statistics of the current source.
    pub fn stats(&mut self) -> Arc<Stats> {
        let source = self.current_source().id.clone();
        let (today, _) = history::local_time();
        let key = (self.history.version(), today, self.stats_lately, source);
        if let Some((known, stats)) = &self.stats
            && *known == key
        {
            return stats.clone();
        }
        let stats = Arc::new(stats::collect(
            &self.history.records(),
            &self.history.days(),
            &key.3,
            history::now(),
            today,
            self.stats_lately,
        ));
        self.stats = Some((key, stats.clone()));
        stats
    }

    /// The personal mix, in a new order and without what just played.
    pub(super) fn for_you(&self) -> Vec<Track> {
        let source = &self.current_source().id;
        let Some(Load::Ready(stored)) = self.home.get(source) else {
            return Vec::new();
        };
        let pool = &stored.home.pool;
        let now = history::now();
        let heard: HashSet<String> = self
            .history
            .records()
            .into_iter()
            .filter(|r: &Record| r.last + 12 * 3600 > now)
            .map(|r| r.track.id)
            .collect();
        let candidates: Vec<Candidate> = pool
            .iter()
            .enumerate()
            .map(|(i, t)| Candidate {
                // The pool starts with what fits best.
                weight: if heard.contains(&t.id) {
                    0.0
                } else {
                    1.0 / (1.0 + i as f64 / 60.0)
                },
                artist: &t.artist,
            })
            .collect();
        choose(&candidates, 100, &mut Rng::new())
            .into_iter()
            .map(|i| pool[i].clone())
            .collect()
    }

    // --- Automatic playlists -------------------------------------------------------

    fn store_smart(&mut self) {
        let result = serde_json::to_vec_pretty(&self.smart)
            .map_err(std::io::Error::other)
            .and_then(|b| config::write_private(&smart_file(), &b));
        if let Err(e) = result {
            self.notify(
                format!("The automatic playlist could not be saved: {e}"),
                true,
            );
        }
    }

    pub(super) fn save_smart(&mut self, mut smart: Smart) {
        smart.name = smart.name.trim().to_string();
        if smart.id.is_empty() {
            smart.id = config::random_hex(12);
        }
        let id = smart.id.clone();
        match self.smart.iter_mut().find(|s| s.id == id) {
            Some(old) => *old = smart,
            None => self.smart.push(smart),
        }
        self.store_smart();
        self.smart_tracks.retain(|(_, s), _| *s != id);
        if self.view == View::Smart(id.clone()) {
            self.request_smart(&id);
        } else {
            self.navigate(View::Smart(id));
        }
    }

    pub(super) fn delete_smart(&mut self, id: &str) {
        self.smart.retain(|s| s.id != id);
        self.store_smart();
        self.smart_tracks.retain(|(_, s), _| s != id);
        self.back.retain(|v| *v != View::Smart(id.to_string()));
        if self.view == View::Smart(id.to_string()) {
            self.apply(Action::Back);
            if self.view == View::Smart(id.to_string()) {
                self.navigate(View::Home);
            }
        }
    }

    /// Look through the songs of the current source for what fits now.
    pub(super) fn request_smart(&mut self, id: &str) {
        let Some(smart) = self.smart.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        let source = self.current_source().id.clone();
        let Some(backend) = self.registry.get(&source) else {
            return;
        };
        let key = (source.clone(), smart.id.clone());
        if !matches!(self.smart_tracks.get(&key), Some(Load::Ready(_))) {
            self.smart_tracks.insert(key, Load::Loading);
        }
        let records = self.history.records();
        let liked = match self.liked.get(&source) {
            Some(Load::Ready(l)) => l.track_ids.clone(),
            _ => HashSet::new(),
        };
        // A server's song list may be here already.
        let known = match self.songs.get(&source) {
            Some(Load::Ready(songs)) => Some(songs.clone()),
            _ => None,
        };
        self.spawn(move || {
            let songs = match known {
                Some(songs) => Ok(songs.as_ref().clone()),
                None => backend.songs(),
            };
            let (day, _) = history::local_time();
            let result = songs.map(|s| smart.pick(s, &records, &liked, history::now(), day));
            crate::library::release_memory();
            Job::Smart {
                source,
                id: smart.id,
                result,
            }
        });
    }

    pub(super) fn smart_picked(
        &mut self,
        source: String,
        id: String,
        result: Result<Vec<Track>, String>,
    ) {
        let value = match result {
            Ok(tracks) => Load::Ready(Arc::new(tracks)),
            Err(e) => Load::Failed(e),
        };
        self.smart_tracks.insert((source, id), value);
    }

    // --- Selection -------------------------------------------------------------------

    /// What the bar above the player offers for the selected rows.
    pub(super) fn selection_pick(&self) -> Pick {
        Pick::Tracks(self.selection.tracks())
    }

    pub(super) fn remove_selected(&mut self) {
        if let View::Playlist(playlist) = self.view.clone() {
            let rows: Vec<usize> = self.selection.rows.keys().copied().collect();
            self.selection.rows.clear();
            self.apply(Action::EditPlaylist(playlist, Edit::RemoveAll(rows)));
        }
    }

    /// Hearts for every selected track, or none if all have one.
    pub(super) fn like_selected(&mut self) {
        let tracks = self.selection.tracks();
        let on = !tracks.iter().all(|t| self.likes_track(t));
        let n = tracks.len();
        for t in tracks {
            if self.likes_track(&t) != on {
                self.like(Favourite::Track(Box::new(t)), on);
            }
        }
        let what = if on { "added to" } else { "removed from" };
        self.notify(
            format!("{n} {} {what} the favourites", plural(n, "track")),
            false,
        );
    }

    pub(super) fn set_history(&mut self, on: bool) {
        self.config.keep_history = on;
        self.history.set_enabled(on);
        self.save_config();
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear();
        let sources: Vec<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        for source in sources {
            self.forget_home(&source);
        }
        self.notify("The listening history is empty now.".into(), false);
    }

    pub(super) fn set_sleep(&mut self, sleep: Option<crate::player::Sleep>) {
        self.send(Command::Sleep(sleep));
    }
}

pub type LikedMap = HashMap<String, Load<LikedSet>>;

pub fn album_liked(liked: &LikedMap, album: &Album) -> bool {
    match liked.get(&album.source) {
        Some(Load::Ready(l)) => l.album_ids.contains(&album.id),
        _ => false,
    }
}

pub type SmartTracks = HashMap<(String, String), Load<Arc<Vec<Track>>>>;

/// A mix opened from Home.
#[derive(Clone, PartialEq)]
pub struct MixPage {
    pub label: &'static str,
    pub mix: Arc<Mix>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(n: usize) -> Track {
        Track {
            id: n.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn selections_toggle_and_extend() {
        let mut s = Selection::default();
        s.toggle("a", 3, track(3));
        s.extend("a", 6, &track);
        assert_eq!(s.rows.keys().copied().collect::<Vec<_>>(), [3, 4, 5, 6]);
        s.toggle("a", 4, track(4));
        assert!(!s.has("a", 4) && s.has("a", 5));
        // Backwards from the last row clicked.
        s.extend("a", 1, &track);
        assert_eq!(s.rows.len(), 6);
        assert!(!s.active("b"));
        s.toggle("b", 0, track(0));
        assert_eq!(s.rows.len(), 1);
    }

    #[test]
    fn hearts_come_first_and_go_again() {
        let mut liked = LikedSet::new(Liked {
            tracks: vec![track(1)],
            albums: Vec::new(),
        });
        let two = Favourite::Track(Box::new(track(2)));
        liked.set(&two, true);
        assert_eq!(liked.tracks[0].id, "2");
        liked.set(&two, true);
        assert_eq!(liked.tracks.len(), 2);
        liked.set(&two, false);
        assert_eq!(liked.tracks.len(), 1);
        assert!(!liked.track_ids.contains("2"));
    }
}
