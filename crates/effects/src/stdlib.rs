//! The effects that ship with Spectrify, written in Slang (`slang/std/*.slang`). They are ordinary programs:
//! copy one as the starting point for your own.

use crate::program::Program;

macro_rules! std_effects {
    ($($id:literal => $file:literal),* $(,)?) => {
        const SOURCES: &[(&str, &str)] = &[$(($id, include_str!(concat!("../slang/std/", $file)))),*];
    };
}

std_effects! {
    "solid" => "solid.slang",
    "color_cycle" => "color_cycle.slang",
    "rainbow" => "rainbow.slang",
    "gradient" => "gradient.slang",
    "breathing" => "breathing.slang",
    "wave" => "wave.slang",
    "ripple" => "ripple.slang",
    "scanner" => "scanner.slang",
    "comet" => "comet.slang",
    "twinkle" => "twinkle.slang",
    "fire" => "fire.slang",
    "plasma" => "plasma.slang",
    "strobe" => "strobe.slang",
    "spectrum" => "spectrum.slang",
    "vu_meter" => "vu_meter.slang",
    "beat_pulse" => "beat_pulse.slang",
    "beat_ripple" => "beat_ripple.slang",
    "equalizer" => "equalizer.slang",
    "sound_rainbow" => "sound_rainbow.slang",
    "meteor" => "meteor.slang",
    "sound_trails" => "sound_trails.slang",
    "swirl" => "swirl.slang",
    "tunnel" => "tunnel.slang",
    "aurora" => "aurora.slang",
    "lava" => "lava.slang",
    "voronoi" => "voronoi.slang",
    "kaleidoscope" => "kaleidoscope.slang",
    "chase" => "chase.slang",
    "rain" => "rain.slang",
    "lightning" => "lightning.slang",
    "interference" => "interference.slang",
    "palette_flow" => "palette_flow.slang",
    "stripes" => "stripes.slang",
    "wipe" => "wipe.slang",
    "clouds" => "clouds.slang",
}

/// Every standard effect.
pub fn all() -> Vec<Program> {
    SOURCES.iter().map(|(id, src)| Program::from_source(*id, *src).unwrap_or_else(|e| panic!("standard effect '{id}': {e}"))).collect()
}

/// One standard effect by id.
pub fn get(id: &str) -> Option<Program> {
    SOURCES.iter().find(|(i, _)| *i == id).map(|(i, s)| Program::from_source(*i, *s).unwrap_or_else(|e| panic!("standard effect '{i}': {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_standard_effect_parses_and_is_documented() {
        let all = all();
        assert_eq!(all.len(), 35);
        for p in &all {
            assert!(!p.description.is_empty(), "{} has no description", p.id);
            assert!(p.source.contains("float4 effect(Sample s"), "{}", p.id);
            assert!(p.params.iter().all(|d| !d.default.is_empty()), "{}", p.id);
        }
        let audio: Vec<_> = all.iter().filter(|p| p.audio_reactive).map(|p| p.id.as_str()).collect();
        assert_eq!(audio, vec!["spectrum", "vu_meter", "beat_pulse", "beat_ripple", "equalizer", "sound_rainbow", "sound_trails"]);
        let stateful: Vec<_> = all.iter().filter(|p| p.stateful).map(|p| p.id.as_str()).collect();
        assert_eq!(stateful, vec!["meteor", "sound_trails"]);
        assert!(get("rainbow").is_some() && get("nope").is_none());
    }
}
