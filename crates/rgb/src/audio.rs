//! One analysed slice of audio, the input to every sound effect (and to devices that take band data natively).

use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub struct AudioFrame {
    /// Energy per band, `0..=1`, low frequency first (log-spaced). NightDriver devices take 16.
    pub bands: Vec<f32>,
    /// Overall level `0..=1` (RMS).
    pub level: f32,
    /// Sample peak `0..=1`.
    pub peak: f32,
    /// A beat/onset was detected in this slice.
    pub beat: bool,
    /// How strong the beat was, `0..=1`.
    pub beat_strength: f32,
    pub at: SystemTime,
}

impl AudioFrame {
    pub fn silence(bands: usize) -> Self {
        AudioFrame { bands: vec![0.0; bands], level: 0.0, peak: 0.0, beat: false, beat_strength: 0.0, at: SystemTime::now() }
    }

    /// Mean energy of the fraction `lo..hi` (`0..=1`) of the spectrum.
    pub fn range(&self, lo: f32, hi: f32) -> f32 {
        let n = self.bands.len();
        if n == 0 {
            return 0.0;
        }
        let a = ((lo.clamp(0.0, 1.0) * n as f32).floor() as usize).min(n - 1);
        let b = ((hi.clamp(0.0, 1.0) * n as f32).ceil() as usize).clamp(a + 1, n);
        self.bands[a..b].iter().sum::<f32>() / (b - a) as f32
    }

    pub fn bass(&self) -> f32 {
        self.range(0.0, 0.25)
    }

    pub fn mids(&self) -> f32 {
        self.range(0.25, 0.65)
    }

    pub fn treble(&self) -> f32 {
        self.range(0.65, 1.0)
    }

    /// The spectrum as `n` bands (linear resample), for devices with a fixed band count.
    pub fn bands_resampled(&self, n: usize) -> Vec<f32> {
        if self.bands.is_empty() || n == 0 {
            return vec![0.0; n];
        }
        (0..n).map(|i| self.range(i as f32 / n as f32, (i + 1) as f32 / n as f32)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_resample() {
        let mut a = AudioFrame::silence(8);
        a.bands = vec![1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5];
        assert_eq!(a.bass(), 1.0);
        assert!((a.treble() - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(a.bands_resampled(4), vec![1.0, 0.0, 0.0, 0.5]);
        assert_eq!(a.bands_resampled(16).len(), 16);
    }
}
