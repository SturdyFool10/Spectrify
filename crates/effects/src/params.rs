//! Effect parameters. A program declares them in `//!` header comments, which become typed accessors in the
//! shader and typed controls in a UI:
//!
//! ```text
//! //! name Rainbow
//! //! description Hue sweeping across the canvas.
//! //! param speed float 0.1 -2 2 "Cycles per second"
//! //! param tint color 1 0.5 0
//! //! param bounces int 3 1 8
//! //! param mirror bool false
//! //! param centre vec2 0.5 0.5
//! //! audio
//! //! state
//! ```
//! `state` makes the effect `float4 effect(Sample s, inout float4 state)`, with `state` kept for each LED between frames
//! (zeroed when the layout changes), for trails, peak holds and anything with memory.
//!
//! In the shader: `p_speed()`, `p_tint()`, `p_bounces()`, `p_mirror()`, `p_centre()`.

use crate::contract::{G_PARAMS, MAX_PARAM_FLOATS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Float,
    Int,
    Bool,
    Color,
    Vec2,
    /// A place on the canvas, in canvas units. A `vec2` as far as the shader is concerned; the editor also shows it as a marker on the canvas that can
    /// be dragged, for an effect that is centred on something (a ripple's middle, the heart of a swirl).
    Point,
    /// One of a few named options, kept as its index (`0, 1, ...`); the shader reads it with `p_name()` as an `int`. Declared with the options after
    /// the default: `//! param mode choice 0 Random|Palette|Static`.
    Choice,
}

