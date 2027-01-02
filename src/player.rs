//! Playback.
//!
//! One thread owns the audio output, the queue and the media controls
//! (MPRIS). The window only sends commands and reads snapshots, so playback,
//! track changes and media keys keep working while the window is hidden or
//! minimised and the UI draws no frames.
//!
//! The next track is opened shortly before the current one ends and queued
//! behind it in the output, which makes album playback gapless.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rodio::{Player, Source};
use serde::{Deserialize, Serialize};

use crate::config::{self, Repeat, StreamQuality};
use crate::covers;
use crate::decode::{self, Careful};
use crate::eq::{EqShared, Equalizer};
use crate::fade::{FadeOut, Faded};
use crate::history::History;
use crate::loudness::{self, Level};
use crate::model::{Track, audio_line};
use crate::mpris;
use crate::source::{self, Registry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
}

/// When playback should stop on its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sleep {
    /// In this many seconds.
    In(f64),
    EndOfTrack,
}

/// What the output is actually playing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamInfo {
    pub format: Option<String>,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_depth: u32,
    pub bitrate: u32,
    /// The server converted the file.
    pub transcoded: bool,
}

impl StreamInfo {
    pub fn line(&self) -> String {
        let mut line = audio_line(
            self.format.as_deref(),
            self.bit_depth,
            self.sample_rate,
            self.bitrate,
        );
        if self.channels == 1 {
            line.push_str(" · mono");
        } else if self.channels > 2 {
            line.push_str(&format!(" · {} ch", self.channels));
        }
        if self.transcoded {
            line.push_str(" · converted");
        }
        line
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub state: PlayState,
    pub queue: Arc<Vec<Track>>,
    /// Changes whenever the queue does.
    pub queue_version: u64,
    pub index: Option<usize>,
    pub position: f64,
    pub duration: f64,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Latest error, with a counter so the UI shows each one once.
    pub error: Option<(u64, String)>,
    /// Bumped when the media controls ask for the window.
    pub raise: u64,
    pub quit: bool,
    /// The player thread saved the queue and stopped.
    pub stopped: bool,
    pub stream: Option<StreamInfo>,
    pub sleep: Option<Sleep>,
}

impl Snapshot {
    pub fn current(&self) -> Option<&Track> {
        self.index.and_then(|i| self.queue.get(i))
    }
}

pub enum Command {
    /// Replace the queue and play `start`.
    SetQueue {
        tracks: Vec<Track>,
        start: usize,
    },
    Append(Vec<Track>),
    PlayNext(Vec<Track>),
    Jump(usize),
    Remove(usize),
    /// Take the track at `from` and put it before the one at `to`.
    Move {
        from: usize,
        to: usize,
    },
    Clear,
    Toggle,
    Next,
    Previous,
    Seek(f64),
    Volume(f32),
    Shuffle(bool),
    Repeat(Repeat),
    Quality(StreamQuality),
    Scrobble(bool),
    /// Play everything equally loud.
    EvenVolume(bool),
    /// Seconds tracks overlap; `0` plays them one after the other.
    Crossfade(u32),
    Sleep(Option<Sleep>),
    Shutdown,
    // Internal.
    Loaded {
        /// For a preload its serial.
        generation: u64,
        preload: bool,
        result: Result<Loaded, String>,
    },
    CoverFile {
        generation: u64,
        path: PathBuf,
    },
    Media(mpris::Event),
}

pub struct Loaded {
    decoder: Careful,
    duration: f64,
    info: StreamInfo,
    level: Option<Level>,
}

#[cfg(test)]
impl Loaded {
    pub fn into_decoder(self) -> Careful {
        self.decoder
    }
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
}

impl Handle {
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    /// Stop playback and wait (briefly) until the queue is saved.
    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            if self.shared.lock().map(|s| s.stopped).unwrap_or(true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

pub struct Options {
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub quality: StreamQuality,
    pub scrobble: bool,
    pub eq: Arc<EqShared>,
    pub even_volume: bool,
    pub crossfade: u32,
    pub history: Arc<History>,
}

/// Start the playback thread. `wake` asks the UI for a new frame.
pub fn spawn(
    registry: Registry,
    options: Options,
    wake: impl Fn() + Send + Sync + 'static,
) -> Handle {
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Mutex::new(Snapshot {
        volume: options.volume,
        shuffle: options.shuffle,
        repeat: options.repeat,
        ..Default::default()
    }));
    let handle = Handle {
        tx: tx.clone(),
        shared: shared.clone(),
    };
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
    let _ = std::thread::Builder::new()
        .name("canora-player".into())
        .spawn(move || {
            let mut controller = Controller::new(registry, options, tx, shared, wake);
            controller.run(rx);
        });
    handle
}

struct Preload {
    /// Tells the answer for this one from that for an abandoned one.
    serial: u64,
    index: usize,
    track_id: String,
    ready: bool,
    stale: bool,
    duration: f64,
    info: Option<StreamInfo>,
    fade: FadeOut,
    factor: f32,
    /// Waits here for the crossfade instead of behind the current track.
    held: Option<Careful>,
    crossing: bool,
}

/// Unplayable tracks in a row that are skipped before playback stops.
const MAX_SKIPS: u32 = 5;

/// How long the audio device stays open without music.
const REST_AFTER: Duration = Duration::from_secs(15);
const REST_AFTER_STREAM: Duration = Duration::from_secs(600);
/// How long a track waits for the audio device to come back, as it does
/// after a restart of the sound server.
const WAIT_FOR_DEVICE: Duration = Duration::from_secs(12);
/// A track that stands still for so long has lost its device: not every
/// sound system reports that. Streams may also wait for their server.
const STILL: Duration = Duration::from_secs(4);
const STILL_STREAM: Duration = Duration::from_secs(30);

/// How long before the sleep timer ends the music starts to fade.
const SLEEP_FADE: f64 = 12.0;

struct Controller {
    /// The audio device. Closed while nothing plays, so that it can sleep.
    sink: Option<rodio::MixerDeviceSink>,
    /// The device reported that it is gone.
    lost: Arc<AtomicBool>,
    /// When the device was lost during a track that goes on as soon as there
    /// is one again.
    waiting: Option<Instant>,
    /// When and where in which track that began, to notice a device that
    /// opens but does not play.
    trouble: Option<(Instant, usize, f64)>,
    /// Where the running track was last seen to move, and when.
    moved: (Duration, Instant),
    /// The usual device worked before: nothing else may take its place.
    usual: bool,
    /// Since when nothing plays.
    quiet: Option<Instant>,
    /// Where the paused track continues after the device was closed.
    parked: Option<f64>,
    player: Player,
    /// The track before, while it fades out under the current one.
    leaving: Option<Player>,
    /// Ends the current track softly.
    fade: FadeOut,
    /// The gain the current track plays with.
    factor: f32,
    registry: Registry,
    tx: Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    mpris: Option<mpris::Controls>,

