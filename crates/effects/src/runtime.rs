//! What a runtime (CPU interpreter, GPU compute, ...) takes and gives back, and the host-side audio smoothing that
//! feeds effects.

use crate::contract::*;
use crate::program::Compiled;
use canvas::SamplePlan;
use rgb::AudioFrame;

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("{0}")]
    Load(String),
    #[error("{0}")]
    Run(String),
}

/// Audio as effects see it: smoothed on the host so every runtime and every effect agrees.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioState {
    pub level: f32,
    pub peak: f32,
    pub beat: bool,
    /// 1.0 at a beat, decaying to 0.
    pub beat_env: f32,
    pub bass: f32,
    pub mids: f32,
    pub treble: f32,
    pub bands: [f32; BANDS],
    /// How many beats there have been.
    pub beat_count: u32,
    /// When the last [`BEAT_HISTORY`] beats happened, on the effects' clock (`time()`), newest first; [`NO_BEAT`] for a beat that has not happened.
    pub beat_times: [f32; BEAT_HISTORY],
    /// How strong each of them was, `0..=1` (0 for none).
    pub beat_powers: [f32; BEAT_HISTORY],
}

/// How many recent beats an effect can see: enough for a ripple to play out from each.
pub const BEAT_HISTORY: usize = 8;
/// How far the effects' clock (`time()`) runs before it starts again from zero, in seconds. A shader's clock is a `float`, and one that had run
/// for a day could tell moments 8 ms apart no better than that: motion that was smooth stutters, a little more each hour. An hour keeps it fine
/// to a quarter of a millisecond, and a whole number of seconds long, so what repeats in whole seconds does not jump at the turn.
pub const CLOCK_WRAP: f32 = 3600.0;

/// How long the picture takes to change from the clock before the turn to the clock after it, so the turn is not a jump.
pub const CLOCK_FADE_SECS: f32 = 5.0;

/// The effects' clock for a time since the engine started: counted exactly, then wrapped so the `float` an effect sees stays precise.
pub fn clock_of(elapsed: std::time::Duration) -> f32 {
    clock_at(elapsed).time
}

/// What the effects' clock says, and for a few seconds after each turn what it would still say had it not turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// `time()`.
    pub time: f32,
    /// Just after a turn: `(the time the clock before the turn would say, how much of the picture it still makes up, 1 falling to 0)`. The
    /// engine works the frame out for both and mixes them, so the turn fades.
    pub before: Option<(f32, f32)>,
}

impl Clock {
    pub fn plain(time: f32) -> Clock {
        Clock { time, before: None }
    }
}

pub fn clock_at(elapsed: std::time::Duration) -> Clock {
    let secs = elapsed.as_secs_f64();
    let time = (secs % CLOCK_WRAP as f64) as f32;
    // the first turn is at CLOCK_WRAP: before that there is no clock before it
    let before = (secs >= CLOCK_WRAP as f64 && time < CLOCK_FADE_SECS).then(|| (time + CLOCK_WRAP, 1.0 - crate::EaseCurve::EaseInOut.apply(time / CLOCK_FADE_SECS)));
    Clock { time, before }
}

/// The time of a beat that never happened: long before any effect's clock.
pub const NO_BEAT: f32 = -1.0e6;

impl AudioState {
    pub fn silent() -> Self {
        AudioState { level: 0.0, peak: 0.0, beat: false, beat_env: 0.0, bass: 0.0, mids: 0.0, treble: 0.0, bands: [0.0; BANDS], beat_count: 0, beat_times: [NO_BEAT; BEAT_HISTORY], beat_powers: [0.0; BEAT_HISTORY] }
    }
}

/// Turns raw [`AudioFrame`]s into [`AudioState`] with attack/release smoothing and a beat envelope.
#[derive(Clone, Debug)]
pub struct AudioTracker {
    state: AudioState,
    /// Seconds for the beat envelope to fall from 1 to 0.
    pub beat_decay: f32,
    /// Seconds for bands/levels to fall by ~63% (they rise instantly).
    pub release: f32,
    /// The effects' clock, for stamping beats.
    clock: f32,
}

