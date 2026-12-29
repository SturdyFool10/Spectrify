//! Finding the beat: where in the music the listener would tap their foot.
//!
//! Three steps, each of which a plain "the bass jumped" detector gets wrong.
//!
//! 1. **Onsets.** How much new sound arrived this frame, measured as *spectral flux*: the rise of every band's loudness (in a log scale, which
//!    is how loudness is heard, so a quiet song and a loud one look alike) over the loudest of that band and its neighbours a frame ago (which
//!    ignores vibrato, where a note's energy just slides to the next bin). Every band counts, so a snare or a clap is as much an onset as a kick.
//! 2. **Peaks.** An onset is a local peak of that signal standing out from the last second of it by a number of standard deviations, so a busy
//!    passage raises its own bar and a sparse one lowers it. Nothing here depends on how loud the input is.
//! 3. **Tempo.** The autocorrelation of the onset signal over the last few seconds says how far apart onsets tend to be; the strongest spacing
//!    within a musical range is the beat period. Once there is one the beats follow a grid at that spacing, nudged by each onset that lands near
//!    it: an onset between the beats (a snare on the off-beat, a hi-hat) is then not a beat, and one that lands on the grid is. Where the music
//!    has no steady tempo every onset is a beat.

use std::collections::VecDeque;

/// How much of the past is kept to find the tempo, in seconds.
const HISTORY_SECS: f32 = 6.0;
/// The shorter stretch of it that is also tried, so a tempo that has just changed is heard before the old one has left the long one.
const RECENT_SECS: f32 = 2.4;
/// The tempos looked for, in beats per minute.
const MIN_BPM: f32 = 60.0;
const MAX_BPM: f32 = 180.0;
/// The shortest time between two beats, in seconds: a double beat is one beat.
const REFRACTORY: f32 = 0.12;
/// An onset signal weaker than this (log units) is not an onset, however quiet the rest is.
const FLUX_FLOOR: f32 = 0.12;
/// How often the tempo is worked out again, in seconds.
const RETEMPO_SECS: f32 = 0.25;
/// Hits off the grid that are strong enough to be beats; this many more than the beats on it in a row and the grid is dropped.
const MAX_VIOLATIONS: i32 = 3;

pub struct BeatTracker {
    rate: f32,
    sensitivity: f32,
    tracking: bool,
    previous: Vec<f32>,
    odf: VecDeque<f32>,
    /// The same for the lowest bands alone: the kick drum, which has the pulse in most music and is the same strength every time.
    odf_low: VecDeque<f32>,
    loudest_low: f32,
    /// Index of the newest value of `odf` among all frames ever.
    t: u64,
    last_beat: Option<u64>,
    /// Frames from one beat to the next.
    period: Option<f32>,
    confidence: f32,
    /// Where the next beat of the grid should land, in frames.
    next_beat: f32,
    since_tempo: u32,
    /// A tempo that disagrees with the current one, and for how many estimates in a row.
    challenger: Option<(f32, u32)>,
    loudest: f32,
    /// Strong hits off the grid, less the beats on it: how far the grid has stopped fitting the music.
    violations: i32,
    /// The frames of the last few strong onsets, to spot a new steady pulse the moment it starts.
    onsets: VecDeque<u64>,
    /// The grid has been dropped: work out the tempo again now, from the recent past alone.
    hurry: bool,
    /// The beats are held to the grid: needs a clearer tempo to start than to go on.
    engaged: bool,
    /// Estimates in a row that put the beats half a beat (or so) away from where the grid has them.
    phase_challenge: u32,
}

/// One beat that was found: how strong it is, `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    pub strength: f32,
}