    queue: Vec<Track>,
    queue_version: u64,
    index: Option<usize>,
    state: PlayState,
    generation: u64,
    duration: f64,
    preload: Option<Preload>,
    preloads: u64,
    /// A preload for this index failed; do not try again.
    preload_failed: Option<usize>,
    /// Position to seek to once the track is loaded (restored session).
    resume_at: Option<f64>,
    /// Start playing as soon as the loading track is ready.
    autoplay: bool,
    scrobbled: bool,
    /// The current track is in the history already.
    noted: bool,

    volume: f32,
    shuffle: bool,
    repeat: Repeat,
    quality: StreamQuality,
    scrobble: bool,
    even_volume: bool,
    crossfade: u32,
    history: Arc<History>,
    sleep_at: Option<Instant>,
    sleep_after_track: bool,
    eq: Arc<EqShared>,
    stream: Option<StreamInfo>,
    /// Tracks that failed to open since the last one that played.
    failures: u32,
    errors: u64,
    raise: u64,
    rng: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedQueue {
    queue: Vec<Track>,
    index: Option<usize>,
    position: f64,
}

fn queue_file() -> PathBuf {
    config::state_dir().join("queue.json")
}

impl Controller {
    fn new(
        registry: Registry,
        options: Options,
        tx: Sender<Command>,
        shared: Arc<Mutex<Snapshot>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let controls = tx.clone();
        let mpris = mpris::Controls::new(move |event| {
            let _ = controls.send(Command::Media(event));
        });
        let seed = u64::from_le_bytes(config::random_bytes());

        let mut controller = Self {
            sink: None,
            lost: Arc::default(),
            waiting: None,
            trouble: None,
            moved: (Duration::ZERO, Instant::now()),
            usual: false,
            quiet: None,
            parked: None,
            player: Player::new().0,
            leaving: None,
            fade: FadeOut::default(),
            factor: 1.0,
            registry,
            tx,
            shared,
            wake,
            mpris,
            queue: Vec::new(),
            queue_version: 1,
            index: None,
            state: PlayState::Stopped,
            generation: 0,
            duration: 0.0,
            preload: None,
            preloads: 0,
            preload_failed: None,
            resume_at: None,
            autoplay: false,
            scrobbled: false,
            noted: false,
            volume: options.volume,
            shuffle: options.shuffle,
            repeat: options.repeat,
            quality: options.quality,
            scrobble: options.scrobble,
            even_volume: options.even_volume,
            crossfade: options.crossfade,
            history: options.history,
            sleep_at: None,
            sleep_after_track: false,
            eq: options.eq,
            stream: None,
            failures: 0,
            errors: 0,
            raise: 0,
            rng: seed | 1,
        };
        controller.restore();
        controller
    }

    /// Open the audio device unless it is open.
    fn open_device(&mut self) -> Result<(), String> {
        if self.lost.swap(false, Ordering::Relaxed) {
            self.close_device();
        }
        if self.sink.is_some() {
            return Ok(());
        }
        let lost = self.lost.clone();
        let report = move |error: rodio::CpalError| {
            use rodio::CpalErrorKind::{DeviceNotAvailable, HostUnavailable, StreamInvalidated};
            if matches!(
                error.kind(),
                DeviceNotAvailable | HostUnavailable | StreamInvalidated
            ) {
                lost.store(true, Ordering::Relaxed);
            }
        };
        let mut sink = rodio::DeviceSinkBuilder::from_default_device()
            .and_then(|b| b.with_error_callback(report).open_sink_or_fallback());
        if sink.is_ok() {
            self.usual = true;
        } else if !self.usual {
            // Any other device, on systems without a default one.
            sink = rodio::DeviceSinkBuilder::open_default_sink();
        }
        let mut sink = sink.map_err(|e| e.to_string())?;
        sink.log_on_drop(false);
        self.player = Player::connect_new(sink.mixer());
        self.player.pause();
        self.sink = Some(sink);
        self.apply_volume();
        Ok(())
    }

    /// Keeps the place in a paused track and lets go of the device.
    fn park(&mut self) {
        if self.state == PlayState::Paused && self.parked.is_none() {
            self.parked = Some(self.position());
        }
        self.close_device();
    }

    /// Let go of the audio device and everything queued in it.
    fn close_device(&mut self) {
        self.preload = None;
        self.leaving = None;
        // Not `clear`, which waits for a device that may be gone.
        self.player = Player::new().0;
        self.sink = None;
    }

