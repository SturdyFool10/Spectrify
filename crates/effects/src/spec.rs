use crate::params::{pack, ParamValue};
use crate::program::Program;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// "Run program X with these parameters": what a scene stores.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectSpec {
    /// A standard effect id (`"rainbow"`) or a user program's id.
    pub program: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamValue>,
}

impl EffectSpec {
    pub fn new(program: impl Into<String>) -> Self {
        EffectSpec { program: program.into(), params: BTreeMap::new() }
    }

    pub fn with(mut self, name: &str, value: ParamValue) -> Self {
        self.params.insert(name.to_string(), value);
        self
    }

    pub fn float(self, name: &str, v: f32) -> Self {
        self.with(name, ParamValue::Float(v))
    }

    pub fn color(self, name: &str, c: rgb::Color) -> Self {
        self.with(name, ParamValue::Color([c.r, c.g, c.b]))
    }

    /// The packed parameter block for `program` (defaults overlaid with this spec's values).
    pub fn pack(&self, program: &Program) -> Vec<f32> {
        pack(&program.params, &self.params).0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_compact_and_round_trips() {
        let spec = EffectSpec::new("rainbow").float("speed", 0.5).color("tint", rgb::Color::RED).with("mirror", ParamValue::Bool(true));
        let json = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<EffectSpec>(&json).unwrap(), spec);
        assert_eq!(serde_json::to_string(&EffectSpec::new("solid")).unwrap(), r#"{"program":"solid"}"#);
        let hand: EffectSpec = serde_json::from_str(r#"{"program":"x","params":{"speed":2,"tint":[1,0,0],"on":false,"c":[0.5,0.5]}}"#).unwrap();
        assert_eq!(hand.params["speed"], ParamValue::Float(2.0));
        assert_eq!(hand.params["c"], ParamValue::Vec2([0.5, 0.5]));
    }
}
