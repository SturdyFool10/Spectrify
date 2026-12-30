//! How a change eases in: the shape of a fade and how long it takes.

use serde::{Deserialize, Serialize};

/// The shape of an ease: how a value goes from 0 to 1 over the time it is given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EaseCurve {
    /// Steady all the way.
    Linear,
    /// Slow to start, quick at the end.
    EaseIn,
    /// Quick to start, slow at the end.
    EaseOut,
    /// Slow at both ends (the usual smooth fade).
    #[default]
    EaseInOut,
    /// Slower at both ends than [`EaseInOut`](Self::EaseInOut), and a longer stretch in the middle.
    Smoother,
}

impl EaseCurve {
    pub const ALL: [EaseCurve; 5] = [EaseCurve::Linear, EaseCurve::EaseIn, EaseCurve::EaseOut, EaseCurve::EaseInOut, EaseCurve::Smoother];

    /// `t` (`0..=1`, how far through) as how far along the curve it is (`0..=1`).
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            EaseCurve::Linear => t,
            EaseCurve::EaseIn => t * t,
            EaseCurve::EaseOut => t * (2.0 - t),
            EaseCurve::EaseInOut => t * t * (3.0 - 2.0 * t),
            EaseCurve::Smoother => t * t * t * (t * (t * 6.0 - 15.0) + 10.0),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            EaseCurve::Linear => "linear",
            EaseCurve::EaseIn => "ease in",
            EaseCurve::EaseOut => "ease out",
            EaseCurve::EaseInOut => "ease in and out",
            EaseCurve::Smoother => "smoother",
        }
    }

    /// The one after this, round to the first again.
    pub fn next(self) -> EaseCurve {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// How a layer fades in when it is switched on and out when it is switched off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ease {
    /// Seconds from nothing to everything. `0` is at once.
    pub secs: f32,
    pub curve: EaseCurve,
}

impl Default for Ease {
    fn default() -> Self {
        Ease { secs: 0.0, curve: EaseCurve::default() }
    }
}

impl Ease {
    pub fn is_instant(&self) -> bool {
        self.secs <= 0.0
    }

    /// Moves `level` (`0..=1`, how far on it is, before the curve) towards `target` (0 or 1) by `dt` seconds.
    pub fn step(&self, level: f32, target: f32, dt: f32) -> f32 {
        if self.is_instant() {
            return target;
        }
        let by = dt.max(0.0) / self.secs;
        if target > level { (level + by).min(target) } else { (level - by).max(target) }
    }

    /// How much of the layer shows at `level`.
    pub fn shown(&self, level: f32) -> f32 {
        self.curve.apply(level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_runs_from_nothing_to_everything_without_going_backwards() {
        for c in EaseCurve::ALL {
            assert_eq!((c.apply(0.0), c.apply(1.0)), (0.0, 1.0), "{c:?}");
            let mut last = 0.0;
            for i in 0..=100 {
                let v = c.apply(i as f32 / 100.0);
                assert!(v >= last - 1e-6, "{c:?} went back at {i}");
                last = v;
            }
        }
        assert!(EaseCurve::EaseIn.apply(0.5) < 0.5 && EaseCurve::EaseOut.apply(0.5) > 0.5);
        assert!((EaseCurve::EaseInOut.apply(0.5) - 0.5).abs() < 1e-6);
        assert_eq!((0..EaseCurve::ALL.len()).fold(EaseCurve::Linear, |c, _| c.next()), EaseCurve::Linear, "next goes round");
    }

    #[test]
    fn an_ease_takes_the_time_it_is_given_and_a_zero_one_is_at_once() {
        let e = Ease { secs: 2.0, curve: EaseCurve::Linear };
        let mut level = 0.0;
        for _ in 0..100 {
            level = e.step(level, 1.0, 0.01);
        }
        assert!((level - 0.5).abs() < 1e-4, "half way after a second of two: {level}");
        for _ in 0..300 {
            level = e.step(level, 1.0, 0.01);
        }
        assert_eq!(level, 1.0);
        level = e.step(level, 0.0, 0.5);
        assert!((level - 0.75).abs() < 1e-4);
        assert_eq!(Ease::default().step(0.3, 1.0, 0.001), 1.0);
        assert_eq!(Ease::default().step(0.7, 0.0, 0.001), 0.0);
    }
}
