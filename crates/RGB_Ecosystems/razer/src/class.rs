//! What kind of Razer device something is, from its name.

use crate::chroma::Kind;

/// A device's role, which decides how it is lit and described.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Keyboard,
    Mouse,
    Mousepad,
    Keypad,
    Headset,
    Speakers,
    /// Chroma accessories: light strips, Base Station, Charging Pad, Chroma HDK, ...
    Accessory,
    Other,
}

impl Class {
    /// Chroma REST endpoint this device is driven through, if any.
    pub fn chroma_kind(self) -> Option<Kind> {
        match self {
            Class::Keyboard => Some(Kind::Keyboard),
            Class::Mouse => Some(Kind::Mouse),
            Class::Mousepad => Some(Kind::Mousepad),
            Class::Keypad => Some(Kind::Keypad),
            Class::Headset => Some(Kind::Headset),
            Class::Speakers | Class::Accessory => Some(Kind::ChromaLink),
            Class::Other => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Class::Keyboard => "keyboard",
            Class::Mouse => "mouse",
            Class::Mousepad => "mousepad",
            Class::Keypad => "keypad",
            Class::Headset => "headset",
            Class::Speakers => "speakers",
            Class::Accessory => "accessory",
            Class::Other => "device",
        }
    }

    /// OpenRazer's `getDeviceType` strings.
    pub fn from_openrazer(kind: &str, name: &str) -> Class {
        match kind {
            "keyboard" => Class::Keyboard,
            "mouse" => Class::Mouse,
            "mousemat" => Class::Mousepad,
            "keypad" => Class::Keypad,
            "headphones" => Class::Headset,
            // OpenRazer files speakers, Base Station and strips as "accessory"; the name says which
            _ => match Class::from_name(name) {
                Class::Other => Class::Accessory,
                c => c,
            },
        }
    }

    /// Best guess from a product name such as "Razer BlackWidow V3 Pro".
    pub fn from_name(name: &str) -> Class {
        let n = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
        if has(&["blackwidow", "huntsman", "ornata", "cynosa", "deathstalker", "anansi", "turret", "pro type", "keyboard"]) {
            Class::Keyboard
        } else if has(&["tartarus", "orbweaver", "keypad", "nostromo"]) {
            Class::Keypad
        } else if has(&["goliathus", "firefly", "strider", "mouse mat", "mousemat", "mouse pad", "mousepad"]) {
            Class::Mousepad
        } else if has(&["kraken", "hammerhead", "barracuda", "blackshark", "opus", "headset", "headphone"]) {
            Class::Headset
        } else if has(&["nommo", "leviathan", "speaker", "audio"]) {
            Class::Speakers
        } else if has(&["deathadder", "viper", "basilisk", "naga", "mamba", "abyssus", "orochi", "lancehead", "diamondback", "ouroboros", "taipan", "imperator", "atheris", "cobra", "pro click", "mouse"]) {
            Class::Mouse
        } else if has(&["base station", "charging pad", "chroma hdk", "chroma mug", "laptop stand", "light strip", "ripsaw", "stargazer", "kiyo", "core"]) {
            Class::Accessory
        } else {
            Class::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_product_names_land_in_the_right_class() {
        for (name, want) in [
            ("Razer BlackWidow V3 Pro", Class::Keyboard),
            ("Razer Huntsman Mini", Class::Keyboard),
            ("Razer Viper 8KHz", Class::Mouse),
            ("Razer Naga V2 Pro", Class::Mouse),
            ("Razer DeathAdder V2", Class::Mouse),
            ("Razer Nommo Chroma", Class::Speakers),
            ("Razer Kraken V3", Class::Headset),
            ("Razer Firefly V2", Class::Mousepad),
            ("Razer Tartarus Pro", Class::Keypad),
            ("Razer Base Station V2 Chroma", Class::Accessory),
            ("Razer Something New", Class::Other),
        ] {
            assert_eq!(Class::from_name(name), want, "{name}");
        }
        assert_eq!(Class::from_openrazer("accessory", "Razer Nommo Chroma"), Class::Speakers);
        assert_eq!(Class::from_openrazer("accessory", "Razer Something"), Class::Accessory);
        assert_eq!(Class::from_openrazer("mousemat", "x"), Class::Mousepad);
        assert_eq!(Class::Speakers.chroma_kind(), Some(Kind::ChromaLink));
    }
}
