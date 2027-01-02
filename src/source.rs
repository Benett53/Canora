//! The interface every music source implements, and the HTTP plumbing the
//! servers share.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use crate::config::StreamQuality;
use crate::mix::Seed;
use crate::model::{Album, Liked, Lyrics, Playlist, Track};

pub type Result<T> = std::result::Result<T, String>;

pub trait ReadSeek: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> ReadSeek for T {}

/// Audio data ready for the decoder.
pub struct MediaInput {
    pub reader: Box<dyn ReadSeek>,
    pub len: Option<u64>,
    pub hint: Option<String>,
}

pub trait Backend: Send + Sync {
    fn albums(&self) -> Result<Vec<Album>>;
    fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>>;
    fn search_tracks(&self, query: &str) -> Result<Vec<Track>>;
    /// Encoded image bytes for `cover`, about `size` pixels wide.
    fn cover(&self, cover: &str, size: u32) -> Result<Vec<u8>>;
    fn open(&self, track: &Track, quality: StreamQuality) -> Result<MediaInput>;
    /// The track started playing.
    fn now_playing(&self, _track: &Track) {}
    /// The track was played far enough to count.
    fn scrobble(&self, _track: &Track) {}
    /// Lyrics for the track, synced where the source has times.
    fn lyrics(&self, _track: &Track) -> Result<Option<Lyrics>> {
        Ok(None)
    }
    /// Every track of the source.
    fn songs(&self) -> Result<Vec<Track>> {
        Err("this source cannot list all its songs".into())
    }
    fn playlists(&self) -> Result<Vec<Playlist>> {
        Ok(Vec::new())
    }
    fn playlist_tracks(&self, _id: &str) -> Result<Vec<Track>> {
        Err("this source has no playlists".into())
    }
    /// Create a playlist (`id` is `None`) or replace the name and tracks of
    /// an existing one.
    fn save_playlist(&self, _id: Option<&str>, _name: &str, _tracks: &[Track]) -> Result<Playlist> {
        Err("this source cannot save playlists".into())
    }
    fn delete_playlist(&self, _id: &str) -> Result<()> {
        Err("this source cannot delete playlists".into())
    }
    /// The favourites, newest first where the source knows the order.
    fn liked(&self) -> Result<Liked> {
        Ok(Liked::default())
    }
    fn set_liked(&self, _what: &Favourite, _on: bool) -> Result<()> {
        Err("this source has no favourites".into())
    }
    /// Artists who work with this one or their circle, closest first.
    fn related(&self, _artist: &str) -> Vec<String> {
        Vec::new()
    }
    /// Up to `count` tracks for the Auto DJ, none of them in `avoid`.
    fn mix(&self, _seed: &Seed, _count: usize, _avoid: &HashSet<String>) -> Result<Vec<Track>> {
        Err("this source has no Auto DJ".into())
    }
}

/// Something that can be marked as a favourite.
#[derive(Debug, Clone, PartialEq)]
pub enum Favourite {
    Track(Box<Track>),
    Album(Album),
}

impl Favourite {
    pub fn source(&self) -> &str {
        match self {
            Self::Track(t) => &t.source,
            Self::Album(a) => &a.source,
        }
    }
}

/// All configured sources by id, shared by the UI and the player thread.
#[derive(Clone, Default)]
pub struct Registry(Arc<RwLock<HashMap<String, Arc<dyn Backend>>>>);

impl Registry {
    pub fn get(&self, id: &str) -> Option<Arc<dyn Backend>> {
        self.0.read().ok()?.get(id).cloned()
    }

    pub fn insert(&self, id: &str, backend: Arc<dyn Backend>) {
        if let Ok(mut map) = self.0.write() {
            map.insert(id.to_string(), backend);
        }
    }

    pub fn remove(&self, id: &str) {
        if let Ok(mut map) = self.0.write() {
            map.remove(id);
        }
    }
}

/// The bit rate to ask a server for, `None` for the file as it is. Formats
/// whose structure can only be checked as a whole are always converted:
/// playback would have to wait for the entire download.
pub fn served_bitrate(format: Option<&str>, quality: StreamQuality) -> Option<u32> {
    quality.bitrate().or_else(|| {
        let format = format?.to_ascii_lowercase();
        ["mka", "mkv", "webm", "matroska", "caf"]
            .iter()
            .any(|f| format.split(',').any(|x| x.trim() == *f))
            .then_some(320)
    })
}

// --- HTTP --------------------------------------------------------------------

/// JSON answers larger than this are refused. Big enough for libraries with
/// hundreds of thousands of songs per page, small enough to stop a server
/// from exhausting memory.
const JSON_LIMIT: u64 = 64 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 24 * 1024 * 1024;
/// Streams are held in memory; nothing playable is larger.
const STREAM_LIMIT: u64 = 1024 * 1024 * 1024;

