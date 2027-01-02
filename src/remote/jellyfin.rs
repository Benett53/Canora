//! Jellyfin (and Emby, which shares the API).
//!
//! The password is used once to log in; afterwards only the access token is
//! kept. The token travels in the `Authorization` header, never in a URL, so
//! it does not end up in proxy or server logs.

use std::collections::HashSet;

use serde::Deserialize;

use crate::config::StreamQuality;
use crate::mix::{self, Rng, Seed};
use crate::model::{Album, Liked, LyricLine, Lyrics, Playlist, Track, parse_date};
use crate::source::{self, Backend, Favourite, MediaInput, Result, StreamReader, encode};

/// Fields a track needs for its details and the Auto DJ.
const TRACK_FIELDS: &str = "MediaSources,Genres,ProviderIds,DateCreated";

const TICKS_PER_SECOND: f64 = 10_000_000.0;

pub struct Jellyfin {
    source: String,
    base: String,
    user_id: String,
    token: String,
    device_id: String,
    agent: ureq::Agent,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Items {
    items: Vec<Item>,
    total_record_count: usize,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Item {
    id: String,
    #[serde(rename = "Type")]
    kind: String,
    name: String,
    album: String,
    album_id: String,
    album_artist: String,
    artists: Vec<String>,
    index_number: u32,
    parent_index_number: u32,
    run_time_ticks: u64,
    production_year: u32,
    child_count: u32,
    container: Option<String>,
    image_tags: std::collections::HashMap<String, String>,
    album_primary_image_tag: Option<String>,
    genres: Vec<String>,
    media_sources: Vec<MediaSource>,
    provider_ids: std::collections::HashMap<String, String>,
    date_created: Option<String>,
    media_type: Option<String>,
    user_data: UserData,
    /// dB relative to -18 LUFS, from Jellyfin's own analysis or the tags.
    normalization_gain: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct UserData {
    play_count: u32,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Created {
    id: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct MediaSource {
    bitrate: Option<u64>,
    media_streams: Vec<MediaStream>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct MediaStream {
    #[serde(rename = "Type")]
    kind: String,
    sample_rate: Option<u32>,
    bit_depth: Option<u32>,
    channels: Option<u32>,
    bit_rate: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct ApiLyrics {
    lyrics: Vec<ApiLyricLine>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct ApiLyricLine {
    text: String,
    start: Option<u64>,
}

fn lyrics_from(api: ApiLyrics) -> Option<Lyrics> {
    if api.lyrics.is_empty() {
        return None;
    }
    if api.lyrics.iter().all(|l| l.start.is_none()) {
        let text: Vec<&str> = api.lyrics.iter().map(|l| l.text.as_str()).collect();
        return Lyrics::parse(&text.join("\n"));
    }
    let mut lines: Vec<LyricLine> = api
        .lyrics
        .into_iter()
        .map(|l| LyricLine {
            time: l.start.unwrap_or(0) as f64 / TICKS_PER_SECOND,
            text: l.text.trim().to_string(),
        })
        .collect();
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    Some(Lyrics {
        lines,
        synced: true,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AuthResult {
    access_token: String,
    user: AuthUser,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AuthUser {
    id: String,
}

fn auth_header(device_id: &str, token: Option<&str>) -> String {
    let mut header = format!(
        "MediaBrowser Client=\"Canora\", Device=\"Linux\", DeviceId=\"{device_id}\", Version=\"{}\"",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(token) = token {
        header.push_str(&format!(", Token=\"{token}\""));
    }
    header
}

/// Log in and return `(user id, access token)`.
pub fn login(
    base: &str,
    username: &str,
    password: &str,
    device_id: &str,
) -> Result<(String, String)> {
    let body = serde_json::json!({ "Username": username, "Pw": password }).to_string();
    let response = source::agent(base.starts_with("https://"))
        .post(&format!("{base}/Users/AuthenticateByName"))
        .header("Authorization", &auth_header(device_id, None))
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .map_err(|e| match e {
            ureq::Error::StatusCode(401) => "wrong user name or password".into(),
            other => source::describe(other),
        })?;
    let auth: AuthResult = source::read_json(response)?;
    Ok((auth.user.id, auth.access_token))
}

fn favourite_items(mut fetch: impl FnMut(&str) -> Result<Items>) -> Result<Vec<Item>> {
    const PAGE: usize = 1000;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut start = 0;
    loop {
        let page = fetch(&format!(
            "IncludeItemTypes=Audio,MusicAlbum&Filters=IsFavorite&SortBy=SortName\
             &Fields=ChildCount,{TRACK_FIELDS}&StartIndex={start}&Limit={PAGE}"
        ))?;
        let count = page.items.len();
        let before = items.len();
        start += count;
        items.extend(
            page.items
                .into_iter()
                .filter(|item| seen.insert(item.id.clone())),
        );
        if items.len() == before
            || (page.total_record_count > 0 && start >= page.total_record_count)
            || (page.total_record_count == 0 && count < PAGE)
        {
            break;
        }
    }
    Ok(items)
}

impl Jellyfin {
    pub fn new(source: &str, base: &str, user_id: &str, token: &str, device_id: &str) -> Self {
        Self {
            source: source.to_string(),
            base: base.trim_end_matches('/').to_string(),
            user_id: user_id.to_string(),
            token: token.to_string(),
            device_id: device_id.to_string(),
            agent: source::agent(base.starts_with("https://")),
        }
    }

    fn get(&self, path: &str) -> Result<ureq::http::Response<ureq::Body>> {
        self.agent
            .get(&format!("{}{path}", self.base))
            .header(
                "Authorization",
                &auth_header(&self.device_id, Some(&self.token)),
            )
            .call()
            .map_err(|e| match e {
                ureq::Error::StatusCode(401) => {
                    "the login expired; sign in again in the settings".into()
                }
                other => source::describe(other),
            })
    }

    fn post(&self, path: &str, body: serde_json::Value) {
        let _ = self
            .agent
            .post(&format!("{}{path}", self.base))
            .header(
                "Authorization",
                &auth_header(&self.device_id, Some(&self.token)),
            )
            .header("Content-Type", "application/json")
            .send(body.to_string().as_str());
    }

    fn items(&self, query: &str) -> Result<Items> {
        source::read_json(self.get(&format!(
            "/Items?userId={}&Recursive=true&{query}",
            encode(&self.user_id)
        ))?)
    }

    fn album(&self, item: Item) -> Album {
        Album {
            cover: item
                .image_tags
                .contains_key("Primary")
                .then(|| item.id.clone()),
            id: item.id,
            source: self.source.clone(),
            title: item.name,
            artist: if item.album_artist.is_empty() {
                item.artists.join(", ")
            } else {
                item.album_artist
            },
            year: item.production_year,
            track_count: item.child_count,
            duration: item.run_time_ticks as f64 / TICKS_PER_SECOND,
            genre: item.genres.into_iter().next(),
        }
    }

    fn track(&self, item: Item) -> Track {
        let cover = if item.album_primary_image_tag.is_some() && !item.album_id.is_empty() {
            Some(item.album_id.clone())
        } else if item.image_tags.contains_key("Primary") {
            Some(item.id.clone())
        } else {
            None
        };
        let artist = if !item.artists.is_empty() {
            item.artists.join(", ")
        } else {
            item.album_artist.clone()
        };
        let source = item.media_sources.first();
        let audio = source.and_then(|s| s.media_streams.iter().find(|m| m.kind == "Audio"));
        let bitrate = audio
            .and_then(|a| a.bit_rate)
            .or_else(|| source.and_then(|s| s.bitrate))
            .map_or(0, |b| (b / 1000) as u32);
        let mbid = item
            .provider_ids
            .get("MusicBrainzTrack")
            .or_else(|| item.provider_ids.get("MusicBrainzRecording"))
            .filter(|m| crate::library::is_mbid(m))
            .cloned();
        Track {
            genre: item.genres.first().cloned(),
            bitrate,
            sample_rate: audio.and_then(|a| a.sample_rate).unwrap_or(0),
            bit_depth: audio.and_then(|a| a.bit_depth).unwrap_or(0),
            channels: audio.and_then(|a| a.channels).unwrap_or(0),
            mbid,
            id: item.id,
            source: self.source.clone(),
            title: item.name,
            artist,
            album: item.album,
            album_id: item.album_id,
            track_no: item.index_number,
            disc_no: item.parent_index_number,
            duration: item.run_time_ticks as f64 / TICKS_PER_SECOND,
            year: item.production_year,
            cover,
            format: item.container,
            added: item.date_created.as_deref().map_or(0, parse_date),
            plays: item.user_data.play_count,
            gain: item.normalization_gain,
            peak: None,
        }
    }

    /// A request with a JSON body or none; errors are reported.
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{path}", self.base);
        let auth = auth_header(&self.device_id, Some(&self.token));
        let result = match (method, body) {
            ("DELETE", _) => self
                .agent
                .delete(&url)
                .header("Authorization", &auth)
                .call(),
            (_, Some(body)) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(body.to_string().as_str()),
            (_, None) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .send_empty(),
        };
        result.map_err(|e| match e {
            ureq::Error::StatusCode(401) => {
                "the login expired; sign in again in the settings".into()
            }
            ureq::Error::StatusCode(403) => "the server does not allow this change".into(),
            other => source::describe(other),
        })
    }

    fn random(&self, count: usize, filter: &str) -> Result<Vec<Track>> {
        let items = self.items(&format!(
            "IncludeItemTypes=Audio&SortBy=Random&Limit={}&Fields=Genres{filter}",
            count.clamp(1, 500)
        ))?;
        Ok(items.items.into_iter().map(|i| self.track(i)).collect())
    }

    fn summary(&self, id: String, name: &str, tracks: &[Track]) -> Playlist {
        Playlist {
            id,
            source: self.source.clone(),
            name: name.to_string(),
            track_count: tracks.len() as u32,
            duration: tracks.iter().map(|t| t.duration).sum(),
            cover: tracks.iter().find_map(|t| t.cover.clone()),
            editable: true,
        }
    }
}

impl Backend for Jellyfin {
    fn albums(&self) -> Result<Vec<Album>> {
        const PAGE: usize = 500;
        let mut albums = Vec::new();
        loop {
            let page = self.items(&format!(
                "IncludeItemTypes=MusicAlbum&SortBy=SortName&SortOrder=Ascending\
                 &Fields=ChildCount,Genres&StartIndex={}&Limit={PAGE}",
                albums.len()
            ))?;
            let count = page.items.len();
            albums.extend(page.items.into_iter().map(|i| self.album(i)));
            if count < PAGE || albums.len() >= page.total_record_count || albums.len() > 500_000 {
                break;
            }
        }
        Ok(albums)
    }

    fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        let items = self.items(&format!(
            "ParentId={}&IncludeItemTypes=Audio&SortBy=ParentIndexNumber,IndexNumber,SortName\
             &Fields=MediaSources,Genres,ProviderIds",
            encode(album_id)
        ))?;
        Ok(items.items.into_iter().map(|i| self.track(i)).collect())
    }

    fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let items = self.items(&format!(
            "searchTerm={}&IncludeItemTypes=Audio&Limit=100&Fields=Genres",
            encode(query)
        ))?;
        Ok(items.items.into_iter().map(|i| self.track(i)).collect())
    }

    fn cover(&self, cover: &str, size: u32) -> Result<Vec<u8>> {
        source::read_image(self.get(&format!(
            "/Items/{}/Images/Primary?maxWidth={size}&maxHeight={size}&quality=90",
            encode(cover)
        ))?)
    }

    fn open(&self, track: &Track, quality: StreamQuality) -> Result<MediaInput> {
        let id = encode(&track.id);
        let (path, hint) = match source::served_bitrate(track.format.as_deref(), quality) {
            Some(rate) => (
                format!(
                    "/Audio/{id}/stream.mp3?audioCodec=mp3&audioBitRate={}&deviceId={}",
                    rate * 1000,
                    encode(&self.device_id)
                ),
                Some("mp3".to_string()),
            ),
            None => (
                format!(
                    "/Audio/{id}/stream?static=true&deviceId={}",
                    encode(&self.device_id)
                ),
                track.format.clone(),
            ),
        };
        let reader = StreamReader::start(self.get(&path)?);
        Ok(MediaInput {
            len: reader.len(),
            reader: Box::new(reader),
            hint,
        })
    }

    fn now_playing(&self, track: &Track) {
        self.post(
            "/Sessions/Playing",
            serde_json::json!({ "ItemId": track.id, "CanSeek": true }),
        );
    }

    fn lyrics(&self, track: &Track) -> Result<Option<Lyrics>> {
        // Jellyfin 10.9 and later; a 404 means there are none.
        match self.get(&format!("/Audio/{}/Lyrics", encode(&track.id))) {
            Ok(response) => Ok(lyrics_from(source::read_json(response)?)),
            Err(e) if e == "not found on the server" => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn scrobble(&self, track: &Track) {
        // A stop at the end marks the item as played.
        self.post(
            "/Sessions/Playing/Stopped",
            serde_json::json!({
                "ItemId": track.id,
                "PositionTicks": (track.duration * TICKS_PER_SECOND) as u64,
            }),
        );
    }
    fn songs(&self) -> Result<Vec<Track>> {
        const PAGE: usize = 1000;
        let mut tracks = Vec::new();
        loop {
            let page = self.items(&format!(
                "IncludeItemTypes=Audio&SortBy=SortName&SortOrder=Ascending\
                 &Fields=Genres,DateCreated&StartIndex={}&Limit={PAGE}",
                tracks.len()
            ))?;
            let count = page.items.len();
            tracks.extend(page.items.into_iter().map(|i| self.track(i)));
            if count < PAGE || tracks.len() >= page.total_record_count || tracks.len() > 1_000_000 {
                break;
            }
        }
        Ok(tracks)
    }

    fn playlists(&self) -> Result<Vec<Playlist>> {
        let items = self.items("IncludeItemTypes=Playlist&SortBy=SortName&Fields=ChildCount")?;
        Ok(items
            .items
            .into_iter()
            .filter(|i| i.media_type.as_deref().is_none_or(|m| m == "Audio"))
            .map(|i| Playlist {
                cover: i.image_tags.contains_key("Primary").then(|| i.id.clone()),
                id: i.id,
                source: self.source.clone(),
                name: i.name,
                track_count: i.child_count,
                duration: i.run_time_ticks as f64 / TICKS_PER_SECOND,
                editable: true,
            })
            .collect())
    }

    fn playlist_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        loop {
            let page: Items = source::read_json(self.get(&format!(
                "/Playlists/{}/Items?userId={}&Fields={TRACK_FIELDS}&StartIndex={}&Limit=1000",
                encode(id),
                encode(&self.user_id),
                tracks.len()
            ))?)?;
            let total = page.total_record_count;
            let count = page.items.len();
            // The save endpoint replaces all entries. Never edit a partial list.
            if (count == 0 && tracks.len() < total)
                || (total > 0 && tracks.len() + count > total)
                || (total == 0 && (count >= 1000 || !tracks.is_empty()))
            {
                return Err("the server returned an incomplete playlist".into());
            }
            tracks.extend(page.items.into_iter().map(|item| self.track(item)));
            if tracks.len() >= total {
                return Ok(tracks);
            }
        }
    }

    fn save_playlist(&self, id: Option<&str>, name: &str, tracks: &[Track]) -> Result<Playlist> {
        let ids: Vec<&str> = tracks
            .iter()
            .filter(|t| t.source == self.source)
            .map(|t| t.id.as_str())
            .collect();
        let id = match id {
            // Jellyfin 10.9 and later replace name and items in one go.
            Some(id) => {
                self.send(
                    "POST",
                    &format!("/Playlists/{}", encode(id)),
                    Some(serde_json::json!({ "Name": name, "Ids": ids })),
                )
                .map_err(|e| {
                    if e.contains("HTTP 405") || e == "not found on the server" {
                        "changing playlists needs Jellyfin 10.9 or later".to_string()
                    } else {
                        e
                    }
                })?;
                id.to_string()
            }
            None => {
                let response = self.send(
                    "POST",
                    "/Playlists",
                    Some(serde_json::json!({
                        "Name": name,
                        "Ids": ids,
                        "UserId": self.user_id,
                        "MediaType": "Audio",
                    })),
                )?;
                let created: Created = source::read_json(response)?;
                if created.id.is_empty() {
                    return Err("the server did not create the playlist".into());
                }
                created.id
            }
        };
        let kept: Vec<Track> = tracks
            .iter()
            .filter(|t| t.source == self.source)
            .cloned()
            .collect();
        Ok(self.summary(id, name, &kept))
    }

    fn liked(&self) -> Result<Liked> {
        let mut liked = Liked::default();
        for item in favourite_items(|query| self.items(query))? {
            if item.kind == "MusicAlbum" {
                liked.albums.push(self.album(item));
            } else {
                liked.tracks.push(self.track(item));
            }
        }
        Ok(liked)
    }

    fn set_liked(&self, what: &Favourite, on: bool) -> Result<()> {
        let id = match what {
            Favourite::Track(t) => &t.id,
            Favourite::Album(a) => &a.id,
        };
        // The older of the two addresses; every version still answers it.
        let path = format!(
            "/Users/{}/FavoriteItems/{}",
            encode(&self.user_id),
            encode(id)
        );
        self.send(if on { "POST" } else { "DELETE" }, &path, None)
            .map(|_| ())
    }

    fn delete_playlist(&self, id: &str) -> Result<()> {
        self.send("DELETE", &format!("/Items/{}", encode(id)), None)
            .map(|_| ())
    }

    fn mix(&self, seed: &Seed, count: usize, avoid: &HashSet<String>) -> Result<Vec<Track>> {
        let mut rng = Rng::new();
        let want = count * 3;
        let pick = |tracks: Vec<Track>, rng: &mut Rng| {
            mix::choose_tracks(tracks, |_| 1.0, count, avoid, rng)
        };
        Ok(match seed {
            Seed::Everything => pick(self.random(want, "")?, &mut rng),
            Seed::Genre(g) => pick(
                self.random(want, &format!("&Genres={}", encode(g)))?,
                &mut rng,
            ),
            Seed::Decade(d) => {
                let years: Vec<String> = (*d..d + 10).map(|y| y.to_string()).collect();
                pick(
                    self.random(want, &format!("&Years={}", years.join(",")))?,
                    &mut rng,
                )
            }
            Seed::Artist(name) => {
                let mut tracks = self.random(want, &format!("&Artists={}", encode(name)))?;
                if let Some(genre) = super::subsonic::main_genre(&tracks) {
                    tracks.extend(
                        self.random(want, &format!("&Genres={}", encode(&genre)))
                            .unwrap_or_default(),
                    );
                }
                let weight = |t: &Track| {
                    if t.artist.to_lowercase().contains(&name.to_lowercase()) {
                        3.0
                    } else {
                        1.0
                    }
                };
                mix::choose_tracks(tracks, weight, count, avoid, &mut rng)
            }
            Seed::Track(seed) => {
                let items: Items = source::read_json(self.get(&format!(
                    "/Items/{}/InstantMix?userId={}&Limit={}&Fields=Genres",
                    encode(&seed.id),
                    encode(&self.user_id),
                    count * 5
                ))?)?;
                let mut tracks: Vec<Track> =
                    items.items.into_iter().map(|i| self.track(i)).collect();
                let similar: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
                if tracks.len() < count * 2 {
                    let filter = seed
                        .genre
                        .as_ref()
                        .map(|g| format!("&Genres={}", encode(g)))
                        .unwrap_or_default();
                    tracks.extend(self.random(want * 2, &filter)?);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourites_continue_past_five_thousand_even_with_short_pages() {
        let mut start = 0;
        let items = favourite_items(|query| {
            assert!(query.contains(&format!("&StartIndex={start}&")));
            let end = (start + 800).min(5001);
            let items = (start..end)
                .map(|id| Item {
                    id: id.to_string(),
                    ..Default::default()
                })
                .collect();
            start = end;
            Ok(Items {
                items,
                total_record_count: 5001,
            })
        })
        .unwrap();
        assert_eq!(items.len(), 5001);
        assert_eq!(items.last().unwrap().id, "5000");
    }

    #[test]
    fn parses_items() {
        let json = r#"{"Items":[{"Name":"Song","Id":"abc","RunTimeTicks":2000000000,
            "IndexNumber":3,"ParentIndexNumber":1,"Album":"Al","AlbumId":"al",
            "AlbumArtist":"AA","Artists":["A","B"],"AlbumPrimaryImageTag":"t",
            "ImageTags":{},"Container":"flac"}],"TotalRecordCount":1}"#;
        let items: Items = serde_json::from_str(json).unwrap();
        let api = Jellyfin::new("j", "http://x", "u", "t", "d");
        let track = api.track(items.items.into_iter().next().unwrap());
        assert_eq!(track.duration, 200.0);
        assert_eq!(track.artist, "A, B");
        assert_eq!(track.cover.as_deref(), Some("al"));
        assert_eq!(track.format.as_deref(), Some("flac"));
    }

    #[test]
    fn parses_media_details_and_lyrics() {
        let json = r#"{"Items":[{"Name":"Song","Id":"abc","Genres":["Jazz"],
            "ProviderIds":{"MusicBrainzTrack":"8f3471b5-7e6a-48da-86a9-c1c07a0f47ae"},
            "MediaSources":[{"Bitrate":900000,"MediaStreams":[{"Type":"Audio",
            "SampleRate":96000,"BitDepth":24,"Channels":2,"BitRate":2304000}]}]}]}"#;
        let items: Items = serde_json::from_str(json).unwrap();
        let api = Jellyfin::new("j", "http://x", "u", "t", "d");
        let track = api.track(items.items.into_iter().next().unwrap());
        assert_eq!(track.bitrate, 2304);
        assert_eq!(track.sample_rate, 96000);
        assert_eq!(track.genre.as_deref(), Some("Jazz"));
        assert!(track.mbid.is_some());

        let json = r#"{"Lyrics":[{"Text":"b","Start":20000000},{"Text":"a","Start":10000000}]}"#;
        let lyrics = lyrics_from(serde_json::from_str(json).unwrap()).unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines[0].text, "a");
        assert_eq!(lyrics.lines[0].time, 1.0);
        let plain = lyrics_from(serde_json::from_str(r#"{"Lyrics":[{"Text":"x"}]}"#).unwrap());
        assert!(!plain.unwrap().synced);
    }

    #[test]
    fn header_contains_token_only_when_given() {
        assert!(!auth_header("d", None).contains("Token"));
        assert!(auth_header("d", Some("abc")).ends_with("Token=\"abc\""));
    }
}
