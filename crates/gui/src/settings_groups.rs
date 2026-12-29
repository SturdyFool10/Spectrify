//! How the settings are grouped on the screen. The file (`gui.json`) keeps one group per part of the program; the screen groups them by what a
//! person is after: how fast it runs, what it hears, what it shares, how it starts. Every setting is in exactly one of these, and a setting that is
//! added to the file and not listed here shows up under "Other" rather than not at all.

use serde_json::Value;

/// A part of a category that has a screen of its own rather than a plain control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// `live.gpu`: the GPUs found, to run the effects on.
    ComputeGpu,
    /// `window.gpu`: the GPUs found, to draw the window on.
    GraphicsGpu,
    /// `sound.sources`: the sound devices, with a live level.
    SoundDevices,
    /// `remote_control.token`: the token box, with Copy and Generate Token.
    ControlToken,
    /// `remote_control.find_token`.
    FindToken,
    /// `remote_control.computers`: the computers controlled from here.
    Computers,
    /// What the system's start-up list holds.
    StartupEntry,
}

impl Block {
    /// The settings this block edits.
    fn paths(self) -> &'static [&'static str] {
        match self {
            Block::ComputeGpu => &["live.gpu"],
            Block::GraphicsGpu => &["window.gpu"],
            Block::SoundDevices => &["sound.sources"],
            Block::ControlToken => &["remote_control.token"],
            Block::FindToken => &["remote_control.find_token"],
            Block::Computers => &["remote_control.computers"],
            Block::StartupEntry => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Heading(&'static str),
    Note(&'static str),
    /// Every setting of a group of the file, in the file's order.
    Group(&'static str),
    Path(&'static str),
    Custom(Block),
}

pub struct Category {
    pub id: &'static str,
    pub title: &'static str,
    pub blurb: &'static str,
    pub items: &'static [Item],
}

use Block::*;
use Item::*;

pub const CATEGORIES: &[Category] = &[
    Category {
        id: "general",
        title: "General",
        blurb: "The window and the interface.",
        items: &[
            Heading("Window"),
            Path("window.title"),
            Path("window.width"),
            Path("window.height"),
            Path("window.min_width"),
            Path("window.min_height"),
            Heading("Interface"),
            Path("fonts"),
            Path("new_layer_effect"),
        ],
    },
    Category { id: "appearance", title: "Appearance", blurb: "Colours, and the size and shape of the window's parts.", items: &[Heading("Colours"), Group("theme"), Heading("Layout of the window"), Group("layout")] },
    Category {
        id: "performance",
        title: "Performance",
        blurb: "How fast the lights are worked out, and on what.",
        items: &[
            Heading("Effects"),
            Note("Auto uses the GPU when it is a discrete one (a graphics card) and the processor otherwise. Frame rates are how often something is worked out; the lights want 60."),
            Path("live.runtime"),
            Path("live.fps"),
            Path("live.lead_ms"),
            Path("live.gpu_frame_limit"),
            Heading("Which GPU"),
            Custom(ComputeGpu),
            Custom(GraphicsGpu),
        ],
    },
    Category { id: "sound", title: "Sound", blurb: "What the sound effects listen to.", items: &[Path("sound.rate"), Custom(SoundDevices)] },
    Category {
        id: "privacy",
        title: "Privacy & Security",
        blurb: "What this computer lets others do, and what it looks at.",
        items: &[
            Heading("Letting another computer control this one"),
            Note("While this is on, this computer runs no effects of its own in the window: it shows what the computer that controls it sends. (The daemon listens whatever this says: see Startup & Daemon.)"),
            Path("remote_control.allow_control"),
            Path("remote_control.name"),
            Path("remote_control.id"),
            Path("remote_control.port"),
            Custom(ControlToken),
            Path("remote_control.advertise"),
            Path("remote_control.audio"),
            Heading("What this computer looks at"),
            Note("These are only looked at, to list what could be added. Nothing is written to a device until you run the lights."),
            Path("scan.backends"),
        ],
    },
    Category {
        id: "remote_control",
        title: "Remote Control",
        blurb: "Controlling the lights of other computers from here.",
        items: &[Heading("Computers controlled from here"), Path("remote_control.find_on_network"), Custom(FindToken), Custom(Computers)],
    },
    Category { id: "devices", title: "Devices", blurb: "Finding lights.", items: &[Path("scan.timeout_secs"), Heading("Stand-ins with no hardware"), Path("virtual_devices")] },
    Category { id: "canvas", title: "Canvas & Editing", blurb: "The canvas, rings and the keys.", items: &[Group("canvas"), Heading("Rings"), Group("ring"), Heading("Keys"), Group("keys")] },
    Category { id: "effects", title: "Effects & Shaders", blurb: "Your own effects, and the effect studio.", items: &[Heading("Your shaders"), Group("shaders"), Heading("Effect studio"), Group("studio")] },
    Category {
        id: "startup",
        title: "Startup & Daemon",
        blurb: "Starting with the computer, and running with no window.",
        items: &[
            Heading("Starting with the computer"),
            Path("startup.launch_at_login"),
            Path("startup.mode"),
            Custom(StartupEntry),
            Path("live.start_running"),
            Heading("The daemon"),
            Note("`spectrify-gui --daemon` runs with no window, from these settings and the saved layout. It always listens for another computer to take control; when none has told it anything for a while it runs the layers on this computer's own lights, and it hands them back as soon as one does."),
            Path("daemon.listen_for_control"),
            Path("daemon.run_alone_after_secs"),
            Path("daemon.follow_files"),
        ],
    },
];

/// The id and title of the category for settings nobody listed.
pub const OTHER: (&str, &str) = ("other", "Other");

fn leaves(root: &Value, group: &str) -> Vec<String> {
    root.get(group).and_then(Value::as_object).map(|o| o.keys().map(|k| format!("{group}.{k}")).collect()).unwrap_or_default()
}

/// The settings a category edits, as dotted paths.
pub fn paths_of(category: &Category, root: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for item in category.items {
        match item {
            Group(g) => out.extend(leaves(root, g)),
            Path(p) => out.push((*p).to_string()),
            Custom(c) => out.extend(c.paths().iter().map(|p| (*p).to_string())),
            Heading(_) | Note(_) => {}
        }
    }
    out
}

/// The settings of the file that no category lists.
pub fn others(root: &Value) -> Vec<String> {
    let listed: std::collections::HashSet<String> = CATEGORIES.iter().flat_map(|c| paths_of(c, root)).collect();
    let Some(o) = root.as_object() else { return Vec::new() };
    let mut out = Vec::new();
    for (k, v) in o {
        match v.as_object() {
            Some(group) => out.extend(group.keys().map(|g| format!("{k}.{g}")).filter(|p| !listed.contains(p))),
            None if !listed.contains(k) => out.push(k.clone()),
            None => {}
        }
    }
    out
}

/// The categories to list: the ones above, and Other when something is left over.
pub fn listed(root: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = CATEGORIES.iter().map(|c| (c.id.to_string(), c.title.to_string())).collect();
    if !others(root).is_empty() {
        out.push((OTHER.0.to_string(), OTHER.1.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn root() -> Value {
        serde_json::to_value(Settings::default()).unwrap()
    }

    #[test]
    fn every_setting_is_in_a_category_and_none_in_two() {
        let r = root();
        let mut seen: std::collections::HashMap<String, &str> = Default::default();
        for c in CATEGORIES {
            for p in paths_of(c, &r) {
                assert!(super::super::settings_screen::value_at(&r, &p).is_some(), "{} lists {p}, which is not a setting", c.id);
                if let Some(other) = seen.insert(p.clone(), c.id) {
                    panic!("{p} is under both {other} and {}", c.id);
                }
            }
        }
        assert!(others(&r).is_empty(), "settings no category lists: {:?}", others(&r));
        assert_eq!(listed(&r).len(), CATEGORIES.len(), "so no Other");
    }

    #[test]
    fn a_setting_added_to_the_file_and_not_listed_is_found_under_other() {
        let mut r = root();
        r["live"]["something_new"] = Value::Bool(true);
        r["brand_new_group"] = serde_json::json!({"x": 1});
        let o = others(&r);
        assert!(o.contains(&"live.something_new".to_string()) && o.contains(&"brand_new_group.x".to_string()), "{o:?}");
        assert_eq!(listed(&r).last().map(|c| c.0.as_str()), Some("other"));
    }

    #[test]
    fn the_categories_are_in_the_order_people_reach_for_them_and_have_unique_ids() {
        let ids: Vec<&str> = CATEGORIES.iter().map(|c| c.id).collect();
        assert_eq!(&ids[..5], ["general", "appearance", "performance", "sound", "privacy"]);
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
    }

    #[test]
    fn performance_privacy_sound_and_startup_hold_what_their_names_say() {
        let r = root();
        let paths = |id: &str| paths_of(CATEGORIES.iter().find(|c| c.id == id).unwrap(), &r);
        assert!(paths("performance").contains(&"live.runtime".to_string()) && paths("performance").contains(&"live.gpu".to_string()) && paths("performance").contains(&"window.gpu".to_string()));
        assert!(paths("privacy").contains(&"remote_control.token".to_string()) && paths("privacy").contains(&"remote_control.advertise".to_string()) && paths("privacy").contains(&"scan.backends".to_string()));
        assert!(paths("sound").contains(&"sound.sources".to_string()));
        assert!(paths("startup").contains(&"startup.launch_at_login".to_string()) && paths("startup").contains(&"daemon.run_alone_after_secs".to_string()));
        assert!(paths("remote_control").contains(&"remote_control.computers".to_string()));
    }
}