impl BeatTracker {
    /// `rate` is how many times a second [`push`](Self::push) is called. `sensitivity` is how many standard deviations above the recent average
    /// an onset must stand (lower finds more beats).
    pub fn new(rate: f32, sensitivity: f32, tracking: bool) -> Self {
        BeatTracker {
            rate,
            sensitivity,
            tracking,
            previous: Vec::new(),
            odf: VecDeque::new(),
            odf_low: VecDeque::new(),
            loudest_low: 0.0,
            t: 0,
            last_beat: None,
            period: None,
            confidence: 0.0,
            next_beat: 0.0,
            since_tempo: 0,
            challenger: None,
            loudest: 0.0,
            violations: 0,
            onsets: VecDeque::new(),
            hurry: false,
            engaged: false,
            phase_challenge: 0,
        }
    }

    /// The tempo it is following, in beats per minute, and how sure it is (`0..=1`). Below about a third it is not following it at all and every
    /// onset is a beat.
    pub fn tempo(&self) -> Option<(f32, f32)> {
        self.period.map(|p| (60.0 * self.rate / p, self.confidence))
    }

    /// One frame: the magnitude of each of a set of log-spaced bands (a full-scale sine reads 1), and whether there is sound to speak of.
    pub fn push(&mut self, bands: &[f32], audible: bool) -> Option<Beat> {
        let log: Vec<f32> = bands.iter().map(|m| (1.0 + 1000.0 * m).ln()).collect();
        let (flux, low) = if !audible || self.previous.len() != log.len() {
            (0.0, 0.0)
        } else {
            let n = log.len();
            let (mut sum, mut weight, mut low_sum, mut low_weight) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for k in 0..n {
                let (lo, hi) = (k.saturating_sub(1), (k + 1).min(n - 1));
                let before = self.previous[lo..=hi].iter().copied().fold(0.0f32, f32::max);
                let rise = (log[k] - before).max(0.0);
                // the lows carry the pulse of most music: count them a little more
                let w = if k < n / 4 { 1.5 } else { 1.0 };
                sum += w * rise;
                weight += w;
                if k < n / 4 {
                    low_sum += rise;
                    low_weight += 1.0;
                }
            }
            (sum / weight, low_sum / low_weight.max(1.0))
        };
        self.previous = log;
        self.odf.push_back(flux);
        self.odf_low.push_back(low);
        self.t += 1;
        let keep = (HISTORY_SECS * self.rate) as usize;
        while self.odf.len() > keep {
            self.odf.pop_front();
            self.odf_low.pop_front();
        }
        self.since_tempo += 1;
        if self.hurry || self.since_tempo as f32 >= self.rate * RETEMPO_SECS {
            self.since_tempo = 0;
            self.estimate_tempo();
        }
        // a hit in the whole spectrum or in the kick drum's alone; whichever is the clearer
        let mut all = Self::peak(&self.odf, &mut self.loudest, self.sensitivity);
        // A hit with nothing in the kick drum's range is a hat or a clap, not the beat's weight: it counts for less
        if let Some((strength, strong)) = all {
            let n = self.odf_low.len();
            let near = self.odf_low.iter().skip(n.saturating_sub(6)).copied().fold(0.0f32, f32::max);
            let support = if self.loudest_low > 0.0 { (near / (0.5 * self.loudest_low)).min(1.0) } else { 0.0 };
            all = Some((strength * (0.6 + 0.4 * support), strong));
        }
        let kick = Self::peak(&self.odf_low, &mut self.loudest_low, self.sensitivity);
        let (strength, strong) = match (all, kick) {
            (Some(a), Some(k)) => if (k.1, k.0) > (a.1, a.0) { k } else { a },
            (Some(x), None) | (None, Some(x)) => x,
            (None, None) => return None,
        };
        let at = self.t - 1;
        self.decide(at, strength, strong)
    }

