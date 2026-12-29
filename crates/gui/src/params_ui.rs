//! Controls for an effect's parameters, drawn from what the shader declares (`//! param ...`), so any effect, built in or written by the
//! user, gets its settings panel without any code of its own.

use crate::app::Gui;
use crate::style::{c, Colour};
use crate::widgets::*;
use effects::{EffectSpec, ParamDef, ParamType, ParamValue, Program};
use sturdy::ui::{CornerRadius, ElementDesc, Sizing, Ui};

/// How far a parameter's `-` / `+` moves it: a round fraction of its range (a hundredth, rounded to 1, 2 or 5 times a power of ten).
pub fn step_for(def: &ParamDef) -> f32 {
    match def.ty {
        ParamType::Int | ParamType::Bool | ParamType::Choice => 1.0,
        _ => {
            let range = match (def.min, def.max) {
                (Some(lo), Some(hi)) if hi > lo => hi - lo,
                _ => 1.0,
            };
            nice(range / 100.0)
        }
    }
}

fn nice(x: f32) -> f32 {
    let p = 10f32.powf(x.max(1e-6).log10().floor());
    let m = x / p;
    let step = p * if m < 1.5 { 1.0 } else if m < 3.5 { 2.0 } else if m < 7.5 { 5.0 } else { 10.0 };
    // 0.05 as a power of ten times five is 0.049999997: round off that noise so the step prints and compares as written
    (step * 1.0e6).round() / 1.0e6
}

/// Decimal places that show a step exactly.
pub fn decimals_for(step: f32) -> usize {
    let mut d = 0;
    let mut s = step.abs();
    while (s - s.round()).abs() > 1e-4 && d < 6 {
        s *= 10.0;
        d += 1;
    }
    d
}

/// The bounds a parameter is kept to: its declared range, or something generous when it declares none.
pub fn bounds_for(def: &ParamDef) -> (f32, f32) {
    match (def.min, def.max) {
        (Some(lo), Some(hi)) => (lo, hi),
        _ => (-1.0e6, 1.0e6),
    }
}

/// The marker-on-the-canvas parameters of `program`: `(name, default position)`.
pub fn points_of(program: &Program) -> Vec<(String, [f32; 2])> {
    program.params.iter().filter(|d| d.ty == ParamType::Point).map(|d| (d.name.clone(), [d.default[0], d.default[1]])).collect()
}

/// Where `spec` has the point parameter `name`.
pub fn point_value(program: &Program, spec: &EffectSpec, name: &str) -> Option<[f32; 2]> {
    let def = program.params.iter().find(|d| d.name == name && d.ty == ParamType::Point)?;
    let v = current(def, spec);
    Some([v[0], v[1]])
}

/// Moves the point parameter `name` of `spec` to `to`. False if the effect has no such point.
pub fn set_point(program: &Program, spec: &mut EffectSpec, name: &str, to: [f32; 2]) -> bool {
    match program.params.iter().find(|d| d.name == name && d.ty == ParamType::Point) {
        Some(def) => {
            set(def, spec, &to);
            true
        }
        None => false,
    }
}

/// `spec` for effect `id` with every point parameter at `at`: a new layer starts with its marker where you are looking, not off at the origin.
pub fn fresh_spec(program: Option<&Program>, id: &str, at: [f32; 2]) -> EffectSpec {
    let mut spec = EffectSpec::new(id);
    if let Some(p) = program {
        for (name, _) in points_of(p) {
            set_point(p, &mut spec, &name, at);
        }
    }
    spec
}

/// What a parameter is set to in `spec`: its value there, else the default the shader declares. One float per component.
pub fn current(def: &ParamDef, spec: &EffectSpec) -> Vec<f32> {
    let from = match spec.params.get(&def.name) {
        Some(ParamValue::Float(f)) => vec![*f],
        Some(ParamValue::Bool(b)) => vec![*b as u8 as f32],
        Some(ParamValue::Vec2(v)) => v.to_vec(),
        Some(ParamValue::Color(v)) => v.to_vec(),
        None => def.default.clone(),
    };
    let mut out = def.default.clone();
    for (o, f) in out.iter_mut().zip(from) {
        *o = f;
    }
    out
}

