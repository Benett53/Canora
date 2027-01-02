//! Media keys and desktop widgets, through MPRIS on the session bus.
//!
//! The bus connection has a thread of its own that sleeps until something
//! arrives, so an idle player causes no wake-ups.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{blocking::Connection, interface};

use crate::config::Repeat;
use crate::model::Track;

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// What the desktop asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    /// Forwards, or backwards when negative.
    SeekBy(f64),
    SeekTo(f64),
    Volume(f64),
    Shuffle(bool),
    Repeat(Repeat),
    Raise,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
        }
    }
}

/// What the desktop sees of the player.
#[derive(Clone, Default, PartialEq)]
pub struct Shown {
    pub status: Status,
    pub volume: f64,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub can_next: bool,
    pub can_previous: bool,
    pub has_track: bool,
}

struct State {
    shown: Shown,
    metadata: HashMap<&'static str, OwnedValue>,
    track_path: String,
    /// Seconds into the track, and since when that holds.
    position: (f64, Instant),
}

impl State {
    fn position(&self) -> f64 {
        let (at, since) = self.position;
        match self.shown.status {
            Status::Playing => at + since.elapsed().as_secs_f64(),
            _ => at,
        }
    }
}

type Shared = Arc<Mutex<State>>;
type Send_ = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Controls {
    connection: Connection,
    state: Shared,
}

fn micros(seconds: f64) -> i64 {
    (seconds.max(0.0) * 1e6) as i64
}

fn loop_name(repeat: Repeat) -> &'static str {
    match repeat {
        Repeat::Off => "None",
        Repeat::One => "Track",
        Repeat::All => "Playlist",
    }
}

fn loop_from(name: &str) -> Option<Repeat> {
    [Repeat::Off, Repeat::One, Repeat::All]
        .into_iter()
        .find(|r| loop_name(*r) == name)
}

/// A path as a `file:` address, with everything unusual escaped.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy();
    let parts: Vec<String> = text.split('/').map(crate::source::encode).collect();
    format!("file://{}", parts.join("/"))
}

impl Controls {
    /// Appear on the session bus. `None` without one.
    pub fn new(send: impl Fn(Event) + Send + Sync + 'static) -> Option<Self> {
        let send: Send_ = Arc::new(send);
        let state: Shared = Arc::new(Mutex::new(State {
            shown: Shown::default(),
            metadata: HashMap::new(),
            track_path: NO_TRACK.into(),
            position: (0.0, Instant::now()),
        }));
        let connection = Connection::session().ok()?;
        let app = AppFace { send: send.clone() };
        connection.object_server().at(PATH, app).ok()?;
        let player = PlayerFace {
            state: state.clone(),
            send,
        };
        connection.object_server().at(PATH, player).ok()?;
        // A second copy, as in tests, gets a name of its own.
        let name = "org.mpris.MediaPlayer2.canora";
        if connection.request_name(name).is_err() {
            let own = format!("{name}.instance{}", std::process::id());
            connection.request_name(own).ok()?;
        }
        Some(Self { connection, state })
    }

    fn changed(&self, changes: HashMap<&str, Value<'_>>) {
        if changes.is_empty() {
            return;
        }
        let none: Vec<&str> = Vec::new();
        let _ = self.connection.emit_signal(
            None::<&str>,
            PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(PLAYER, changes, none),
        );
    }

    /// The playing track, `None` when there is none. `id` stays the same as
    /// long as the track does: desktops key their picture by it.
    pub fn set_track(&self, id: u64, track: Option<&Track>, duration: f64, cover: Option<&Path>) {
        let path = match track {
            Some(_) => format!("/org/canora/track/{id}"),
            None => NO_TRACK.to_string(),
        };
        let metadata = track
            .map(|t| describe(t, &path, duration, cover))
            .unwrap_or_default();
        let value: HashMap<&str, Value> = metadata
            .iter()
            .filter_map(|(k, v)| Some((*k, v.try_clone().ok()?.into())))
            .collect();
        if let Ok(mut state) = self.state.lock() {
            state.metadata = metadata;
            state.track_path = path;
        }
        self.changed(HashMap::from([("Metadata", Value::from(value))]));
    }

    /// Everything else. Only what differs is announced.
    pub fn update(&self, now: Shown, position: f64) {
        let mut changes: HashMap<&str, Value> = HashMap::new();
        if let Ok(mut state) = self.state.lock() {
            let old = std::mem::replace(&mut state.shown, now.clone());
            state.position = (position, Instant::now());
            if old.status != now.status {
                changes.insert("PlaybackStatus", now.status.name().into());
            }
            if old.volume != now.volume {
                changes.insert("Volume", now.volume.into());
            }
            if old.shuffle != now.shuffle {
                changes.insert("Shuffle", now.shuffle.into());
            }
            if old.repeat != now.repeat {
                changes.insert("LoopStatus", loop_name(now.repeat).into());
            }
            if old.can_next != now.can_next {
                changes.insert("CanGoNext", now.can_next.into());
            }
            if old.can_previous != now.can_previous {
                changes.insert("CanGoPrevious", now.can_previous.into());
            }
            if old.has_track != now.has_track {
                for name in ["CanPlay", "CanPause", "CanSeek"] {
                    changes.insert(name, now.has_track.into());
                }
            }
        }
        self.changed(changes);
    }

