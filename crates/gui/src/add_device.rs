//! "Add device": putting hardware that is not wired to this PC on the canvas by its address.
//!
//! Lights on the network (a NightDriver strip, a WLED controller, a Twinkly string, a Home Assistant server...) cannot always be found by
//! scanning (another subnet, a VLAN, a firewall, a device that does not announce itself), so the user can say where they are. What each
//! ecosystem needs is **data** in [`ecosystems`]: the fields to ask for with defaults taken from the backend crates, and how the answers
//! become a configuration entry. The window draws a form from that table, so a new ecosystem is one more entry here and no new interface.
//!
//! [`add`] does the work: validates the answers, asks the device what it can say about itself (a NightDriver's LED count comes from its own web
//! page), checks that something answers, builds the device, and saves the entry to the configuration so the device is there next time.

use backends::nightdriver;
use config::{Config, Devices};
use rgb::Device;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

pub type Values = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An address or a name.
    Host,
    Text,
    /// A TCP/UDP port.
    Port,
    /// A whole number.
    Count,
    /// Typed but not shown.
    Secret,
    /// One of `Field::options`.
    Choice,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub default: String,
    pub required: bool,
    pub hint: &'static str,
    pub options: &'static [&'static str],
}

impl Field {
    fn new(key: &'static str, label: &'static str, kind: Kind) -> Field {
        Field { key, label, kind, default: String::new(), required: false, hint: "", options: &[] }
    }

    fn required(mut self) -> Field {
        self.required = true;
        self
    }

    fn default(mut self, v: impl ToString) -> Field {
        self.default = v.to_string();
        self
    }

    fn hint(mut self, h: &'static str) -> Field {
        self.hint = h;
        self
    }

    fn options(mut self, o: &'static [&'static str]) -> Field {
        self.options = o;
        self
    }
}

#[derive(Clone)]
pub struct Ecosystem {
    pub id: &'static str,
    pub name: &'static str,
    pub blurb: &'static str,
    pub fields: Vec<Field>,
    /// Check that something is listening on `host:port` (TCP) before adding; for protocols that are UDP there is nothing to check.
    pub tcp_check: bool,
    apply: fn(&Values, &mut Devices) -> Result<(), String>,
}

impl Ecosystem {
    pub fn defaults(&self) -> Values {
        self.fields.iter().map(|f| (f.key.to_string(), f.default.clone())).collect()
    }

    /// Puts the answers into `devices` as this ecosystem's entry.
    pub fn apply(&self, values: &Values, devices: &mut Devices) -> Result<(), String> {
        (self.apply)(values, devices)
    }
}

fn get<'a>(v: &'a Values, key: &str) -> &'a str {
    v.get(key).map(|s| s.trim()).unwrap_or("")
}

fn host(v: &Values, key: &str) -> Result<String, String> {
    let h = get(v, key);
    if h.is_empty() {
        return Err("an address is needed (an IP address or a host name)".into());
    }
    if h.contains(char::is_whitespace) || h.contains('/') {
        return Err(format!("`{h}` is not an address: leave out spaces and slashes (and `http://`)"));
    }
    Ok(h.trim_start_matches('[').trim_end_matches(']').to_string())
}

/// A whole number typed as a number or a sum (`4000 + 1`), for a port or a count.
fn whole(text: &str) -> Option<u64> {
    let x = crate::calc::eval(text).ok()?;
    (x >= 0.0 && x.fract().abs() < 1e-9 && x < 1.0e15).then_some(x as u64)
}

fn port(v: &Values, key: &str) -> Result<Option<u16>, String> {
    match get(v, key) {
        "" => Ok(None),
        p => whole(p).and_then(|n| u16::try_from(n).ok()).filter(|p| *p != 0).map(Some).ok_or_else(|| format!("`{p}` is not a port (1 to 65535)")),
    }
}

fn count(v: &Values, key: &str, what: &str) -> Result<Option<usize>, String> {
    match get(v, key) {
        "" => Ok(None),
        n => whole(n).filter(|n| *n > 0).map(|n| Some(n as usize)).ok_or_else(|| format!("{what}: `{n}` is not a whole number above zero")),
    }
}

fn text(v: &Values, key: &str, what: &str) -> Result<String, String> {
    match get(v, key) {
        "" => Err(format!("{what} is needed")),
        t => Ok(t.to_string()),
    }
}