    /// Close the device after a while without music; "play" opens it again
    /// at the same place.
    fn rest(&mut self) {
        if self.sink.is_none() || self.state == PlayState::Loading {
            return;
        }
        if self.lost.load(Ordering::Relaxed) {
            self.park();
            return;
        }
        let since = *self.quiet.get_or_insert_with(Instant::now);
        // A stream would have to be downloaded again.
        let local = self
            .current()
            .is_none_or(|t| t.source == crate::model::LOCAL_SOURCE);
        let limit = if local || self.state == PlayState::Stopped {
            REST_AFTER
        } else {
            REST_AFTER_STREAM
        };
        if since.elapsed() < limit {
            return;
        }
        self.park();
    }

    /// Whether the running track has come to a halt without an end.
    fn stands_still(&mut self) -> bool {
        let position = self.player.get_pos();
        if position != self.moved.0 || self.player.empty() {
            self.moved = (position, Instant::now());
            return false;
        }
        let local = self
            .current()
            .is_none_or(|t| t.source == crate::model::LOCAL_SOURCE);
        self.moved.1.elapsed() > if local { STILL } else { STILL_STREAM }
    }

    /// The device is gone in the middle of a track: stay where the music was
    /// until there is one again.
    fn lose_device(&mut self) {
        let Some(index) = self.index else { return };
        let at = self.position();
        let since = match self.trouble {
            Some((since, i, place)) if i == index && (at - place).abs() < 2.0 => since,
            _ => Instant::now(),
        };
        self.trouble = Some((since, index, at));
        self.state = PlayState::Paused;
        self.parked = Some(at);
        self.close_device();
        self.waiting = Some(since);
        self.publish(true);
        self.update_playback();
    }

    /// Goes on with the track if the device is back.
    fn await_device(&mut self, since: Instant) {
        if since.elapsed() > WAIT_FOR_DEVICE {
            self.waiting = None;
            self.error("The audio output stopped working".into());
            self.publish(true);
        } else if self.open_device().is_ok() {
            self.play();
        }
    }

    fn restore(&mut self) {
        let Some(saved) = std::fs::read(queue_file())
            .ok()
            .and_then(|b| serde_json::from_slice::<SavedQueue>(&b).ok())
        else {
            return;
        };
        if saved.queue.is_empty() {
            return;
        }
        self.index = saved.index.filter(|&i| i < saved.queue.len());
        self.queue = saved.queue;
        if let Some(track) = self.current() {
            self.duration = track.duration;
        }
        self.resume_at = (saved.position > 1.0).then_some(saved.position);
        self.queue_version += 1;
        self.publish(true);
        self.update_metadata();
    }

    fn save(&self) {
        let saved = SavedQueue {
            queue: self.queue.clone(),
            index: self.index,
            position: self.resume_at.unwrap_or_else(|| self.position()),
        };
        if let Ok(bytes) = serde_json::to_vec(&saved) {
            let _ = config::write_private(&queue_file(), &bytes);
        }
    }

