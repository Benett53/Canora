//! Jellyfin (and Emby, which shares the API).
//!
//! The password is used once to log in; afterwards only the access token is
//! kept. The token travels in the `Authorization` header, never in a URL, so
//! it does not end up in proxy or server logs.

use serde::Deserialize;

use crate::config::StreamQuality;
use crate::model::{Album, Track};
use crate::source::{self, Backend, MediaInput, Result, StreamReader, encode};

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
    let response = source::agent()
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

impl Jellyfin {
    pub fn new(source: &str, base: &str, user_id: &str, token: &str, device_id: &str) -> Self {
        Self {
            source: source.to_string(),
            base: base.trim_end_matches('/').to_string(),
            user_id: user_id.to_string(),
            token: token.to_string(),
            device_id: device_id.to_string(),
            agent: source::agent(),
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
        Track {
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
                 &Fields=ChildCount&StartIndex={}&Limit={PAGE}",
                albums.len()
            ))?;
            let count = page.items.len();
            albums.extend(page.items.into_iter().map(|item| {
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
                }
            }));
            if count < PAGE || albums.len() >= page.total_record_count || albums.len() > 500_000 {
                break;
            }
        }
        Ok(albums)
    }

    fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        let items = self.items(&format!(
            "ParentId={}&IncludeItemTypes=Audio&SortBy=ParentIndexNumber,IndexNumber,SortName",
            encode(album_id)
        ))?;
        Ok(items.items.into_iter().map(|i| self.track(i)).collect())
    }

    fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let items = self.items(&format!(
            "searchTerm={}&IncludeItemTypes=Audio&Limit=100",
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
        let (path, hint) = match quality.bitrate() {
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn header_contains_token_only_when_given() {
        assert!(!auth_header("d", None).contains("Token"));
        assert!(auth_header("d", Some("abc")).ends_with("Token=\"abc\""));
    }
}
