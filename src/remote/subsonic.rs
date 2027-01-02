//! Subsonic API: Navidrome, Gonic, Airsonic, Ampache, LMS and others.
//!
//! Logs in with the salted token scheme, so the password itself is never
//! sent. Every request carries a fresh random salt.

use md5::{Digest, Md5};
use serde::Deserialize;

use std::collections::HashSet;

use crate::config::{StreamQuality, random_hex};
use crate::mix::{self, Rng, Seed};
use crate::model::{Album, Liked, LyricLine, Lyrics, Playlist, Track, parse_date};
use crate::source::{self, Backend, Favourite, MediaInput, Result, StreamReader, encode};

/// Song ids per request when a playlist is written; keeps URLs short.
const IDS_PER_CALL: usize = 100;

pub struct Subsonic {
    source: String,
    base: String,
    username: String,
    password: String,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "subsonic-response")]
    response: Response,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Response {
    status: String,
    error: Option<ApiError>,
    album_list2: Option<AlbumList>,
    album: Option<AlbumWithSongs>,
    search_result3: Option<SearchResult>,
    lyrics_list: Option<LyricsList>,
    lyrics: Option<PlainLyrics>,
    random_songs: Option<SongList>,
    similar_songs: Option<SongList>,
    playlists: Option<PlaylistList>,
    playlist: Option<ApiPlaylist>,
    starred2: Option<Starred>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Starred {
    album: Vec<ApiAlbum>,
    song: Vec<ApiSong>,
}

/// OpenSubsonic; dB relative to -18 LUFS.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ReplayGain {
    track_gain: Option<f64>,
    track_peak: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SongList {
    song: Vec<ApiSong>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PlaylistList {
    playlist: Vec<ApiPlaylist>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ApiPlaylist {
    id: String,
    name: String,
    song_count: u32,
    duration: f64,
    cover_art: Option<String>,
    owner: String,
    entry: Vec<ApiSong>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct LyricsList {
    structured_lyrics: Vec<StructuredLyrics>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StructuredLyrics {
    synced: bool,
    /// Milliseconds to add to every line.
    offset: f64,
    line: Vec<ApiLine>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ApiLine {
    start: Option<f64>,
    value: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PlainLyrics {
    value: String,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AlbumList {
    album: Vec<ApiAlbum>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ApiAlbum {
    id: String,
    name: String,
    artist: String,
    cover_art: Option<String>,
    song_count: u32,
    duration: f64,
    year: u32,
    genre: Option<String>,
    starred: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AlbumWithSongs {
    song: Vec<ApiSong>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchResult {
    song: Vec<ApiSong>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ApiSong {
    id: String,
    title: String,
    artist: String,
    album: String,
    album_id: String,
    track: u32,
    disc_number: u32,
    duration: f64,
    year: u32,
    cover_art: Option<String>,
    suffix: Option<String>,
    genre: Option<String>,
    bit_rate: u32,
    sampling_rate: u32,
    bit_depth: u32,
    channel_count: u32,
    music_brainz_id: Option<String>,
    created: Option<String>,
    starred: Option<String>,
    play_count: u32,
    replay_gain: Option<ReplayGain>,
}

impl Subsonic {
    pub fn new(source: &str, base: &str, username: &str, password: &str) -> Self {
        Self {
            source: source.to_string(),
            base: base.trim_end_matches('/').to_string(),
            username: username.to_string(),
            password: password.to_string(),
            agent: source::agent(base.starts_with("https://")),
        }
    }

    fn url(&self, method: &str, params: &[(&str, &str)]) -> String {
        let salt = random_hex(16);
        let token = Md5::digest(format!("{}{salt}", self.password).as_bytes());
        let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
        let mut url = format!(
            "{}/rest/{method}?u={}&t={token}&s={salt}&v=1.16.1&c=canora&f=json",
            self.base,
            encode(&self.username)
        );
        for (key, value) in params {
            url.push('&');
            url.push_str(key);
            url.push('=');
            url.push_str(&encode(value));
        }
        url
    }

    fn call(&self, method: &str, params: &[(&str, &str)]) -> Result<Response> {
        let response = self
            .agent
            .get(&self.url(method, params))
            .call()
            .map_err(source::describe)?;
        let envelope: Envelope = source::read_json(response)?;
        let response = envelope.response;
        if response.status != "ok" {
            let message = match response.error {
                Some(e) if e.code == 40 || e.code == 41 => "wrong user name or password".into(),
                Some(e) => e.message,
                None => "the server reported an error".into(),
            };
            return Err(message);
        }
        Ok(response)
    }

    pub fn ping(&self) -> Result<()> {
        self.call("ping", &[]).map(|_| ())
    }

    fn album(&self, a: ApiAlbum) -> Album {
        Album {
            id: a.id,
            source: self.source.clone(),
            title: a.name,
            artist: a.artist,
            year: a.year,
            track_count: a.song_count,
            duration: a.duration,
            cover: a.cover_art,
            genre: a.genre.filter(|g| !g.is_empty()),
        }
    }

    fn track(&self, song: ApiSong) -> Track {
        let gain = song.replay_gain.unwrap_or_default();
        Track {
            plays: song.play_count,
            gain: gain.track_gain,
            peak: gain.track_peak,
            id: song.id,
            source: self.source.clone(),
            title: song.title,
            artist: song.artist,
            album: song.album,
            album_id: song.album_id,
            track_no: song.track,
            disc_no: song.disc_number,
            duration: song.duration,
            year: song.year,
            cover: song.cover_art,
            format: song.suffix,
            genre: song.genre.filter(|g| !g.is_empty()),
            bitrate: song.bit_rate,
            sample_rate: song.sampling_rate,
            bit_depth: song.bit_depth,
            channels: song.channel_count,
            mbid: song.music_brainz_id.filter(|m| crate::library::is_mbid(m)),
            added: song.created.as_deref().map_or(0, parse_date),
        }
    }

    fn songs_of(&self, list: Option<SongList>) -> Vec<Track> {
        list.unwrap_or_default()
            .song
            .into_iter()
            .map(|s| self.track(s))
            .collect()
    }

    fn random(&self, count: usize, filter: &[(&str, &str)]) -> Result<Vec<Track>> {
        let size = count.clamp(1, 500).to_string();
        let mut params = vec![("size", size.as_str())];
        params.extend_from_slice(filter);
        Ok(self.songs_of(self.call("getRandomSongs", &params)?.random_songs))
    }

    fn playlist_of(&self, p: ApiPlaylist) -> Playlist {
        Playlist {
            editable: p.owner.is_empty() || p.owner == self.username,
            id: p.id,
            source: self.source.clone(),
            name: p.name,
            track_count: p.song_count,
            duration: p.duration,
            cover: p.cover_art,
        }
    }

    /// Append song ids to a playlist, a batch per request.
    fn add_songs(&self, id: &str, songs: &[&str]) -> Result<()> {
        for batch in songs.chunks(IDS_PER_CALL) {
            let mut params = vec![("playlistId", id)];
            params.extend(batch.iter().map(|s| ("songIdToAdd", *s)));
            self.call("updatePlaylist", &params)?;
        }
        Ok(())
    }
}

fn structured(list: LyricsList) -> Option<Lyrics> {
    // Prefer synced lyrics when the server has both.
    let mut all = list.structured_lyrics;
    all.sort_by_key(|l| !l.synced);
    let chosen = all.into_iter().find(|l| !l.line.is_empty())?;
    let synced = chosen.synced && chosen.line.iter().any(|l| l.start.is_some());
    if !synced {
        let text: Vec<&str> = chosen.line.iter().map(|l| l.value.as_str()).collect();
        return Lyrics::parse(&text.join("\n"));
    }
    let mut lines: Vec<LyricLine> = chosen
        .line
        .into_iter()
        .map(|l| LyricLine {
            time: ((l.start.unwrap_or(0.0) + chosen.offset) / 1000.0).max(0.0),
            text: l.value.trim().to_string(),
        })
        .collect();
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    Some(Lyrics {
        lines,
        synced: true,
    })
}

impl Backend for Subsonic {
    fn albums(&self) -> Result<Vec<Album>> {
        const PAGE: usize = 500;
        let mut albums = Vec::new();
        loop {
            let offset = albums.len().to_string();
            let page = self
                .call(
                    "getAlbumList2",
                    &[
                        ("type", "alphabeticalByName"),
                        ("size", "500"),
                        ("offset", &offset),
                    ],
                )?
                .album_list2
                .unwrap_or_default()
                .album;
            let count = page.len();
            albums.extend(page.into_iter().map(|a| self.album(a)));
            // A hard stop in case a server ignores the offset.
            if count < PAGE || albums.len() > 500_000 {
                break;
            }
        }
        Ok(albums)
    }

    fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        let songs = self
            .call("getAlbum", &[("id", album_id)])?
            .album
            .unwrap_or_default()
            .song;
        Ok(songs.into_iter().map(|s| self.track(s)).collect())
    }

    fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let songs = self
            .call(
                "search3",
                &[
                    ("query", query),
                    ("songCount", "100"),
                    ("albumCount", "0"),
                    ("artistCount", "0"),
                ],
            )?
            .search_result3
            .unwrap_or_default()
            .song;
        Ok(songs.into_iter().map(|s| self.track(s)).collect())
    }

    fn cover(&self, cover: &str, size: u32) -> Result<Vec<u8>> {
        let size = size.to_string();
        let response = self
            .agent
            .get(&self.url("getCoverArt", &[("id", cover), ("size", &size)]))
            .call()
            .map_err(source::describe)?;
        // An error comes back as JSON instead of an image.
        if response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.contains("json") || t.contains("xml"))
        {
            return Err("no cover".into());
        }
        source::read_image(response)
    }

    fn open(&self, track: &Track, quality: StreamQuality) -> Result<MediaInput> {
        let bitrate =
            source::served_bitrate(track.format.as_deref(), quality).map(|b| b.to_string());
        let url = match &bitrate {
            Some(rate) => self.url(
                "stream",
                &[
                    ("id", &track.id),
                    ("format", "mp3"),
                    ("maxBitRate", rate),
                    ("estimateContentLength", "true"),
                ],
            ),
            None => self.url("stream", &[("id", &track.id), ("format", "raw")]),
        };
        let response = self.agent.get(&url).call().map_err(source::describe)?;
        if response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.contains("json") || t.contains("xml"))
        {
            return Err("the server could not stream this track".into());
        }
        let reader = StreamReader::start(response);
        Ok(MediaInput {
            len: reader.len(),
            reader: Box::new(reader),
            hint: if bitrate.is_some() {
                Some("mp3".into())
            } else {
                track.format.clone()
            },
        })
    }

    fn now_playing(&self, track: &Track) {
        let _ = self.call("scrobble", &[("id", &track.id), ("submission", "false")]);
    }

    fn scrobble(&self, track: &Track) {
        let _ = self.call("scrobble", &[("id", &track.id), ("submission", "true")]);
    }

    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>> {
        // OpenSubsonic servers (Navidrome among them) have synced lyrics;
        // older ones only plain text looked up by artist and title.
        if let Ok(response) = self.call("getLyricsBySongId", &[("id", &track.id)])
            && let Some(list) = response.lyrics_list
        {
            return Ok(structured(list));
        }
        let response = self.call(
            "getLyrics",
            &[("artist", &track.artist), ("title", &track.title)],
        )?;
        Ok(response.lyrics.and_then(|l| Lyrics::parse(&l.value)))
    }
    fn songs(&self) -> Result<Vec<Track>> {
        // An empty search lists every song on Navidrome and most others;
        // some servers want the two quote marks instead.
        const PAGE: usize = 500;
        let mut tracks = Vec::new();
        for query in ["", "\"\""] {
            loop {
                let offset = tracks.len().to_string();
                let page = self
                    .call(
                        "search3",
                        &[
                            ("query", query),
                            ("songCount", "500"),
                            ("songOffset", &offset),
                            ("albumCount", "0"),
                            ("artistCount", "0"),
                        ],
                    )?
                    .search_result3
                    .unwrap_or_default()
                    .song;
                let count = page.len();
                tracks.extend(page.into_iter().map(|s| self.track(s)));
                if count < PAGE || tracks.len() > 1_000_000 {
                    break;
                }
            }
            if !tracks.is_empty() {
                break;
            }
        }
        Ok(tracks)
    }

    fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut list: Vec<Playlist> = self
            .call("getPlaylists", &[])?
            .playlists
            .unwrap_or_default()
            .playlist
            .into_iter()
            .map(|p| self.playlist_of(p))
            .collect();
        list.sort_by_cached_key(|p| p.name.to_lowercase());
        Ok(list)
    }

    fn playlist_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let playlist = self
            .call("getPlaylist", &[("id", id)])?
            .playlist
            .unwrap_or_default();
        Ok(playlist.entry.into_iter().map(|s| self.track(s)).collect())
    }

    fn save_playlist(&self, id: Option<&str>, name: &str, tracks: &[Track]) -> Result<Playlist> {
        let songs: Vec<&str> = tracks
            .iter()
            .filter(|t| t.source == self.source)
            .map(|t| t.id.as_str())
            .collect();
        let (first, rest) = songs.split_at(songs.len().min(IDS_PER_CALL));
        // createPlaylist with an id replaces the songs; the rest is added
        // in batches so no request gets too long.
        let id = match id {
            Some(id) => {
                let mut params = vec![("playlistId", id)];
                params.extend(first.iter().map(|s| ("songId", *s)));
                self.call("createPlaylist", &params)?;
                self.call("updatePlaylist", &[("playlistId", id), ("name", name)])?;
                id.to_string()
            }
            None => {
                let mut params = vec![("name", name)];
                params.extend(first.iter().map(|s| ("songId", *s)));
                let created = self.call("createPlaylist", &params)?.playlist;
                match created.filter(|p| !p.id.is_empty()) {
                    Some(p) => p.id,
                    // Servers before API 1.14 answer without the playlist.
                    None => self
                        .playlists()?
                        .into_iter()
                        .rfind(|p| p.name == name)
                        .map(|p| p.id)
                        .ok_or("the server did not create the playlist")?,
                }
            }
        };
        self.add_songs(&id, rest)?;
        let playlist = self
            .call("getPlaylist", &[("id", &id)])?
            .playlist
            .unwrap_or_default();
        Ok(self.playlist_of(ApiPlaylist {
            entry: Vec::new(),
            ..playlist
        }))
    }

    fn liked(&self) -> Result<Liked> {
        let starred = self.call("getStarred2", &[])?.starred2.unwrap_or_default();
        let (mut albums, mut songs) = (starred.album, starred.song);
        // ISO dates sort as text.
        albums.sort_by(|a, b| b.starred.cmp(&a.starred));
        songs.sort_by(|a, b| b.starred.cmp(&a.starred));
        Ok(Liked {
            tracks: songs.into_iter().map(|s| self.track(s)).collect(),
            albums: albums.into_iter().map(|a| self.album(a)).collect(),
        })
    }

    fn set_liked(&self, what: &Favourite, on: bool) -> Result<()> {
        let param = match what {
            Favourite::Track(t) => ("id", t.id.as_str()),
            Favourite::Album(a) => ("albumId", a.id.as_str()),
        };
        self.call(if on { "star" } else { "unstar" }, &[param])
            .map(|_| ())
    }

    fn delete_playlist(&self, id: &str) -> Result<()> {
        self.call("deletePlaylist", &[("id", id)]).map(|_| ())
    }

    fn mix(&self, seed: &Seed, count: usize, avoid: &HashSet<String>) -> Result<Vec<Track>> {
        let mut rng = Rng::new();
        let want = count * 3;
        let pick = |tracks: Vec<Track>, rng: &mut Rng| {
            mix::choose_tracks(tracks, |_| 1.0, count, avoid, rng)
        };
        Ok(match seed {
            Seed::Everything => pick(self.random(want, &[])?, &mut rng),
            Seed::Genre(g) => pick(self.random(want, &[("genre", g)])?, &mut rng),
            Seed::Decade(d) => {
                let (from, to) = (d.to_string(), (d + 9).to_string());
                pick(
                    self.random(want, &[("fromYear", &from), ("toYear", &to)])?,
                    &mut rng,
                )
            }
            Seed::Artist(name) => {
                let found = self
                    .call(
                        "search3",
                        &[
                            ("query", name),
                            ("songCount", "300"),
                            ("albumCount", "0"),
                            ("artistCount", "0"),
                        ],
                    )?
                    .search_result3
                    .unwrap_or_default()
                    .song;
                let mut tracks: Vec<Track> = found
                    .into_iter()
                    .map(|s| self.track(s))
                    .filter(|t| t.artist.eq_ignore_ascii_case(name))
                    .collect();
                // Others from the artist's main genre fill the gaps.
                if let Some(genre) = main_genre(&tracks) {
                    tracks.extend(self.random(want, &[("genre", &genre)]).unwrap_or_default());
                }
                let weight = |t: &Track| {
                    if t.artist.eq_ignore_ascii_case(name) {
                        3.0
                    } else {
                        1.0
                    }
                };
                mix::choose_tracks(tracks, weight, count, avoid, &mut rng)
            }
            Seed::Track(seed) => {
                let n = (count * 5).to_string();
                // Navidrome finds similar songs through Last.fm when set up;
                // without it the answer is empty and the genre steps in.
                let mut tracks = self
                    .call("getSimilarSongs", &[("id", &seed.id), ("count", &n)])
                    .map(|r| self.songs_of(r.similar_songs))
                    .unwrap_or_default();
                let similar: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
                if tracks.len() < count * 2 {
                    let more = match &seed.genre {
                        Some(g) => self.random(want * 2, &[("genre", g)])?,
                        None => self.random(want * 2, &[])?,
                    };
                    tracks.extend(more);
                }
                let weight = |t: &Track| {
                    let like = mix::like(seed, t);
                    if similar.contains(&t.id) && t.id != seed.id {
                        2.0 + like
                    } else {
                        like
                    }
                };
                mix::choose_tracks(tracks, weight, count, avoid, &mut rng)
            }
        })
    }
}

/// The genre most of `tracks` share.
pub fn main_genre(tracks: &[Track]) -> Option<String> {
    let mut counts: std::collections::HashMap<String, (String, usize)> = Default::default();
    for t in tracks {
        if let Some(g) = &t.genre {
            counts
                .entry(g.to_lowercase())
                .or_insert_with(|| (g.clone(), 0))
                .1 += 1;
        }
    }
    counts.into_values().max_by_key(|(_, n)| *n).map(|(g, _)| g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_carry_a_salted_token_not_the_password() {
        let api = Subsonic::new("s", "https://music.example.org/", "anna", "secret");
        let url = api.url("ping", &[("id", "a b")]);
        assert!(url.starts_with("https://music.example.org/rest/ping?u=anna&t="));
        assert!(!url.contains("secret"));
        assert!(url.ends_with("&id=a%20b"));
        assert_ne!(url, api.url("ping", &[("id", "a b")]));
    }

    #[test]
    fn parses_an_album() {
        let json = r#"{"subsonic-response":{"status":"ok","version":"1.16.1",
            "album":{"id":"al-1","name":"X","song":[{"id":"t1","title":"One","artist":"A",
            "album":"X","albumId":"al-1","track":1,"discNumber":1,"duration":201,
            "coverArt":"al-1","suffix":"flac"}]}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        let songs = envelope.response.album.unwrap().song;
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].duration, 201.0);
        assert_eq!(songs[0].suffix.as_deref(), Some("flac"));
    }

    #[test]
    fn parses_audio_details_and_lyrics() {
        let json = r#"{"subsonic-response":{"status":"ok","album":{"song":[{"id":"t1",
            "title":"One","bitRate":1411,"samplingRate":44100,"bitDepth":16,"channelCount":2,
            "genre":"Jazz","musicBrainzId":"8f3471b5-7e6a-48da-86a9-c1c07a0f47ae"}]}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        let song = envelope.response.album.unwrap().song.remove(0);
        let api = Subsonic::new("s", "http://x", "u", "p");
        let track = api.track(song);
        assert_eq!(track.quality(), "16 bit · 44.1 kHz · 1411 kbps");
        assert_eq!(track.genre.as_deref(), Some("Jazz"));
        assert!(track.mbid.is_some());

        let json = r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[
            {"synced":false,"line":[{"value":"plain"}]},
            {"synced":true,"offset":-100,"line":[{"start":2000,"value":"b"},{"start":1000,"value":"a"}]}]}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        let lyrics = structured(envelope.response.lyrics_list.unwrap()).unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines[0].text, "a");
        assert!((lyrics.lines[0].time - 0.9).abs() < 1e-9);
    }

    #[test]
    fn parses_playlists_and_random_songs() {
        let json = r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[
            {"id":"p1","name":"Road","songCount":2,"duration":400,"owner":"anna","coverArt":"pl-p1"},
            {"id":"p2","name":"Shared","owner":"ben"}]}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        let api = Subsonic::new("s", "http://x", "anna", "p");
        let lists: Vec<Playlist> = envelope
            .response
            .playlists
            .unwrap()
            .playlist
            .into_iter()
            .map(|p| api.playlist_of(p))
            .collect();
        assert!(lists[0].editable);
        assert!(!lists[1].editable);
        assert_eq!(lists[0].track_count, 2);

        let json = r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[
            {"id":"t1","title":"One","created":"2024-03-01T18:20:05.123Z"}]}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        let tracks = api.songs_of(envelope.response.random_songs);
        assert_eq!(tracks[0].added, 1_709_317_205);
    }

    #[test]
    fn parses_an_error() {
        let json =
            r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"Wrong"}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        assert_eq!(envelope.response.status, "failed");
        assert_eq!(envelope.response.error.unwrap().code, 40);
    }
}