/// Puts `values` (one float per component) into `spec` as `def`'s value, within its bounds.
pub fn set(def: &ParamDef, spec: &mut EffectSpec, values: &[f32]) {
    let (lo, hi) = bounds_for(def);
    let v: Vec<f32> = values.iter().map(|x| if def.ty == ParamType::Bool { *x } else { x.clamp(lo, hi) }).collect();
    let value = match def.ty {
        ParamType::Float => ParamValue::Float(v[0]),
        ParamType::Int | ParamType::Choice => ParamValue::Float(v[0].round()),
        ParamType::Bool => ParamValue::Bool(v[0] > 0.5),
        ParamType::Vec2 | ParamType::Point => ParamValue::Vec2([v[0], v[1]]),
        ParamType::Color => ParamValue::Color([v[0], v[1], v[2]]),
    };
    spec.params.insert(def.name.clone(), value);
}

/// Whether `def` is in use at the moment: not when it is a setting of an option that is not chosen (`//! when ...`).
pub fn is_active(program: &Program, spec: &EffectSpec, def: &ParamDef) -> bool {
    match &def.when {
        None => true,
        Some((other, index)) => program.params.iter().find(|d| d.name == *other).is_none_or(|d| current(d, spec).first().is_some_and(|v| v.round() as usize == *index)),
    }
}

/// Whether anything is changed from the defaults.
pub fn is_customised(program: &Program, spec: &EffectSpec) -> bool {
    program.params.iter().any(|d| spec.params.contains_key(&d.name) && current(d, spec) != d.default)
}

impl Gui {
    /// One row (or a few) per parameter of `program`, editing `spec` in place. `scope` keeps the text boxes of different layers apart.
    pub(crate) fn param_controls(&mut self, ui: &mut Ui<'_>, scope: &str, program: &Program, spec: &mut EffectSpec) {
        let p = self.pal.clone();
        if program.params.is_empty() {
            label(ui, "This effect has no settings.", 12, p.text_muted);
            return;
        }
        for def in &program.params {
            if !is_active(program, spec, def) {
                continue;
            }
            let id = format!("{scope}.{}", def.name);
            let now = current(def, spec);
            let (lo, hi) = bounds_for(def);
            let step = step_for(def);
            let decimals = decimals_for(step);
            let mut next = now.clone();
            match def.ty {
                ParamType::Float | ParamType::Int => {
                    if let Some(v) = self.number_row(ui, &id, &pretty(&def.name), now[0], step, lo, hi, if def.ty == ParamType::Int { 0 } else { decimals }, "") {
                        next[0] = v;
                    }
                }
                ParamType::Choice => {
                    {
                        let _row = ui.element(&row(format!("{id}.head")));
                        label(ui, &pretty(&def.name), 12, p.text_muted);
                    }
                    let _options = ui.element(&row(format!("{id}.options")));
                    for (i, option) in def.options.iter().enumerate() {
                        if button(ui, &p, &format!("{id}.option.{i}"), &pretty(option), now[0].round() as usize == i) {
                            next[0] = i as f32;
                        }
                    }
                }
                ParamType::Bool => {
                    let _row = ui.element(&row(format!("{id}.row")));
                    label(ui, &pretty(&def.name), 12, p.text_muted);
                    spacer(ui);
                    if button(ui, &p, &format!("{id}.toggle"), if now[0] > 0.5 { "on" } else { "off" }, now[0] > 0.5) {
                        next[0] = if now[0] > 0.5 { 0.0 } else { 1.0 };
                    }
                }
                ParamType::Vec2 | ParamType::Point => {
                    for (i, axis) in ["x", "y"].into_iter().enumerate() {
                        if let Some(v) = self.number_row(ui, &format!("{id}.{axis}"), &format!("{} {axis}", pretty(&def.name)), now[i], step, lo, hi, decimals, "") {
                            next[i] = v;
                        }
                    }
                }
                ParamType::Color => {
                    {
                        let _row = ui.element(&row(format!("{id}.head")));
                        label(ui, &pretty(&def.name), 12, p.text_muted);
                        spacer(ui);
                        let swatch: Colour = [now[0].clamp(0.0, 1.0), now[1].clamp(0.0, 1.0), now[2].clamp(0.0, 1.0), 1.0];
                        let _s = ui.element(&ElementDesc::new().width(Sizing::Fixed(46.0)).height(Sizing::Fixed(16.0)).background(c(swatch)).corner_radius(CornerRadius::all(4.0)));
                    }
                    for (i, ch) in ["red", "green", "blue"].into_iter().enumerate() {
                        if let Some(v) = self.number_row(ui, &format!("{id}.{ch}"), ch, now[i], 0.05, 0.0, 1.0, 2, "") {
                            next[i] = v;
                        }
                    }
                }
            }
            if next != now {
                set(def, spec, &next);
            }
            if !def.description.is_empty() {
                label(ui, &def.description, 11, p.text_muted);
            }
        }
    }
}

