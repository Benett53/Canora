//! The last step before the output: a track's gain and its fades.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

/// Starts the fade-out of a track that is already playing.
#[derive(Clone, Default)]
pub struct FadeOut(Arc<AtomicU32>);

impl FadeOut {
    pub fn start(&self, length: Duration) {
        self.0
            .store((length.as_millis() as u32).max(1), Ordering::Relaxed);
    }
}

pub struct Faded<S> {
    inner: S,
    gain: f32,
    /// Frames of fade-in left, and how many there were.
    rise: (u32, u32),
    /// The same for the fade-out once it runs.
    fall: Option<(u32, u32)>,
    out: FadeOut,
    channel: u16,
    level: f32,
}

impl<S: Source> Faded<S> {
    pub fn new(inner: S, gain: f32, rise: Duration, out: FadeOut) -> Self {
        let frames = (rise.as_secs_f64() * f64::from(inner.sample_rate().get())) as u32;
        Self {
            inner,
            gain,
            rise: (frames, frames),
            fall: None,
            out,
            channel: 0,
            level: gain,
        }
    }

    /// The level of the next frame; `None` once faded out.
    fn step(&mut self) -> Option<f32> {
        if self.fall.is_none() {
            let ms = self.out.0.load(Ordering::Relaxed);
            if ms > 0 {
                let rate = u64::from(self.inner.sample_rate().get());
                let frames = (u64::from(ms) * rate / 1000).max(1) as u32;
                self.fall = Some((frames, frames));
            }
        }
        let mut level = self.gain;
        // Quarter sine curves: both tracks together stay equally loud.
        if self.rise.0 > 0 {
            let t = 1.0 - self.rise.0 as f32 / self.rise.1 as f32;
            level *= (t * std::f32::consts::FRAC_PI_2).sin();
            self.rise.0 -= 1;
        }
        if let Some((left, total)) = &mut self.fall {
            if *left == 0 {
                return None;
            }
            let t = *left as f32 / *total as f32;
            level *= (t * std::f32::consts::FRAC_PI_2).sin();
            *left -= 1;
        }
        Some(level)
    }
}

impl<S: Source> Iterator for Faded<S> {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.channel == 0 {
            self.level = self.step()?;
        }
        self.channel += 1;
        if self.channel >= self.inner.channels().get() {
            self.channel = 0;
        }
        let sample = self.inner.next()?;
        Some(sample * self.level)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, self.inner.size_hint().1)
    }
}

impl<S: Source> Source for Faded<S> {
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
        self.channel = 0;
        self.rise.0 = 0;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::num::NonZero;

    fn ones(frames: usize) -> SamplesBuffer {
        SamplesBuffer::new(
            NonZero::new(2).unwrap(),
            NonZero::new(1000).unwrap(),
            vec![1.0f32; frames * 2],
        )
    }

    #[test]
    fn without_fades_only_the_gain_applies() {
        let out: Vec<f32> = Faded::new(ones(50), 0.5, Duration::ZERO, FadeOut::default()).collect();
        assert_eq!(out, vec![0.5; 100]);
    }

    #[test]
    fn fades_in_then_out_and_ends() {
        let out = FadeOut::default();
        let mut s = Faded::new(ones(1000), 1.0, Duration::from_millis(100), out.clone());
        let start: Vec<f32> = s.by_ref().take(300).collect();
        assert_eq!(start[0], 0.0);
        assert!(start[100] > 0.6 && start[100] < 0.8);
        assert_eq!(start[250], 1.0);
        // Both channels of a frame share a level.
        assert_eq!(start[60], start[61]);
        out.start(Duration::from_millis(100));
        let rest: Vec<f32> = s.collect();
        assert_eq!(rest.len(), 200);
        assert!(rest[199] < 0.05);
    }

    #[test]
    fn crossing_fades_keep_the_power() {
        let out = FadeOut::default();
        out.start(Duration::from_millis(100));
        let down: Vec<f32> = Faded::new(ones(100), 1.0, Duration::ZERO, out).collect();
        let up: Vec<f32> = Faded::new(
            ones(100),
            1.0,
            Duration::from_millis(100),
            FadeOut::default(),
        )
        .collect();
        for (a, b) in down.iter().zip(&up) {
            assert!((a * a + b * b - 1.0).abs() < 0.01);
        }
    }
}
