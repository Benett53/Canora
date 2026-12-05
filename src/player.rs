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
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::{Decoder, Player, Source};
use serde::{Deserialize, Serialize};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};

use crate::config::{self, Repeat, StreamQuality};
use crate::covers;
use crate::eq::{EqShared, Equalizer};
use crate::model::{Track, audio_line};
use crate::source::{ReadSeek, Registry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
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
    Shutdown,
    // Internal.
    Loaded {
        generation: u64,
        preload: bool,
        result: Result<Loaded, String>,
    },
    CoverFile {
        generation: u64,
        path: PathBuf,
    },
    Media(MediaControlEvent),
}

pub struct Loaded {
    decoder: Decoder<Box<dyn ReadSeek>>,
    duration: f64,
    info: StreamInfo,
}

#[cfg(test)]
impl Loaded {
    pub fn into_decoder(self) -> Decoder<Box<dyn ReadSeek>> {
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
        let start = std::time::Instant::now();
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
            let mut controller =
                match Controller::new(registry, options, tx, shared.clone(), wake.clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        if let Ok(mut s) = shared.lock() {
                            s.error = Some((1, format!("No audio output: {e}")));
                        }
                        wake();
                        // Keep draining so senders never block or error.
                        while let Ok(command) = rx.recv() {
                            if matches!(command, Command::Shutdown) {
                                break;
                            }
                        }
                        if let Ok(mut s) = shared.lock() {
                            s.stopped = true;
                        }
                        return;
                    }
                };
            controller.run(rx);
        });
    handle
}

struct Preload {
    generation: u64,
    index: usize,
    track_id: String,
    ready: bool,
    stale: bool,
    duration: f64,
    info: Option<StreamInfo>,
}

/// Unplayable tracks in a row that are skipped before playback stops.
const MAX_SKIPS: u32 = 5;

struct Controller {
    _sink: rodio::MixerDeviceSink,
    player: Player,
    registry: Registry,
    tx: Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    mpris: Option<MediaControls>,

    queue: Vec<Track>,
    queue_version: u64,
    index: Option<usize>,
    state: PlayState,
    generation: u64,
    duration: f64,
    preload: Option<Preload>,
    /// A preload for this index failed; do not try again.
    preload_failed: Option<usize>,
    /// Position to seek to once the track is loaded (restored session).
    resume_at: Option<f64>,
    /// Start playing as soon as the loading track is ready.
    autoplay: bool,
    scrobbled: bool,