fn optional(v: &Values, key: &str) -> Option<String> {
    Some(get(v, key)).filter(|s| !s.is_empty()).map(str::to_string)
}

fn light(v: &Values) -> Result<config::LightEntry, String> {
    Ok(config::LightEntry { host: host(v, "host")?, port: port(v, "port")?, name: optional(v, "name") })
}

/// Every ecosystem that can be added by address. Defaults come from the backend crates, not from here.
pub fn ecosystems() -> Vec<Ecosystem> {
    let name = || Field::new("name", "Name", Kind::Text).hint("optional");
    let host_field = || Field::new("host", "IP address", Kind::Host).required().hint("192.168.1.50");
    let web_default = backends::wled::WledConfig::new("").http_port;
    vec![
        Ecosystem {
            id: "nightdriver",
            name: "NightDriver strip",
            blurb: "A NightDriverStrip on the network. The LED count is read from the device's web page when left empty.",
            fields: vec![
                host_field(),
                Field::new("port", "Data port", Kind::Port).default(nightdriver::DEFAULT_PORT),
                Field::new("leds", "LEDs", Kind::Count).hint("empty: ask the device"),
                Field::new("width", "Matrix width", Kind::Count).hint("panels only"),
                Field::new("height", "Matrix height", Kind::Count).hint("panels only"),
                Field::new("web_port", "Web page port", Kind::Port).default(web_default).hint("used to read the LED count"),
                name(),
            ],
            tcp_check: true,
            apply: |v, d| {
                let (leds, width, height) = (count(v, "leds", "LEDs")?, count(v, "width", "Matrix width")?, count(v, "height", "Matrix height")?);
                if width.is_some() != height.is_some() {
                    return Err("a matrix needs both a width and a height".into());
                }
                d.nightdriver.push(config::NightDriverEntry { host: host(v, "host")?, port: port(v, "port")?, name: optional(v, "name"), leds, width, height });
                Ok(())
            },
        },
        Ecosystem {
            id: "wled",
            name: "WLED",
            blurb: "A WLED controller (strips and 2D matrices), streamed to over DDP.",
            fields: vec![host_field(), Field::new("port", "Web port", Kind::Port).default(web_default), Field::new("leds", "LEDs", Kind::Count).hint("empty: ask the device"), name()],
            tcp_check: true,
            apply: |v, d| {
                d.wled.push(config::WledEntry { host: host(v, "host")?, port: port(v, "port")?, name: optional(v, "name"), leds: count(v, "leds", "LEDs")?, width: None, height: None });
                Ok(())
            },
        },
        Ecosystem {
            id: "openrgb",
            name: "OpenRGB server",
            blurb: "The SDK server of an OpenRGB application on another computer: everything it controls.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::openrgb::DEFAULT_PORT)],
            tcp_check: true,
            apply: |v, d| {
                d.openrgb.push(config::OpenRgbEntry { host: host(v, "host")?, port: port(v, "port")?.unwrap_or(backends::openrgb::DEFAULT_PORT) });
                Ok(())
            },
        },
        Ecosystem {
            id: "remote",
            name: "Remote Control (another Spectrify)",
            blurb: "The lights of another computer running Spectrify with Remote Control allowed. They are drawn on this canvas and what they show is computed here.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::remote::DEFAULT_PORT), Field::new("token", "Token", Kind::Text).hint("only if the slave has one"), name()],
            tcp_check: true,
            apply: |v, d| {
                d.remote.push(config::RemoteEntry { host: host(v, "host")?, port: port(v, "port")?, name: optional(v, "name"), token: optional(v, "token") });
                Ok(())
            },
        },
        Ecosystem {
            id: "twinkly",
            name: "Twinkly",
            blurb: "A Twinkly string of lights.",
            fields: vec![host_field(), Field::new("port", "Web port", Kind::Port).default(web_default), name()],
            tcp_check: true,
            apply: |v, d| {
                d.twinkly.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "wiz",
            name: "WiZ bulb",
            blurb: "A Philips WiZ bulb or strip (local control, UDP).",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::wiz::PORT), name()],
            tcp_check: false,
            apply: |v, d| {
                d.wiz.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "yeelight",
            name: "Yeelight",
            blurb: "A Yeelight bulb or strip with LAN control switched on in its app.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::yeelight::PORT), name()],
            tcp_check: true,
            apply: |v, d| {
                d.yeelight.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "elgato",
            name: "Elgato light",
            blurb: "An Elgato Key Light or Light Strip.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::elgato::PORT), name()],
            tcp_check: true,
            apply: |v, d| {
                d.elgato.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "govee",
            name: "Govee",
            blurb: "A Govee light with LAN control switched on.",
            fields: vec![host_field(), name()],
            tcp_check: false,
            apply: |v, d| {
                d.govee.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "lifx",
            name: "LIFX",
            blurb: "A LIFX bulb, strip or beam.",
            fields: vec![host_field(), name()],
            tcp_check: false,
            apply: |v, d| {
                d.lifx.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "kasa",
            name: "TP-Link Kasa",
            blurb: "A Kasa colour bulb or light strip.",
            fields: vec![host_field(), name()],
            tcp_check: true,
            apply: |v, d| {
                d.kasa.push(light(v)?);
                Ok(())
            },
        },
        Ecosystem {
            id: "hyperion",
            name: "Hyperion / HyperHDR",
            blurb: "A Hyperion server used as an output.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::hyperion::PORT), name()],
            tcp_check: true,
            apply: |v, d| {
                d.hyperion.push(config::HyperionEntry { host: host(v, "host")?, name: optional(v, "name"), port: port(v, "port")?, width: None, height: None, priority: None });
                Ok(())
            },
        },
        Ecosystem {
            id: "nanoleaf",
            name: "Nanoleaf",
            blurb: "A Nanoleaf controller. Hold its power button for 5-7 seconds and create a token first.",
            fields: vec![host_field(), Field::new("token", "Auth token", Kind::Secret).required(), name()],
            tcp_check: true,
            apply: |v, d| {
                d.nanoleaf.push(config::NanoleafEntry { host: host(v, "host")?, token: text(v, "token", "the auth token")?, name: optional(v, "name") });
                Ok(())
            },
        },
        Ecosystem {
            id: "hue",
            name: "Philips Hue bridge",
            blurb: "A Hue bridge and its application key (press the link button, then register).",
            fields: vec![host_field(), Field::new("key", "Application key", Kind::Secret).required()],
            tcp_check: false,
            apply: |v, d| {
                d.hue.push(config::HueEntry { host: host(v, "host")?, key: text(v, "key", "the application key")?, ..Default::default() });
                Ok(())
            },
        },
        Ecosystem {
            id: "homeassistant",
            name: "Home Assistant",
            blurb: "Every light a Home Assistant server has. Needs a long-lived access token.",
            fields: vec![Field::new("url", "Server URL", Kind::Text).required().default("http://homeassistant.local:8123"), Field::new("token", "Access token", Kind::Secret).required()],
            tcp_check: false,
            apply: |v, d| {
                let url = text(v, "url", "the server URL")?;
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("the URL should start with http:// or https://".into());
                }
                d.homeassistant.push(config::HomeAssistantEntry { url, token: text(v, "token", "the access token")?, entities: Vec::new() });
                Ok(())
            },
        },
        Ecosystem {
            id: "osc",
            name: "OSC receiver",
            blurb: "Anything listening for Open Sound Control (TouchDesigner, Resolume, a microcontroller): one message per LED.",
            fields: vec![host_field(), Field::new("port", "Port", Kind::Port).default(backends::osc::DEFAULT_PORT), Field::new("address", "OSC address", Kind::Text).required().default("/spectrify/led"), Field::new("leds", "LEDs", Kind::Count).required().default(60), name()],
            tcp_check: false,
            apply: |v, d| {
                d.osc.push(config::OscEntry {
                    name: optional(v, "name").unwrap_or_else(|| format!("OSC {}", get(v, "host"))),
                    host: host(v, "host")?,
                    port: port(v, "port")?,
                    address: text(v, "address", "the OSC address")?,
                    leds: count(v, "leds", "LEDs")?.ok_or("the number of LEDs is needed")?,
                    layout: None,
                    ints: false,
                });
                Ok(())
            },
        },
        Ecosystem {
            id: "tuya",
            name: "Tuya / Smart Life",
            blurb: "A Tuya colour bulb on the local network. The local key comes from the Tuya cloud.",
            fields: vec![host_field(), Field::new("device_id", "Device id", Kind::Text).required(), Field::new("local_key", "Local key", Kind::Secret).required(), Field::new("version", "Protocol", Kind::Choice).default("3.3").options(&["3.3", "3.4", "3.5"]), name()],
            tcp_check: true,
            apply: |v, d| {
                d.tuya.push(config::TuyaEntry {
                    name: optional(v, "name").unwrap_or_else(|| format!("Tuya {}", get(v, "host"))),
                    host: host(v, "host")?,
                    device_id: text(v, "device_id", "the device id")?,
                    local_key: text(v, "local_key", "the local key")?,
                    version: optional(v, "version"),
                });
                Ok(())
            },
        },
        Ecosystem {
            id: "pixelblaze",
            name: "Pixelblaze",
            blurb: "A Pixelblaze as colour zones (install the generated pattern on it once).",
            fields: vec![host_field(), Field::new("zones", "Zones", Kind::Count).required().default(4), name()],
            tcp_check: true,
            apply: |v, d| {
                d.pixelblaze.push(config::PixelblazeEntry { name: optional(v, "name").unwrap_or_else(|| format!("Pixelblaze {}", get(v, "host"))), host: host(v, "host")?, zones: count(v, "zones", "Zones")?.ok_or("the number of zones is needed")?, pattern_id: None });
                Ok(())
            },
        },
        Ecosystem {
            id: "dmx",
            name: "sACN / Art-Net pixels",
            blurb: "A pixel controller or DMX node that takes sACN (E1.31) or Art-Net.",
            fields: vec![
                Field::new("name", "Name", Kind::Text).required(),
                Field::new("protocol", "Protocol", Kind::Choice).default("sacn").options(&["sacn", "artnet"]),
                Field::new("dest", "Address", Kind::Host).hint("empty: sACN multicast"),
                Field::new("pixels", "Pixels", Kind::Count).required().default(300),
                Field::new("first_universe", "First universe", Kind::Count).default(1),
            ],
            tcp_check: false,
            apply: |v, d| {
                let protocol = get(v, "protocol");
                if !["sacn", "artnet"].contains(&protocol) {
                    return Err("the protocol is sacn or artnet".into());
                }
                let dest = match (get(v, "dest"), protocol) {
                    ("", _) => None,
                    (a, "artnet") if !a.contains(':') => Some(format!("{a}:{}", backends::dmx::ARTNET_PORT)),
                    (a, _) if !a.contains(':') => Some(format!("{a}:{}", backends::dmx::SACN_PORT)),
                    (a, _) => Some(a.to_string()),
                };
                d.dmx.push(config::DmxEntry {
                    name: text(v, "name", "a name")?,
                    protocol: protocol.to_string(),
                    dest,
                    first_universe: count(v, "first_universe", "First universe")?.unwrap_or(1) as u16,
                    pixels: count(v, "pixels", "Pixels")?.ok_or("the number of pixels is needed")?,
                    width: None,
                    height: None,
                    order: None,
                });
                Ok(())
            },
        },
    ]
}

pub fn find(id: &str) -> Option<Ecosystem> {
    ecosystems().into_iter().find(|e| e.id == id)
}

/// Adds `incoming` to what is configured: array entries are appended unless already there, switches are turned on, nothing is removed. Done on
/// the JSON form so that an ecosystem added to the configuration later needs no change here.
pub fn merge_devices(into: &mut Devices, incoming: &Devices) -> Result<(), String> {
    let mut base = serde_json::to_value(&*into).map_err(|e| e.to_string())?;
    let new = serde_json::to_value(incoming).map_err(|e| e.to_string())?;
    let (Some(b), Some(n)) = (base.as_object_mut(), new.as_object()) else { return Err("devices are not an object".into()) };
    for (key, value) in n {
        match (b.get_mut(key), value) {
            (Some(serde_json::Value::Array(have)), serde_json::Value::Array(add)) => {
                for item in add {
                    if !have.contains(item) {
                        have.push(item.clone());
                    }
                }
            }
            (Some(slot), serde_json::Value::Bool(true)) => *slot = serde_json::Value::Bool(true),
            (Some(slot @ serde_json::Value::Null), v) if !v.is_null() => *slot = v.clone(),
            (None, v) => {
                b.insert(key.clone(), v.clone());
            }
            _ => {}
        }
    }
    *into = serde_json::from_value(base).map_err(|e| e.to_string())?;
    Ok(())
}

/// `devices` plus whatever the saved configuration has (devices added by address since it was read).
pub fn with_saved(mut devices: Devices) -> Devices {
    if let Some(saved) = Config::default_path().ok().and_then(|p| Config::load(&p).ok()) {
        let _ = merge_devices(&mut devices, &saved.devices);
    }
    devices
}

/// Whether something accepts a connection at `host:port`.
pub async fn reachable(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    match tokio::time::timeout(timeout, tokio::net::TcpStream::connect((host, port))).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("could not connect to {host}:{port}: {e}")),
        Err(_) => Err(format!("{host}:{port} did not answer within {} seconds", timeout.as_secs_f32().round())),
    }
}

/// A NightDriver without an LED count: its own web page knows it.
async fn resolve_nightdriver(values: &mut Values) -> Result<(), String> {
    let has_size = !get(values, "leds").is_empty() || (!get(values, "width").is_empty() && !get(values, "height").is_empty());
    if has_size {
        return Ok(());
    }
    let h = host(values, "host")?;
    let web = port(values, "web_port")?.unwrap_or(80);
    let page = nightdriver::fetch_static(&h, web).await.ok_or_else(|| format!("could not read the LED count from http://{h}:{web}/statistics/static; type the LED count in"))?;
    let found = nightdriver::config_from_static(&h, &page).ok_or_else(|| format!("http://{h}:{web} does not look like NightDriver firmware; type the LED count in if it is"))?;
    match found.channels.first() {
        Some(&(w, 1)) => values.insert("leds".into(), w.to_string()),
        Some(&(w, h)) => {
            values.insert("width".into(), w.to_string());
            values.insert("height".into(), h.to_string())
        }
        None => return Err("the device reported no LEDs".into()),
    };
    Ok(())
}

impl std::fmt::Debug for Added {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Added").field("devices", &self.devices.iter().map(|d| d.info().id.clone()).collect::<Vec<_>>()).finish()
    }
}