    /// The previous frame's value, if it was a peak that stands out (the newest frame is only there to show that it stopped rising).
    fn peak(odf: &VecDeque<f32>, loudest: &mut f32, sensitivity: f32) -> Option<(f32, bool)> {
        let n = odf.len();
        if n < 3 {
            return None;
        }
        let (before, c, after) = (odf[n - 3], odf[n - 2], odf[n - 1]);
        if !(c > before && c >= after && c > FLUX_FLOOR) {
            return None;
        }
        let window = 60.min(n - 2).max(1);
        let recent: Vec<f32> = odf.iter().skip(n - 2 - window).take(window).copied().collect();
        let mean = recent.iter().sum::<f32>() / recent.len() as f32;
        let std = (recent.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / recent.len() as f32).sqrt();
        // a peak that stands out is an onset; one that only rises above the average a little may still be the beat the tempo expects
        let strong = c > mean + sensitivity * std + FLUX_FLOOR * 0.5;
        if !strong && c <= mean + 0.4 * std + FLUX_FLOOR * 0.5 {
            return None;
        }
        // How big this hit is next to the big ones lately. The reference follows the loud peaks up quickly and down slowly, one step per hit
        // (not per frame, so a silence does not shrink it), and a sudden giant (the drop after a breakdown) moves it only a little.
        if *loudest <= 0.0 {
            *loudest = c;
        } else if c > *loudest {
            *loudest += 0.15 * (c.min(1.6 * *loudest) - *loudest);
        } else {
            *loudest += 0.03 * (c - *loudest);
        }
        Some(((c / (*loudest).max(1e-6)).clamp(0.25, 1.0), strong))
    }

    fn following(&self) -> bool {
        self.tracking && self.period.is_some() && self.engaged
    }

    /// Starting to hold beats to a tempo needs a clear one; keeping to it needs less, so a passing smudge does not drop it.
    fn settle(&mut self) {
        if self.confidence >= 0.5 {
            self.engaged = true;
        } else if self.confidence < 0.3 {
            self.engaged = false;
        }
    }

    fn decide(&mut self, at: u64, strength: f32, strong: bool) -> Option<Beat> {
        // the pulse is what the loudest hits do: quiet hats between them would hide it
        if strong && strength >= 0.6 {
            self.onsets.push_back(at);
            while self.onsets.len() > 5 {
                self.onsets.pop_front();
            }
            self.lock_on_a_pulse();
        }
        let refractory = (REFRACTORY * self.rate) as u64;
        if self.last_beat.is_some_and(|b| at.saturating_sub(b) < refractory) {
            return None;
        }
        if !self.following() {
            // with no tempo to go by, a beat is a hit that is among the loudest lately: the accents of a hat are not
            if !strong || strength < 0.5 {
                return None;
            }
            self.last_beat = Some(at);
            if let Some(p) = self.period {
                self.next_beat = at as f32 + p;
            }
            return Some(Beat { strength });
        }
        let p = self.period?;
        // keep the grid in front of us
        while self.next_beat < at as f32 - 0.5 * p {
            self.next_beat += p;
        }
        let err = at as f32 - self.next_beat;
        // a loud hit gets some room to be early or late; a quiet one has to be right on it
        let room = if strength >= 0.7 { 0.2 } else { 0.1 };
        if err.abs() <= room * p && strength >= 0.55 {
            // on the grid: a beat, and the grid leans toward it
            self.next_beat += 0.5 * err + p;
            self.last_beat = Some(at);
            self.violations = (self.violations - 1).max(0);
            Some(Beat { strength })
        } else if strong {
            // a strong hit that is not where the beat should be: a snare, or the music has moved
            self.violations += 1;
            let silent_for_long = self.last_beat.is_none_or(|b| (at - b) as f32 > 1.4 * p);
            if strength >= 0.7 && !silent_for_long {
                // loud enough to be a kick: never swallowed by a grid that may be out of date (a quieter snare or hat between beats is)
                if self.violations >= MAX_VIOLATIONS {
                    self.engaged = false;
                    self.confidence = 0.0;
                    self.challenger = None;
                    self.violations = 0;
                    self.hurry = true;
                }
                self.last_beat = Some(at);
                Some(Beat { strength })
            } else if self.violations >= MAX_VIOLATIONS {
                // the grid no longer fits: let go of it (every onset is a beat again) and listen for the new tempo now
                self.confidence = 0.0;
                self.engaged = false;
                self.challenger = None;
                self.violations = 0;
                self.hurry = true;
                self.last_beat = Some(at);
                Some(Beat { strength })
            } else if silent_for_long {
                // the grid has gone quiet for too long: take this one and start the grid from it
                self.next_beat = at as f32 + p;
                self.last_beat = Some(at);
                Some(Beat { strength })
            } else {
                None
            }
        } else {
            None
        }
    }

