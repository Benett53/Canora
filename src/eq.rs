//! A ten-band graphic equaliser.
//!
//! Each decoded track runs through ten peaking filters per channel. The
//! settings live in one shared place the window writes to and every playing
//! or preloaded track reads from, so moving a slider is heard at once. With
//! the equaliser off or flat, samples pass through untouched.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

/// Centre frequencies in Hz, one octave apart.
pub const BANDS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
/// Largest boost or cut in dB.
pub const RANGE: f32 = 12.0;

pub const PRESETS: &[(&str, [f32; 10])] = &[
    ("Flat", [0.0; 10]),
    ("Bass", [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Treble", [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.5, 3.0, 4.5, 5.5]),
    (
        "Vocal",
        [-2.0, -1.5, -1.0, 0.5, 2.0, 3.0, 2.5, 1.0, 0.0, -1.0],
    ),
    (
        "Loudness",
        [5.0, 4.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.5, 3.5, 4.5],
    ),
    (
        "Electronic",
        [4.5, 4.0, 1.5, 0.0, -1.5, 1.0, 0.5, 1.5, 4.0, 4.5],
    ),
    (
        "Acoustic",
        [3.0, 2.5, 2.0, 1.0, 1.5, 1.5, 2.5, 3.0, 2.5, 1.5],
    ),
];

/// Settings shared between the window and the audio.
pub struct EqShared {
    enabled: AtomicBool,
    gains: [AtomicU32; 10],
    version: AtomicU64,
}

impl EqShared {
    pub fn new(enabled: bool, gains: [f32; 10]) -> Arc<Self> {
        let shared = Self {
            enabled: AtomicBool::new(enabled),
            gains: std::array::from_fn(|i| AtomicU32::new(clamp_gain(gains[i]).to_bits())),
            version: AtomicU64::new(1),
        };
        Arc::new(shared)
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn gains(&self) -> [f32; 10] {
        std::array::from_fn(|i| f32::from_bits(self.gains[i].load(Ordering::Relaxed)))
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_gain(&self, band: usize, db: f32) {
        if let Some(g) = self.gains.get(band) {
            g.store(clamp_gain(db).to_bits(), Ordering::Relaxed);
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub fn set_gains(&self, gains: [f32; 10]) {
        for (g, db) in self.gains.iter().zip(gains) {
            g.store(clamp_gain(db).to_bits(), Ordering::Relaxed);
        }
        self.version.fetch_add(1, Ordering::Release);
    }

    fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
}

fn clamp_gain(db: f32) -> f32 {
    if db.is_finite() {
        db.clamp(-RANGE, RANGE)
    } else {
        0.0
    }
}

/// Biquad coefficients, normalised so a0 = 1.
#[derive(Clone, Copy, Default)]
struct Coeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coeffs {
    /// Peaking filter from the Audio EQ Cookbook (R. Bristow-Johnson).
    fn peaking(freq: f64, rate: f64, db: f64, q: f64) -> Self {
        let a = 10f64.powf(db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * freq / rate;
        let alpha = w0.sin() / (2.0 * q);
        let cos = w0.cos();
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }
}

/// Transposed direct form II state.
#[derive(Clone, Copy, Default)]
struct State {
    z1: f64,
    z2: f64,
}

impl State {
    #[inline]
    fn run(&mut self, c: &Coeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// A source with the equaliser applied.
pub struct Equalizer<S> {
    inner: S,
    shared: Arc<EqShared>,
    seen: u64,
    /// Filters in use; empty when the equaliser is off or flat.
    coeffs: Vec<Coeffs>,
    /// One set of filter states per channel.
    states: Vec<[State; 10]>,
    preamp: f64,
    channels: u16,
    rate: u32,
    channel: usize,
}

impl<S: Source> Equalizer<S> {
    pub fn new(inner: S, shared: Arc<EqShared>) -> Self {
        let channels = inner.channels().get();
        let rate = inner.sample_rate().get();
        let mut eq = Self {
            inner,
            shared,
            seen: 0,
            coeffs: Vec::new(),
            states: Vec::new(),
            preamp: 1.0,
            channels,
            rate,
            channel: 0,
        };
        eq.configure();
        eq
    }

    fn configure(&mut self) {
        self.seen = self.shared.version();
        let gains = self.shared.gains();
        self.coeffs.clear();
        self.preamp = 1.0;
        if self.shared.enabled() && gains.iter().any(|g| g.abs() > 0.05) {
            let nyquist = self.rate as f32 / 2.0;
            for (freq, db) in BANDS.iter().zip(gains) {
                // A band at or above Nyquist cannot be represented.
                if *freq < nyquist * 0.9 {
                    self.coeffs.push(Coeffs::peaking(
                        f64::from(*freq),
                        f64::from(self.rate),
                        f64::from(db),
                        1.41,
                    ));
                }
            }
            // Leave headroom for boosts; the soft clip catches the rest.
            let boost = gains.iter().copied().fold(0.0f32, f32::max);
            self.preamp = 10f64.powf(f64::from(-boost * 0.5) / 20.0);
        }
        let channels = usize::from(self.channels.max(1));
        if self.states.len() != channels {
            self.states = vec![[State::default(); 10]; channels];
        }
    }

    fn reset(&mut self) {
        for s in &mut self.states {
            *s = [State::default(); 10];
        }
        self.channel = 0;
    }
}

/// Gentle saturation above -1 dBFS instead of hard clipping.
#[inline]
fn soft_clip(x: f64) -> f64 {
    const KNEE: f64 = 0.89;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        x.signum() * (KNEE + (1.0 - KNEE) * over.tanh())
    }
}

impl<S: Source> Iterator for Equalizer<S> {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.channel == 0 {
            // Frame boundary: pick up new settings or a new stream format.
            let channels = self.inner.channels().get();
            let rate = self.inner.sample_rate().get();
            if channels != self.channels || rate != self.rate {
                self.channels = channels;
                self.rate = rate;
                self.configure();
                self.reset();
            } else if self.shared.version() != self.seen {
                let was_active = !self.coeffs.is_empty();
                self.configure();
                if !was_active {
                    self.reset();
                }
            }
        }
        let sample = self.inner.next()?;
        let channel = self.channel;
        self.channel += 1;
        if self.channel >= usize::from(self.channels.max(1)) {
            self.channel = 0;
        }
        if self.coeffs.is_empty() {
            return Some(sample);
        }
        let Some(states) = self.states.get_mut(channel) else {
            return Some(sample);
        };
        let mut x = f64::from(sample) * self.preamp;
        for (state, c) in states.iter_mut().zip(&self.coeffs) {
            x = state.run(c, x);
        }
        Some(soft_clip(x) as rodio::Sample)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Equalizer<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let result = self.inner.try_seek(pos);
        self.reset();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::num::NonZero;

    fn sine(freq: f32, rate: u32, seconds: f32) -> SamplesBuffer {
        let n = (rate as f32 * seconds) as usize;
        let data: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.25)
            .collect();
        SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(rate).unwrap(), data)
    }

    fn rms(samples: &[f32]) -> f32 {
        let tail = &samples[samples.len() / 2..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt()
    }

    #[test]
    fn flat_or_off_passes_samples_through() {
        let input: Vec<f32> = sine(440.0, 44100, 0.1).collect();
        let shared = EqShared::new(true, [0.0; 10]);
        let out: Vec<f32> = Equalizer::new(sine(440.0, 44100, 0.1), shared).collect();
        assert_eq!(input, out);
        let shared = EqShared::new(false, [12.0; 10]);
        let out: Vec<f32> = Equalizer::new(sine(440.0, 44100, 0.1), shared).collect();
        assert_eq!(input, out);
    }

    #[test]
    fn a_band_boosts_and_cuts_its_frequency() {
        let plain: Vec<f32> = sine(1000.0, 48000, 0.5).collect();
        let mut gains = [0.0; 10];
        gains[5] = -12.0;
        let cut: Vec<f32> =
            Equalizer::new(sine(1000.0, 48000, 0.5), EqShared::new(true, gains)).collect();
        // About a quarter of the amplitude (-12 dB).
        let ratio = rms(&cut) / rms(&plain);
        assert!((0.2..0.32).contains(&ratio), "ratio {ratio}");

        // A boost far from the tone barely changes it.
        let mut gains = [0.0; 10];
        gains[0] = 6.0;
        let other: Vec<f32> =
            Equalizer::new(sine(4000.0, 48000, 0.5), EqShared::new(true, gains)).collect();
        let plain: Vec<f32> = sine(4000.0, 48000, 0.5).collect();
        let ratio = rms(&other) / rms(&plain);
        // Only the headroom preamp (-3 dB) applies.
        assert!((0.66..0.76).contains(&ratio), "ratio {ratio}");
    }

    #[test]
    fn output_never_exceeds_full_scale() {
        let loud: Vec<f32> = (0..48000)
            .map(|i| (2.0 * std::f32::consts::PI * 62.0 * i as f32 / 48000.0).sin())
            .collect();
        let source =
            SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(48000).unwrap(), loud);
        let out: Vec<f32> = Equalizer::new(source, EqShared::new(true, [RANGE; 10])).collect();
        assert!(out.iter().all(|s| s.abs() <= 1.0));
    }

    #[test]
    fn gains_are_clamped() {
        let shared = EqShared::new(true, [99.0; 10]);
        assert_eq!(shared.gains()[0], RANGE);
        shared.set_gain(3, f32::NAN);
        assert_eq!(shared.gains()[3], 0.0);
    }
}