    volume: f32,
    shuffle: bool,
    repeat: Repeat,
    quality: StreamQuality,
    scrobble: bool,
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
    ) -> Result<Self, String> {
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
        sink.log_on_drop(false);
        let player = Player::connect_new(sink.mixer());
        player.set_volume(curve(options.volume));
        player.pause();

        let mpris = start_media_controls(tx.clone());
        let seed = u64::from_le_bytes(config::random_bytes());

        let mut controller = Self {
            _sink: sink,
            player,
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
            preload_failed: None,
            resume_at: None,
            autoplay: false,
            scrobbled: false,
            volume: options.volume,
            shuffle: options.shuffle,
            repeat: options.repeat,
            quality: options.quality,
            scrobble: options.scrobble,
            eq: options.eq,
            stream: None,
            failures: 0,
            errors: 0,
            raise: 0,
            rng: seed | 1,
        };
        controller.restore();
        Ok(controller)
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
            match rx.recv_timeout(Duration::from_millis(100)) {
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
        self.player.pause();
        self.player.clear();
        self.mpris = None;
        if let Ok(mut s) = self.shared.lock() {
            s.stopped = true;
        }
    }

    fn current(&self) -> Option<&Track> {
        self.index.and_then(|i| self.queue.get(i))
    }

    fn position(&self) -> f64 {
        match self.state {
            PlayState::Playing | PlayState::Paused => self.player.get_pos().as_secs_f64(),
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
            Command::Clear => {
                self.queue.clear();
                self.stop_all();
                self.changed_queue();
            }
            Command::Toggle => match self.state {
                PlayState::Playing => self.pause(),
                _ => self.play(),
            },
            Command::Next => self.advance(false),
            Command::Previous => self.previous(),
            Command::Seek(seconds) => self.seek(seconds),
            Command::Volume(volume) => {
                self.volume = volume.clamp(0.0, 1.0);
                self.player.set_volume(curve(self.volume));
                if let Some(m) = &mut self.mpris {
                    let _ = m.set_volume(f64::from(self.volume));
                }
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
                self.publish(true);
            }
            Command::Repeat(repeat) => {
                self.repeat = repeat;
                self.check_preload();
                self.publish(true);
            }
            Command::Quality(quality) => self.quality = quality,
            Command::Scrobble(on) => self.scrobble = on,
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

    fn media(&mut self, event: MediaControlEvent) {
        match event {
            MediaControlEvent::Play => self.play(),
            MediaControlEvent::Pause => self.pause(),
            MediaControlEvent::Toggle => self.handle(Command::Toggle),
            MediaControlEvent::Next => self.advance(false),
            MediaControlEvent::Previous => self.previous(),
            MediaControlEvent::Stop => {
                self.pause();
                self.seek(0.0);
            }
            MediaControlEvent::Seek(dir) => {
                let step = if dir == souvlaki::SeekDirection::Forward {
                    10.0
                } else {
                    -10.0
                };
                self.seek(self.position() + step);
            }
            MediaControlEvent::SeekBy(dir, by) => {
                let by = by.as_secs_f64();
                let step = if dir == souvlaki::SeekDirection::Forward {
                    by
                } else {
                    -by
                };
                self.seek(self.position() + step);
            }
            MediaControlEvent::SetPosition(MediaPosition(at)) => self.seek(at.as_secs_f64()),
            MediaControlEvent::SetVolume(v) => self.handle(Command::Volume(v as f32)),
            MediaControlEvent::SetShuffle(on) => self.handle(Command::Shuffle(on)),
            MediaControlEvent::Raise => {
                self.raise += 1;
                self.publish(true);
            }
            MediaControlEvent::Quit => {
                if let Ok(mut s) = self.shared.lock() {
                    s.quit = true;
                }
                (self.wake)();
            }
            _ => {}
        }
    }

    fn changed_queue(&mut self) {
        self.queue_version += 1;
        self.preload_failed = None;
        self.check_preload();
        self.publish(true);
    }

    /// After the queue or repeat mode changed: is the queued-up track still
    /// the one that comes next?
    fn check_preload(&mut self) {
        let expected = self.next_index();
        if let Some(preload) = &mut self.preload {
            match expected.and_then(|i| self.queue.get(i).map(|t| (i, t))) {
                Some((i, track)) if track.id == preload.track_id => preload.index = i,
                _ => preload.stale = true,
            }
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
        self.player.clear();
        self.preload = None;
        self.stream = None;
        self.state = PlayState::Stopped;
        self.index = None;
        self.duration = 0.0;
        self.resume_at = None;
        self.publish(true);
        self.update_metadata();
    }

    fn play(&mut self) {
        match self.state {
            PlayState::Paused => {
                self.player.play();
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
        if self.state == PlayState::Loading {
            self.autoplay = false;
            self.publish(true);
        }
        if self.state == PlayState::Playing {
            self.player.pause();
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
            PlayState::Playing | PlayState::Paused => {
                if let Err(e) = self.player.try_seek(Duration::from_secs_f64(target)) {
                    self.error(format!("Cannot seek in this track: {e}"));
                }
                self.publish(true);
                self.update_playback();
            }
            PlayState::Stopped if self.index.is_some() => {
                self.resume_at = Some(target);
                self.publish(true);
            }
            _ => {}
        }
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
                self.player.clear();
                self.preload = None;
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
        self.player.clear();
        self.preload = None;
        self.preload_failed = None;
        self.index = Some(index);
        self.state = PlayState::Loading;
        self.autoplay = autoplay;
        self.resume_at = None;
        self.duration = track.duration;
        self.scrobbled = false;
        self.stream = None;
        self.publish(true);
        self.update_metadata();
        self.open(track, self.generation, false);
    }

    fn open(&self, track: Track, generation: u64, preload: bool) {
        let registry = self.registry.clone();
        let tx = self.tx.clone();
        let quality = self.quality;
        let _ = std::thread::Builder::new()
            .name("canora-open".into())
            .spawn(move || {
                let result = open_track(&registry, &track, quality);
                let _ = tx.send(Command::Loaded {
                    generation,
                    preload,
                    result,
                });
            });
    }

    fn loaded(&mut self, generation: u64, preload: bool, result: Result<Loaded, String>) {
        if preload {
            let Some(p) = &mut self.preload else { return };
            if p.generation != generation {
                return;
            }
            match result {
                Ok(loaded) => {
                    p.ready = true;
                    p.duration = loaded.duration;
                    p.info = Some(loaded.info);
                    self.player
                        .append(Equalizer::new(loaded.decoder, self.eq.clone()));
                }
                Err(_) => {
                    // Tried again the normal way when the track comes up.
                    self.preload_failed = Some(p.index);
                    self.preload = None;
                }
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
                self.stream = Some(loaded.info);
                self.player
                    .append(Equalizer::new(loaded.decoder, self.eq.clone()));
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

    fn tick(&mut self) {
        if self.state != PlayState::Playing {
            return;
        }

        // The queued-up next track took over.
        if let Some(p) = &self.preload
            && p.ready
            && self.player.len() <= 1
        {
            let p = self.preload.take().expect("checked");
            if p.stale {
                match self.next_index_after_stale() {
                    Some(i) => self.load(i, true),
                    None => self.advance(true),
                }
                return;
            }
            self.index = Some(p.index);
            self.stream = p.info;
            if p.duration > 0.0 {
                self.duration = p.duration;
            } else if let Some(t) = self.current() {
                self.duration = t.duration;
            }
            self.generation += 1;
            self.started();
            self.publish(true);
            self.update_playback();
            return;
        }

        if self.player.empty() {
            self.advance(true);
            return;
        }

        let position = self.position();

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

        if self.preload.is_none()
            && self.duration > 0.0
            && self.duration - position < 15.0
            && let Some(next) = self.next_index()
            && self.preload_failed != Some(next)
            && let Some(track) = self.queue.get(next).cloned()
        {
            self.preload = Some(Preload {
                generation: self.generation,
                index: next,
                track_id: track.id.clone(),
                ready: false,
                stale: false,
                duration: 0.0,
                info: None,
            });
            self.open(track, self.generation, true);
        }

        self.publish(false);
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
        let track = self.current().cloned();
        let duration = self.duration;
        let Some(mpris) = &mut self.mpris else { return };
        let cover_url = cover.map(|p| format!("file://{}", p.display()));
        match &track {
            Some(t) => {
                let _ = mpris.set_metadata(MediaMetadata {
                    title: Some(&t.title),
                    album: Some(&t.album),
                    artist: Some(&t.artist),
                    cover_url: cover_url.as_deref(),
                    duration: (duration > 0.0).then(|| Duration::from_secs_f64(duration)),
                });
            }
            None => {
                let _ = mpris.set_metadata(MediaMetadata::default());
            }
        }
        self.update_playback();
    }

    fn update_playback(&mut self) {
        let progress = Some(MediaPosition(Duration::from_secs_f64(
            self.position().max(0.0),
        )));
        let state = self.state;
        let Some(mpris) = &mut self.mpris else { return };
        let playback = match state {
            PlayState::Playing => MediaPlayback::Playing { progress },
            PlayState::Paused | PlayState::Loading => MediaPlayback::Paused { progress },
            PlayState::Stopped => MediaPlayback::Stopped,
        };
        let _ = mpris.set_playback(playback);
    }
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
    let transcoded = track.source != crate::model::LOCAL_SOURCE && quality.bitrate().is_some();
    let mut builder = Decoder::builder()
        .with_data(input.reader)
        .with_seekable(true)
        .with_gapless(true);
    if let Some(len) = input.len {
        builder = builder.with_byte_len(len);
    }
    if let Some(hint) = &input.hint {
        builder = builder.with_hint(hint);
    }
    let decoder = builder.build().map_err(|e| {
        let detail = e.to_string();
        if detail.to_lowercase().contains("unsupported") || detail.contains("probe") {
            "the file is damaged or not in a format Canora can play".to_string()
        } else {
            format!("the file could not be read ({detail})")
        }
    })?;
    let duration = decoder
        .total_duration()
        .map(|d| d.as_secs_f64())
        .filter(|d| *d > 0.0)
        .unwrap_or(track.duration);
    let bitrate = if transcoded {
        quality.bitrate().unwrap_or(0)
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
    })
}

fn start_media_controls(tx: Sender<Command>) -> Option<MediaControls> {
    let mut controls = MediaControls::new(PlatformConfig {
        display_name: "Canora",
        dbus_name: "canora",
        hwnd: None,
    })
    .ok()?;
    controls
        .attach(move |event| {
            let _ = tx.send(Command::Media(event));
        })
        .ok()?;
    Some(controls)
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
    fn volume_curve_is_monotonic() {
        assert_eq!(curve(0.0), 0.0);
        assert_eq!(curve(1.0), 1.0);
        assert!(curve(0.5) < 0.5);
        assert_eq!(curve(2.0), 1.0);
    }
}
