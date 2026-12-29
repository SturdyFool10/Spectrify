//! Turns the `devices` section of the configuration into a backend registry.

use backends::{coolers, corsair, dmx, dynamic_lighting, elgato, govee, gpu, hid, homeassistant, hue, hyperion, laptops, lifx, linux_leds, logitech, matter, midi, motherboard, mqtt, nanoleaf, nightdriver, openrgb, osc, pixelblaze, razer, remote, serial, steelseries, tplink, tuya, twinkly, wiz, wled, wooting, yeelight};
use config::Devices;
use rgb::{ColorOrder, Registry};
use std::net::{IpAddr, SocketAddr};
use tracing::warn;

fn order(s: &Option<String>) -> ColorOrder {
    match s.as_deref().map(str::to_lowercase).as_deref() {
        Some("rbg") => ColorOrder::Rbg,
        Some("grb") => ColorOrder::Grb,
        Some("gbr") => ColorOrder::Gbr,
        Some("brg") => ColorOrder::Brg,
        Some("bgr") => ColorOrder::Bgr,
        _ => ColorOrder::Rgb,
    }
}

fn ip(host: &str, what: &str) -> Option<IpAddr> {
    host.parse().map_err(|_| warn!(host, "{what} needs an IP address")).ok()
}

pub fn build(d: &Devices) -> Registry {
    let mut r = Registry::new();

    let nd: Vec<_> = d
        .nightdriver
        .iter()
        .filter_map(|e| {
            let name = e.name.clone().unwrap_or_else(|| e.host.clone());
            let made = match (e.width, e.height, e.leds) {
                (Some(w), Some(h), _) => Some(nightdriver::NightDriverConfig::matrix(name, e.host.clone(), w, h)),
                (_, _, Some(n)) => Some(nightdriver::NightDriverConfig::strip(name, e.host.clone(), n)),
                _ => {
                    warn!(host = %e.host, "a NightDriver entry needs `leds` or `width` and `height`");
                    None
                }
            };
            made.map(|c| nightdriver::NightDriverConfig { port: e.port.unwrap_or(c.port), ..c })
        })
        .collect();
    if !nd.is_empty() || d.discover_lan {
        r.add(nightdriver::NightDriverBackend { devices: nd, auto: d.discover_lan });
    }

    if !d.remote.is_empty() || d.remote_auto {
        r.add(remote::RemoteBackend {
            hosts: d.remote.iter().map(|e| remote::RemoteConfig { host: e.host.clone(), port: e.port.unwrap_or(remote::DEFAULT_PORT), token: e.token.clone(), name: e.name.clone() }).collect(),
            auto: d.remote_auto,
            token: d.remote_token.clone(),
        });
    }

    if !d.openrgb.is_empty() {
        r.add(openrgb::OpenRgbBackend { servers: d.openrgb.iter().map(|e| openrgb::OpenRgbConfig { host: e.host.clone(), port: e.port, ..Default::default() }).collect() });
    }

    if !d.wled.is_empty() || d.discover_lan {
        r.add(wled::WledBackend {
            auto: d.discover_lan,
            devices: d
                .wled
                .iter()
                .map(|e| wled::WledConfig { http_port: e.port.unwrap_or(80), name: e.name.clone(), leds: e.leds.or(e.width.zip(e.height).map(|(w, h)| w * h)), matrix: e.width.zip(e.height), ..wled::WledConfig::new(e.host.clone()) })
                .collect(),
        });
    }

    let mut wiz_backend = wiz::WizBackend { devices: vec![], broadcast: d.discover_lan.then(|| SocketAddr::from(([255, 255, 255, 255], wiz::PORT))) };
    wiz_backend.devices = d.wiz.iter().filter_map(|e| Some(wiz::WizConfig { name: e.name.clone().unwrap_or_else(|| format!("WiZ {}", e.host)), addr: SocketAddr::new(ip(&e.host, "WiZ")?, e.port.unwrap_or(wiz::PORT)) })).collect();
    if !wiz_backend.devices.is_empty() || wiz_backend.broadcast.is_some() {
        r.add(wiz_backend);
    }

    let mut govee_backend = govee::GoveeBackend::default();
    govee_backend.devices = d.govee.iter().filter_map(|e| Some(govee::GoveeConfig::new(e.name.clone().unwrap_or_else(|| format!("Govee {}", e.host)), ip(&e.host, "Govee")?))).collect();
    if !d.discover_lan {
        govee_backend.scan_target = None;
    }
    if !govee_backend.devices.is_empty() || govee_backend.scan_target.is_some() {
        r.add(govee_backend);
    }

    if !d.yeelight.is_empty() || d.discover_lan {
        r.add(yeelight::YeelightBackend {
            auto: d.discover_lan,
            devices: d.yeelight.iter().filter_map(|e| Some(yeelight::YeelightConfig::new(e.name.clone().unwrap_or_else(|| format!("Yeelight {}", e.host)), SocketAddr::new(ip(&e.host, "Yeelight")?, e.port.unwrap_or(yeelight::PORT))))).collect(),
        });
    }

    if !d.elgato.is_empty() || d.discover_lan {
        r.add(elgato::ElgatoBackend { auto: d.discover_lan, devices: d.elgato.iter().map(|e| elgato::ElgatoConfig { name: e.name.clone(), port: e.port.unwrap_or(elgato::PORT), ..elgato::ElgatoConfig::new(e.host.clone()) }).collect() });
    }

    if !d.dmx.is_empty() {
        r.add(dmx::DmxBackend {
            devices: d
                .dmx
                .iter()
                .filter_map(|e| {
                    let dest = e.dest.as_deref().map(|s| s.parse::<SocketAddr>().map_err(|_| warn!(dest = s, "DMX `dest` must be host:port")).ok()).unwrap_or(None);
                    let mut cfg = if e.protocol.eq_ignore_ascii_case("artnet") { dmx::DmxConfig::artnet(e.name.clone(), dest?, e.first_universe, e.pixels) } else { dmx::DmxConfig::sacn(e.name.clone(), e.first_universe, e.pixels) };
                    cfg.dest = dest.or(cfg.dest);
                    cfg.matrix = e.width.zip(e.height);
                    cfg.order = order(&e.order);
                    Some(cfg)
                })
                .collect(),
        });
    }

    if !d.serial.is_empty() {
        r.add(serial::SerialBackend {
            devices: d
                .serial
                .iter()
                .map(|e| serial::SerialConfig {
                    protocol: if e.protocol.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("enttec")) { serial::Protocol::EnttecDmxPro } else { serial::Protocol::Adalight },
                    order: order(&e.order),
                    ..serial::SerialConfig::adalight(e.name.clone(), e.path.clone(), e.baud, e.leds)
                })
                .collect(),
        });
    }

    let lifx_devices: Vec<_> = d.lifx.iter().filter_map(|e| Some(lifx::LifxConfig { name: e.name.clone(), ..lifx::LifxConfig::new(ip(&e.host, "LIFX")?) })).collect();
    if !lifx_devices.is_empty() || d.discover_lan {
        r.add(lifx::LifxBackend { devices: lifx_devices, broadcast: d.discover_lan.then(|| SocketAddr::from(([255, 255, 255, 255], lifx::PORT))) });
    }

    let kasa_devices: Vec<_> = d.kasa.iter().filter_map(|e| Some(tplink::KasaConfig::new(e.name.clone().unwrap_or_else(|| format!("Kasa {}", e.host)), SocketAddr::new(ip(&e.host, "Kasa")?, tplink::PORT)))).collect();
    if !kasa_devices.is_empty() || d.discover_lan {
        r.add(tplink::TpLinkBackend { devices: kasa_devices, broadcast: d.discover_lan.then(|| SocketAddr::from(([255, 255, 255, 255], tplink::PORT))) });
    }

    let plain: Vec<_> = d.hue.iter().filter(|e| !e.entertainment).map(|e| hue::HueConfig::new(e.host.clone(), e.key.clone())).collect();
    if !plain.is_empty() {
        r.add(hue::HueBackend { bridges: plain });
    }
    let streaming: Vec<_> = d
        .hue
        .iter()
        .filter(|e| e.entertainment)
        .filter_map(|e| {
            let Some(client_key) = e.client_key.clone() else {
                warn!(host = %e.host, "Hue entertainment needs `client_key` (it is returned when registering the app)");
                return None;
            };
            let mut cfg = hue::entertainment::HueEntertainmentConfig::new(e.host.clone(), e.key.clone(), client_key);
            cfg.fps = e.fps.unwrap_or(cfg.fps);
            cfg.areas = e.areas.clone();
            Some(cfg)
        })
        .collect();
    if !streaming.is_empty() {
        r.add(hue::entertainment::HueEntertainmentBackend { bridges: streaming });
    }

    if !d.nanoleaf.is_empty() {
        r.add(nanoleaf::NanoleafBackend { devices: d.nanoleaf.iter().map(|e| nanoleaf::NanoleafConfig { name: e.name.clone(), ..nanoleaf::NanoleafConfig::new(e.host.clone(), e.token.clone()) }).collect() });
    }

    if !d.homeassistant.is_empty() {
        r.add(homeassistant::HomeAssistantBackend { servers: d.homeassistant.iter().map(|e| homeassistant::HomeAssistantConfig { url: e.url.clone(), token: e.token.clone(), entities: e.entities.clone() }).collect() });
    }

    if !d.hyperion.is_empty() {
        r.add(hyperion::HyperionBackend {
            devices: d
                .hyperion
                .iter()
                .map(|e| {
                    let base = hyperion::HyperionConfig::new(e.name.clone().unwrap_or_else(|| format!("Hyperion {}", e.host)), e.host.clone());
                    hyperion::HyperionConfig { port: e.port.unwrap_or(base.port), width: e.width.unwrap_or(base.width), height: e.height.unwrap_or(base.height), priority: e.priority.unwrap_or(base.priority), ..base }
                })
                .collect(),
        });
    }

    if !d.mqtt.is_empty() {
        r.add(mqtt::MqttBackend {
            brokers: d
                .mqtt
                .iter()
                .map(|e| {
                    let lights = e
                        .lights
                        .iter()
                        .map(|l| mqtt::MqttLight { name: l.name.clone(), topic: l.topic.clone(), dialect: if l.dialect.as_deref().is_some_and(|x| x.eq_ignore_ascii_case("tasmota")) { mqtt::Dialect::Tasmota } else { mqtt::Dialect::Zigbee2Mqtt } })
                        .collect();
                    let base = mqtt::MqttConfig::new(e.host.clone(), lights);
                    mqtt::MqttConfig { port: e.port.unwrap_or(base.port), username: e.username.clone(), password: e.password.clone(), base_topic: e.base_topic.clone().unwrap_or(base.base_topic.clone()), ..base }
                })
                .collect(),
        });
    }

    if let Some(e) = &d.razer {
        let mut cfg = razer::RazerConfig::default();
        if let Some(u) = &e.url {
            cfg.url = u.clone();
        }
        if !e.devices.is_empty() {
            cfg.devices = e.devices.iter().filter_map(|n| razer::Kind::parse(n).or_else(|| { warn!(device = %n, "unknown Razer device kind"); None })).collect();
        }
        r.add(razer::RazerBackend::new(cfg));
    }

    if let Some(e) = &d.hid {
        r.add(hid::HidBackend { config: hid::HidConfig { vendors: e.vendors.clone(), aura_header_leds: e.aura_header_leds } });
    }

    if !d.osc.is_empty() {
        r.add(osc::OscBackend {
            devices: d
                .osc
                .iter()
                .map(|e| {
                    let mut c = osc::OscConfig::new(e.name.clone(), e.host.clone(), e.address.clone(), e.leds);
                    c.port = e.port.unwrap_or(osc::DEFAULT_PORT);
                    c.layout = match e.layout.as_deref() {
                        Some("blob") => osc::Layout::Blob,
                        Some("single") => osc::Layout::Single,
                        Some("per-pixel") | None => c.layout,
                        Some(other) => {
                            warn!(layout = %other, "unknown OSC layout; using per-pixel");
                            osc::Layout::PerPixel
                        }
                    };
                    if e.ints {
                        c.arguments = osc::Arguments::Int;
                    }
                    c
                })
                .collect(),
        });
    }

    if !d.midi.is_empty() {
        let devices = d
            .midi
            .iter()
            .filter_map(|e| {
                let model = midi::Model::parse(&e.model).or_else(|| (e.model.eq_ignore_ascii_case("notes")).then_some(midi::Model::Notes { first_note: e.first_note, leds: e.leds.max(1), channel: e.channel }));
                if model.is_none() {
                    warn!(model = %e.model, "unknown MIDI model");
                }
                model.map(|model| midi::MidiConfig { name: e.name.clone(), model, port: e.port.clone() })
            })
            .collect();
        r.add(midi::MidiBackend { devices });
    }

    if let Some(e) = &d.coolers {
        let mut c = coolers::CoolerConfig::default();
        if let Some(b) = &e.binary {
            c.binary = b.clone();
        }
        c.matching = e.matching.clone();
        c.channels = e.channels.clone();
        r.add(coolers::CoolersBackend { config: c });
    }

    if !d.twinkly.is_empty() || d.discover_lan {
        r.add(twinkly::TwinklyBackend {
            auto: d.discover_lan,
            devices: d.twinkly.iter().map(|e| twinkly::TwinklyConfig { name: e.name.clone(), http_port: e.port.unwrap_or(80), ..twinkly::TwinklyConfig::new(e.host.clone()) }).collect(),
        });
    }

    if !d.tuya.is_empty() {
        r.add(tuya::TuyaBackend {
            devices: d.tuya.iter().map(|e| tuya::TuyaConfig { version: e.version.clone().unwrap_or_else(|| "3.3".into()), ..tuya::TuyaConfig::new(e.name.clone(), e.host.clone(), e.device_id.clone(), e.local_key.clone()) }).collect(),
        });
    }

    if !d.steelseries.is_empty() {
        r.add(steelseries::SteelSeriesBackend {
            devices: d
                .steelseries
                .iter()
                .map(|e| {
                    let zones = match &e.device_type {
                        Some(t) => e.zone_names.iter().map(|z| steelseries::Zone::named(t.clone(), z.clone())).collect(),
                        None => steelseries::rgb_zones(e.zones.max(1)),
                    };
                    steelseries::SteelSeriesConfig { name: e.name.clone(), zones, core_props: None, keyboard: e.keyboard }
                })
                .collect(),
        });
    }

    if !d.pixelblaze.is_empty() {
        r.add(pixelblaze::PixelblazeBackend {
            devices: d.pixelblaze.iter().map(|e| pixelblaze::PixelblazeConfig { pattern_id: e.pattern_id.clone(), ..pixelblaze::PixelblazeConfig::new(e.name.clone(), e.host.clone(), e.zones) }).collect(),
        });
    }

    if !d.matter.is_empty() {
        r.add(matter::MatterBackend {
            devices: d
                .matter
                .iter()
                .map(|e| {
                    let mut c = matter::MatterConfig::new(e.name.clone(), e.node_id, e.storage_directory.clone());
                    c.endpoint = e.endpoint.unwrap_or(1);
                    if let Some(b) = &e.binary {
                        c.binary = b.clone();
                    }
                    c
                })
                .collect(),
        });
    }

    if d.wooting {
        r.add(wooting::WootingBackend);
    }
    if d.corsair {
        r.add(corsair::CorsairBackend::default());
    }
    if d.logitech {
        r.add(logitech::LogitechBackend);
    }
    if d.dynamic_lighting {
        r.add(dynamic_lighting::DynamicLightingBackend::default());
    }
    if d.laptops {
        r.add(laptops::LaptopsBackend::default());
    }
    if d.gpu {
        r.add(gpu::GpuBackend::default());
    }
    if d.motherboard {
        r.add(motherboard::MotherboardBackend);
    }

    if d.linux_leds {
        r.add(linux_leds::LinuxLedsBackend::default());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::*;

    #[test]
    fn a_port_in_an_entry_reaches_the_backend() {
        // a NightDriver on a non-default port: the device it makes says so
        let d = Devices { nightdriver: vec![NightDriverEntry { host: "10.0.0.2".into(), port: Some(4999), name: None, leds: Some(30), width: None, height: None }], ..Default::default() };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let devices = rt.block_on(build(&d).devices(std::time::Duration::from_secs(1)));
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].info().id, "nightdriver:10.0.0.2:4999");
        let d = Devices { nightdriver: vec![NightDriverEntry { host: "10.0.0.2".into(), port: None, name: None, leds: Some(30), width: None, height: None }], ..Default::default() };
        assert_eq!(rt.block_on(build(&d).devices(std::time::Duration::from_secs(1)))[0].info().id, "nightdriver:10.0.0.2:49152", "the default when no port is given");
    }

    #[test]
    fn an_empty_configuration_registers_nothing_and_each_section_registers_its_backend() {
        assert_eq!(build(&Devices::default()).backends().count(), 0);
        let d = Devices {
            nightdriver: vec![NightDriverEntry { host: "10.0.0.2".into(), port: None, name: None, leds: Some(144), width: None, height: None }],
            openrgb: vec![OpenRgbEntry::default()],
            wled: vec![WledEntry { host: "10.0.0.3".into(), port: None, name: None, leds: Some(60), width: None, height: None }],
            wiz: vec![LightEntry { host: "10.0.0.4".into(), port: None, name: None }],
            yeelight: vec![LightEntry { host: "10.0.0.5".into(), port: None, name: None }],
            elgato: vec![LightEntry { host: "10.0.0.6".into(), port: None, name: None }],
            dmx: vec![DmxEntry { name: "wall".into(), protocol: "sacn".into(), dest: None, first_universe: 1, pixels: 300, width: None, height: None, order: Some("grb".into()) }],
            razer: Some(RazerEntry::default()),
            hid: Some(HidEntry::default()),
            osc: vec![OscEntry { name: "o".into(), host: "10.0.0.30".into(), port: None, address: "/l".into(), leds: 8, layout: Some("blob".into()), ints: false }],
            midi: vec![MidiEntry { name: "pad".into(), model: "launchpad-x".into(), port: None, first_note: 0, leds: 0, channel: 0 }],
            coolers: Some(CoolersEntry::default()),
            twinkly: vec![LightEntry { host: "10.0.0.31".into(), port: None, name: None }],
            tuya: vec![TuyaEntry { name: "t".into(), host: "10.0.0.32".into(), device_id: "d".into(), local_key: "0123456789abcdef".into(), version: None }],
            steelseries: vec![SteelSeriesEntry { name: "mouse".into(), zones: 8, device_type: None, zone_names: vec![], keyboard: false }],
            pixelblaze: vec![PixelblazeEntry { name: "p".into(), host: "10.0.0.33".into(), zones: 4, pattern_id: None }],
            matter: vec![MatterEntry { name: "m".into(), node_id: 1, endpoint: None, storage_directory: "/tmp".into(), binary: None }],
            wooting: true,
            corsair: true,
            logitech: true,
            dynamic_lighting: true,
            laptops: true,
            motherboard: true,
            gpu: true,
            lifx: vec![LightEntry { host: "10.0.0.8".into(), port: None, name: None }],
            kasa: vec![LightEntry { host: "10.0.0.9".into(), port: None, name: None }],
            hue: vec![HueEntry { host: "10.0.0.10".into(), key: "k".into(), ..Default::default() }, HueEntry { host: "10.0.0.20".into(), key: "k".into(), client_key: Some("00112233445566778899AABBCCDDEEFF".into()), entertainment: true, ..Default::default() }],
            nanoleaf: vec![NanoleafEntry { host: "10.0.0.11".into(), token: "t".into(), name: None }],
            homeassistant: vec![HomeAssistantEntry { url: "http://ha:8123".into(), token: "t".into(), entities: vec![] }],
            hyperion: vec![HyperionEntry { host: "10.0.0.12".into(), name: None, port: None, width: None, height: None, priority: None }],
            mqtt: vec![MqttEntry { host: "10.0.0.13".into(), port: None, username: None, password: None, base_topic: None, lights: vec![MqttLightEntry { name: "x".into(), topic: "x".into(), dialect: None }] }],
            serial: vec![SerialEntry { name: "ambi".into(), path: "/dev/ttyUSB0".into(), baud: 115_200, protocol: None, leds: 60, order: None }],
            linux_leds: true,
            remote: vec![config::RemoteEntry { host: "10.0.0.30".into(), ..Default::default() }],
            ..Default::default()
        };
        let names: Vec<_> = build(&d).backends().collect();
        for want in ["nightdriver", "openrgb", "wled", "wiz", "yeelight", "elgato", "dmx", "serial", "lifx", "tplink", "hue", "nanoleaf", "homeassistant", "hyperion", "mqtt", "hue-entertainment", "razer", "hid", "osc", "midi", "coolers", "twinkly", "tuya", "steelseries", "pixelblaze", "matter", "wooting", "corsair", "logitech", "dynamic-lighting", "laptops", "motherboard", "gpu", "remote"] {
            assert!(names.contains(&want), "{want} missing from {names:?}");
        }
        // an address that is not an address is skipped, not a crash
        let bad = Devices { wiz: vec![LightEntry { host: "not-an-ip".into(), port: None, name: None }], ..Default::default() };
        assert_eq!(build(&bad).backends().count(), 0);
    }
}
