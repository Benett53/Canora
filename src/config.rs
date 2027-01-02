//! Settings, file locations and private file writing.
//!
//! Everything Canora writes lives in the XDG folders of the user and is
//! created with permissions only the user can read: the configuration names
//! servers and accounts, the cache holds the library index.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerKind {
    /// Navidrome, Gonic, Airsonic, Ampache and anything else speaking the
    /// Subsonic API.
    Subsonic,
    Jellyfin,
}

impl ServerKind {
    pub fn label(self) -> &'static str {
        match self {
            ServerKind::Subsonic => "Navidrome / Subsonic",
            ServerKind::Jellyfin => "Jellyfin",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Stable id, also the key of the secret in the keyring.
    pub id: String,
    pub kind: ServerKind,
    pub name: String,
    pub url: String,
    pub username: String,
    /// Jellyfin only: the user id returned at login.
    #[serde(default)]
    pub user_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StreamQuality {
    /// The file as it is on the server.
    #[default]
    Original,
    /// MP3 at 320 kbit/s, transcoded by the server.
    High,
    /// MP3 at 160 kbit/s, for slow connections.
    Low,
}

impl StreamQuality {
    pub const ALL: [StreamQuality; 3] = [Self::Original, Self::High, Self::Low];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::High => "MP3 320 kbit/s",
            Self::Low => "MP3 160 kbit/s",
        }
    }

    /// Bit rate to ask the server for, `None` for the original file.
    pub fn bitrate(self) -> Option<u32> {
        match self {
            Self::Original => None,
            Self::High => Some(320),
            Self::Low => Some(160),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

/// How a page shows its albums, artists or songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    Tiles,
    Small,
    List,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub music_folders: Vec<PathBuf>,
    pub servers: Vec<ServerConfig>,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub quality: StreamQuality,
    /// Report plays to the server (Subsonic scrobble, Jellyfin playback).
    pub scrobble: bool,
    pub check_updates: bool,
    pub last_update_check: u64,
    /// Random id Jellyfin uses to tell devices apart.
    pub device_id: String,
    /// The source selected when the window was closed.
    pub source: String,
    /// Set once the first-run defaults have been applied.
    pub initialised: bool,
    pub eq_enabled: bool,
    /// dB per band, see [`crate::eq::BANDS`].
    pub eq_gains: [f32; 10],
    /// Take the accent colour from the playing cover.
    pub accent_from_cover: bool,
    /// The accent when it does not come from the cover.
    pub accent: [u8; 3],
    /// Shorter, calmer transitions.
    pub reduce_motion: bool,
    /// Now playing shows lyrics instead of the queue.
    pub show_lyrics: bool,
    /// Play every track equally loud.
    pub even_volume: bool,
    /// Seconds tracks overlap; `0` is off.
    pub crossfade: u32,
    /// Keep a listening history for the suggestions.
    pub keep_history: bool,
    pub favourite_artists: Vec<String>,
    /// The question about liked artists on Home was answered or closed.
    pub taste_asked: bool,
    pub albums_look: Look,
    pub artists_look: Look,
    pub songs_look: Look,
    /// Size of the window when it was last changed.
    pub window: Option<[f32; 2]>,
    pub maximized: bool,
}

pub const SMALLEST_WINDOW: [f32; 2] = [980.0, 640.0];

impl Default for Config {
    fn default() -> Self {
        Self {
            music_folders: Vec::new(),
            servers: Vec::new(),
            volume: 0.8,
            shuffle: false,
            repeat: Repeat::Off,
            quality: StreamQuality::Original,
            scrobble: true,
            check_updates: true,
            last_update_check: 0,
            device_id: String::new(),
            source: crate::model::LOCAL_SOURCE.into(),
            initialised: false,
            eq_enabled: false,
            eq_gains: [0.0; 10],
            accent_from_cover: true,
            accent: [0xD9, 0xA5, 0x5B],
            reduce_motion: false,
            show_lyrics: false,
            even_volume: true,
            crossfade: 0,
            keep_history: true,
            favourite_artists: Vec::new(),
            taste_asked: false,
            albums_look: Look::Tiles,
            artists_look: Look::Tiles,
            songs_look: Look::List,
            window: None,
            maximized: false,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config: Config = std::fs::read(config_dir().join("config.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if config.device_id.is_empty() {
            config.device_id = random_hex(16);
        }
        if !config.initialised {
            config.initialised = true;
            if let Some(music) = xdg_music_dir().filter(|dir| dir.is_dir()) {
                config.music_folders.push(music);
            }
        }
        config.volume = config.volume.clamp(0.0, 1.0);
        config.crossfade = config.crossfade.min(12);
        config.window = config.window.filter(|size| {
            let least = SMALLEST_WINDOW.iter();
            size.iter()
                .zip(least)
                .all(|(s, l)| (*l..=16_384.0).contains(s))
        });
        for g in &mut config.eq_gains {
            *g = if g.is_finite() {
                g.clamp(-crate::eq::RANGE, crate::eq::RANGE)
            } else {
                0.0
            };
        }
        config
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        write_private(&config_dir().join("config.json"), &bytes)
    }

    pub fn server(&self, id: &str) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| s.id == id)
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => home().join(fallback),
    }
}

/// `CANORA_HOME` keeps a test copy apart from the real settings.
fn base(var: &str, fallback: &str, leaf: &str) -> PathBuf {
    if let Some(root) = std::env::var_os("CANORA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(root).join(leaf);
    }
    xdg(var, fallback).join("canora")
}

pub fn config_dir() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config", "config")
}

pub fn cache_dir() -> PathBuf {
    base("XDG_CACHE_HOME", ".cache", "cache")
}

pub fn state_dir() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state", "state")
}