/// With `secure` every request and redirect has to use HTTPS, so a server that
/// was set up with it cannot be talked down to plain HTTP.
pub fn agent(secure: bool) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    ureq::Agent::config_builder()
        .https_only(secure)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .user_agent(concat!("Canora/", env!("CARGO_PKG_VERSION")))
        // The system trust store, so servers behind a private CA work once
        // the CA is installed on the machine. Invalid certificates are never
        // accepted.
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .max_redirects(5)
        .build()
        .into()
}

/// A sentence a person can act on, rather than the library's wording.
pub fn describe(error: ureq::Error) -> String {
    use std::io::ErrorKind;
    match error {
        ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => {
            "the server refused the login".into()
        }
        ureq::Error::StatusCode(404) => "not found on the server".into(),
        ureq::Error::StatusCode(code @ (502..=504)) => {
            format!("the server is not available right now (HTTP {code})")
        }
        ureq::Error::StatusCode(code @ 500..=599) => {
            format!("the server ran into a problem (HTTP {code})")
        }
        ureq::Error::StatusCode(code) => format!("the server answered with HTTP {code}"),
        ureq::Error::Io(e) => match e.kind() {
            ErrorKind::ConnectionRefused => {
                "the server refused the connection; is it running?".into()
            }
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
                "the connection was interrupted".into()
            }
            ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => {
                "the network is not reachable; check the connection".into()
            }
            ErrorKind::TimedOut => "the server did not answer in time".into(),
            _ => format!("connection failed: {e}"),
        },
        ureq::Error::Timeout(_) => "the server did not answer in time".into(),
        ureq::Error::HostNotFound => "server not found; check the address".into(),
        ureq::Error::ConnectionFailed => "could not connect to the server".into(),
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => {
            "the server redirected too often".into()
        }
        ureq::Error::BodyExceedsLimit(_) => "the server sent more data than expected".into(),
        ureq::Error::BodyStalled => "the download stalled".into(),
        other => {
            let text = other.to_string();
            if text.to_lowercase().contains("certificate") {
                format!("the server's certificate is not trusted ({text})")
            } else {
                text
            }
        }
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(
    response: ureq::http::Response<ureq::Body>,
) -> Result<T> {
    let mut response = response;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(JSON_LIMIT)
        .read_to_vec()
        .map_err(describe)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("unexpected answer from the server: {e}"))
}

pub fn read_image(response: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>> {
    let mut response = response;
    response
        .body_mut()
        .with_config()
        .limit(IMAGE_LIMIT)
        .read_to_vec()
        .map_err(describe)
}

/// Check a server address typed by the user and bring it into one shape.
pub fn normalise_url(input: &str) -> Result<String> {
    let mut url = input.trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        return Err("enter the server address".into());
    }
    if !url.contains("://") {
        // Encrypted unless the address is in the local network, where servers
        // rarely have a certificate.
        let plain = format!("http://{url}");
        url = if is_plain_remote(&plain) {
            format!("https://{url}")
        } else {
            plain
        };
    }
    let (scheme, rest) = url.split_once("://").unwrap_or(("", ""));
    if scheme != "http" && scheme != "https" {
        return Err("the address must start with http:// or https://".into());
    }
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err("the address is not valid".into());
    }
    if rest.contains('@') {
        return Err("put the user name in its own field, not in the address".into());
    }
    Ok(url)
}

/// `true` when credentials would cross the internet unencrypted.
pub fn is_plain_remote(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    if let Some(v6) = rest.strip_prefix('[') {
        let address = v6.split([']', '%']).next().unwrap_or("");
        return match address.parse::<std::net::Ipv6Addr>() {
            Ok(ip) => !(ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()),
            Err(_) => true,
        };
    }
    let host = rest.split(['/', ':']).next().unwrap_or("");
    let local = host == "localhost"
        || host.ends_with(".local")
        || host.ends_with(".lan")
        || host.ends_with(".home.arpa")
        || !host.contains('.');
    if local {
        return false;
    }
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => !(ip.is_private() || ip.is_loopback() || ip.is_link_local()),
        Err(_) => true,
    }
}

pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// --- Streaming ---------------------------------------------------------------

struct Buffer {
    data: Vec<u8>,
    done: bool,
    error: Option<String>,
    cancelled: bool,
}

type SharedBuffer = Arc<(Mutex<Buffer>, Condvar)>;

/// A download that can be read and seeked while it is still running.
///
/// Playback starts as soon as the decoder has its first packets; the rest
/// arrives in the background. Reads past what has arrived wait for it.
pub struct StreamReader {
    shared: SharedBuffer,
    pos: u64,
    len: Option<u64>,
}

/// How long a read waits for data before giving up on the stream.
const STALL_TIMEOUT: Duration = Duration::from_secs(25);

