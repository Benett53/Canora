//! Even volume from track to track.
//!
//! The loudness comes from ReplayGain tags or the server where they have it.
//! For other local files a few excerpts are measured when the track is
//! opened (ITU-R BS.1770 weighting and gating), which takes a fraction of a
//! second and lands close to the value for the whole track.

use std::path::Path;
use std::time::Duration;

use lofty::config::ParseOptions;
use lofty::prelude::*;
use lofty::probe::Probe;
use rodio::Source;

/// Everything is brought to this loudness, in LUFS.
const TARGET: f64 = -14.0;
/// What ReplayGain 2 values refer to.
const REPLAYGAIN: f64 = -18.0;
const MAX_BOOST: f64 = 8.0;
const MAX_CUT: f64 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub lufs: f64,
    /// Highest sample; `1.0` is full scale.
    pub peak: f64,
}

/// Stands in for tracks nobody knows the loudness of: most music is mastered
/// close to this.
pub const UNKNOWN: Level = Level {
    lufs: -10.0,
    peak: 1.0,
};

impl Level {
    pub fn from_replaygain(gain: f64, peak: Option<f64>) -> Option<Self> {
        (gain.is_finite() && gain.abs() < 60.0).then(|| Self {
            lufs: REPLAYGAIN - gain,
            peak: peak.filter(|p| p.is_finite() && *p > 0.0).unwrap_or(1.0),
        })
    }

    /// The factor to play the track with. Boosts never clip.
    pub fn factor(&self) -> f32 {
        let db = (TARGET - self.lufs).clamp(-MAX_CUT, MAX_BOOST);
        let factor = 10f64.powf(db / 20.0);
        let room = (0.98 / self.peak.max(1e-3)).max(1.0);
        factor.min(room) as f32
    }
}

/// ReplayGain from the file's tags.
pub fn from_tags(path: &Path) -> Option<Level> {
    let file = Probe::open(path)
        .ok()?
        .options(
            ParseOptions::new()
                .read_cover_art(false)
                .read_properties(false),
        )
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let number = |key: ItemKey| {
        file.tags().iter().find_map(|t| {
            let text = t.get_string(key)?.trim().to_lowercase();
            text.trim_end_matches("db").trim().parse::<f64>().ok()
        })
    };
    Level::from_replaygain(
        number(ItemKey::ReplayGainTrackGain)?,
        number(ItemKey::ReplayGainTrackPeak),
    )
}

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

/// The two filters of BS.1770 for any sample rate.
fn weighting(rate: f64) -> [Biquad; 2] {
    use std::f64::consts::PI;
    let k = (PI * 1681.974450955533 / rate).tan();
    let q = 0.7071752369554196;
    let vh = 10f64.powf(3.999843853973347 / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    };
    let k = (PI * 38.13547087602444 / rate).tan();
    let q = 0.5003270373238773;
    let a0 = 1.0 + k / q + k * k;
    let high_pass = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    };
    [shelf, high_pass]
}

/// Collects the energy of 400 ms blocks.
#[derive(Default)]
struct Meter {
    blocks: Vec<f64>,
    peak: f64,
}

impl Meter {
    fn feed(&mut self, source: &mut impl Source, seconds: f64) {
        let channels = usize::from(source.channels().get());
        let rate = f64::from(source.sample_rate().get());
        let filters = weighting(rate);
        let block = (rate * 0.4) as usize;
        let mut states = vec![[[0.0f64; 2]; 2]; channels];
        let frames = (rate * seconds) as usize;
        let (mut sum, mut filled) = (0.0, 0);
        for frame in 0..frames {
            for state in &mut states {
                let Some(sample) = source.next() else { return };
                let mut x = f64::from(sample);
                self.peak = self.peak.max(x.abs());
                for (f, s) in filters.iter().zip(state.iter_mut()) {
                    let y = f.b[0] * x + s[0];
                    s[0] = f.b[1] * x - f.a[0] * y + s[1];
                    s[1] = f.b[2] * x - f.a[1] * y;
                    x = y;
                }
                // The filters need a moment to settle.
                if frame as f64 > rate * 0.05 {
                    sum += x * x;
                }
            }
            filled += 1;
            if filled == block {
                self.blocks.push(sum / block as f64);
                (sum, filled) = (0.0, 0);
            }
        }
    }