    /// Three equal gaps between four strong hits in a row is a new pulse: follow it at once, without waiting to measure it.
    fn lock_on_a_pulse(&mut self) {
        if !self.tracking || self.onsets.len() < 4 {
            return;
        }
        let last: Vec<u64> = self.onsets.iter().rev().take(4).rev().copied().collect();
        let gaps: Vec<f32> = last.windows(2).map(|w| (w[1] - w[0]) as f32).collect();
        let mean = gaps.iter().sum::<f32>() / gaps.len() as f32;
        let (lmin, lmax) = (self.rate * 60.0 / MAX_BPM, self.rate * 60.0 / MIN_BPM);
        if mean >= lmin && mean <= lmax && gaps.iter().all(|g| (g - mean).abs() <= 0.08 * mean) {
            // while a grid is being followed it is only replaced by a different pulse, and only once the grid has stopped fitting
            if self.following() && (self.violations == 0 || self.period.is_some_and(|p| (mean - p).abs() <= 0.08 * p)) {
                return;
            }
            self.period = Some(mean);
            self.confidence = 0.5;
            self.engaged = true;
            self.next_beat = *last.last().unwrap() as f32 + mean;
            self.challenger = None;
            self.violations = 0;
        }
    }

    /// The best tempo in the last `len` frames, how clear it is (`0..=1`), and a frame (counted from the first ever) where one of its beats falls.
    fn tempo_in(&self, len: usize) -> Option<(f32, f32, f32)> {
        let total = self.odf.len();
        let n = len.min(total);
        let (lmin, lmax) = ((self.rate * 60.0 / MAX_BPM) as usize, (self.rate * 60.0 / MIN_BPM) as usize);
        if n < 3 * lmax / 2 || n < (2.0 * self.rate) as usize {
            return None;
        }
        // the onset signal with its average taken away: only the rises that stand out are left
        let tail: Vec<f32> = self.odf.iter().skip(total - n).copied().collect();
        let mean = tail.iter().sum::<f32>() / n as f32;
        let x: Vec<f32> = tail.iter().map(|v| (v - mean).max(0.0)).collect();
        if x.iter().map(|v| v * v).sum::<f32>() < 1e-6 {
            return None;
        }
        // a little smoothing, so an onset that lands a frame early or late still lines up with the others
        let sm: Vec<f32> = (0..n).map(|i| 0.25 * x[i.saturating_sub(1)] + 0.5 * x[i] + 0.25 * x[(i + 1).min(n - 1)]).collect();
        let top_lag = (4 * lmax + 2).min(n - 1);
        let ac: Vec<f32> = (0..=top_lag).map(|l| sm[l..].iter().zip(&sm).map(|(a, b)| a * b).sum::<f32>() / (n - l) as f32).collect();
        if ac[0] <= 1e-9 {
            return None;
        }
        // the autocorrelation at a spacing that is not a whole number of frames (96 beats a minute is 37.5)
        let at_lag = |m: f32| -> f32 {
            let i = m.floor() as usize;
            let f = m - i as f32;
            ac[i] * (1.0 - f) + ac.get(i + 1).copied().unwrap_or(ac[i]) * f
        };
        // a true beat repeats at every multiple of its spacing (twice, three, four times as far); a spacing that only some hits happen to
        // share does not. Short stretches of the past only reach so far, so what is counted is the average of what can be.
        let comb = |l: f32| -> Option<f32> {
            let terms: Vec<f32> = (1..=4).map(|k| k as f32 * l).filter(|m| *m < top_lag as f32).map(at_lag).collect();
            (terms.len() >= 2).then(|| terms.iter().sum::<f32>() / terms.len() as f32)
        };
        let steps = 4;
        let scores: Vec<f32> = (lmin * steps..=lmax * steps)
            .map(|q| {
                let l = q as f32 / steps as f32;
                let bpm = 60.0 * self.rate / l;
                // listeners tap near the middle of the range, not at the hi-hat's pace
                let prefer = (-0.5 * ((bpm / 112.0).ln() / 0.5).powi(2)).exp();
                comb(l).unwrap_or(0.0) * prefer
            })
            .collect();
        let (best, top) = scores.iter().copied().enumerate().fold((0, f32::MIN), |m, (i, s)| if s > m.1 { (i, s) } else { m });
        if top <= 0.0 {
            return None;
        }
        // sharpen the peak between lags
        let l = (lmin * steps + best) as f32 / steps as f32;
        let at = |i: usize| scores.get(i).copied().unwrap_or(0.0);
        let (a, b, c) = (if best > 0 { at(best - 1) } else { top }, top, at(best + 1));
        let shift = if (a - 2.0 * b + c).abs() > 1e-9 { 0.5 * (a - c) / (a - 2.0 * b + c) } else { 0.0 };
        let period = l + shift.clamp(-0.5, 0.5) / steps as f32;
        // how much of the onset signal repeats at that spacing: near 1 for a metronome, about 0.1 for onsets with no pattern
        let repeats = comb(period)? / ac[0];
        let repeated = ((repeats - 0.12) / 0.35).clamp(0.0, 1.0);
        // and how many of the real hits sit on one grid of that spacing: sparse random hits can repeat by chance, but they do not line up
        let xmax = x.iter().copied().fold(0.0f32, f32::max);
        let hits: Vec<f32> = (1..n - 1).filter(|&i| x[i] > x[i - 1] && x[i] >= x[i + 1] && x[i] >= 0.2 * xmax).map(|i| i as f32).collect();
        let weight = |h: f32| x[h as usize].powi(2);
        if hits.len() < 5 {
            return Some((period, repeated.min(0.3), self.t as f32 - n as f32 + hits.last().copied().unwrap_or(0.0)));
        }
        // louder hits count for more: a beat is where the strong ones fall, and a quiet hat between them should not argue with it
        let aligned = |reference: f32| {
            hits.iter()
                .filter(|h| {
                    let off = (**h - reference).rem_euclid(period);
                    off.min(period - off) <= 0.07 * period
                })
                .map(|h| weight(*h))
                .sum::<f32>()
        };
        let total: f32 = hits.iter().map(|h| weight(*h)).sum();
        let (reference, best) = hits.iter().map(|h| (*h, aligned(*h))).fold((hits[0], 0.0f32), |m, x| if x.1 > m.1 { x } else { m });
        let coverage = best / total.max(1e-9);
        Some((period, repeated.min(((coverage - 0.38) / 0.2).clamp(0.0, 1.0)), self.t as f32 - n as f32 + reference))
    }

