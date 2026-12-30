//! Layers: effects composited over each other, each aimed at the zones you pick in the editor.
//!
//! A layer here is what the user sees in the layers panel: a name, an effect, how it blends, how strong it is, and *which zones* it covers
//! (none selected means everywhere). The engine's scene wants one assignment per target, so [`Layers::assignments`] flattens them.
//! Zones are named, and blocks are renamed when a strip is split or joined, so the layers follow: [`Layers::zone_replaced`].

use effects::{EffectSpec, Layer, LayerAssignment};
use rgb::BlendMode;
use serde::{Deserialize, Serialize};

/// One zone of one device, by the names the scene uses.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ZoneKey {
    pub fixture: String,
    pub zone: String,
}

impl ZoneKey {
    pub fn new(fixture: impl Into<String>, zone: impl Into<String>) -> Self {
        ZoneKey { fixture: fixture.into(), zone: zone.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorLayer {
    pub name: String,
    pub effect: EffectSpec,
    pub blend: BlendMode,
    pub opacity: f32,
    pub visible: bool,
    /// Seconds a layer takes to fade in when it is switched on and out when it is switched off. `0`: at once.
    #[serde(default)]
    pub ease_secs: f32,
    #[serde(default)]
    pub ease_curve: effects::EaseCurve,
    /// Empty: the layer covers every zone.
    pub targets: Vec<ZoneKey>,
}

impl EditorLayer {
    pub fn new(name: impl Into<String>, effect: EffectSpec) -> Self {
        EditorLayer { name: name.into(), effect, blend: BlendMode::Normal, opacity: 1.0, visible: true, ease_secs: 0.0, ease_curve: effects::EaseCurve::default(), targets: Vec::new() }
    }

    pub fn covers_everything(&self) -> bool {
        self.targets.is_empty()
    }

    pub fn covers(&self, key: &ZoneKey) -> bool {
        self.covers_everything() || self.targets.contains(key)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layers {
    /// Bottom first: drawn in this order, each over what is below.
    pub list: Vec<EditorLayer>,
}

impl Layers {
    /// Adds a layer on top; returns its index.
    pub fn add(&mut self, layer: EditorLayer) -> usize {
        self.list.push(layer);
        self.list.len() - 1
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.list.len() {
            self.list.remove(index);
        }
    }

    /// Moves a layer one step towards the top (`up`) or the bottom. Returns where it ended up.
    pub fn shift(&mut self, index: usize, up: bool) -> usize {
        let to = if up { index + 1 } else { index.wrapping_sub(1) };
        if index < self.list.len() && to < self.list.len() {
            self.list.swap(index, to);
            to
        } else {
            index
        }
    }

    /// Calls the device `old` by `new` in the zones the layers cover.
    pub fn rename_fixture(&mut self, old: &str, new: &str) {
        for k in self.list.iter_mut().flat_map(|l| l.targets.iter_mut()).filter(|k| k.fixture == old) {
            k.fixture = new.to_string();
        }
    }

    /// Makes the layer cover exactly `keys` (none: everywhere).
    pub fn set_targets(&mut self, index: usize, keys: impl IntoIterator<Item = ZoneKey>) {
        if let Some(l) = self.list.get_mut(index) {
            let mut targets: Vec<ZoneKey> = Vec::new();
            for k in keys {
                if !targets.contains(&k) {
                    targets.push(k);
                }
            }
            l.targets = targets;
        }
    }

    /// Adds `key` to the layer's targets (or removes it if it is there). A layer that covered everything starts covering just that zone.
    pub fn toggle_target(&mut self, index: usize, key: ZoneKey) {
        if let Some(l) = self.list.get_mut(index) {
            match l.targets.iter().position(|k| *k == key) {
                Some(p) => {
                    l.targets.remove(p);
                }
                None => l.targets.push(key),
            }
        }
    }

    /// A zone was split into `now`, or several were joined into one: every layer that covered any of `before` covers all of `now`.
    pub fn zone_replaced(&mut self, fixture: &str, before: &[&str], now: &[&str]) {
        for l in &mut self.list {
            let hit = l.targets.iter().any(|k| k.fixture == fixture && before.contains(&k.zone.as_str()));
            if !hit {
                continue;
            }
            l.targets.retain(|k| !(k.fixture == fixture && before.contains(&k.zone.as_str())));
            for n in now {
                let key = ZoneKey::new(fixture, *n);
                if !l.targets.contains(&key) {
                    l.targets.push(key);
                }
            }
        }
    }

    /// A device was removed from the canvas: layers stop pointing at its zones. A layer left with nothing to point at is kept but covers nothing
    /// until retargeted, so it is switched off rather than silently covering everything.
    pub fn fixture_removed(&mut self, fixture: &str) {
        for l in &mut self.list {
            let had = !l.targets.is_empty();
            l.targets.retain(|k| k.fixture != fixture);
            if had && l.targets.is_empty() {
                l.visible = false;
            }
        }
    }

    /// What the engine composites: one assignment per target of each visible layer, bottom first.
    pub fn assignments(&self) -> Vec<LayerAssignment> {
        let mut out = Vec::new();
        for l in &self.list {
            // a layer that is off is left out, unless it eases: then it stays (off) while it fades out, and costs nothing once it has
            if !l.visible && l.ease_secs <= 0.0 {
                continue;
            }
            let layer = Layer { effect: l.effect.clone(), blend: l.blend, opacity: l.opacity.clamp(0.0, 1.0), enabled: l.visible, ease: effects::Ease { secs: l.ease_secs.max(0.0), curve: l.ease_curve } };
            if l.covers_everything() {
                out.push(LayerAssignment { fixture: None, zone: None, layer });
            } else {
                for k in &l.targets {
                    out.push(LayerAssignment { fixture: Some(k.fixture.clone()), zone: Some(k.zone.clone()), layer: layer.clone() });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_layer_that_eases_stays_in_the_scene_while_it_fades_out_and_one_that_does_not_leaves() {
        let mut l = Layers::default();
        let mut eased = layer("eased", "solid");
        eased.ease_secs = 2.0;
        eased.ease_curve = effects::EaseCurve::Smoother;
        l.add(eased);
        l.add(layer("plain", "solid"));
        let on = l.assignments();
        assert_eq!(on.len(), 2);
        assert!(on[0].layer.enabled && on[0].layer.ease == effects::Ease { secs: 2.0, curve: effects::EaseCurve::Smoother });
        l.list[0].visible = false;
        l.list[1].visible = false;
        let off = l.assignments();
        assert_eq!(off.len(), 1, "the plain layer is gone at once, the eased one is there to fade");
        assert!(!off[0].layer.enabled);
    }

    #[test]
    fn layers_saved_before_easing_existed_still_load_and_do_not_ease() {
        let old = r#"{"name":"x","effect":{"program":"solid"},"blend":"Normal","opacity":1.0,"visible":true,"targets":[]}"#;
        let l: EditorLayer = serde_json::from_str(old).unwrap();
        assert_eq!(l.ease_secs, 0.0);
    }

    use super::*;

    fn layer(name: &str, program: &str) -> EditorLayer {
        EditorLayer::new(name, EffectSpec::new(program))
    }

    #[test]
    fn a_layer_with_no_targets_covers_everything_and_one_with_targets_covers_each() {
        let mut l = Layers::default();
        l.add(layer("base", "rainbow"));
        let top = l.add(layer("sparks", "twinkle"));
        l.set_targets(top, [ZoneKey::new("nd", "A"), ZoneKey::new("nd", "B"), ZoneKey::new("nd", "A")]);
        let a = l.assignments();
        assert_eq!(a.len(), 3, "one for the base, one per distinct target");
        assert!(a[0].fixture.is_none() && a[0].zone.is_none());
        assert_eq!((a[1].fixture.as_deref(), a[1].zone.as_deref(), a[1].layer.effect.program.as_str()), (Some("nd"), Some("A"), "twinkle"));
        assert!(a[0].applies_to("anything", "anywhere"));
        assert!(a[1].applies_to("nd", "A") && !a[1].applies_to("nd", "C"));
    }

    #[test]
    fn hidden_layers_are_not_sent_and_opacity_is_clamped() {
        let mut l = Layers::default();
        let i = l.add(layer("x", "solid"));
        l.list[i].opacity = 7.0;
        assert_eq!(l.assignments()[0].layer.opacity, 1.0);
        l.list[i].visible = false;
        assert!(l.assignments().is_empty());
    }

    #[test]
    fn layers_reorder_and_stop_at_the_ends() {
        let mut l = Layers::default();
        for n in ["a", "b", "c"] {
            l.add(layer(n, "solid"));
        }
        assert_eq!(l.shift(0, true), 1);
        assert_eq!(l.list.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["b", "a", "c"]);
        assert_eq!(l.shift(2, true), 2, "already on top");
        assert_eq!(l.shift(0, false), 0, "already at the bottom");
    }

    #[test]
    fn targets_follow_a_split_and_a_merge() {
        let mut l = Layers::default();
        let i = l.add(layer("x", "solid"));
        l.set_targets(i, [ZoneKey::new("nd", "Strip"), ZoneKey::new("other", "Strip")]);
        l.zone_replaced("nd", &["Strip"], &["Strip.1", "Strip.2"]);
        let names: Vec<_> = l.list[0].targets.iter().map(|k| format!("{}/{}", k.fixture, k.zone)).collect();
        assert_eq!(names, ["other/Strip", "nd/Strip.1", "nd/Strip.2"], "only the split device's zone was replaced");
        l.zone_replaced("nd", &["Strip.1", "Strip.2"], &["Strip"]);
        assert_eq!(l.list[0].targets.len(), 2);
        assert!(l.list[0].covers(&ZoneKey::new("nd", "Strip")));
    }

    #[test]
    fn removing_a_device_does_not_leave_a_layer_covering_everything() {
        let mut l = Layers::default();
        let i = l.add(layer("x", "solid"));
        l.set_targets(i, [ZoneKey::new("nd", "Strip")]);
        l.fixture_removed("nd");
        assert!(l.list[0].targets.is_empty());
        assert!(!l.list[0].visible, "switched off, not widened to everything");
        assert!(l.assignments().is_empty());
    }

    #[test]
    fn toggling_adds_then_removes_a_target() {
        let mut l = Layers::default();
        let i = l.add(layer("x", "solid"));
        l.toggle_target(i, ZoneKey::new("a", "z"));
        assert_eq!(l.list[0].targets.len(), 1);
        l.toggle_target(i, ZoneKey::new("a", "z"));
        assert!(l.list[0].covers_everything());
    }
}
