//! Which GPU computes the effects, and whether the GPU should at all.
//!
//! **Auto** means: use the GPU when it is a discrete one (a graphics card), either because one is present or because the user chose one,
//! and use the CPU otherwise. An integrated GPU shares the processor's memory and power budget and is not faster at this work than the
//! processor's own cores, so a machine whose only GPU is integrated computes effects on the CPU. Choosing **GPU** explicitly always uses
//! the GPU, whatever kind it is.

use config::RuntimeChoice;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Discrete,
    Integrated,
    /// Virtual or software adapters (a driver running on the CPU), and anything the engine does not classify.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    pub name: String,
    /// Survives driver updates and reboots: what `gui.json` stores.
    pub stable_id: String,
    pub physical_device_id: String,
    pub kind: Kind,
}

/// `"Discrete GPU"`, `"Integrated GPU"`, ... as the engine names them.
pub fn kind_of(device_type: &str) -> Kind {
    let t = device_type.to_lowercase();
    if t.contains("discrete") {
        Kind::Discrete
    } else if t.contains("integrated") {
        Kind::Integrated
    } else {
        Kind::Other
    }
}

/// Every GPU on the machine, from the engine (this creates a temporary headless instance, so call it once).
pub fn installed() -> Vec<Gpu> {
    sturdy::device::enumerate_adapters().into_iter().map(|a| Gpu { kind: kind_of(&a.device_type), name: a.name, stable_id: a.stable_id, physical_device_id: a.physical_device_id }).collect()
}

/// The GPU `query` names: its stable id, its device id, or part of its name (any case). An empty query names none.
pub fn find<'a>(gpus: &'a [Gpu], query: &str) -> Option<&'a Gpu> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    gpus.iter().find(|g| g.stable_id == q || g.physical_device_id == q).or_else(|| gpus.iter().find(|g| g.name.to_lowercase().contains(&q.to_lowercase())))
}

/// The GPU the editor's window is drawn on: the one the user chose, else the first discrete one, else whatever the engine picks (`None`).
pub fn window_gpu<'a>(gpus: &'a [Gpu], chosen: &str) -> Option<&'a Gpu> {
    find(gpus, chosen).or_else(|| gpus.iter().find(|g| g.kind == Kind::Discrete))
}

/// The GPU the effects run on: the one the user chose, else the first discrete one, else none in particular. It is chosen apart from the window's.
pub fn effects_gpu<'a>(gpus: &'a [Gpu], chosen: &str) -> Option<&'a Gpu> {
    window_gpu(gpus, chosen)
}

/// What a runtime setting comes to on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub gpu: bool,
    /// In words, for the toolbar and the status line.
    pub reason: String,
}