    /// The position jumped; widgets count on by themselves otherwise.
    pub fn seeked(&self, position: f64) {
        if let Ok(mut state) = self.state.lock() {
            state.position = (position, Instant::now());
        }
        let _ =
            self.connection
                .emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &micros(position));
    }
}

fn describe(
    track: &Track,
    path: &str,
    duration: f64,
    cover: Option<&Path>,
) -> HashMap<&'static str, OwnedValue> {
    let mut out = HashMap::new();
    let mut put = |key, value: Value| {
        if let Ok(value) = value.try_into() {
            out.insert(key, value);
        }
    };
    if let Ok(path) = ObjectPath::try_from(path) {
        put("mpris:trackid", path.into());
    }
    put("xesam:title", track.title.as_str().into());
    put("xesam:album", track.album.as_str().into());
    put("xesam:artist", vec![track.artist.as_str()].into());
    if let Some(genre) = &track.genre {
        put("xesam:genre", vec![genre.as_str()].into());
    }
    if track.track_no > 0 {
        put("xesam:trackNumber", (track.track_no as i32).into());
    }
    if track.disc_no > 0 {
        put("xesam:discNumber", (track.disc_no as i32).into());
    }
    if duration > 0.0 {
        put("mpris:length", micros(duration).into());
    }
    if let Some(cover) = cover {
        put("mpris:artUrl", file_url(cover).into());
    }
    out
}

struct AppFace {
    send: Send_,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl AppFace {
    fn raise(&self) {
        (self.send)(Event::Raise);
    }

    fn quit(&self) {
        (self.send)(Event::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        "Canora"
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "canora"
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct PlayerFace {
    state: Shared,
    send: Send_,
}

impl PlayerFace {
    fn read<T: Default>(&self, what: impl FnOnce(&State) -> T) -> T {
        self.state.lock().map(|s| what(&s)).unwrap_or_default()
    }

    /// A value set from outside holds at once: it is announced right after.
    fn write(&self, what: impl FnOnce(&mut Shown)) {
        if let Ok(mut state) = self.state.lock() {
            what(&mut state.shown);
        }
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerFace {
    fn next(&self) {
        (self.send)(Event::Next);
    }

    fn previous(&self) {
        (self.send)(Event::Previous);
    }

    fn pause(&self) {
        (self.send)(Event::Pause);
    }

    fn play_pause(&self) {
        (self.send)(Event::Toggle);
    }

    fn stop(&self) {
        (self.send)(Event::Stop);
    }

    fn play(&self) {
        (self.send)(Event::Play);
    }

    fn seek(&self, offset: i64) {
        (self.send)(Event::SeekBy(offset as f64 / 1e6));
    }

    fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        // For a track that is over by now the request is stale.
        let current = self.read(|s| s.track_path == track.as_str());
        if current && position >= 0 {
            (self.send)(Event::SeekTo(position as f64 / 1e6));
        }
    }

    fn open_uri(&self, _uri: &str) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(
            "Canora opens no addresses".into(),
        ))
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.read(|s| s.shown.status).name().into()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        loop_name(self.read(|s| s.shown.repeat)).into()
    }

    #[zbus(property)]
    fn set_loop_status(&self, name: String) {
        if let Some(repeat) = loop_from(&name) {
            self.write(|s| s.repeat = repeat);
            (self.send)(Event::Repeat(repeat));
        }
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_rate(&self, _rate: f64) {}

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.read(|s| s.shown.shuffle)
    }

    #[zbus(property)]
    fn set_shuffle(&self, on: bool) {
        self.write(|s| s.shuffle = on);
        (self.send)(Event::Shuffle(on));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.read(|s| {
            s.metadata
                .iter()
                .filter_map(|(k, v)| Some((k.to_string(), v.try_clone().ok()?)))
                .collect()
        })
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.read(|s| s.shown.volume)
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) {
        if volume.is_finite() {
            let volume = volume.clamp(0.0, 1.0);
            self.write(|s| s.volume = volume);
            (self.send)(Event::Volume(volume));
        }
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        micros(self.read(State::position))
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.read(|s| s.shown.can_next)
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.read(|s| s.shown.can_previous)
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.read(|s| s.shown.has_track)
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.read(|s| s.shown.has_track)
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.read(|s| s.shown.has_track)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }

    /// Declared for introspection; [`Controls::seeked`] sends it.
    #[zbus(signal)]
    async fn seeked(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        position: i64,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_names_go_both_ways() {
        for repeat in [Repeat::Off, Repeat::One, Repeat::All] {
            assert_eq!(loop_from(loop_name(repeat)), Some(repeat));
        }
        assert_eq!(loop_from("Sideways"), None);
    }

    #[test]
    fn cover_addresses_are_escaped() {
        assert_eq!(
            file_url(Path::new("/home/a b/c#1/ü.jpg")),
            "file:///home/a%20b/c%231/%C3%BC.jpg"
        );
    }

    #[test]
    fn metadata_has_what_desktops_need() {
        let track = Track {
            title: "One".into(),
            artist: "Two".into(),
            ..Default::default()
        };
        let data = describe(&track, "/org/canora/track/1", 12.5, None);
        assert_eq!(i64::try_from(&data["mpris:length"]).unwrap(), 12_500_000);
        assert!(data.contains_key("mpris:trackid"));
        assert!(!data.contains_key("mpris:artUrl"));
    }
}