pub struct Added {
    pub devices: Vec<Box<dyn Device>>,
    /// The entry that was saved to the configuration.
    pub entry: Devices,
}

/// Adds a device by address: validate, resolve what the device can say, check it answers, build it, and save it (`save_to`, normally the
/// configuration file) so it comes back next time.
pub async fn add(eco: &Ecosystem, mut values: Values, timeout: Duration, save_to: Option<&Path>) -> Result<Added, String> {
    for f in &eco.fields {
        if f.required && get(&values, f.key).is_empty() {
            return Err(format!("{} is needed", f.label));
        }
        if f.kind == Kind::Choice && !get(&values, f.key).is_empty() && !f.options.contains(&get(&values, f.key)) {
            return Err(format!("{}: choose one of {}", f.label, f.options.join(", ")));
        }
    }
    if eco.id == "nightdriver" {
        // check first so a typo in the address says so, rather than a missing LED count
        let (h, p) = (host(&values, "host")?, port(&values, "port")?.unwrap_or(nightdriver::DEFAULT_PORT));
        reachable(&h, p, timeout).await?;
        resolve_nightdriver(&mut values).await?;
    } else if eco.tcp_check {
        if let (Ok(h), Ok(Some(p))) = (host(&values, "host"), port(&values, "port")) {
            reachable(&h, p, timeout).await?;
        }
    }
    let mut entry = Devices::default();
    eco.apply(&values, &mut entry)?;
    let devices = registry::build(&entry).devices(timeout).await;
    if devices.is_empty() {
        return Err(format!("{} gave no device at that address (check the address and that the device is on)", eco.name));
    }
    if let Some(path) = save_to {
        let mut cfg = Config::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
        merge_devices(&mut cfg.devices, &entry)?;
        cfg.save(path).map_err(|e| format!("could not save {}: {e}", path.display()))?;
    }
    Ok(Added { devices, entry })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers a table row would need, for any ecosystem: a value for each required field.
    fn sample(eco: &Ecosystem) -> Values {
        let mut v = eco.defaults();
        for f in &eco.fields {
            if v.get(f.key).map_or(true, |x| x.is_empty()) && (f.required || f.key == "host") {
                v.insert(f.key.to_string(), match f.kind {
                    Kind::Host => "10.0.0.5".into(),
                    Kind::Count => "30".into(),
                    Kind::Port => "9000".into(),
                    _ => "x".into(),
                });
            }
        }
        v
    }

    #[test]
    fn every_ecosystem_turns_sensible_answers_into_a_configuration_entry() {
        for eco in ecosystems() {
            let mut d = Devices::default();
            eco.apply(&sample(&eco), &mut d).unwrap_or_else(|e| panic!("{}: {e}", eco.id));
            assert_ne!(serde_json::to_value(&d).unwrap(), serde_json::to_value(Devices::default()).unwrap(), "{} added nothing", eco.id);
        }
        let ids: Vec<_> = ecosystems().iter().map(|e| e.id).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "ids are unique");
    }

    #[test]
    fn defaults_come_from_the_backend_crates() {
        let nd = find("nightdriver").unwrap();
        assert_eq!(nd.defaults()["port"], nightdriver::DEFAULT_PORT.to_string());
        assert_eq!(find("openrgb").unwrap().defaults()["port"], backends::openrgb::DEFAULT_PORT.to_string());
        assert_eq!(find("wiz").unwrap().defaults()["port"], backends::wiz::PORT.to_string());
        assert_eq!(find("hyperion").unwrap().defaults()["port"], backends::hyperion::PORT.to_string());
    }

    #[test]
    fn the_nightdriver_form_takes_an_address_and_a_port() {
        let eco = find("nightdriver").unwrap();
        let mut v = eco.defaults();
        v.insert("host".into(), "192.168.1.198".into());
        v.insert("port".into(), "4999".into());
        v.insert("leds".into(), "322".into());
        let mut d = Devices::default();
        eco.apply(&v, &mut d).unwrap();
        assert_eq!((d.nightdriver[0].host.as_str(), d.nightdriver[0].port, d.nightdriver[0].leds), ("192.168.1.198", Some(4999), Some(322)));
    }

    #[test]
    fn sums_are_worked_out_in_ports_and_counts() {
        let eco = find("nightdriver").unwrap();
        let mut v = eco.defaults();
        v.insert("host".into(), "10.0.0.2".into());
        v.insert("port".into(), "4000 + 999".into());
        v.insert("leds".into(), "144 * 2 + 34".into());
        let mut d = Devices::default();
        eco.apply(&v, &mut d).unwrap();
        assert_eq!((d.nightdriver[0].port, d.nightdriver[0].leds), (Some(4999), Some(322)));
        v.insert("leds".into(), "7 / 2".into());
        assert!(eco.apply(&v, &mut Devices::default()).is_err(), "3.5 LEDs is not a count");
        v.insert("leds".into(), "2 - 5".into());
        assert!(eco.apply(&v, &mut Devices::default()).is_err());
    }

    #[test]
    fn bad_answers_are_refused_with_a_reason() {
        let eco = find("nightdriver").unwrap();
        let try_with = |k: &str, val: &str| {
            let mut v = eco.defaults();
            v.insert("host".into(), "10.0.0.2".into());
            v.insert(k.into(), val.into());
            eco.apply(&v, &mut Devices::default())
        };
        assert!(try_with("host", "").unwrap_err().contains("address"));
        assert!(try_with("host", "http://10.0.0.2").unwrap_err().contains("not an address"));
        assert!(try_with("host", "has space").is_err());
        assert!(try_with("port", "70000").unwrap_err().contains("not a port"));
        assert!(try_with("port", "0").is_err());
        assert!(try_with("leds", "abc").unwrap_err().contains("LEDs"));
        assert!(try_with("width", "8").unwrap_err().contains("width and a height"));
        assert!(find("homeassistant").unwrap().apply(&[("url".to_string(), "hass:8123".to_string()), ("token".to_string(), "t".to_string())].into_iter().collect(), &mut Devices::default()).is_err());
        assert!(find("dmx").unwrap().apply(&[("name".to_string(), "n".to_string()), ("protocol".to_string(), "pigeon".to_string()), ("pixels".to_string(), "3".to_string())].into_iter().collect(), &mut Devices::default()).is_err());
    }

    #[test]
    fn dmx_gets_the_protocols_port_when_only_an_address_is_given() {
        let eco = find("dmx").unwrap();
        let mut v = sample(&eco);
        v.insert("dest".into(), "10.0.0.9".into());
        v.insert("protocol".into(), "artnet".into());
        let mut d = Devices::default();
        eco.apply(&v, &mut d).unwrap();
        assert_eq!(d.dmx[0].dest.as_deref(), Some(format!("10.0.0.9:{}", backends::dmx::ARTNET_PORT).as_str()));
    }

    #[test]
    fn merging_appends_new_entries_and_never_duplicates_or_removes() {
        let eco = find("wiz").unwrap();
        let mut have = Devices::default();
        eco.apply(&sample(&eco), &mut have).unwrap();
        let mut more = Devices::default();
        eco.apply(&sample(&eco), &mut more).unwrap();
        let mut other = sample(&eco);
        other.insert("host".into(), "10.0.0.77".into());
        eco.apply(&other, &mut more).unwrap();
        more.linux_leds = true;
        merge_devices(&mut have, &more).unwrap();
        assert_eq!(have.wiz.len(), 2, "the one already there is not doubled");
        assert!(have.linux_leds);
        merge_devices(&mut have, &Devices::default()).unwrap();
        assert_eq!(have.wiz.len(), 2, "merging nothing removes nothing");
    }

    #[tokio::test]
    async fn adding_a_nightdriver_reads_its_led_count_and_remembers_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // a fake strip: its web page and its data port
        let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let data = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (web_port, data_port) = (web.local_addr().unwrap().port(), data.local_addr().unwrap().port());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = web.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut b = [0u8; 512];
                    let _ = s.read(&mut b).await;
                    let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n{\"MATRIX_WIDTH\":144,\"MATRIX_HEIGHT\":1,\"CONFIGURED_MATRIX_WIDTH\":144,\"CONFIGURED_MATRIX_HEIGHT\":1,\"CONFIGURED_NUM_LEDS\":144}").await;
                });
            }
        });
        tokio::spawn(async move {
            loop {
                let _ = data.accept().await;
            }
        });
        let path = std::env::temp_dir().join(format!("add-device-{}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        let eco = find("nightdriver").unwrap();
        let mut v = eco.defaults();
        v.insert("host".into(), "127.0.0.1".into());
        v.insert("port".into(), data_port.to_string());
        v.insert("web_port".into(), web_port.to_string());
        let added = add(&eco, v.clone(), Duration::from_secs(2), Some(&path)).await.unwrap();
        assert_eq!(added.devices.len(), 1);
        assert_eq!(added.devices[0].info().id, format!("nightdriver:127.0.0.1:{data_port}"));
        assert_eq!(added.devices[0].info().channels[0].shape, rgb::Shape::strip(144), "the count came from the device");
        let saved = Config::load(&path).unwrap();
        assert_eq!((saved.devices.nightdriver.len(), saved.devices.nightdriver[0].leds, saved.devices.nightdriver[0].port), (1, Some(144), Some(data_port)));
        // adding the same device again does not duplicate the saved entry
        add(&eco, v.clone(), Duration::from_secs(2), Some(&path)).await.unwrap();
        assert_eq!(Config::load(&path).unwrap().devices.nightdriver.len(), 1);
        // nothing listening: a clear error, and nothing saved
        let mut dead = v;
        dead.insert("port".into(), "1".into());
        let err = add(&eco, dead, Duration::from_millis(500), Some(&path)).await.err().unwrap();
        assert!(err.contains("127.0.0.1:1"), "{err}");
        assert_eq!(Config::load(&path).unwrap().devices.nightdriver.len(), 1);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn missing_required_answers_and_unknown_choices_are_caught_before_any_network() {
        let eco = find("tuya").unwrap();
        let mut v = eco.defaults();
        v.insert("host".into(), "10.0.0.8".into());
        assert!(add(&eco, v.clone(), Duration::from_millis(100), None).await.unwrap_err().contains("Device id"));
        v.insert("device_id".into(), "d".into());
        v.insert("local_key".into(), "0123456789abcdef".into());
        v.insert("version".into(), "9.9".into());
        assert!(add(&eco, v, Duration::from_millis(100), None).await.unwrap_err().contains("choose one of"));
    }
}