    /// The first moment at or after `from` that is a whole number of beats from `reference`.
    fn on_grid_after(&self, reference: f32, period: f32, from: f32) -> f32 {
        let behind = (from - reference).rem_euclid(period);
        if behind < 1e-3 { from } else { from + period - behind }
    }

    /// The strongest hits of the recent past say where the beats fall. If the grid has them half a beat away (it locked on to a loud hat, or the
    /// music turned around), move it, once that has been seen twice in a row.
    fn follow_phase(&mut self, reference: f32, confidence: f32) {
        let Some(p) = self.period else { return };
        if !self.following() || confidence < 0.5 {
            self.phase_challenge = 0;
            return;
        }
        let err = (reference - self.next_beat).rem_euclid(p);
        let err = if err > p / 2.0 { err - p } else { err };
        if err.abs() <= 0.2 * p {
            self.phase_challenge = 0;
            return;
        }
        self.phase_challenge += 1;
        if self.phase_challenge >= 2 {
            self.next_beat = self.on_grid_after(reference, p, self.t as f32 - 0.5 * p);
            self.phase_challenge = 0;
            self.violations = 0;
        }
    }

    fn estimate_tempo(&mut self) {
        let hurried = std::mem::take(&mut self.hurry);
        let long = if hurried { None } else { self.tempo_in((HISTORY_SECS * self.rate) as usize) };
        let recent = self.tempo_in((RECENT_SECS * self.rate) as usize);
        // what is true of the last couple of seconds wins when it is at least as clear: a tempo that has just changed shows there first
        let Some((period, confidence, phase)) = [recent, long].into_iter().flatten().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            self.confidence *= 0.8;
            self.settle();
            return;
        };
        match self.period {
            None => {
                self.period = Some(period);
                self.confidence = confidence;
                self.next_beat = self.on_grid_after(phase, period, self.t as f32);
            }
            Some(cur) if (period - cur).abs() <= 0.06 * cur => {
                // the same tempo: follow its small drift
                self.period = Some(cur + 0.3 * (period - cur));
                self.confidence += 0.5 * (confidence - self.confidence);
                self.challenger = None;
                self.follow_phase(phase, confidence);
            }
            Some(_) => {
                // a different tempo: heard twice in a row it is the new one (at once, if the grid was just dropped and this is clear). Twice or half
                // the tempo is the same music counted another way, and a grid that is working is not moved to it on a whim: it takes six in a row.
                let cur = self.period.unwrap_or(period);
                let same_music_counted_otherwise = [2.0f32, 0.5].iter().any(|r| (period / cur - r).abs() <= 0.06 * r);
                let needed = if same_music_counted_otherwise && self.following() && !hurried { 6 } else { 2 };
                let streak = match self.challenger {
                    Some((p, k)) if (period - p).abs() <= 0.06 * p => k + 1,
                    _ => 1,
                };
                let again = streak >= needed;
                if again || (hurried && confidence >= 0.5) || !self.following() {
                    if again || confidence >= 0.5 || hurried {
                        self.period = Some(period);
                        self.confidence = confidence;
                        self.challenger = None;
                        self.violations = 0;
                        // the new grid starts where the strongest hits of the recent past fall
                        self.next_beat = self.on_grid_after(phase, period, self.t as f32);
                        self.phase_challenge = 0;
                    }
                } else {
                    self.challenger = Some((period, streak));
                    if !same_music_counted_otherwise {
                        self.confidence *= 0.95;
                    }
                }
            }
        }
        self.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spectrum with sound in every band, as a flat floor.
    fn floor() -> Vec<f32> {
        vec![0.002; 24]
    }

