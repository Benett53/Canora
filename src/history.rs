//! What was played and what was skipped, kept on this computer only.
//!
//! One record per track. Its `heat` grows by one with every play and halves
//! every month, so old habits fade without a log of every single play.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::model::{LOCAL_SOURCE, Track};

const HALF_LIFE: f64 = 30.0 * 86_400.0;
/// Oldest records go first beyond this many.
const MAX_RECORDS: usize = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub track: Track,
    #[serde(default)]
    pub plays: u32,
    #[serde(default)]
    pub skips: u32,
    /// Seconds since 1970 of the last play; `0` when only skipped.
    #[serde(default)]
    pub last: u64,
    /// When `heat` and `chill` were last brought up to date.
    #[serde(default)]
    touched: u64,
    #[serde(default)]
    heat: f32,
    /// Like `heat`, for skips.
    #[serde(default)]
    chill: f32,
}

impl Record {
    fn new(track: &Track) -> Self {
        Self {
            track: track.clone(),
            plays: 0,
            skips: 0,
            last: 0,
            touched: 0,
            heat: 0.0,
            chill: 0.0,
        }
    }

    fn fade(&self, now: u64) -> f32 {
        let age = now.saturating_sub(self.touched) as f64;
        0.5f64.powf(age / HALF_LIFE) as f32
    }

    /// Plays, the recent ones counting most.
    pub fn heat(&self, now: u64) -> f32 {
        self.heat * self.fade(now)
    }

    pub fn chill(&self, now: u64) -> f32 {
        self.chill * self.fade(now)
    }

    fn touch(&mut self, now: u64) {
        let fade = self.fade(now);
        self.heat *= fade;
        self.chill *= fade;
        self.touched = now;
    }

    pub fn play(&mut self, now: u64) {
        self.touch(now);
        self.heat += 1.0;
        // Listening to the end makes up for an earlier skip.
        self.chill *= 0.5;
        self.plays += 1;
        self.last = now;
    }

    pub fn skip(&mut self, now: u64) {
        self.touch(now);
        self.chill += 1.0;
        self.skips += 1;
    }

    #[cfg(test)]
    pub fn for_test(track: Track, plays: u32, at: u64) -> Self {
        let mut record = Self::new(&track);
        for _ in 0..plays {
            record.play(at);
        }
        record
    }
}

type Key = (String, String);

/// What was played from one source on one day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// Days since 1970, where the user is.
    pub day: u64,
    pub source: String,
    pub plays: u32,
    /// Length of the songs together.
    pub seconds: f64,
}

/// Days kept.
const MAX_DAYS: u64 = 400;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    records: Vec<Record>,
    #[serde(default)]
    days: Vec<Day>,
}

pub struct History {
    records: Mutex<HashMap<Key, Record>>,
    /// Oldest first.
    days: Mutex<Vec<Day>>,
    writer: mpsc::SyncSender<Option<mpsc::Sender<()>>>,
    path: PathBuf,
    enabled: AtomicBool,
    /// Counts plays and skips since the start.
    version: AtomicU64,
}

pub fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
}

/// Days since 1970 and the hour, where the user is.
pub fn local_time() -> (u64, u32) {
    let now = now();
    // SAFETY: localtime_r only writes to the struct it is given.
    let offset = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let time = now as libc::time_t;
        if libc::localtime_r(&time, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff
        }
    };
    let local = now.saturating_add_signed(offset);
    (local / 86_400, (local % 86_400 / 3600) as u32)
}

/// A file from outside the library says nothing about what is in it.
fn is_guest(track: &Track) -> bool {
    track.source == LOCAL_SOURCE && track.album_id.is_empty()
}

impl History {
    pub fn load(enabled: bool) -> Arc<Self> {
        Self::open(config::state_dir().join("history.json"), enabled)
    }