    fn run(&mut self, rx: Receiver<Command>) {
        loop {
            // Nothing to do without music but to wait for a command.
            let pause = match self.state {
                PlayState::Playing | PlayState::Loading => Duration::from_millis(100),
                _ if self.waiting.is_some() => Duration::from_millis(400),
                _ if self.sleep_at.is_some() => Duration::from_millis(100),
                _ if self.sink.is_some() => Duration::from_secs(3),
                _ => Duration::from_secs(3600),
            };
            match rx.recv_timeout(pause) {
                Ok(Command::Shutdown) => {
                    self.finish();
                    return;
                }
                Ok(command) => {
                    self.handle(command);
                    // Several commands may be waiting; take them all first.
                    while let Ok(command) = rx.try_recv() {
                        if matches!(command, Command::Shutdown) {
                            self.finish();
                            return;
                        }
                        self.handle(command);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.tick();
        }
    }

    fn finish(&mut self) {
        self.save();
        self.silence();
        self.player.pause();
        self.history.flush();
        self.mpris = None;
        if let Ok(mut s) = self.shared.lock() {
            s.stopped = true;
        }
    }

    /// Drop everything that plays or waits in the output.
    fn silence(&mut self) {
        if self.lost.load(Ordering::Relaxed) {
            self.close_device();
            return;
        }
        self.player.clear();
        self.leaving = None;
        self.preload = None;
    }

    fn current(&self) -> Option<&Track> {
        self.index.and_then(|i| self.queue.get(i))
    }

    fn position(&self) -> f64 {
        match self.state {
            PlayState::Playing | PlayState::Paused => self
                .parked
                .unwrap_or_else(|| self.player.get_pos().as_secs_f64()),
            _ => self.resume_at.unwrap_or(0.0),
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::SetQueue { mut tracks, start } => {
                if tracks.is_empty() {
                    return;
                }
                let mut start = start.min(tracks.len() - 1);
                if self.shuffle {
                    let first = tracks.remove(start);
                    self.shuffle_slice(&mut tracks);
                    tracks.insert(0, first);
                    start = 0;
                }
                self.queue = tracks;
                self.changed_queue();
                self.load(start, true);
            }
            Command::Append(tracks) => {
                self.queue.extend(tracks);
                self.changed_queue();
                if self.index.is_none()
                    && self.state == PlayState::Stopped
                    && !self.queue.is_empty()
                {
                    self.index = Some(0);
                    self.publish(true);
                }
            }
            Command::PlayNext(tracks) => {
                let at = self.index.map_or(0, |i| i + 1).min(self.queue.len());
                for (offset, track) in tracks.into_iter().enumerate() {
                    self.queue.insert(at + offset, track);
                }
                self.changed_queue();
                if self.index.is_none() && !self.queue.is_empty() {
                    self.index = Some(0);
                    self.publish(true);
                }
            }
            Command::Jump(index) => {
                if index < self.queue.len() {
                    self.load(index, true);
                }
            }
            Command::Remove(index) => {
                if index >= self.queue.len() {
                    return;
                }
                self.queue.remove(index);
                match self.index {
                    Some(current) if current == index => {
                        if self.queue.is_empty() {
                            self.stop_all();
                        } else {
                            let next = index.min(self.queue.len() - 1);
                            let playing = self.state == PlayState::Playing;
                            self.load(next, playing);
                        }
                    }
                    Some(current) if current > index => self.index = Some(current - 1),
                    _ => {}
                }
                self.changed_queue();
            }
            Command::Move { from, to } => {
                if from >= self.queue.len() || to > self.queue.len() {
                    return;
                }
                let track = self.queue.remove(from);
                self.queue.insert(target(from, to), track);
                self.index = self.index.map(|i| follow(i, from, to));
                self.changed_queue();
            }
            Command::Clear => {
                self.queue.clear();
                self.stop_all();
                self.changed_queue();
            }
            Command::Toggle => match self.state {
                PlayState::Playing => self.pause(),
                _ => self.play(),
            },
            Command::Next => self.next(),
            Command::Previous => self.previous(),
            Command::Seek(seconds) => self.seek(seconds),
            Command::Volume(volume) => {
                self.volume = volume.clamp(0.0, 1.0);
                self.apply_volume();
                self.update_playback();
                self.publish(false);
            }
            Command::Shuffle(on) => {
                self.shuffle = on;
                if on {
                    let from = self.index.map_or(0, |i| i + 1);
                    if from < self.queue.len() {
                        let mut rest = self.queue.split_off(from);
                        self.shuffle_slice(&mut rest);
                        self.queue.extend(rest);
                        self.changed_queue();
                    }
                }
                self.update_playback();
                self.publish(true);
            }
            Command::Repeat(repeat) => {
                self.repeat = repeat;
                self.check_preload();
                self.update_playback();
                self.publish(true);
            }
            Command::Quality(quality) => self.quality = quality,
            Command::Scrobble(on) => self.scrobble = on,
            // Heard from the next track on.
            Command::EvenVolume(on) => self.even_volume = on,
            Command::Crossfade(seconds) => self.crossfade = seconds,
            Command::Sleep(sleep) => {
                self.sleep_at = None;
                self.sleep_after_track = false;
                match sleep {
                    Some(Sleep::In(seconds)) => {
                        let after = Duration::from_secs_f64(seconds.clamp(0.0, 86_400.0));
                        self.sleep_at = Some(Instant::now() + after);
                    }
                    Some(Sleep::EndOfTrack) => self.sleep_after_track = true,
                    None => {}
                }
                self.check_preload();
                self.apply_volume();
                self.publish(true);
            }
            Command::Loaded {
                generation,
                preload,
                result,
            } => self.loaded(generation, preload, result),
            Command::CoverFile { generation, path } => {
                if generation == self.generation {
                    self.update_metadata_with(Some(path));
                }
            }
            Command::Media(event) => self.media(event),
            Command::Shutdown => {}
        }
    }

    fn media(&mut self, event: mpris::Event) {
        use mpris::Event;
        match event {
            Event::Play => self.play(),
            Event::Pause => self.pause(),
            Event::Toggle => self.handle(Command::Toggle),
            Event::Next => self.next(),
            Event::Previous => self.previous(),
            Event::Stop => {
                self.pause();
                self.seek(0.0);
            }
            Event::SeekBy(seconds) => self.seek(self.position() + seconds),
            Event::SeekTo(seconds) => self.seek(seconds),
            Event::Volume(volume) => self.handle(Command::Volume(volume as f32)),
            Event::Shuffle(on) => self.handle(Command::Shuffle(on)),
            Event::Repeat(repeat) => self.handle(Command::Repeat(repeat)),
            Event::Raise => {
                self.raise += 1;
                self.publish(true);
            }
            Event::Quit => {
                if let Ok(mut s) = self.shared.lock() {
                    s.quit = true;
                }
                (self.wake)();
            }
        }
    }

    fn changed_queue(&mut self) {
        self.queue_version += 1;
        self.preload_failed = None;
        self.check_preload();
        self.update_playback();
        self.publish(true);
    }

    /// After the queue or repeat mode changed: is the queued-up track still
    /// the one that comes next?
    fn check_preload(&mut self) {
        let expected = if self.sleep_after_track {
            None
        } else {
            self.next_index()
        };
        let Some(preload) = &mut self.preload else {
            return;
        };
        match expected.and_then(|i| self.queue.get(i).map(|t| (i, t))) {
            Some((i, track)) if track.id == preload.track_id => preload.index = i,
            // Not in the output yet: simply open the right one.
            _ if preload.crossing || !preload.ready => self.preload = None,
            _ => {
                // Already queued behind the current track: end it unheard.
                preload.fade.start(Duration::ZERO);
                preload.stale = true;
            }
        }
    }

    fn apply_volume(&mut self) {
        let mut volume = curve(self.volume);
        if let Some(at) = self.sleep_at {
            let left = at.saturating_duration_since(Instant::now()).as_secs_f64();
            volume *= (left / SLEEP_FADE).min(1.0) as f32;
        }
        self.player.set_volume(volume);
        if let Some(p) = &self.leaving {
            p.set_volume(volume);
        }
    }

    /// The gain for a track that follows `after` in the queue, or starts anew.
    fn factor_for(&self, loaded: &Loaded, track: &Track, after: Option<&Track>) -> f32 {
        if !self.even_volume {
            return 1.0;
        }
        let own = match &loaded.level {
            Some(level) => level.factor(),
            None => loudness::UNKNOWN.factor(),
        };
        // Neighbours on an album keep the balance they were made with.
        let close = (20.0 * (own / self.factor).log10()).abs() < 3.0;
        if after.is_some_and(|a| same_album(a, track)) && close {
            self.factor
        } else {
            own
        }
    }

    fn shuffle_slice(&mut self, slice: &mut [Track]) {
        for i in (1..slice.len()).rev() {
            // xorshift64*
            self.rng ^= self.rng >> 12;
            self.rng ^= self.rng << 25;
            self.rng ^= self.rng >> 27;
            let r = self.rng.wrapping_mul(0x2545F4914F6CDD1D);
            slice.swap(i, (r % (i as u64 + 1)) as usize);
        }
    }

    /// The index that follows the current one, honouring repeat.
    fn next_index(&self) -> Option<usize> {
        let current = self.index?;
        if self.repeat == Repeat::One {
            return Some(current);
        }
        if current + 1 < self.queue.len() {
            Some(current + 1)
        } else if self.repeat == Repeat::All && !self.queue.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    fn stop_all(&mut self) {
        self.generation += 1;
        self.waiting = None;
        self.parked = None;
        self.silence();
        self.stream = None;
        self.state = PlayState::Stopped;
        self.index = None;
        self.duration = 0.0;
        self.resume_at = None;
        self.publish(true);
        self.update_metadata();
    }

    fn play(&mut self) {
        if self.state == PlayState::Paused && self.lost.load(Ordering::Relaxed) {
            self.park();
        }
        match self.state {
            PlayState::Paused if self.parked.is_some() => {
                let at = self.parked.take();
                if let Some(index) = self.index {
                    self.load(index, true);
                    self.resume_at = at;
                }
            }
            PlayState::Paused => {
                self.moved.1 = Instant::now();
                self.player.play();
                if let Some(p) = &self.leaving {
                    p.play();
                }
                self.state = PlayState::Playing;
                self.publish(true);
                self.update_playback();
            }
            PlayState::Stopped => {
                if let Some(index) = self.index.or((!self.queue.is_empty()).then_some(0)) {
                    // A restored session continues where it was left.
                    let resume = self.resume_at.take();
                    self.load(index, true);
                    self.resume_at = resume;
                }
            }
            PlayState::Loading => {
                self.autoplay = true;
                self.publish(true);
            }
            PlayState::Playing => {}
        }
    }

    fn pause(&mut self) {
        self.waiting = None;
        self.trouble = None;
        if self.state == PlayState::Loading {
            self.autoplay = false;
            self.publish(true);
        }
        if self.state == PlayState::Playing {
            self.player.pause();
            if let Some(p) = &self.leaving {
                p.pause();
            }
            self.state = PlayState::Paused;
            self.publish(true);
            self.update_playback();
        }
    }

    fn seek(&mut self, seconds: f64) {
        let max = if self.duration > 0.0 {
            self.duration - 0.25
        } else {
            f64::MAX
        };
        let target = seconds.clamp(0.0, max.max(0.0));
        match self.state {
            PlayState::Paused if self.parked.is_some() => {
                self.parked = Some(target);
                self.publish(true);
                self.seeked(target);
            }
            PlayState::Playing | PlayState::Paused => {
                if let Err(e) = self.player.try_seek(Duration::from_secs_f64(target)) {
                    self.error(format!("Cannot seek in this track: {e}"));
                }
                self.publish(true);
                self.seeked(self.position());
            }
            PlayState::Stopped if self.index.is_some() => {
                self.resume_at = Some(target);
                self.publish(true);
            }
            _ => {}
        }
    }

    fn seeked(&self, position: f64) {
        if let Some(mpris) = &self.mpris {
            mpris.seeked(position);
        }
    }

    /// The user wants to hear something else.
    fn next(&mut self) {
        let position = self.position();
        let heard = matches!(self.state, PlayState::Playing | PlayState::Paused);
        if heard
            && !self.noted
            && (2.0..60.0).contains(&position)
            && let Some(track) = self.current()
        {
            self.history.skipped(track);
        }
        self.advance(false);
    }

    fn previous(&mut self) {
        if self.position() > 3.0 || self.index == Some(0) && self.repeat != Repeat::All {
            self.seek(0.0);
            return;
        }
        let Some(current) = self.index else { return };
        let previous = if current > 0 {
            current - 1
        } else {
            self.queue.len().saturating_sub(1)
        };
        self.load(previous, true);
    }

    /// Go to the next track. `auto` is true when the current one ended.
    fn advance(&mut self, auto: bool) {
        let next = if auto {
            self.next_index()
        } else {
            // A press of "next" skips even with repeat-one.
            self.index.and_then(|i| {
                if i + 1 < self.queue.len() {
                    Some(i + 1)
                } else if self.repeat != Repeat::Off {
                    Some(0)
                } else {
                    None
                }
            })
        };
        match next {
            Some(index) => self.load(index, true),
            None => {
                // End of the queue: rewind to the start, stopped.
                self.generation += 1;
                self.silence();
                self.stream = None;
                self.state = PlayState::Stopped;
                self.resume_at = None;
                if !self.queue.is_empty() {
                    self.index = Some(0);
                    self.duration = self.queue[0].duration;
                }
                self.publish(true);
                self.update_metadata();
            }
        }
    }

    fn load(&mut self, index: usize, autoplay: bool) {
        let Some(track) = self.queue.get(index).cloned() else {
            return;
        };
        self.generation += 1;
        self.silence();
        self.parked = None;
        self.waiting = None;
        self.quiet = None;
        self.preload_failed = None;
        self.index = Some(index);
        if let Err(e) = self.open_device() {
            self.state = PlayState::Stopped;
            self.duration = track.duration;
            self.error(format!("No audio output: {e}"));
            self.publish(true);
            self.update_metadata();
            return;
        }
        self.state = PlayState::Loading;
        self.autoplay = autoplay;
        self.resume_at = None;
        self.duration = track.duration;
        self.scrobbled = false;
        self.noted = false;
        self.stream = None;
        self.publish(true);
        self.update_metadata();
        self.open(track, self.generation, false);
    }

    fn open(&self, track: Track, generation: u64, preload: bool) {
        let registry = self.registry.clone();
        let tx = self.tx.clone();
        let quality = self.quality;
        let even = self.even_volume;
        let _ = std::thread::Builder::new()
            .name("canora-open".into())
            .spawn(move || {
                let result = open_track(&registry, &track, quality).map(|mut loaded| {
                    if even {
                        let level = || Ok(level_of(&registry, &track, loaded.duration));
                        loaded.level = decode::guarded(level).unwrap_or_default();
                    }
                    loaded
                });
                let _ = tx.send(Command::Loaded {
                    generation,
                    preload,
                    result,
                });
            });
    }

    fn loaded(&mut self, generation: u64, preload: bool, result: Result<Loaded, String>) {
        if preload {
            let Some(mut p) = self.preload.take() else {
                return;
            };
            if p.serial != generation {
                self.preload = Some(p);
                return;
            }
            match result {
                Ok(loaded) => {
                    let Some(track) = self.queue.get(p.index) else {
                        return;
                    };
                    p.factor = self.factor_for(&loaded, track, self.current());
                    p.ready = true;
                    p.duration = loaded.duration;
                    p.info = Some(loaded.info);
                    if p.crossing {
                        p.held = Some(loaded.decoder);
                    } else {
                        self.player.append(Faded::new(
                            Equalizer::new(loaded.decoder, self.eq.clone()),
                            p.factor,
                            Duration::ZERO,
                            p.fade.clone(),
                        ));
                    }
                    self.preload = Some(p);
                }
                // Tried again the normal way when the track comes up.
                Err(_) => self.preload_failed = Some(p.index),
            }
            return;
        }
        if generation != self.generation {
            return;
        }
        match result {
            Ok(loaded) => {
                if loaded.duration > 0.0 {
                    self.duration = loaded.duration;
                }
                let autoplay = self.autoplay;
                if let Some(track) = self.current() {
                    self.factor = self.factor_for(&loaded, track, None);
                }
                self.fade = FadeOut::default();
                self.stream = Some(loaded.info);
                self.player.append(Faded::new(
                    Equalizer::new(loaded.decoder, self.eq.clone()),
                    self.factor,
                    Duration::ZERO,
                    self.fade.clone(),
                ));
                if let Some(at) = self.resume_at.take() {
                    let _ = self.player.try_seek(Duration::from_secs_f64(at));
                }
                if autoplay {
                    self.player.play();
                    self.state = PlayState::Playing;
                } else {
                    self.player.pause();
                    self.state = PlayState::Paused;
                }
                self.started();
            }
            Err(e) => {
                self.state = PlayState::Stopped;
                let title = self.current().map(|t| t.title.clone()).unwrap_or_default();
                self.failures += 1;
                // Keep the music going past a broken file or a track the
                // server cannot deliver, but not forever.
                let next = self.next_index().filter(|&n| Some(n) != self.index);
                if self.autoplay
                    && self.failures < MAX_SKIPS
                    && let Some(next) = next
                {
                    self.error(format!("Skipped \u{201c}{title}\u{201d}: {e}"));
                    self.load(next, true);
                    return;
                }
                self.error(format!("Cannot play \u{201c}{title}\u{201d}: {e}"));
                self.update_playback();
            }
        }
        self.publish(true);
    }

    /// A track became the current one in the output.
    fn started(&mut self) {
        self.scrobbled = false;
        self.noted = false;
        self.failures = 0;
        self.update_metadata();
        if let Some(track) = self.current().cloned() {
            self.fetch_cover(&track);
            if self.scrobble
                && let Some(backend) = self.registry.get(&track.source)
            {
                std::thread::spawn(move || backend.now_playing(&track));
            }
        }
    }

    fn fetch_cover(&self, track: &Track) {
        let (Some(cover), Some(backend)) = (track.cover.clone(), self.registry.get(&track.source))
        else {
            return;
        };
        let source = track.source.clone();
        let tx = self.tx.clone();
        let generation = self.generation;
        std::thread::spawn(move || {
            if let Some(path) = covers::file_for(&backend, &source, &cover) {
                let _ = tx.send(Command::CoverFile { generation, path });
            }
        });
    }

    /// Stop for the sleep timer; "play" continues from here.
    fn fall_asleep(&mut self) {
        self.sleep_at = None;
        self.sleep_after_track = false;
        self.pause();
        self.apply_volume();
        self.publish(true);
    }

    /// Start the waiting track on top of the end of the current one.
    fn cross(&mut self, mut p: Preload, length: f64) {
        let Some(decoder) = p.held.take() else { return };
        let length = Duration::from_secs_f64(length.max(0.1));
        let Some(sink) = &self.sink else { return };
        let next = Player::connect_new(sink.mixer());
        next.append(Faded::new(
            Equalizer::new(decoder, self.eq.clone()),
            p.factor,
            length,
            p.fade.clone(),
        ));
        self.fade.start(length);
        self.leaving = Some(std::mem::replace(&mut self.player, next));
        self.apply_volume();
        self.take_over(p);
    }

    /// A preloaded track is the current one from now on.
    fn take_over(&mut self, p: Preload) {
        self.index = Some(p.index);
        self.stream = p.info;
        self.fade = p.fade;
        self.factor = p.factor;
        if p.duration > 0.0 {
            self.duration = p.duration;
        } else if let Some(t) = self.current() {
            self.duration = t.duration;
        }
        self.generation += 1;
        self.started();
        self.publish(true);
        self.update_playback();
    }

    fn tick(&mut self) {
        if let Some(at) = self.sleep_at {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.fall_asleep();
            } else if left.as_secs_f64() < SLEEP_FADE {
                self.apply_volume();
            }
        }
        if self.state != PlayState::Playing {
            self.moved.1 = Instant::now();
            match self.waiting {
                Some(since) => self.await_device(since),
                None => self.rest(),
            }
            return;
        }
        self.quiet = None;
        if self.lost.load(Ordering::Relaxed) || self.stands_still() {
            self.lose_device();
            return;
        }
        if self.leaving.as_ref().is_some_and(|p| p.empty()) {
            self.leaving = None;
        }

        // The queued-up next track took over.
        if let Some(p) = &self.preload
            && p.ready
            && !p.crossing
            && self.player.len() <= 1
        {
            let p = self.preload.take().expect("checked");
            if p.stale && self.sleep_after_track {
                self.sleep_at_end();
                return;
            }
            if p.stale {
                match self.next_index_after_stale() {
                    Some(i) => self.load(i, true),
                    None => self.advance(true),
                }
                return;
            }
            self.take_over(p);
            return;
        }

        if self.player.empty() {
            if self.sleep_after_track {
                self.sleep_at_end();
            } else {
                self.advance(true);
            }
            return;
        }

        let position = self.position();

        if !self.noted
            && self.duration > 10.0
            && (position > self.duration / 2.0 || position > 240.0)
        {
            self.noted = true;
            if let Some(track) = self.current() {
                self.history.played(track);
            }
        }

        if self.scrobble
            && !self.scrobbled
            && self.duration > 30.0
            && (position > self.duration / 2.0 || position > 240.0)
        {
            self.scrobbled = true;
            if let Some(track) = self.current().cloned()
                && let Some(backend) = self.registry.get(&track.source)
            {
                std::thread::spawn(move || backend.scrobble(&track));
            }
        }

        let left = self.duration - position;
        if let Some(p) = &self.preload
            && p.crossing
            && p.held.is_some()
            && left <= f64::from(self.crossfade.max(1))
        {
            let p = self.preload.take().expect("checked");
            self.cross(p, left);
            return;
        }

        if self.preload.is_none()
            && self.duration > 0.0
            && left < 15.0 + f64::from(self.crossfade)
            && !self.sleep_after_track
            && let Some(next) = self.next_index()
            && self.preload_failed != Some(next)
            && let Some(track) = self.queue.get(next).cloned()
        {
            // Albums run through as they were made.
            let crossing = self.crossfade > 0
                && self.duration > 3.0 * f64::from(self.crossfade)
                && !self.current().is_some_and(|c| same_album(c, &track));
            self.preloads += 1;
            self.preload = Some(Preload {
                serial: self.preloads,
                index: next,
                track_id: track.id.clone(),
                ready: false,
                stale: false,
                duration: 0.0,
                info: None,
                fade: FadeOut::default(),
                factor: 1.0,
                held: None,
                crossing,
            });
            self.open(track, self.preloads, true);
        }

        self.publish(false);
    }

    /// The track the sleep timer waited for is over; the next one is ready
    /// for another day.
    fn sleep_at_end(&mut self) {
        self.sleep_after_track = false;
        let next = self.next_index();
        self.generation += 1;
        self.silence();
        self.stream = None;
        self.state = PlayState::Stopped;
        self.resume_at = None;
        if let Some(i) = next.or((!self.queue.is_empty()).then_some(0)) {
            self.index = Some(i);
            self.duration = self.queue[i].duration;
        }
        self.publish(true);
        self.update_metadata();
    }

    /// When the queued-up track no longer matches, the current index still
    /// points at the track that just ended.
    fn next_index_after_stale(&self) -> Option<usize> {
        self.next_index()
    }

    fn error(&mut self, message: String) {
        self.errors += 1;
        if let Ok(mut s) = self.shared.lock() {
            s.error = Some((self.errors, message));
        }
    }

    /// Copy the state for the UI. `wake` asks for a frame right away.
    fn publish(&mut self, wake: bool) {
        let position = self.position();
        if let Ok(mut s) = self.shared.lock() {
            if s.queue_version != self.queue_version {
                s.queue = Arc::new(self.queue.clone());
                s.queue_version = self.queue_version;
            }
            s.state = self.state;
            s.index = self.index;
            s.position = position;
            s.duration = self.duration;
            s.volume = self.volume;
            s.shuffle = self.shuffle;
            s.repeat = self.repeat;
            s.raise = self.raise;
            s.sleep = match self.sleep_at {
                Some(at) => Some(Sleep::In(
                    at.saturating_duration_since(Instant::now()).as_secs_f64(),
                )),
                None => self.sleep_after_track.then_some(Sleep::EndOfTrack),
            };
            if s.stream != self.stream {
                s.stream = self.stream.clone();
            }
        }
        if wake {
            (self.wake)();
        }
    }

    fn update_metadata(&mut self) {
        self.update_metadata_with(None);
    }

    fn update_metadata_with(&mut self, cover: Option<PathBuf>) {
        if let Some(mpris) = &self.mpris {
            mpris.set_track(
                self.generation,
                self.current(),
                self.duration,
                cover.as_deref(),
            );
        }
        self.update_playback();
    }

    /// Tell the desktop how things stand.
    fn update_playback(&self) {
        let Some(mpris) = &self.mpris else { return };
        let last = self.index.is_none_or(|i| i + 1 >= self.queue.len());
        let shown = mpris::Shown {
            status: match self.state {
                PlayState::Playing => mpris::Status::Playing,
                PlayState::Loading if self.autoplay => mpris::Status::Playing,
                PlayState::Paused | PlayState::Loading => mpris::Status::Paused,
                PlayState::Stopped => mpris::Status::Stopped,
            },
            volume: f64::from(self.volume),
            shuffle: self.shuffle,
            repeat: self.repeat,
            can_next: !last || self.repeat != Repeat::Off && !self.queue.is_empty(),
            can_previous: self.index.is_some(),
            has_track: !self.queue.is_empty(),
        };
        mpris.update(shown, self.position());
    }
}

/// Where a track taken out at `from` goes in again to stand before `to`.
fn target(from: usize, to: usize) -> usize {
    if to > from { to - 1 } else { to }
}

/// The position of track `i` after the move.
fn follow(i: usize, from: usize, to: usize) -> usize {
    let to = target(from, to);
    if i == from {
        to
    } else {
        let without = if i > from { i - 1 } else { i };
        if without >= to { without + 1 } else { without }
    }
}

/// `b` comes right after `a` on the same album.
fn same_album(a: &Track, b: &Track) -> bool {
    a.source == b.source
        && !a.album_id.is_empty()
        && a.album_id == b.album_id
        && (a.disc_no, a.track_no + 1) == (b.disc_no, b.track_no)
}

/// Loudness of a track: what the source knows, the tags, else a measurement.
fn level_of(registry: &Registry, track: &Track, duration: f64) -> Option<Level> {
    if let Some(gain) = track.gain {
        return Level::from_replaygain(gain, track.peak);
    }
    // Measuring a stream would mean to wait for all of it.
    if track.source != crate::model::LOCAL_SOURCE {
        return None;
    }
    let path = std::path::Path::new(&track.id);
    loudness::from_tags(path).or_else(|| {
        let again = open_track(registry, track, StreamQuality::Original).ok()?;
        loudness::measure(again.decoder, duration)
    })
}

/// Loudness feels linear with a squared amplitude.
fn curve(volume: f32) -> f32 {
    let v = volume.clamp(0.0, 1.0);
    v * v
}

pub(crate) fn open_track(
    registry: &Registry,
    track: &Track,
    quality: StreamQuality,
) -> Result<Loaded, String> {
    let backend = registry
        .get(&track.source)
        .ok_or("its source is not connected")?;
    let input = backend.open(track, quality)?;
    let byte_len = input.len;
    let format = input.hint.clone().or_else(|| track.format.clone());
    // Local files are never converted; servers convert when asked to.
    let transcoded = track.source != crate::model::LOCAL_SOURCE
        && source::served_bitrate(track.format.as_deref(), quality).is_some();
    let decoder = decode::open(input)?;
    let duration = decoder
        .total_duration()
        .map(|d| d.as_secs_f64())
        .filter(|d| *d > 0.0)
        .unwrap_or(track.duration);
    let bitrate = if transcoded {
        source::served_bitrate(track.format.as_deref(), quality).unwrap_or(0)
    } else if track.bitrate > 0 {
        track.bitrate
    } else {
        match byte_len {
            Some(len) if duration > 1.0 => (len as f64 * 8.0 / duration / 1000.0).round() as u32,
            _ => 0,
        }
    };
    let info = StreamInfo {
        format,
        sample_rate: decoder.sample_rate().get(),
        channels: u32::from(decoder.channels().get()),
        bit_depth: if transcoded { 0 } else { track.bit_depth },
        bitrate,
        transcoded,
    };
    Ok(Loaded {
        decoder,
        duration,
        info,
        level: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_info_reads_well() {
        let info = StreamInfo {
            format: Some("mp3".into()),
            sample_rate: 44100,
            channels: 1,
            bit_depth: 0,
            bitrate: 320,
            transcoded: true,
        };
        assert_eq!(info.line(), "MP3 · 44.1 kHz · 320 kbps · mono · converted");
    }

    #[test]
    fn moving_keeps_the_current_track() {
        for (from, to) in [
            (0, 3),
            (3, 0),
            (1, 2),
            (2, 1),
            (4, 5),
            (0, 5),
            (2, 2),
            (2, 3),
        ] {
            let mut list = vec![0, 1, 2, 3, 4];
            let moved = list.remove(from);
            list.insert(target(from, to), moved);
            for i in 0..5 {
                assert_eq!(list[follow(i, from, to)], i, "{from} to {to}");
            }
        }
    }

    #[test]
    fn only_neighbours_on_an_album_run_through() {
        let t = |n| Track {
            album_id: "x".into(),
            track_no: n,
            ..Default::default()
        };
        assert!(same_album(&t(1), &t(2)));
        assert!(!same_album(&t(2), &t(1)));
        assert!(!same_album(&t(1), &t(3)));
    }

    #[test]
    fn volume_curve_is_monotonic() {
        assert_eq!(curve(0.0), 0.0);
        assert_eq!(curve(1.0), 1.0);
        assert!(curve(0.5) < 0.5);
        assert_eq!(curve(2.0), 1.0);
    }
}