impl Default for AudioTracker {
    fn default() -> Self {
        AudioTracker { state: AudioState::silent(), beat_decay: 0.45, release: 0.12, clock: 0.0 }
    }
}

impl AudioTracker {
    pub fn state(&self) -> &AudioState {
        &self.state
    }

    /// Advance by `dt` seconds, folding in `frame` if one arrived since the last call.
    pub fn update(&mut self, frame: Option<&AudioFrame>, dt: f32) -> &AudioState {
        self.clock += dt;
        self.step(frame, dt)
    }

    /// The effects' clock was set back by `by` seconds (see [`CLOCK_WRAP`]): beats keep their distance from now.
    pub fn rewind(&mut self, by: f32) {
        self.clock -= by;
        let s = &mut self.state;
        for t in s.beat_times.iter_mut().filter(|t| **t > NO_BEAT * 0.5) {
            *t -= by;
        }
    }

    /// [`update`](Self::update) at a known moment of the effects' clock (`time()`), which is what beats are stamped with.
    pub fn update_at(&mut self, frame: Option<&AudioFrame>, dt: f32, time: f32) -> &AudioState {
        self.clock = time;
        self.step(frame, dt)
    }

    fn step(&mut self, frame: Option<&AudioFrame>, dt: f32) -> &AudioState {
        let fall = (-dt / self.release.max(1e-3)).exp();
        let s = &mut self.state;
        let follow = |cur: f32, target: f32| if target > cur { target } else { target + (cur - target) * fall };
        s.beat = false;
        match frame {
            Some(f) => {
                s.level = follow(s.level, f.level);
                s.peak = follow(s.peak, f.peak);
                s.bass = follow(s.bass, f.bass());
                s.mids = follow(s.mids, f.mids());
                s.treble = follow(s.treble, f.treble());
                let b = f.bands_resampled(BANDS);
                for (cur, t) in s.bands.iter_mut().zip(b) {
                    *cur = follow(*cur, t);
                }
                if f.beat {
                    s.beat = true;
                    s.beat_env = 1.0;
                    s.beat_count = s.beat_count.wrapping_add(1);
                    s.beat_times.rotate_right(1);
                    s.beat_powers.rotate_right(1);
                    s.beat_times[0] = self.clock;
                    s.beat_powers[0] = f.beat_strength.clamp(0.3, 1.0);
                }
            }
            None => {
                for v in [&mut s.level, &mut s.peak, &mut s.bass, &mut s.mids, &mut s.treble].into_iter().chain(s.bands.iter_mut()) {
                    *v = follow(*v, 0.0);
                }
            }
        }
        if !s.beat {
            s.beat_env = (s.beat_env - dt / self.beat_decay.max(1e-3)).max(0.0);
        }
        &self.state
    }
}

/// Per-frame values shared by every sample.
#[derive(Clone, Debug)]
pub struct FrameInputs {
    pub time: f32,
    pub dt: f32,
    pub frame: u32,
    pub audio: AudioState,
    /// What a shadertoy has beside the clock: the date and a pointer (see [`Extras`]).
    pub extras: Extras,
}

/// The local date and time as `[year, month, day, seconds since midnight]`, for effects that tell the time.
pub fn local_date_now() -> [f32; 4] {
    #[cfg(unix)]
    {
        // SAFETY: `localtime_r` writes into the `tm` we give it and reads the `time_t` we give it.
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&t, &mut tm).is_null() {
                return [(tm.tm_year + 1900) as f32, (tm.tm_mon + 1) as f32, tm.tm_mday as f32, (tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec) as f32];
            }
        }
    }
    utc_date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64))
}

/// `[year, month, day, seconds of the day]` of a Unix time in UTC.
pub fn utc_date(unix: i64) -> [f32; 4] {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as i64;
    [year as f32, month as f32, day as f32, secs as f32]
}

/// Per-frame values beyond time and sound.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Extras {
    /// Year, month (1-12), day of month (1-31), seconds since local midnight.
    pub date: [f32; 4],
    /// Where the pointer is in canvas units, if it is over the canvas.
    pub pointer: Option<[f32; 2]>,
    pub pointer_down: bool,
}

