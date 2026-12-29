//! The dot grid: a dot on every corner of every canvas unit.
//!
//! At working zoom that is one dot per unit. Zoomed far out a dot per unit would be thousands of pixels of dots, so the grid thins in steps
//! (every 2, 5, 10, 20, ... units) keeping the dots at least [`MIN_SPACING_PX`] apart, and every fifth drawn dot is a *major* one, drawn
//! bigger, so the eye keeps a sense of scale.

use crate::camera::Camera;

/// How the grid is laid out: all of it comes from the settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSpec {
    /// World units between dots at the finest.
    pub unit: f32,
    /// Dots are never drawn closer than this many pixels.
    pub min_spacing_px: f32,
    /// Every this many drawn dots (each way), a major one.
    pub major_every: i64,
}

impl Default for GridSpec {
    fn default() -> Self {
        GridSpec { unit: 1.0, min_spacing_px: 10.0, major_every: 5 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    /// Screen position, pixels.
    pub screen: [f32; 2],
    pub major: bool,
    /// The dot's world coordinate (an integer multiple of the step), for labels.
    pub world: [f32; 2],
}

/// The spacing between drawn dots, in world units: the unit times `1, 2, 5, 10, 20, 50, ...`, the smallest that keeps them `min_spacing_px` apart.
pub fn step_for(zoom: f32, spec: &GridSpec) -> f32 {
    let unit = spec.unit.max(1e-6);
    let mut multiple = 1.0f32;
    loop {
        if multiple * unit * zoom >= spec.min_spacing_px {
            return multiple * unit;
        }
        // 1 -> 2 -> 5 -> 10 -> 20 -> 50 ...
        let mantissa = multiple / 10f32.powi(multiple.log10().floor() as i32);
        multiple *= match mantissa.round() as i32 {
            2 => 2.5,
            _ => 2.0,
        };
    }
}

/// Every dot inside `viewport` (pixels), at most `limit` of them.
pub fn dots(camera: &Camera, viewport: [f32; 2], limit: usize, spec: &GridSpec) -> Vec<Dot> {
    let step = step_for(camera.zoom, spec);
    let (lo, hi) = camera.visible(viewport);
    let (i0, i1) = ((lo[0] / step).ceil() as i64, (hi[0] / step).floor() as i64);
    let (j0, j1) = ((lo[1] / step).ceil() as i64, (hi[1] / step).floor() as i64);
    let every = spec.major_every.max(1);
    let mut out = Vec::new();
    for j in j0..=j1 {
        for i in i0..=i1 {
            if out.len() >= limit {
                return out;
            }
            let world = [i as f32 * step, j as f32 * step];
            out.push(Dot { screen: camera.world_to_screen(world, viewport), major: i.rem_euclid(every) == 0 && j.rem_euclid(every) == 0, world });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: [f32; 2] = [800.0, 600.0];

    #[test]
    fn at_working_zoom_every_unit_has_a_dot() {
        let spec = GridSpec::default();
        assert_eq!(step_for(24.0, &spec), 1.0);
        let cam = Camera { center: [0.0, 0.0], zoom: 20.0, ..Camera::default() };
        let d = dots(&cam, VIEW, 100_000, &spec);
        // 800 px / 20 = 40 units wide, 30 tall: 41 x 31 integer corners
        assert_eq!(d.len(), 41 * 31);
        assert!(d.iter().all(|p| p.world[0].fract() == 0.0 && p.world[1].fract() == 0.0), "dots sit on whole units");
        let origin = d.iter().find(|p| p.world == [0.0, 0.0]).unwrap();
        assert_eq!(origin.screen, [400.0, 300.0]);
        assert!(origin.major);
    }

    #[test]
    fn dots_stay_inside_the_viewport() {
        let cam = Camera { center: [3.3, -2.7], zoom: 31.0, ..Camera::default() };
        for d in dots(&cam, VIEW, 100_000, &GridSpec::default()) {
            assert!(d.screen[0] >= -0.01 && d.screen[0] <= 800.01 && d.screen[1] >= -0.01 && d.screen[1] <= 600.01, "{d:?}");
        }
    }

    #[test]
    fn zooming_out_thins_the_grid_so_dots_never_crowd() {
        let spec = GridSpec::default();
        let mut last = 1.0;
        for zoom in [24.0, 9.0, 4.0, 2.0, 1.5] {
            let step = step_for(zoom, &spec);
            assert!(step * zoom >= spec.min_spacing_px - 1e-3, "zoom {zoom}: step {step}");
            assert!(step >= last, "the step only grows as the zoom falls");
            last = step;
        }
        assert_eq!(step_for(4.0, &spec), 5.0);
        assert_eq!(step_for(1.5, &spec), 10.0);
        // the spacing and the unit are the settings'
        assert_eq!(step_for(24.0, &GridSpec { unit: 0.5, ..spec }), 0.5);
        assert_eq!(step_for(24.0, &GridSpec { min_spacing_px: 30.0, ..spec }), 2.0);
        // and the count stays bounded however far out
        let cam = Camera { center: [0.0, 0.0], zoom: crate::camera::DEFAULT_MIN_ZOOM, ..Camera::default() };
        assert!(dots(&cam, [3840.0, 2160.0], usize::MAX, &spec).len() < 60_000);
    }

    #[test]
    fn major_dots_are_every_fifth() {
        let cam = Camera { center: [0.0, 0.0], zoom: 20.0, ..Camera::default() };
        let majors: Vec<_> = dots(&cam, VIEW, 100_000, &GridSpec::default()).into_iter().filter(|d| d.major).map(|d| d.world).collect();
        assert!(majors.iter().all(|w| (w[0] as i64) % 5 == 0 && (w[1] as i64) % 5 == 0));
        assert!(majors.contains(&[0.0, 0.0]) && majors.contains(&[-15.0, 10.0]));
    }
}
