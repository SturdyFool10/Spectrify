use crate::ease::Ease;
use crate::spec::EffectSpec;
use rgb::BlendMode;
use serde::{Deserialize, Serialize};

/// An effect for one object, or one zone of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Override {
    /// `DeviceInfo::id` of the fixture (an object on the canvas).
    pub fixture: String,
    /// Zone name; `None` = every zone of the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    pub effect: EffectSpec,
}

fn one() -> f32 {
    1.0
}

/// An effect composited over whatever is already there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub effect: EffectSpec,
    #[serde(default)]
    pub blend: BlendMode,
    /// `0..=1`; multiplied by the effect's own alpha (the fourth component it returns).
    #[serde(default = "one")]
    pub opacity: f32,
    /// Switched on. A layer that is off is still here while it fades out, and until then costs nothing to keep.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// How it fades in and out when `enabled` changes.
    #[serde(default, skip_serializing_if = "is_instant")]
    pub ease: Ease,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_instant(e: &Ease) -> bool {
    *e == Ease::default()
}

impl Layer {
    pub fn new(effect: EffectSpec) -> Self {
        Layer { effect, blend: BlendMode::Normal, opacity: 1.0, enabled: true, ease: Ease::default() }
    }

    pub fn blend(mut self, mode: BlendMode, opacity: f32) -> Self {
        self.blend = mode;
        self.opacity = opacity;
        self
    }
}

/// Where a layer applies: everywhere, one object, or one zone of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerAssignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(flatten)]
    pub layer: Layer,
}

impl LayerAssignment {
    pub fn applies_to(&self, fixture: &str, zone: &str) -> bool {
        self.fixture.as_deref().is_none_or(|f| f == fixture) && self.zone.as_deref().is_none_or(|z| z == zone)
    }
}

/// Which effect runs where. A zone's effect is, most specific first: an override naming its zone, an override
/// naming only its object, else the default. No effect means the zone stays dark.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<Override>,
    /// Composited, in order, over each zone's base effect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<LayerAssignment>,
}

impl Scene {
    pub fn all(effect: EffectSpec) -> Scene {
        Scene { name: "all".into(), default: Some(effect), overrides: vec![], layers: vec![] }
    }

    pub fn effect_for(&self, fixture: &str, zone: &str) -> Option<&EffectSpec> {
        self.overrides
            .iter()
            .find(|o| o.fixture == fixture && o.zone.as_deref() == Some(zone))
            .or_else(|| self.overrides.iter().find(|o| o.fixture == fixture && o.zone.is_none()))
            .map(|o| &o.effect)
            .or(self.default.as_ref())
    }

    pub fn all_specs(&self) -> impl Iterator<Item = &EffectSpec> {
        self.default.iter().chain(self.overrides.iter().map(|o| &o.effect)).chain(self.layers.iter().map(|l| &l.layer.effect))
    }

    /// The layers that apply to a zone, bottom first.
    pub fn layers_for<'a>(&'a self, fixture: &'a str, zone: &'a str) -> impl Iterator<Item = &'a Layer> + 'a {
        self.layers.iter().filter(move |l| l.applies_to(fixture, zone)).map(|l| &l.layer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_specific_override_wins() {
        let s = Scene {
            name: "t".into(),
            default: Some(EffectSpec::new("rainbow")),
            overrides: vec![
                Override { fixture: "a".into(), zone: None, effect: EffectSpec::new("solid") },
                Override { fixture: "a".into(), zone: Some("tail".into()), effect: EffectSpec::new("fire") },
            ],
            layers: vec![
                LayerAssignment { fixture: None, zone: None, layer: Layer::new(EffectSpec::new("strobe")).blend(BlendMode::Add, 0.5) },
                LayerAssignment { fixture: Some("a".into()), zone: Some("tail".into()), layer: Layer::new(EffectSpec::new("comet")) },
            ],
        };
        assert_eq!(s.effect_for("a", "tail").unwrap().program, "fire");
        assert_eq!(s.effect_for("a", "head").unwrap().program, "solid");
        assert_eq!(s.effect_for("b", "x").unwrap().program, "rainbow");
        assert!(Scene::default().effect_for("a", "x").is_none());
        assert_eq!(s.all_specs().count(), 5);
        assert_eq!(s.layers_for("a", "tail").count(), 2);
        assert_eq!(s.layers_for("a", "head").count(), 1);
        assert_eq!(s.layers_for("b", "x").map(|l| l.effect.program.as_str()).collect::<Vec<_>>(), vec!["strobe"]);
    }

    #[test]
    fn json_round_trip() {
        let mut s = Scene::all(EffectSpec::new("plasma").float("speed", 0.7));
        s.layers.push(LayerAssignment { fixture: Some("a".into()), zone: None, layer: Layer::new(EffectSpec::new("twinkle")).blend(BlendMode::Screen, 0.4) });
        assert_eq!(serde_json::from_str::<Scene>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        // a hand-written layer needs only the effect
        let l: LayerAssignment = serde_json::from_str(r#"{"program":"x"}"#).ok().unwrap_or_else(|| serde_json::from_str(r#"{"effect":{"program":"x"}}"#).unwrap());
        assert_eq!((l.layer.blend, l.layer.opacity), (BlendMode::Normal, 1.0));
    }
}