impl FrameInputs {
    /// The `gGlobals` buffer: frame values, then the effect's parameter block.
    pub fn globals(&self, plan: &SamplePlan, params: &[f32]) -> Vec<f32> {
        let mut g = vec![0.0; GLOBALS_LEN];
        g[G_TIME] = self.time;
        g[G_DT] = self.dt;
        g[G_COUNT] = plan.len() as f32;
        g[G_FRAME] = self.frame as f32;
        let (min, size) = (plan.view.min, plan.view.size());
        g[G_VIEW..G_VIEW + 4].copy_from_slice(&[min[0], min[1], size[0], size[1]]);
        let a = &self.audio;
        g[G_LEVEL] = a.level;
        g[G_PEAK] = a.peak;
        g[G_BEAT] = a.beat as u8 as f32;
        g[G_BEAT_ENV] = a.beat_env;
        g[G_BASS] = a.bass;
        g[G_MIDS] = a.mids;
        g[G_TREBLE] = a.treble;
        g[G_BANDS..G_BANDS + BANDS].copy_from_slice(&a.bands);
        g[G_BEAT_COUNT] = a.beat_count as f32;
        g[G_BEAT_TIMES..G_BEAT_TIMES + BEAT_HISTORY].copy_from_slice(&a.beat_times);
        g[G_BEAT_POWERS..G_BEAT_POWERS + BEAT_HISTORY].copy_from_slice(&a.beat_powers);
        g[G_DATE..G_DATE + 4].copy_from_slice(&self.extras.date);
        let e = &self.extras;
        g[G_POINTER..G_POINTER + 4].copy_from_slice(&[e.pointer.map_or(0.0, |p| p[0]), e.pointer.map_or(0.0, |p| p[1]), e.pointer_down as u8 as f32, e.pointer.is_some() as u8 as f32]);
        let n = params.len().min(MAX_PARAM_FLOATS);
        g[G_PARAMS..G_PARAMS + n].copy_from_slice(&params[..n]);
        g
    }
}

/// The two sample buffers for a plan (positions/uv, then zone-local/index/count).
pub fn sample_buffers(plan: &SamplePlan) -> (Vec<f32>, Vec<f32>) {
    let mut a = Vec::with_capacity(plan.len() * 4);
    let mut b = Vec::with_capacity(plan.len() * 4);
    for i in 0..plan.len() {
        a.extend([plan.positions[i][0], plan.positions[i][1], plan.uv[i][0], plan.uv[i][1]]);
        b.extend([plan.local[i][0], plan.local[i][1], plan.info[i].index as f32, plan.info[i].count as f32]);
    }
    (a, b)
}

/// Makes `state` exactly `4 * samples` floats, zero-filled if it had to change size.
pub fn fit_state(state: &mut Vec<f32>, samples: usize) {
    if state.len() != samples * 4 {
        state.clear();
        state.resize(samples * 4, 0.0);
    }
}

pub trait Runtime: Send {
    fn name(&self) -> &'static str;

    /// Prepare a compiled program; returns a handle for [`evaluate`](Self::evaluate).
    fn load(&mut self, program: &Compiled) -> Result<usize, RuntimeError>;