/// The user's music folder from `user-dirs.dirs`, else `~/Music`.
fn xdg_music_dir() -> Option<PathBuf> {
    let home = home();
    let dirs = xdg("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs");
    if let Ok(text) = std::fs::read_to_string(dirs) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("XDG_MUSIC_DIR=") {
                let value = value.trim().trim_matches('"');
                let path = match value.strip_prefix("$HOME") {
                    Some(rest) => home.join(rest.trim_start_matches('/')),
                    None => PathBuf::from(value),
                };
                if path.is_absolute() && path != home {
                    return Some(path);
                }
            }
        }
    }
    Some(home.join("Music"))
}

/// Create `dir` and its parents with mode 0700.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Write `bytes` atomically to `path` with mode 0600.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    if getrandom::fill(&mut buf).is_err() {
        // The kernel RNG does not fail on Linux; this is only a fallback.
        use std::hash::{BuildHasher, Hasher};
        for chunk in buf.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(
                std::time::UNIX_EPOCH
                    .elapsed()
                    .map_or(0, |d| d.as_nanos() as u64),
            );
            let v = h.finish().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    buf
}

pub fn random_hex(len: usize) -> String {
    let bytes: [u8; 32] = random_bytes();
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .chars()
        .take(len)
        .collect()
}

/// FNV-1a, for cache file names. Not used for anything security related.
pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("canora-test-{}", random_hex(12)));
        let file = dir.join("sub/config.json");
        write_private(&file, b"{}").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let mode = std::fs::metadata(dir.join("sub"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn random_hex_has_requested_length() {
        assert_eq!(random_hex(16).len(), 16);
        assert_ne!(random_hex(16), random_hex(16));
    }

    #[test]
    fn older_configs_get_new_defaults() {
        let config: Config = serde_json::from_str(r#"{"volume":0.5}"#).unwrap();
        assert!(config.accent_from_cover);
        assert_eq!(config.eq_gains, [0.0; 10]);
        assert_eq!(config.volume, 0.5);
    }

    #[test]
    fn repeat_cycles() {
        assert_eq!(Repeat::Off.next(), Repeat::All);
        assert_eq!(Repeat::All.next(), Repeat::One);
        assert_eq!(Repeat::One.next(), Repeat::Off);
    }
}