impl StreamReader {
    pub fn start(response: ureq::http::Response<ureq::Body>) -> Self {
        let len = response.body().content_length();
        let shared: SharedBuffer = Arc::new((
            Mutex::new(Buffer {
                // A length is only a promise; do not reserve whatever it says.
                data: Vec::with_capacity(len.unwrap_or(8 << 20).min(64 << 20) as usize),
                done: false,
                error: None,
                cancelled: false,
            }),
            Condvar::new(),
        ));
        let writer = shared.clone();
        let mut reader = response.into_body().into_reader();
        let _ = std::thread::Builder::new()
            .name("canora-stream".into())
            .spawn(move || {
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    let result = reader.read(&mut chunk);
                    let (lock, cond) = &*writer;
                    let Ok(mut buf) = lock.lock() else { return };
                    if buf.cancelled {
                        return;
                    }
                    match result {
                        Ok(0) => buf.done = true,
                        Ok(n) if buf.data.len() as u64 + n as u64 > STREAM_LIMIT => {
                            buf.error = Some("stream too large".into());
                            buf.done = true;
                        }
                        Ok(n) => buf.data.extend_from_slice(&chunk[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            buf.error = Some(e.to_string());
                            buf.done = true;
                        }
                    }
                    let finished = buf.done;
                    drop(buf);
                    cond.notify_all();
                    if finished {
                        return;
                    }
                }
            });
        Self {
            shared,
            pos: 0,
            len,
        }
    }

    pub fn len(&self) -> Option<u64> {
        self.len
    }

    /// Wait until `want` bytes are there or the download ended.
    fn wait_for(&self, want: u64) -> std::io::Result<()> {
        let (lock, cond) = &*self.shared;
        let mut buf = lock.lock().map_err(|_| std::io::Error::other("poisoned"))?;
        while (buf.data.len() as u64) < want && !buf.done {
            let (next, timeout) = cond
                .wait_timeout(buf, STALL_TIMEOUT)
                .map_err(|_| std::io::Error::other("poisoned"))?;
            buf = next;
            if timeout.timed_out() && (buf.data.len() as u64) < want && !buf.done {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the stream stalled",
                ));
            }
        }
        Ok(())
    }
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        self.wait_for(self.pos + 1)?;
        let (lock, _) = &*self.shared;
        let buf = lock.lock().map_err(|_| std::io::Error::other("poisoned"))?;
        let start = self.pos as usize;
        if start >= buf.data.len() {
            return match &buf.error {
                Some(e) => Err(std::io::Error::other(e.clone())),
                None => Ok(0),
            };
        }
        let n = out.len().min(buf.data.len() - start);
        out[..n].copy_from_slice(&buf.data[start..start + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                let len = match self.len {
                    Some(len) => len,
                    None => {
                        // Unknown length: only the finished download knows it.
                        self.wait_for(u64::MAX)?;
                        let (lock, _) = &*self.shared;
                        lock.lock()
                            .map_err(|_| std::io::Error::other("poisoned"))?
                            .data
                            .len() as u64
                    }
                };
                len as i64 + d
            }
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

impl Drop for StreamReader {
    fn drop(&mut self) {
        if let Ok(mut buf) = self.shared.0.lock() {
            buf.cancelled = true;
            // Frees the memory now rather than when the download thread ends.
            buf.data = Vec::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_checked() {
        assert_eq!(
            normalise_url("music.example.org/").unwrap(),
            "https://music.example.org"
        );
        assert_eq!(normalise_url("nas:4533").unwrap(), "http://nas:4533");
        assert_eq!(
            normalise_url("192.168.1.4:8096").unwrap(),
            "http://192.168.1.4:8096"
        );
        assert_eq!(
            normalise_url(" https://x.org/navidrome/ ").unwrap(),
            "https://x.org/navidrome"
        );
        assert!(normalise_url("ftp://x.org").is_err());
        assert!(normalise_url("https://user:pw@x.org").is_err());
        assert!(normalise_url("").is_err());
        assert!(normalise_url("javascript://x").is_err());
    }

    #[test]
    fn plain_remote_detection() {
        assert!(!is_plain_remote("https://music.example.org"));
        assert!(!is_plain_remote("http://192.168.1.10:4533"));
        assert!(!is_plain_remote("http://localhost:4533"));
        assert!(!is_plain_remote("http://nas:4533"));
        assert!(!is_plain_remote("http://nas.local:4533"));
        assert!(is_plain_remote("http://music.example.org"));
        assert!(is_plain_remote("http://8.8.8.8"));
        assert!(!is_plain_remote("http://[::1]:4533"));
        assert!(!is_plain_remote("http://[fd00::4]:4533"));
        assert!(is_plain_remote("http://[2001:db8::1]:4533"));
    }

    #[test]
    fn errors_read_as_sentences() {
        assert!(describe(ureq::Error::StatusCode(503)).contains("not available"));
        assert!(describe(ureq::Error::HostNotFound).contains("check the address"));
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(describe(ureq::Error::Io(refused)).contains("is it running"));
    }

    #[test]
    fn encoding_escapes_reserved_characters() {
        assert_eq!(encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }
}
