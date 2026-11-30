//! Subsonic API: Navidrome, Gonic, Airsonic, Ampache, LMS and others.
//!
//! Logs in with the salted token scheme, so the password itself is never
//! sent. Every request carries a fresh random salt.

use md5::{Digest, Md5};
use serde::Deserialize;

use crate::config::{StreamQuality, random_hex};
use crate::model::{Album, Track};
use crate::source::{self, Backend, MediaInput, Result, StreamReader, encode};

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
}

impl Subsonic {
    pub fn new(source: &str, base: &str, username: &str, password: &str) -> Self {
        Self {
            source: source.to_string(),
            base: base.trim_end_matches('/').to_string(),
            username: username.to_string(),
            password: password.to_string(),
            agent: source::agent(),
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

    fn track(&self, song: ApiSong) -> Track {
        Track {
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
        }
    }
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
            albums.extend(page.into_iter().map(|a| Album {
                id: a.id,
                source: self.source.clone(),
                title: a.name,
                artist: a.artist,
                year: a.year,
                track_count: a.song_count,
                duration: a.duration,
                cover: a.cover_art,
            }));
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
        let bitrate = quality.bitrate().map(|b| b.to_string());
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
    fn parses_an_error() {
        let json =
            r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"Wrong"}}}"#;
        let envelope: Envelope = serde_json::from_str(json).unwrap();
        assert_eq!(envelope.response.status, "failed");
        assert_eq!(envelope.response.error.unwrap().code, 40);
    }
}