/// `edge_softness` as `edge softness`.
pub fn pretty(name: &str) -> String {
    name.replace('_', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> Program {
        Program::from_source("t", "//! param speed float 0.5 0 4\n//! param n int 3 1 10\n//! param on bool true\n//! param tint color 1 0.5 0\n//! param at vec2 0.5 0.5\nfloat4 effect(Sample s) { return 1; }").unwrap()
    }

    #[test]
    fn steps_are_round_fractions_of_the_range_and_decimals_show_them() {
        let p = program();
        assert_eq!(step_for(&p.params[0]), 0.05, "a range of 4: a hundredth is 0.04, which rounds to 0.05");
        assert_eq!(decimals_for(0.05), 2);
        assert_eq!(step_for(&p.params[1]), 1.0);
        assert_eq!(decimals_for(1.0), 0);
        assert_eq!(decimals_for(0.5), 1);
        assert_eq!(decimals_for(0.01), 2);
        assert_eq!(decimals_for(0.001), 3);
        assert_eq!(decimals_for(step_for(&Program::from_source("u", "//! param k float 1 0 1\nfloat4 effect(Sample s) { return 1; }").unwrap().params[0])), 2, "a 0..1 setting steps by a hundredth");
        assert_eq!(step_for(&p.params[4]), 0.01, "no declared range: a hundredth of one");
    }

    #[test]
    fn values_default_to_the_declared_default_and_are_kept_in_bounds() {
        let p = program();
        let mut spec = EffectSpec::new("t");
        assert_eq!(current(&p.params[0], &spec), vec![0.5]);
        assert_eq!(current(&p.params[3], &spec), vec![1.0, 0.5, 0.0]);
        assert!(!is_customised(&p, &spec));
        set(&p.params[0], &mut spec, &[99.0]);
        assert_eq!(current(&p.params[0], &spec), vec![4.0], "clamped to the declared maximum");
        set(&p.params[1], &mut spec, &[2.6]);
        assert_eq!(current(&p.params[1], &spec), vec![3.0], "an int is whole");
        set(&p.params[2], &mut spec, &[0.0]);
        assert_eq!(spec.params["on"], ParamValue::Bool(false));
        set(&p.params[3], &mut spec, &[0.1, 0.2, 0.3]);
        assert_eq!(spec.params["tint"], ParamValue::Color([0.1, 0.2, 0.3]));
        assert!(is_customised(&p, &spec));
    }

    #[test]
    fn a_choice_is_an_index_and_a_setting_of_an_unchosen_option_is_hidden() {
        let p = Program::from_source("c", "//! param mode choice 0 Random|Constant\n//! param lo float 1 0 5\n//! when lo mode Random\n//! param value float 2 0 5\n//! when value mode Constant\nfloat4 effect(Sample s) { return float4(p_value() + float(p_mode()) + p_lo()); }").unwrap();
        let mut spec = EffectSpec::new("c");
        let active = |spec: &EffectSpec| p.params.iter().filter(|d| is_active(&p, spec, d)).map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(active(&spec), vec!["mode", "lo"]);
        set(&p.params[0], &mut spec, &[1.0]);
        assert_eq!(active(&spec), vec!["mode", "value"]);
        set(&p.params[0], &mut spec, &[7.4]);
        assert_eq!(current(&p.params[0], &spec), vec![1.0], "kept to its options");
        assert_eq!(spec.pack(&p)[0], 1.0);
        assert_eq!(step_for(&p.params[0]), 1.0);
    }

    #[test]
    fn beat_ripple_shows_its_settings_and_only_those_of_the_chosen_options() {
        let p = effects::stdlib::get("beat_ripple").unwrap();
        let mut spec = EffectSpec::new("beat_ripple");
        let shown = |spec: &EffectSpec| p.params.iter().filter(|d| is_active(&p, spec, d)).map(|d| d.name.as_str()).collect::<Vec<_>>().join(" ");
        assert_eq!(shown(&spec), "random_origin color_mode thickness_mode thickness_min thickness_max decay_mode decay_min decay_max speed_mode speed_min speed_max resistance_mode");
        set(p.params.iter().find(|d| d.name == "random_origin").unwrap(), &mut spec, &[0.0]);
        set(p.params.iter().find(|d| d.name == "color_mode").unwrap(), &mut spec, &[1.0]);
        set(p.params.iter().find(|d| d.name == "speed_mode").unwrap(), &mut spec, &[1.0]);
        set(p.params.iter().find(|d| d.name == "resistance_mode").unwrap(), &mut spec, &[0.0]);
        let now = shown(&spec);
        for want in ["center", "palette_size", "palette_1", "palette_8", "speed ", "resistance"] {
            assert!(format!("{now} ").contains(&format!(" {want}")) || now.starts_with(want), "{want} missing from: {now}");
        }
        assert!(!now.contains("speed_min") && !now.contains("random_origin center random") && !now.contains(" color "), "{now}");
    }

    #[test]
    fn point_parameters_are_places_on_the_canvas_that_can_be_read_and_moved() {
        let p = Program::from_source("r", "//! param center point 1 2 \"here\"\n//! param size float 3\nfloat4 effect(Sample s) { return float4(s.pos - p_center(), 0, 1); }").unwrap();
        assert_eq!(points_of(&p), vec![("center".to_string(), [1.0, 2.0])]);
        let mut spec = EffectSpec::new("r");
        assert_eq!(point_value(&p, &spec, "center"), Some([1.0, 2.0]), "the default until moved");
        assert!(set_point(&p, &mut spec, "center", [-5.5, 40.0]));
        assert_eq!(point_value(&p, &spec, "center"), Some([-5.5, 40.0]));
        assert!(!set_point(&p, &mut spec, "size", [0.0, 0.0]), "a float is not a point");
        assert_eq!(point_value(&p, &spec, "size"), None);
        let block = spec.pack(&p);
        assert_eq!(&block[p.params[0].offset..p.params[0].offset + 2], &[-5.5, 40.0], "the shader receives it as a float2");
        let fresh = fresh_spec(Some(&p), "r", [7.0, 8.0]);
        assert_eq!(point_value(&p, &fresh, "center"), Some([7.0, 8.0]));
        assert!(fresh_spec(None, "r", [7.0, 8.0]).params.is_empty());
    }

    #[test]
    fn the_packed_block_the_shader_receives_matches_what_was_set() {
        let p = program();
        let mut spec = EffectSpec::new("t");
        set(&p.params[0], &mut spec, &[2.0]);
        set(&p.params[4], &mut spec, &[0.25, 0.75]);
        let block = spec.pack(&p);
        assert_eq!(block[p.params[0].offset], 2.0);
        assert_eq!(&block[p.params[4].offset..p.params[4].offset + 2], &[0.25, 0.75]);
    }
}