impl ParamType {
    pub fn floats(self) -> usize {
        match self {
            ParamType::Float | ParamType::Int | ParamType::Bool | ParamType::Choice => 1,
            ParamType::Vec2 | ParamType::Point => 2,
            ParamType::Color => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Bool(bool),
    Float(f32),
    Vec2([f32; 2]),
    Color([f32; 3]),
}

impl ParamValue {
    fn write(&self, ty: ParamType, out: &mut [f32]) {
        let v: Vec<f32> = match self {
            ParamValue::Bool(b) => vec![*b as u8 as f32],
            ParamValue::Float(f) => vec![*f],
            ParamValue::Vec2(v) => v.to_vec(),
            ParamValue::Color(c) => c.to_vec(),
        };
        for (o, x) in out.iter_mut().zip(v.iter().chain(std::iter::repeat(&0.0))).take(ty.floats()) {
            *o = if ty == ParamType::Int { x.round() } else { *x };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamDef {
    pub name: String,
    pub ty: ParamType,
    pub default: Vec<f32>,
    pub min: Option<f32>,
    pub max: Option<f32>,
    pub description: String,
    /// Index of the first float inside the parameter block.
    pub offset: usize,
    /// The names of a `choice`'s options, in index order.
    #[serde(default)]
    pub options: Vec<String>,
    /// Only shown (and only meaningful) while the parameter named here has this value (an option index, or 0/1 for a bool): `//! when <param>
    /// <other> <option>`. A control for a setting that does nothing at the moment just gets in the way.
    #[serde(default)]
    pub when: Option<(String, usize)>,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum ParamError {
    #[error("line {line}: {msg}")]
    Header { line: usize, msg: String },
    #[error("effect declares more than {MAX_PARAM_FLOATS} parameter floats")]
    TooMany,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub name: Option<String>,
    pub description: String,
    pub audio: bool,
    /// `//! state`: the effect is `float4 effect(Sample s, inout float4 state)` and `state` persists per LED.
    pub state: bool,
    pub params: Vec<ParamDef>,
}

fn split_quoted(s: &str) -> (Vec<&str>, Option<String>) {
    match s.find('"') {
        Some(i) => (s[..i].split_whitespace().collect(), Some(s[i + 1..].trim_end().trim_end_matches('"').to_string())),
        None => (s.split_whitespace().collect(), None),
    }
}

/// Reads every `//! ...` line of a program.
pub fn parse_header(source: &str) -> Result<Header, ParamError> {
    let mut h = Header::default();
    let mut offset = 0;
    let mut whens: Vec<(usize, String, String, String)> = Vec::new();
    for (n, line) in source.lines().enumerate() {
        let Some(rest) = line.trim_start().strip_prefix("//!") else { continue };
        let rest = rest.trim();
        let err = |msg: &str| ParamError::Header { line: n + 1, msg: msg.into() };
        let (key, args) = rest.split_once(char::is_whitespace).map(|(k, a)| (k, a.trim())).unwrap_or((rest, ""));
        match key {
            "name" => h.name = Some(args.to_string()),
            "description" => h.description = args.to_string(),
            "audio" => h.audio = true,
            "state" => h.state = true,
            "param" => {
                let (words, description) = split_quoted(args);
                let [name, ty, vals @ ..] = words.as_slice() else { return Err(err("expected `param <name> <type> <default...> [min max]`")) };
                if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || name.is_empty() {
                    return Err(err("parameter names are letters, digits and `_`"));
                }
                let ty = match *ty {
                    "float" => ParamType::Float,
                    "int" => ParamType::Int,
                    "bool" => ParamType::Bool,
                    "color" => ParamType::Color,
                    "vec2" => ParamType::Vec2,
                    "point" => ParamType::Point,
                    "choice" => ParamType::Choice,
                    other => return Err(err(&format!("unknown parameter type `{other}`"))),
                };
                let mut options: Vec<String> = Vec::new();
                let vals: &[&str] = if ty == ParamType::Choice {
                    let [default, list] = vals else { return Err(err("a choice is `param <name> choice <default index> <Option1|Option2|...>`")) };
                    options = list.split('|').filter(|o| !o.is_empty()).map(str::to_string).collect();
                    if options.len() < 2 {
                        return Err(err("a choice needs at least two options, separated by `|`"));
                    }
                    std::slice::from_ref(default)
                } else {
                    vals
                };
                let nums: Vec<f32> = vals
                    .iter()
                    .map(|v| match *v {
                        "true" => Ok(1.0),
                        "false" => Ok(0.0),
                        n => n.parse::<f32>().map_err(|_| err(&format!("`{n}` is not a number"))),
                    })
                    .collect::<Result<_, _>>()?;
                let k = ty.floats();
                if nums.len() < k {
                    return Err(err(&format!("{} needs {k} default value(s)", name)));
                }
                let (min, max) = match nums.get(k..) {
                    _ if ty == ParamType::Choice => {
                        if nums[0] < 0.0 || nums[0] >= options.len() as f32 || nums[0].fract() != 0.0 {
                            return Err(err(&format!("the default of `{name}` is one of its options, 0 to {}", options.len() - 1)));
                        }
                        (Some(0.0), Some(options.len() as f32 - 1.0))
                    }
                    Some([lo, hi]) => (Some(*lo), Some(*hi)),
                    Some([]) | None => (None, None),
                    _ => return Err(err("expected either no range or `min max`")),
                };
                if h.params.iter().any(|p| p.name == *name) {
                    return Err(err(&format!("parameter `{name}` declared twice")));
                }
                h.params.push(ParamDef { name: name.to_string(), ty, default: nums[..k].to_vec(), min, max, description: description.unwrap_or_default(), offset, options, when: None });
                offset += k;
                if offset > MAX_PARAM_FLOATS {
                    return Err(ParamError::TooMany);
                }
            }
            "when" => {
                let words: Vec<&str> = args.split_whitespace().collect();
                let [param, other, option] = words.as_slice() else { return Err(err("expected `when <param> <other param> <option>`")) };
                whens.push((n + 1, param.to_string(), other.to_string(), option.to_string()));
            }
            other => return Err(err(&format!("unknown header `{other}`"))),
        }
    }
    // `when` lines may name parameters declared after them: resolve once all are known
    for (line, param, other, option) in whens {
        let err = |msg: String| ParamError::Header { line, msg };
        let Some(o) = h.params.iter().find(|p| p.name == other) else { return Err(err(format!("`when` names `{other}`, which is not a parameter"))) };
        let index = match o.ty {
            ParamType::Choice => o.options.iter().position(|x| x.eq_ignore_ascii_case(&option)).or_else(|| option.parse::<usize>().ok().filter(|i| *i < o.options.len())),
            ParamType::Bool => match option.to_lowercase().as_str() {
                "on" | "true" | "1" => Some(1),
                "off" | "false" | "0" => Some(0),
                _ => None,
            },
            ParamType::Int => option.parse().ok(),
            _ => None,
        };
        let Some(index) = index else { return Err(err(format!("`{option}` is not a value of `{other}`"))) };
        let Some(p) = h.params.iter_mut().find(|p| p.name == param) else { return Err(err(format!("`when` names `{param}`, which is not a parameter"))) };
        p.when = Some((other, index));
    }
    Ok(h)
}

/// Slang accessor functions for the declared parameters.
pub fn accessors(params: &[ParamDef]) -> String {
    let mut s = String::from("// ---- parameters (generated from the //! param lines) ----\n");
    for p in params {
        let at = G_PARAMS + p.offset;
        let g = |i: usize| format!("gGlobals[{}]", at + i);
        let (ty, body) = match p.ty {
            ParamType::Float => ("float", g(0)),
            ParamType::Int | ParamType::Choice => ("int", format!("int({})", g(0))),
            ParamType::Bool => ("bool", format!("{} > 0.5", g(0))),
            ParamType::Vec2 | ParamType::Point => ("float2", format!("float2({}, {})", g(0), g(1))),
            ParamType::Color => ("float3", format!("float3({}, {}, {})", g(0), g(1), g(2))),
        };
        s.push_str(&format!("{ty} p_{}() {{ return {body}; }}\n", p.name));
    }
    s
}

/// Packs `values` over the defaults into the parameter block. Unknown names are returned so a UI can report them.
pub fn pack(params: &[ParamDef], values: &BTreeMap<String, ParamValue>) -> (Vec<f32>, Vec<String>) {
    let len = params.iter().map(|p| p.offset + p.ty.floats()).max().unwrap_or(0);
    let mut block = vec![0.0; len];
    for p in params {
        let dst = &mut block[p.offset..p.offset + p.ty.floats()];
        dst.copy_from_slice(&p.default);
        if let Some(v) = values.get(&p.name) {
            v.write(p.ty, dst);
            if let (Some(lo), Some(hi)) = (p.min, p.max) {
                if p.ty != ParamType::Bool {
                    dst.iter_mut().for_each(|x| *x = x.clamp(lo, hi));
                }
            }
        }
    }
    let unknown = values.keys().filter(|k| !params.iter().any(|p| &p.name == *k)).cloned().collect();
    (block, unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
//! name Test
//! description A test.
//! audio
//! param speed float 0.5 -2 2 "How fast"
//! param tint color 1 0.5 0
//! param n int 3 1 8
//! param mirror bool true
//! param centre vec2 0.5 0.25
float4 effect(Sample s) { return 0; }
"#;

    #[test]
    fn parses_header_and_lays_out_parameters() {
        let h = parse_header(SRC).unwrap();
        assert_eq!((h.name.as_deref(), h.audio, h.description.as_str()), (Some("Test"), true, "A test."));
        let offs: Vec<_> = h.params.iter().map(|p| (p.name.as_str(), p.offset, p.ty.floats())).collect();
        assert_eq!(offs, vec![("speed", 0, 1), ("tint", 1, 3), ("n", 4, 1), ("mirror", 5, 1), ("centre", 6, 2)]);
        assert_eq!((h.params[0].min, h.params[0].max, h.params[0].description.as_str()), (Some(-2.0), Some(2.0), "How fast"));
        assert_eq!(h.params[3].default, vec![1.0]);
    }

    #[test]
    fn choices_and_conditions_are_declared_in_the_header() {
        let h = parse_header("//! param mode choice 1 Random|Palette|Static\n//! param tint color 1 0 0\n//! when tint mode Static\n//! param on bool true\n//! param amount float 1 0 2\n//! when amount on off\nfloat4 effect(Sample s) { return 0; }").unwrap();
        assert_eq!((h.params[0].ty, h.params[0].options.clone(), h.params[0].default.clone()), (ParamType::Choice, vec!["Random".into(), "Palette".into(), "Static".into()], vec![1.0]));
        assert_eq!((h.params[0].min, h.params[0].max), (Some(0.0), Some(2.0)));
        assert_eq!(h.params[1].when, Some(("mode".to_string(), 2)));
        assert_eq!(h.params[3].when, Some(("on".to_string(), 0)));
        assert!(accessors(&h.params).contains("int p_mode() { return int(gGlobals[64]); }"));
        for (src, needle) in [
            ("//! param m choice 0 One", "at least two options"),
            ("//! param m choice 5 A|B", "one of its options"),
            ("//! param m choice 0\n", "a choice is"),
            ("//! param a float 1\n//! when a nope x", "not a parameter"),
            ("//! param m choice 0 A|B\n//! param a float 1\n//! when a m C", "not a value"),
        ] {
            assert!(parse_header(src).unwrap_err().to_string().contains(needle), "{src}");
        }
    }

    #[test]
    fn accessors_read_the_right_floats() {
        let code = accessors(&parse_header(SRC).unwrap().params);
        assert!(code.contains("float p_speed() { return gGlobals[64]; }"));
        assert!(code.contains("float3 p_tint() { return float3(gGlobals[65], gGlobals[66], gGlobals[67]); }"));
        assert!(code.contains("bool p_mirror() { return gGlobals[69] > 0.5; }"));
        assert!(code.contains("float2 p_centre() { return float2(gGlobals[70], gGlobals[71]); }"));
    }

    #[test]
    fn packing_overlays_values_clamps_and_reports_unknowns() {
        let h = parse_header(SRC).unwrap();
        let mut v = BTreeMap::new();
        v.insert("speed".to_string(), ParamValue::Float(9.0));
        v.insert("n".to_string(), ParamValue::Float(2.6));
        v.insert("tint".to_string(), ParamValue::Color([0.1, 0.2, 0.3]));
        v.insert("bogus".to_string(), ParamValue::Bool(true));
        let (block, unknown) = pack(&h.params, &v);
        assert_eq!(block, vec![2.0, 0.1, 0.2, 0.3, 3.0, 1.0, 0.5, 0.25]);
        assert_eq!(unknown, vec!["bogus".to_string()]);
    }

    #[test]
    fn bad_headers_say_where() {
        for (src, needle) in [
            ("//! param x float", "needs 1 default"),
            ("//! param x banana 1", "unknown parameter type"),
            ("//! param x float abc", "not a number"),
            ("\n//! wibble", "unknown header"),
            ("//! param x float 1\n//! param x float 2", "twice"),
            ("//! param x float 1 2", "min max"),
        ] {
            let e = parse_header(src).unwrap_err().to_string();
            assert!(e.contains(needle), "{src:?} -> {e}");
        }
    }
}