    fn hit(strength: f32) -> Vec<f32> {
        vec![0.002 + 0.3 * strength; 24]
    }

    #[test]
    fn a_steady_pulse_gives_its_tempo_and_a_beat_on_every_pulse() {
        let mut t = BeatTracker::new(60.0, 1.5, true);
        let mut beats = Vec::new();
        for frame in 0..60 * 12 {
            // 120 beats a minute: every 30 frames
            let spectrum = if frame % 30 == 0 && frame > 0 { hit(1.0) } else { floor() };
            if t.push(&spectrum, true).is_some() {
                beats.push(frame);
            }
        }
        let (bpm, confidence) = t.tempo().expect("a tempo");
        assert!((bpm - 120.0).abs() < 3.0, "{bpm} bpm");
        assert!(confidence > 0.4, "{confidence}");
        // every pulse after the first few seconds is a beat, each about one frame late (the peak is confirmed by the next frame)
        let late: Vec<u64> = (8..12).map(|s| 60 * s).collect();
        for p in late {
            assert!(beats.iter().any(|b| (*b as i64 - p as i64).abs() <= 2), "no beat near {p}: {beats:?}");
        }
        assert!(beats.len() <= 12 * 2 + 1, "{} beats for 24 pulses", beats.len());
    }

    #[test]
    fn once_the_tempo_is_known_a_weaker_hit_between_the_beats_is_not_a_beat() {
        let mut t = BeatTracker::new(60.0, 1.5, true);
        let mut between = 0;
        let mut on = 0;
        for frame in 0..60 * 14 {
            let spectrum = if frame % 30 == 0 && frame > 0 { hit(1.0) } else if frame % 30 == 15 { hit(0.1) } else { floor() };
            if t.push(&spectrum, true).is_some() && frame > 60 * 8 {
                if (frame % 30) <= 3 || (frame % 30) >= 28 {
                    on += 1;
                } else {
                    between += 1;
                }
            }
        }
        assert!(on >= 8, "{on} beats on the grid");
        assert!(between <= 1, "{between} beats between them");
    }