    fn level(&self) -> Option<Level> {
        let lufs = |energy: f64| -0.691 + 10.0 * energy.max(1e-12).log10();
        let mean = |over: f64| {
            let loud: Vec<f64> = self
                .blocks
                .iter()
                .copied()
                .filter(|e| lufs(*e) > over)
                .collect();
            (!loud.is_empty()).then(|| loud.iter().sum::<f64>() / loud.len() as f64)
        };
        // Silence does not count, nor do passages far below the rest.
        let gate = lufs(mean(-70.0)?) - 10.0;
        Some(Level {
            lufs: lufs(mean(gate.max(-70.0))?),
            peak: self.peak,
        })
    }
}

/// Loudness of `source` from excerpts spread over its `duration` in seconds.
pub fn measure(mut source: impl Source, duration: f64) -> Option<Level> {
    let mut meter = Meter::default();
    if duration < 30.0 {
        meter.feed(&mut source, 30.0);
    } else {
        for share in [0.2, 0.4, 0.6, 0.8] {
            let at = Duration::from_secs_f64(duration * share);
            if source.try_seek(at).is_err() {
                break;
            }
            meter.feed(&mut source, 4.0);
        }
        if meter.blocks.is_empty() {
            meter.feed(&mut source, 15.0);
        }
    }
    // The highest peak is probably elsewhere.
    let level = meter.level()?;
    Some(Level {
        peak: (level.peak * 1.12).min(1.0),
        ..level
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::num::NonZero;

    fn sine(amplitude: f32, rate: u32, seconds: f32) -> SamplesBuffer {
        let n = (rate as f32 * seconds) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let x = (2.0 * std::f32::consts::PI * 997.0 * i as f32 / rate as f32).sin();
                [x * amplitude; 2]
            })
            .collect();
        SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(rate).unwrap(), data)
    }

    #[test]
    fn a_full_scale_tone_measures_as_the_standard_says() {
        // 0 dBFS at 997 Hz is -3.01 LUFS in one channel, 0 in two.
        for rate in [44100, 48000, 96000] {
            let level = measure(sine(1.0, rate, 5.0), 5.0).unwrap();
            assert!(level.lufs.abs() < 0.15, "{rate}: {}", level.lufs);
        }
        let quiet = measure(sine(0.1, 44100, 5.0), 5.0).unwrap();
        assert!((quiet.lufs + 20.0).abs() < 0.15, "{}", quiet.lufs);
    }

    #[test]
    fn excerpts_agree_with_the_whole() {
        let level = measure(sine(0.5, 44100, 60.0), 60.0).unwrap();
        assert!((level.lufs + 6.02).abs() < 0.2, "{}", level.lufs);
    }

    #[test]
    fn silence_has_no_level() {
        assert_eq!(measure(sine(0.0, 44100, 3.0), 3.0), None);
    }

    #[test]
    fn loud_gets_quieter_and_boosts_do_not_clip() {
        let loud = Level {
            lufs: -8.0,
            peak: 1.0,
        };
        assert!((20.0 * loud.factor().log10() + 6.0).abs() < 0.01);
        let quiet = Level {
            lufs: -20.0,
            peak: 0.9,
        };
        assert!(quiet.factor() * 0.9 <= 1.0);
        assert!(quiet.factor() > 1.0);
        // ReplayGain refers to a quieter target.
        let tagged = Level::from_replaygain(-10.0, Some(1.0)).unwrap();
        assert_eq!(tagged.lufs, -8.0);
        assert!(Level::from_replaygain(f64::NAN, None).is_none());
    }
}
