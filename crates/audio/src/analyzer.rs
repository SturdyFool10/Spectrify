use crate::beat::BeatTracker;
use rgb::AudioFrame;
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct AnalyzerConfig {
    pub sample_rate: u32,
    /// Number of log-spaced bands (NightDriver devices expect 16).
    pub bands: usize,
    pub fft_size: usize,
    /// Analysis frames per second.
    pub rate: f32,
    pub min_hz: f32,
    pub max_hz: f32,
    /// Band fall-off per frame (`0` = instant, `1` = never falls).
    pub release: f32,
    /// How far above the recent average (in standard deviations) a burst of new sound must stand to be an onset: lower finds more beats.
    pub beat_sensitivity: f32,
    /// Follow the tempo: once the music has a steady one, only onsets on its grid are beats (a snare between the beats is not). Off, every
    /// onset is a beat.
    pub beat_tracking: bool,
}

impl AnalyzerConfig {
    pub fn new(sample_rate: u32) -> Self {
        AnalyzerConfig { sample_rate, bands: 16, fft_size: 2048, rate: 60.0, min_hz: 40.0, max_hz: 16_000.0, release: 0.8, beat_sensitivity: 1.5, beat_tracking: true }
    }
}

pub struct Analyzer {
    cfg: AnalyzerConfig,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    ring: VecDeque<f32>,
    hop: usize,
    pending: usize,
    edges: Vec<(usize, usize)>,
    smoothed: Vec<f32>,
    agc: f32,
    /// The bands the beat is looked for in: more of them, and wider, than the ones that are shown.
    onset_edges: Vec<(usize, usize)>,
    beats: BeatTracker,
    buf: Vec<Complex<f32>>,
}