    #[test]
    fn without_a_steady_tempo_every_onset_is_a_beat() {
        let mut t = BeatTracker::new(60.0, 1.5, true);
        let gaps = [23, 41, 17, 55, 29, 38, 21, 47, 33, 26, 52, 19];
        let (mut frame, mut hits, mut found) = (0usize, 0, 0);
        let mut next = 30;
        let mut gi = 0;
        while frame < 60 * 30 {
            let spectrum = if frame == next {
                hits += 1;
                next += gaps[gi % gaps.len()];
                gi += 1;
                hit(1.0)
            } else {
                floor()
            };
            if t.push(&spectrum, true).is_some() {
                found += 1;
            }
            frame += 1;
        }
        assert!(found as f32 >= hits as f32 * 0.7, "{found} beats for {hits} hits");
    }

    #[test]
    fn silence_and_steady_sound_give_no_beats() {
        let mut t = BeatTracker::new(60.0, 1.5, true);
        assert!((0..600).all(|_| t.push(&floor(), true).is_none()));
        assert!((0..600).all(|_| t.push(&floor(), false).is_none()));
        // a swell is not an onset
        assert!((0..300).all(|i| t.push(&vec![0.002 + 0.0005 * i as f32 / 10.0; 24], true).is_none()));
    }

    #[test]
    fn the_tempo_can_change() {
        let mut t = BeatTracker::new(60.0, 1.5, true);
        let mut run = |t: &mut BeatTracker, period: usize, frames: usize| {
            for f in 1..=frames {
                t.push(&if f % period == 0 { hit(1.0) } else { floor() }, true);
            }
        };
        run(&mut t, 30, 60 * 10);
        assert!((t.tempo().unwrap().0 - 120.0).abs() < 4.0);
        run(&mut t, 40, 60 * 14);
        assert!((t.tempo().unwrap().0 - 90.0).abs() < 4.0, "{:?}", t.tempo());
    }

    #[test]
    fn loudness_does_not_matter() {
        for gain in [0.05, 1.0] {
            let mut t = BeatTracker::new(60.0, 1.5, true);
            let mut n = 0;
            for frame in 0..60 * 10 {
                let s: Vec<f32> = if frame % 30 == 0 && frame > 0 { hit(1.0) } else { floor() }.iter().map(|v| v * gain).collect();
                n += t.push(&s, true).is_some() as u32;
            }
            // (a quieter hit is also the same hit seen through the log scale, within what the floor allows)
            assert!(n >= 12, "gain {gain}: {n} beats");
        }
    }
}