    fn open(path: PathBuf, enabled: bool) -> Arc<Self> {
        let (records, days) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<File>(&b).ok())
            .map(|f| (f.records, f.days))
            .unwrap_or_default();
        let records = records
            .into_iter()
            .map(|r| ((r.track.source.clone(), r.track.id.clone()), r))
            .collect();
        let (writer, requests) = mpsc::sync_channel::<Option<mpsc::Sender<()>>>(1);
        let history = Arc::new(Self {
            records: Mutex::new(records),
            days: Mutex::new(days),
            writer,
            path,
            enabled: AtomicBool::new(enabled),
            version: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&history);
        std::thread::Builder::new()
            .name("canora-history".into())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    let Some(history) = weak.upgrade() else { break };
                    // Coalesce bursts of skips. A flush bypasses the delay.
                    let done = request.or_else(|| {
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_millis(150);
                        loop {
                            let remaining =
                                deadline.checked_duration_since(std::time::Instant::now())?;
                            if let Some(done) = requests.recv_timeout(remaining).ok()? {
                                return Some(done);
                            }
                        }
                    });
                    history.write_snapshot();
                    if let Some(done) = done {
                        let _ = done.send(());
                    }
                }
            })
            .expect("start history writer");
        history
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn played(self: &Arc<Self>, track: &Track) {
        self.count(track, local_time().0);
        self.note(track, Record::play);
    }

    pub fn skipped(self: &Arc<Self>, track: &Track) {
        self.note(track, Record::skip);
    }

    /// Adds a play to its day. The next [`Self::note`] saves it.
    fn count(&self, track: &Track, today: u64) {
        if !self.enabled.load(Ordering::Relaxed) || is_guest(track) {
            return;
        }
        let Ok(mut days) = self.days.lock() else {
            return;
        };
        let known = days
            .iter_mut()
            .rev()
            .find(|d| d.day == today && d.source == track.source);
        let seconds = track.duration.max(0.0);
        if let Some(day) = known {
            day.plays += 1;
            day.seconds += seconds;
            return;
        }
        days.retain(|d| d.day + MAX_DAYS > today);
        days.push(Day {
            day: today,
            source: track.source.clone(),
            plays: 1,
            seconds,
        });
    }

    pub fn days(&self) -> Vec<Day> {
        self.days.lock().map(|d| d.clone()).unwrap_or_default()
    }

    fn note(self: &Arc<Self>, track: &Track, what: fn(&mut Record, u64)) {
        if !self.enabled.load(Ordering::Relaxed) || is_guest(track) {
            return;
        }
        if let Ok(mut records) = self.records.lock() {
            let record = records
                .entry((track.source.clone(), track.id.clone()))
                .or_insert_with(|| Record::new(track));
            // Tags may have changed since.
            record.track = track.clone();
            what(record, now());
        }
        self.version.fetch_add(1, Ordering::Relaxed);
        // A pending request already covers the latest state.
        let _ = self.writer.try_send(None);
    }

    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if self.writer.send(Some(done)).is_ok() {
            let _ = wait.recv();
        }
    }

    fn write_snapshot(&self) {
        let records = self.records();
        if let Ok(bytes) = serde_json::to_vec(&File {
            version: 1,
            records,
            days: self.days(),
        }) {
            let _ = config::write_private(&self.path, &bytes);
        }
    }

    /// A copy of everything, newest first.
    pub fn records(&self) -> Vec<Record> {
        let mut records: Vec<Record> = self
            .records
            .lock()
            .map(|r| r.values().cloned().collect())
            .unwrap_or_default();
        records.sort_by_key(|r| std::cmp::Reverse(r.touched));
        records.truncate(MAX_RECORDS);
        records
    }

    pub fn len(&self) -> usize {
        self.records.lock().map_or(0, |r| r.len())
    }

    pub fn clear(&self) {
        if let Ok(mut records) = self.records.lock() {
            records.clear();
        }
        if let Ok(mut days) = self.days.lock() {
            days.clear();
        }
        self.version.fetch_add(1, Ordering::Relaxed);
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            source: "local".into(),
            album_id: "album".into(),
            duration: 60.0,
            ..Default::default()
        }
    }

    #[test]
    fn heat_halves_every_month() {
        let mut r = Record::new(&track("a"));
        r.play(1_000_000);
        assert!((r.heat(1_000_000) - 1.0).abs() < 1e-6);
        let later = 1_000_000 + HALF_LIFE as u64;
        assert!((r.heat(later) - 0.5).abs() < 1e-3);
        r.play(later);
        assert!((r.heat(later) - 1.5).abs() < 1e-3);
        assert_eq!((r.plays, r.last), (2, later));
    }

    #[test]
    fn a_skip_cools_and_a_play_forgives() {
        let mut r = Record::new(&track("a"));
        r.skip(10);
        assert_eq!((r.plays, r.skips, r.last), (0, 1, 0));
        assert_eq!(r.chill(10), 1.0);
        r.play(10);
        assert_eq!(r.chill(10), 0.5);
    }

    #[test]
    fn plays_are_counted_by_day() {
        let dir = std::env::temp_dir().join(format!("canora-test-{}", config::random_hex(12)));
        let path = dir.join("history.json");
        let history = History::open(path.clone(), true);
        for day in [100, 100, 101] {
            history.count(&track("a"), day);
        }
        history.count(&Track::default(), 101);
        history.count(&track("a"), 100 + MAX_DAYS);
        let guest = Track {
            album_id: String::new(),
            ..track("b")
        };
        history.count(&guest, 101);
        history.note(&guest, Record::play);
        assert_eq!(history.len(), 0);
        history.flush();
        let days = History::open(path, true).days();
        let seen: Vec<(u64, u32, f64)> = days.iter().map(|d| (d.day, d.plays, d.seconds)).collect();
        assert_eq!(seen, [(101, 1, 60.0), (101, 1, 0.0), (500, 1, 60.0)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn flush_includes_the_last_skip_in_a_burst() {
        let dir = std::env::temp_dir().join(format!("canora-test-{}", config::random_hex(12)));
        let path = dir.join("history.json");
        let history = History::open(path.clone(), true);
        for _ in 0..500 {
            history.skipped(&track("a"));
        }
        history.flush();
        assert_eq!(History::open(path, true).records()[0].skips, 500);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn history_is_saved_and_can_be_switched_off_and_cleared() {
        let dir = std::env::temp_dir().join(format!("canora-test-{}", config::random_hex(12)));
        let path = dir.join("history.json");
        let history = History::open(path.clone(), true);
        history.note(&track("a"), Record::play);
        history.flush();
        history.set_enabled(false);
        history.note(&track("b"), Record::play);
        assert_eq!(history.len(), 1);
        let again = History::open(path.clone(), true);
        assert_eq!(again.records()[0].track.id, "a");
        again.clear();
        assert_eq!(History::open(path, true).len(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