    /// Evaluate at every sample of `plan` with the program's packed `params`, writing `plan.len()` RGBA values.
    ///
    /// `state` is the effect's per-LED memory (`4 * plan.len()` floats, the caller keeps it between frames and zeroes it
    /// when the plan changes). It is read before and written after the run; stateless effects may ignore it, but it must
    /// still be passed. If it has the wrong length the runtime resizes it with zeros.
    fn evaluate(&mut self, handle: usize, plan: &SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError>;
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_effects_clock_stays_fine_after_a_day_and_beats_survive_the_turn() {
        use std::time::Duration;
        // a day and a bit in: one frame later is still one frame later, to within a few percent
        let day = Duration::from_secs(30 * 3600 + 17);
        let (a, b) = (clock_of(day), clock_of(day + Duration::from_micros(16_667)));
        assert!(a < CLOCK_WRAP && b < CLOCK_WRAP, "{a} {b}");
        assert!(((b - a) - 0.016_667).abs() < 0.000_5, "a frame was {} s", b - a);
        // what an f32 of the raw seconds could do: it moves in steps of half a frame or more (about 8 ms)
        let raw = day.as_secs_f32();
        assert!(f32::from_bits(raw.to_bits() + 1) - raw > 0.005, "the raw clock was fine here");
        // the turn: the clock goes back to near zero, and a beat that was 0.5 s ago still is
        let mut t = AudioTracker::default();
        let beat = AudioFrame { beat: true, beat_strength: 1.0, ..AudioFrame::silence(16) };
        t.update_at(Some(&beat), 0.016, CLOCK_WRAP - 0.5);
        t.rewind(CLOCK_WRAP);
        let after = t.update_at(None, 0.016, 0.0).clone();
        assert!((0.0 - after.beat_times[0] - 0.5).abs() < 1e-3, "{:?}", after.beat_times[0]);
        assert_eq!(after.beat_times[1], NO_BEAT, "a beat that never happened stays that way");
    }

    use super::*;

    fn loud() -> AudioFrame {
        let mut a = AudioFrame::silence(16);
        a.bands = vec![0.8; 16];
        a.level = 0.7;
        a.peak = 0.9;
        a.beat = true;
        a
    }

    #[test]
    fn utc_dates_come_out_right() {
        assert_eq!(utc_date(0), [1970.0, 1.0, 1.0, 0.0]);
        assert_eq!(utc_date(951_782_400 + 3_661), [2000.0, 2.0, 29.0, 3_661.0]);
        assert_eq!(utc_date(1_798_675_200), [2026.0, 12.0, 31.0, 0.0]);
    }

    #[test]
    fn rises_instantly_falls_smoothly_and_beats_decay() {
        let mut t = AudioTracker::default();
        let s = t.update(Some(&loud()), 0.016).clone();
        assert!(s.beat && s.beat_env == 1.0 && s.level == 0.7 && s.bands[3] == 0.8);
        let mut quiet = loud();
        quiet.beat = false;
        quiet.level = 0.0;
        quiet.bands = vec![0.0; 16];
        let s = t.update(Some(&quiet), 0.05).clone();
        assert!(!s.beat && s.level > 0.3 && s.level < 0.7, "{}", s.level);
        assert!(s.beat_env < 1.0 && s.beat_env > 0.8);
        for _ in 0..40 {
            t.update(None, 0.05);
        }
        assert!(t.state().level < 0.01 && t.state().beat_env == 0.0);
    }

    #[test]
    fn globals_hold_frame_audio_and_params_at_the_contract_offsets() {
        let mut plan = canvas::Canvas::new();
        plan.place(canvas::Object::new("o", "f").zone(canvas::Zone::new("z", 0, 0, canvas::ZoneLayout::Line { count: 5, length: 4.0 })));
        let plan = plan.plan();
        let mut tr = AudioTracker::default();
        let audio = tr.update(Some(&loud()), 0.0).clone();
        let g = FrameInputs { time: 1.5, dt: 0.02, frame: 7, audio , extras: Default::default() }.globals(&plan, &[0.25, 0.5]);
        assert_eq!((g[G_TIME], g[G_DT], g[G_COUNT], g[G_FRAME]), (1.5, 0.02, 5.0, 7.0));
        assert_eq!((g[G_LEVEL], g[G_BEAT], g[G_BEAT_ENV], g[G_BANDS + 15]), (0.7, 1.0, 1.0, 0.8));
        assert_eq!((g[G_PARAMS], g[G_PARAMS + 1], g.len()), (0.25, 0.5, GLOBALS_LEN));
        let (a, b) = sample_buffers(&plan);
        assert_eq!((a.len(), b.len()), (20, 20));
        assert_eq!((b[4 * 2 + 2], b[4 * 2 + 3]), (2.0, 5.0));
    }
}