/// Settles `choice` for a machine whose effects would run on `window` (see [`effects_gpu`]); `any_gpu` is whether the machine has a GPU at all.
pub fn resolve(choice: RuntimeChoice, window: Option<&Gpu>, any_gpu: bool) -> Resolved {
    let named = |g: &Gpu| format!("{}, {}", g.name, match g.kind { Kind::Discrete => "discrete", Kind::Integrated => "integrated", Kind::Other => "software or virtual" });
    match (choice, window) {
        (RuntimeChoice::Cpu, _) => Resolved { gpu: false, reason: "CPU, as chosen".into() },
        (RuntimeChoice::Gpu, Some(g)) => Resolved { gpu: true, reason: format!("GPU, as chosen ({})", named(g)) },
        (RuntimeChoice::Gpu, None) => Resolved { gpu: any_gpu, reason: if any_gpu { "GPU, as chosen".into() } else { "no GPU was found".into() } },
        (RuntimeChoice::Auto, Some(g)) if g.kind == Kind::Discrete => Resolved { gpu: true, reason: format!("GPU ({})", named(g)) },
        (RuntimeChoice::Auto, Some(g)) if g.kind == Kind::Integrated => Resolved { gpu: false, reason: format!("CPU: the GPU is integrated ({})", g.name) },
        (RuntimeChoice::Auto, Some(g)) => Resolved { gpu: false, reason: format!("CPU: the GPU is not a graphics card ({})", named(g)) },
        (RuntimeChoice::Auto, None) if any_gpu => Resolved { gpu: false, reason: "CPU: no discrete GPU".into() },
        (RuntimeChoice::Auto, None) => Resolved { gpu: false, reason: "CPU: no GPU was found".into() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(name: &str, kind: Kind) -> Gpu {
        Gpu { name: name.into(), stable_id: format!("id-{name}"), physical_device_id: format!("uuid-{name}"), kind }
    }

    #[test]
    fn engine_device_types_are_classified() {
        assert_eq!(kind_of("Discrete GPU"), Kind::Discrete);
        assert_eq!(kind_of("Integrated GPU"), Kind::Integrated);
        assert_eq!(kind_of("Virtual GPU"), Kind::Other);
        assert_eq!(kind_of("CPU"), Kind::Other);
        assert_eq!(kind_of(""), Kind::Other);
    }

    #[test]
    fn a_gpu_is_found_by_id_or_by_part_of_its_name() {
        let gpus = vec![gpu("AMD Radeon RX 9070", Kind::Discrete), gpu("AMD Ryzen 7 iGPU", Kind::Integrated)];
        assert_eq!(find(&gpus, "id-AMD Ryzen 7 iGPU").unwrap().kind, Kind::Integrated);
        assert_eq!(find(&gpus, "uuid-AMD Radeon RX 9070").unwrap().kind, Kind::Discrete);
        assert_eq!(find(&gpus, "rx 9070").unwrap().kind, Kind::Discrete);
        assert!(find(&gpus, "").is_none() && find(&gpus, "nvidia").is_none());
    }

    #[test]
    fn the_window_runs_on_the_chosen_gpu_else_the_discrete_one() {
        let gpus = vec![gpu("iGPU", Kind::Integrated), gpu("Card", Kind::Discrete)];
        assert_eq!(window_gpu(&gpus, "").unwrap().name, "Card", "a discrete GPU is used though the integrated one is listed first");
        assert_eq!(window_gpu(&gpus, "igpu").unwrap().name, "iGPU", "a choice wins");
        assert_eq!(window_gpu(&gpus, "gone").unwrap().name, "Card", "a choice that is not there is ignored");
        assert!(window_gpu(&[gpu("iGPU", Kind::Integrated)], "").is_none(), "nothing to insist on: the engine picks");
    }

    #[test]
    fn auto_uses_a_discrete_gpu_when_present_or_chosen_and_the_cpu_otherwise() {
        let card = gpu("Card", Kind::Discrete);
        let igpu = gpu("iGPU", Kind::Integrated);
        // a discrete GPU, present
        assert!(resolve(RuntimeChoice::Auto, Some(&card), true).gpu);
        // the only GPU is integrated
        assert_eq!(resolve(RuntimeChoice::Auto, None, true), Resolved { gpu: false, reason: "CPU: no discrete GPU".into() });
        // an integrated GPU chosen explicitly (while a card is present) is not what Auto runs effects on
        let r = resolve(RuntimeChoice::Auto, Some(&igpu), true);
        assert!(!r.gpu && r.reason.contains("integrated"), "{r:?}");
        // no GPU at all
        assert!(!resolve(RuntimeChoice::Auto, None, false).gpu);
        // software rendering is not a graphics card either
        assert!(!resolve(RuntimeChoice::Auto, Some(&gpu("llvmpipe", Kind::Other)), true).gpu);
    }

    #[test]
    fn explicit_choices_are_obeyed() {
        let igpu = gpu("iGPU", Kind::Integrated);
        assert!(!resolve(RuntimeChoice::Cpu, Some(&gpu("Card", Kind::Discrete)), true).gpu);
        assert!(resolve(RuntimeChoice::Gpu, Some(&igpu), true).gpu, "GPU means GPU, even an integrated one");
        assert!(resolve(RuntimeChoice::Gpu, None, true).gpu);
        assert!(!resolve(RuntimeChoice::Gpu, None, false).gpu, "but not when there is none");
    }
}