impl Analyzer {
    pub fn new(cfg: AnalyzerConfig) -> Self {
        let n = cfg.fft_size;
        let fft = FftPlanner::new().plan_fft_forward(n);
        let window = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos()).collect();
        let nyquist = cfg.sample_rate as f32 / 2.0;
        let max_hz = cfg.max_hz.min(nyquist * 0.98);
        let bin = |f: f32| ((f * n as f32 / cfg.sample_rate as f32).round() as usize).clamp(1, n / 2 - 1);
        let ratio = (max_hz / cfg.min_hz).powf(1.0 / cfg.bands as f32);
        let mut prev_hi = 0;
        let edges = (0..cfg.bands)
            .map(|b| {
                let lo = bin(cfg.min_hz * ratio.powi(b as i32)).max(prev_hi);
                let hi = bin(cfg.min_hz * ratio.powi(b as i32 + 1)).max(lo + 1).min(n / 2);
                prev_hi = hi.min(n / 2 - 1);
                (lo.min(n / 2 - 1), hi)
            })
            .collect();
        // 24 bands from the lowest kick to the top of a hi-hat, for finding onsets
        let (lo_hz, hi_hz) = (30.0f32, 12_000.0f32.min(nyquist * 0.9));
        let onset_ratio = (hi_hz / lo_hz).powf(1.0 / 24.0);
        let onset_edges: Vec<(usize, usize)> = (0..24)
            .map(|b| {
                let lo = bin(lo_hz * onset_ratio.powi(b));
                let hi = bin(lo_hz * onset_ratio.powi(b + 1)).max(lo + 1).min(n / 2);
                (lo.min(n / 2 - 1), hi)
            })
            .collect();
        Analyzer {
            hop: ((cfg.sample_rate as f32 / cfg.rate) as usize).max(1),
            smoothed: vec![0.0; cfg.bands],
            ring: VecDeque::with_capacity(n * 2),
            window,
            fft,
            edges,
            pending: 0,
            agc: 0.5,
            onset_edges,
            beats: BeatTracker::new(cfg.rate, cfg.beat_sensitivity, cfg.beat_tracking),
            buf: vec![Complex::new(0.0, 0.0); n],
            cfg,
        }
    }

    /// The tempo being followed, in beats per minute, and how sure that is (`0..=1`); `None` until the music has shown one.
    pub fn tempo(&self) -> Option<(f32, f32)> {
        self.beats.tempo()
    }

    pub fn config(&self) -> &AnalyzerConfig {
        &self.cfg
    }

    /// Feed mono samples (`-1..1`); returns one [`AudioFrame`] per `1/rate` seconds of audio consumed.
    pub fn push(&mut self, samples: &[f32]) -> Vec<AudioFrame> {
        let n = self.cfg.fft_size;
        let mut out = Vec::new();
        for &s in samples {
            if self.ring.len() == n {
                self.ring.pop_front();
            }
            self.ring.push_back(s);
            self.pending += 1;
            if self.pending >= self.hop && self.ring.len() == n {
                self.pending = 0;
                out.push(self.analyse());
            }
        }
        out
    }

    fn analyse(&mut self) -> AudioFrame {
        let n = self.cfg.fft_size;
        for (i, (dst, s)) in self.buf.iter_mut().zip(&self.ring).enumerate() {
            *dst = Complex::new(s * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buf);
        let scale = 4.0 / n as f32; // a full-scale sine reads ~1.0 through a Hann window
        let mut raw = Vec::with_capacity(self.edges.len());
        for &(lo, hi) in &self.edges {
            let peak = self.buf[lo..hi].iter().map(|c| c.norm() * scale).fold(0.0f32, f32::max);
            raw.push(((20.0 * (peak + 1e-9).log10() + 70.0) / 70.0).clamp(0.0, 1.0));
        }

        // Automatic gain: loud and quiet material both fill the range, but near-silence stays dark.
        let top = raw.iter().copied().fold(0.0f32, f32::max);
        self.agc = (self.agc * 0.9995).max(top).max(0.45);
        for (s, r) in self.smoothed.iter_mut().zip(&raw) {
            let v = (r / self.agc).min(1.0);
            *s = if v > *s { v } else { *s * self.cfg.release + v * (1.0 - self.cfg.release) };
        }

        let recent: Vec<f32> = self.ring.iter().rev().take(self.hop).copied().collect();
        let rms = (recent.iter().map(|s| s * s).sum::<f32>() / recent.len().max(1) as f32).sqrt();
        let peak = recent.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let db = |v: f32, floor: f32| ((20.0 * (v + 1e-9).log10() + floor) / floor).clamp(0.0, 1.0);

        // Beat: new sound across the whole spectrum, picked out against the last second and held to the tempo (see `beat`).
        let onset_mags: Vec<f32> = self
            .onset_edges
            .iter()
            .map(|&(lo, hi)| (self.buf[lo..hi].iter().map(|c| c.norm_sqr()).sum::<f32>() / (hi - lo) as f32).sqrt() * scale)
            .collect();
        let beat = self.beats.push(&onset_mags, rms > 0.002);

        AudioFrame { bands: self.smoothed.clone(), level: db(rms, 60.0), peak: db(peak, 60.0), beat: beat.is_some(), beat_strength: beat.map_or(0.0, |b| b.strength), at: SystemTime::now() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine(hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(SR as f32 * secs) as usize).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin()).collect()
    }

    #[test]
    fn a_tone_lights_its_own_band() {
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        let frames = a.push(&sine(1000.0, 1.0, 0.8));
        assert!(frames.len() >= 55);
        let last = frames.last().unwrap();
        let (loudest, _) = last.bands.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
        // band edges are log-spaced 40 Hz..16 kHz: 1 kHz falls in band 8 of 16
        assert!((7..=9).contains(&loudest), "band {loudest}: {:?}", last.bands);
        assert!(last.bands[loudest] > 0.9 && last.bands[0] < 0.3 && last.bands[15] < 0.3);
        assert!(last.level > 0.5);
    }

    #[test]
    fn silence_is_dark_and_quiet() {
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        let frames = a.push(&vec![0.0; SR as usize]);
        let last = frames.last().unwrap();
        assert!(last.bands.iter().all(|b| *b < 0.01) && last.level < 0.01 && frames.iter().all(|f| !f.beat));
    }

    #[test]
    fn kick_drum_pattern_produces_beats() {
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        let mut audio = Vec::new();
        for _ in 0..6 {
            // 60 Hz thump with exponential decay, then near silence, every 0.5 s
            let thump: Vec<f32> = (0..(SR as f32 * 0.12) as usize).map(|i| { let t = i as f32 / SR as f32; (std::f32::consts::TAU * 60.0 * t).sin() * (-t * 30.0).exp() * 0.9 }).collect();
            audio.extend(thump);
            audio.extend(vec![0.0; (SR as f32 * 0.38) as usize]);
        }
        let frames = a.push(&audio);
        let beats = frames.iter().filter(|f| f.beat).count();
        assert!((4..=8).contains(&beats), "{beats} beats for 6 kicks");
    }

    /// A small deterministic noise source.
    struct Noise(u32);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
        }
    }

    /// Four-on-the-floor at `bpm`: a kick on every beat, a clap on 2 and 4, closed hats on the eighths and sixteenths, a bass note under it
    /// and a pad that never stops. Returns the audio and the moments (seconds) of the beats.
    fn drum_loop(bpm: f32, secs: f32, gain: f32) -> (Vec<f32>, Vec<f32>) {
        let mut out = vec![0.0f32; (SR as f32 * secs) as usize];
        let beat = 60.0 / bpm;
        let mut noise = Noise(7);
        let mut add = |at: f32, len: f32, f: &mut dyn FnMut(f32) -> f32| {
            let start = (at * SR as f32) as usize;
            for i in 0..(len * SR as f32) as usize {
                if let Some(o) = out.get_mut(start + i) {
                    *o += f(i as f32 / SR as f32);
                }
            }
        };
        let mut beats = Vec::new();
        let mut n = 0;
        while (n as f32) * beat < secs - 0.3 {
            let t = n as f32 * beat;
            beats.push(t);
            // kick: a sine falling from 120 to 50 Hz
            add(t, 0.25, &mut |x| (std::f32::consts::TAU * (50.0 * x + 70.0 * (1.0 - (-x * 40.0).exp()) / 40.0)).sin() * (-x * 14.0).exp() * 0.9);
            // clap on 2 and 4: a burst of noise
            if n % 2 == 1 {
                add(t, 0.15, &mut |x| noise.next() * (-x * 28.0).exp() * 0.6);
            }
            // hats: eighths and sixteenths, short and bright (differenced noise)
            for k in 0..4 {
                let ht = t + k as f32 * beat / 4.0;
                let level = if k == 2 { 0.25 } else { 0.12 };
                let mut prev = 0.0;
                add(ht, 0.04, &mut |x| {
                    let v = noise.next();
                    let d = v - prev;
                    prev = v;
                    d * (-x * 120.0).exp() * level
                });
            }
            // a bass note per beat
            add(t, beat, &mut |x| (std::f32::consts::TAU * 55.0 * x).sin() * 0.25);
            n += 1;
        }
        // the pad: a chord that never stops
        for (i, s) in out.iter_mut().enumerate() {
            let x = i as f32 / SR as f32;
            *s += 0.08 * ((std::f32::consts::TAU * 261.6 * x).sin() + (std::f32::consts::TAU * 329.6 * x).sin() + (std::f32::consts::TAU * 392.0 * x).sin());
            *s *= gain;
        }
        (out, beats)
    }

    /// `(share of the beats found, share of the beats flagged that were real, mean error in ms)` over the part of the song after the first few seconds.
    fn score(audio: &[f32], beats: &[f32], cfg: AnalyzerConfig, from: f32) -> (f32, f32, f32) {
        let mut a = Analyzer::new(cfg);
        let frames = a.push(audio);
        let rate = a.config().rate;
        let flagged: Vec<f32> = frames.iter().enumerate().filter(|(_, f)| f.beat).map(|(i, _)| i as f32 / rate).filter(|t| *t >= from).collect();
        let truth: Vec<f32> = beats.iter().copied().filter(|t| *t >= from).collect();
        let near = |t: f32, set: &[f32]| set.iter().map(|x| (x - t).abs()).fold(f32::MAX, f32::min);
        let found = truth.iter().filter(|t| near(**t, &flagged) < 0.08).count() as f32 / truth.len().max(1) as f32;
        let real = flagged.iter().filter(|t| near(**t, &truth) < 0.08).count() as f32 / flagged.len().max(1) as f32;
        let err = truth.iter().map(|t| near(*t, &flagged)).filter(|e| *e < 0.08).sum::<f32>() / truth.len().max(1) as f32 * 1000.0;
        (found, real, err)
    }

    #[test]
    fn a_full_drum_loop_gets_a_beat_on_the_beats_and_not_on_the_hats_and_claps() {
        for bpm in [96.0, 120.0, 140.0] {
            let (audio, beats) = drum_loop(bpm, 22.0, 1.0);
            let (found, real, err) = score(&audio, &beats, AnalyzerConfig::new(SR), 6.0);
            assert!(found >= 0.9, "{bpm} bpm: only {found:.2} of the beats found");
            assert!(real >= 0.9, "{bpm} bpm: only {real:.2} of the flagged beats were beats");
            assert!(err < 45.0, "{bpm} bpm: {err} ms off");
        }
    }

    #[test]
    fn a_quiet_song_is_heard_as_well_as_a_loud_one() {
        let (loud, beats) = drum_loop(120.0, 20.0, 1.0);
        let (quiet, _) = drum_loop(120.0, 20.0, 0.06);
        let a = score(&loud, &beats, AnalyzerConfig::new(SR), 6.0);
        let b = score(&quiet, &beats, AnalyzerConfig::new(SR), 6.0);
        assert!(b.0 >= 0.85 && b.1 >= 0.85, "quiet: {b:?} against loud {a:?}");
    }

    #[test]
    fn following_the_tempo_makes_fewer_wrong_beats_than_taking_every_onset() {
        let (audio, beats) = drum_loop(120.0, 22.0, 1.0);
        let every = score(&audio, &beats, AnalyzerConfig { beat_tracking: false, ..AnalyzerConfig::new(SR) }, 6.0);
        let tracked = score(&audio, &beats, AnalyzerConfig::new(SR), 6.0);
        assert!(tracked.1 >= every.1, "{tracked:?} vs {every:?}");
    }

    #[test]
    fn the_tempo_of_the_music_is_reported() {
        let (audio, _) = drum_loop(128.0, 16.0, 1.0);
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        a.push(&audio);
        let (bpm, confidence) = a.tempo().expect("a tempo");
        assert!((bpm - 128.0).abs() < 4.0 && confidence > 0.3, "{bpm} bpm, {confidence}");
    }

    #[test]
    fn a_pad_with_no_drums_has_no_beats() {
        let (mut audio, _) = drum_loop(120.0, 12.0, 1.0);
        // only the pad: remove the drums by building it alone
        for (i, s) in audio.iter_mut().enumerate() {
            let x = i as f32 / SR as f32;
            *s = 0.08 * ((std::f32::consts::TAU * 261.6 * x).sin() + (std::f32::consts::TAU * 329.6 * x).sin() + (std::f32::consts::TAU * 392.0 * x).sin());
        }
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        assert!(a.push(&audio).iter().all(|f| !f.beat));
    }

    /// A song whose beats fall at the given moments (seconds): drums on every beat except those in `rests` (a breakdown with only the pad), as
    /// in `drum_loop`. Each beat's hats and bass fill the time to the next one, so the tempo can change from one beat to the next.
    fn song(beats: &[f32], total: f32, rests: &[(f32, f32)]) -> Vec<f32> {
        let mut out = vec![0.0f32; (SR as f32 * total) as usize];
        let mut noise = Noise(11);
        let mut add = |at: f32, len: f32, f: &mut dyn FnMut(f32) -> f32| {
            let start = (at * SR as f32) as usize;
            for i in 0..(len * SR as f32) as usize {
                if let Some(o) = out.get_mut(start + i) {
                    *o += f(i as f32 / SR as f32);
                }
            }
        };
        for (n, w) in beats.windows(2).enumerate() {
            let (t, gap) = (w[0], w[1] - w[0]);
            if rests.iter().any(|(a, b)| t >= *a && t < *b) {
                continue;
            }
            add(t, 0.25, &mut |x| (std::f32::consts::TAU * (50.0 * x + 70.0 * (1.0 - (-x * 40.0).exp()) / 40.0)).sin() * (-x * 14.0).exp() * 0.9);
            if n % 2 == 1 {
                add(t, 0.15, &mut |x| noise.next() * (-x * 28.0).exp() * 0.6);
            }
            for k in 0..4 {
                let level = if k == 2 { 0.25 } else { 0.12 };
                let mut prev = 0.0;
                add(t + k as f32 * gap / 4.0, 0.04, &mut |x| {
                    let v = noise.next();
                    let d = v - prev;
                    prev = v;
                    d * (-x * 120.0).exp() * level
                });
            }
            add(t, gap, &mut |x| (std::f32::consts::TAU * 55.0 * x).sin() * 0.25);
        }
        for (i, s) in out.iter_mut().enumerate() {
            let x = i as f32 / SR as f32;
            *s += 0.08 * ((std::f32::consts::TAU * 261.6 * x).sin() + (std::f32::consts::TAU * 329.6 * x).sin() + (std::f32::consts::TAU * 392.0 * x).sin());
        }
        out
    }

    /// Beat times for a song made of `(beats per minute, seconds)` stretches.
    fn tempo_map(parts: &[(f32, f32)]) -> Vec<f32> {
        let (mut t, mut out) = (0.0f32, Vec::new());
        for (bpm, secs) in parts {
            let end = t + secs;
            while t < end {
                out.push(t);
                t += 60.0 / bpm;
            }
        }
        out.push(t);
        out
    }

    /// The beats flagged, in seconds.
    fn flagged(audio: &[f32]) -> Vec<f32> {
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        a.push(audio).iter().enumerate().filter(|(_, f)| f.beat).map(|(i, _)| i as f32 / 60.0).collect()
    }

    /// `(found, real)` for the true beats in `from..to`.
    fn compare(truth: &[f32], flags: &[f32], from: f32, to: f32) -> (f32, f32) {
        let near = |t: f32, set: &[f32]| set.iter().map(|x| (x - t).abs()).fold(f32::MAX, f32::min);
        let (t, f): (Vec<f32>, Vec<f32>) = (truth.iter().copied().filter(|x| *x >= from && *x < to).collect(), flags.iter().copied().filter(|x| *x >= from && *x < to).collect());
        (t.iter().filter(|x| near(**x, &f) < 0.08).count() as f32 / t.len().max(1) as f32, f.iter().filter(|x| near(**x, &t) < 0.08).count() as f32 / f.len().max(1) as f32)
    }

    /// Seconds after `change` until three true beats in a row are flagged.
    fn relock_time(truth: &[f32], flags: &[f32], change: f32) -> Option<f32> {
        let near = |t: f32| flags.iter().map(|x| (x - t).abs()).fold(f32::MAX, f32::min);
        let after: Vec<f32> = truth.iter().copied().filter(|t| *t >= change).collect();
        after.windows(3).find(|w| w.iter().all(|t| near(*t) < 0.08)).map(|w| w[0] - change)
    }

    #[test]
    fn a_song_that_changes_tempo_every_few_seconds_is_followed_through_every_change() {
        // 120 -> 150 -> 96 -> 132 -> 105, each for four to five seconds: faster than a tempo tracker that waits to be sure can follow
        let parts = [(120.0, 6.0), (150.0, 4.5), (96.0, 5.0), (132.0, 4.5), (105.0, 5.0)];
        let beats = tempo_map(&parts);
        let total = parts.iter().map(|p| p.1).sum::<f32>();
        let flags = flagged(&song(&beats, total, &[]));
        let mut start = 0.0;
        for (i, (bpm, secs)) in parts.iter().enumerate() {
            let (found, real) = compare(&beats, &flags, start + 2.5, start + secs);
            eprintln!("{bpm} bpm for {secs} s: found {found:.2}, real {real:.2}");
            assert!(found >= 0.8 && real >= 0.8, "{bpm} bpm: found {found:.2}, real {real:.2}");
            if i > 0 {
                let t = relock_time(&beats, &flags, start).expect("locked on");
                eprintln!("  locked {t:.2} s after the change");
                assert!(t < 3.0, "{bpm} bpm took {t:.1} s to follow");
            }
            start += secs;
        }
    }

    /// Songs of random sections: tempo and length chosen by a seed, with sometimes a stretch of drumless breakdown.
    fn random_song(seed: u32) -> (Vec<f32>, Vec<f32>, f32, Vec<(f32, f32)>) {
        let mut r = Noise(seed.wrapping_mul(2654435761).wrapping_add(1));
        let mut u = move || (r.next() + 1.0) / 2.0;
        let mut parts = Vec::new();
        let mut total = 0.0;
        while total < 26.0 {
            let (bpm, secs) = (62.0 + u() * 118.0, 3.0 + u() * 5.0);
            parts.push((bpm, secs));
            total += secs;
        }
        let beats = tempo_map(&parts);
        // one breakdown in the middle of some songs
        let rests = if u() < 0.5 { let a = 8.0 + u() * 6.0; vec![(a, a + 3.0)] } else { vec![] };
        (song(&beats, total, &rests), beats, total, rests)
    }

    #[test]
    fn many_different_songs_are_followed_whatever_they_do() {
        let (mut found_all, mut real_all) = (Vec::new(), Vec::new());
        for seed in 1..=12 {
            let (audio, beats, total, rests) = random_song(seed);
            let flags = flagged(&audio);
            // not the first seconds, and not the beats of a breakdown (there are no drums to find)
            let truth: Vec<f32> = beats.iter().copied().filter(|t| !rests.iter().any(|(a, b)| *t >= *a - 0.5 && *t < *b + 1.5)).collect();
            let (found, real) = compare(&truth, &flags, 3.0, total - 0.5);
            eprintln!("song {seed}: found {found:.2}, real {real:.2}");
            found_all.push(found);
            real_all.push(real);
        }
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        let worst = |v: &[f32]| v.iter().copied().fold(1.0f32, f32::min);
        eprintln!("mean found {:.2} real {:.2}; worst found {:.2} real {:.2}", mean(&found_all), mean(&real_all), worst(&found_all), worst(&real_all));
        assert!(mean(&found_all) >= 0.92 && mean(&real_all) >= 0.88, "{found_all:?} {real_all:?}");
        assert!(worst(&found_all) >= 0.75 && worst(&real_all) >= 0.7, "{found_all:?} {real_all:?}");
    }

    #[test]
    fn steady_songs_at_every_tempo_are_followed() {
        let mut bad = false;
        for bpm in [72.0, 78.0, 90.0, 104.0, 118.0, 126.0, 138.0, 150.0, 164.0, 176.0] {
            let beats = tempo_map(&[(bpm, 20.0)]);
            let flags = flagged(&song(&beats, 20.0, &[]));
            let (found, real) = compare(&beats, &flags, 5.0, 19.5);
            eprintln!("{bpm} bpm: found {found:.2}, real {real:.2}");
            // the very slowest songs are the hardest: the hats' accents are half a beat apart there, and nearly as long as a beat is to the ear
            let need = if bpm < 75.0 { 0.75 } else { 0.9 };
            bad |= !(found >= need && real >= need);
        }
        assert!(!bad, "a steady tempo was not followed (see above)");
    }

    #[test]
    fn a_tempo_that_speeds_up_and_slows_down_is_followed() {
        // a push from 90 to 140 over ten seconds, then back down to 100 over eight
        let mut beats = vec![0.0f32];
        let mut t = 0.0f32;
        while t < 18.0 {
            let bpm = if t < 10.0 { 90.0 + 50.0 * t / 10.0 } else { 140.0 - 40.0 * (t - 10.0) / 8.0 };
            t += 60.0 / bpm;
            beats.push(t);
        }
        let flags = flagged(&song(&beats, t + 0.2, &[]));
        let (found, real) = compare(&beats, &flags, 4.0, t - 0.3);
        eprintln!("accelerando and ritardando: found {found:.2}, real {real:.2}");
        assert!(found >= 0.8 && real >= 0.8, "found {found:.2}, real {real:.2}");
    }

    #[test]
    fn a_breakdown_with_no_drums_gives_no_beats_and_the_drop_is_picked_up_at_once() {
        let parts = [(124.0, 8.0), (124.0, 6.0), (124.0, 8.0)];
        let beats = tempo_map(&parts);
        let flags = flagged(&song(&beats, 22.0, &[(8.0, 14.0)]));
        let during: Vec<_> = flags.iter().filter(|t| **t > 8.8 && **t < 14.0).collect();
        assert!(during.len() <= 1, "beats in the breakdown: {during:?}");
        // the drums come back on the beat: the first few after the drop are caught
        let (found, _) = compare(&beats, &flags, 14.0, 17.0);
        assert!(found >= 0.8, "only {found:.2} of the first beats after the drop");
    }

    #[test]
    fn a_song_with_a_steady_tempo_and_a_song_with_none_both_work() {
        // steady: already covered. No tempo at all: hits at irregular gaps, each should still be a beat
        let mut t = 0.5f32;
        let mut beats = Vec::new();
        let gaps = [0.41, 0.83, 0.37, 0.56, 0.97, 0.44, 0.71, 0.33, 0.62, 0.89, 0.48, 0.77];
        let mut i = 0;
        while t < 20.0 {
            beats.push(t);
            t += gaps[i % gaps.len()];
            i += 1;
        }
        beats.push(t);
        let audio = song_of_kicks(&beats, 20.5);
        let flags = flagged(&audio);
        let (found, real) = compare(&beats, &flags, 2.0, 20.0);
        eprintln!("irregular hits: found {found:.2}, real {real:.2}");
        assert!(found >= 0.85 && real >= 0.85, "found {found:.2}, real {real:.2}");
    }

    /// Only kicks, at the given moments.
    fn song_of_kicks(at: &[f32], total: f32) -> Vec<f32> {
        let mut out = vec![0.0f32; (SR as f32 * total) as usize];
        for &t in at {
            let start = (t * SR as f32) as usize;
            for i in 0..(0.25 * SR as f32) as usize {
                let x = i as f32 / SR as f32;
                if let Some(o) = out.get_mut(start + i) {
                    *o += (std::f32::consts::TAU * (50.0 * x + 70.0 * (1.0 - (-x * 40.0).exp()) / 40.0)).sin() * (-x * 14.0).exp() * 0.9;
                }
            }
        }
        out
    }

    #[test]
    fn one_frame_per_hop() {
        let mut a = Analyzer::new(AnalyzerConfig::new(SR));
        a.push(&vec![0.0; 4096]);
        assert_eq!(a.push(&vec![0.0; 800 * 10]).len(), 10);
    }

    #[test]
    fn sixteen_bands_cover_the_spectrum_without_overlap() {
        let a = Analyzer::new(AnalyzerConfig::new(SR));
        assert_eq!(a.edges.len(), 16);
        assert!(a.edges.windows(2).all(|w| w[0].1 <= w[1].1 && w[0].0 < w[0].1 && w[0].0 <= w[1].0));
    }
}
