//! AIO coolers, fan hubs and RGB controllers (NZXT Kraken and Smart Device, Corsair Commander and Hydro, EVGA, ASUS, Gigabyte
//! Fusion, ...) through [liquidctl](https://github.com/liquidctl/liquidctl), which already speaks each of their USB protocols on
//! Windows, macOS and Linux. `liquidctl` has to be installed and on the `PATH` (or named in [`CoolerConfig::binary`]).
//!
//! Every frame is a `liquidctl set <channel> color ...` process, so these lights update a few times a second: good for ambient
//! colour, not fast effects. A channel with one LED uses the `fixed` mode (the first pixel of its frame); a channel with several uses
//! `super-fixed`, which gives each LED its own colour.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::time::Duration;
use tokio::process::Command;

#[derive(Clone, Debug)]
pub struct CoolerConfig {
    /// The `liquidctl` executable.
    pub binary: String,
    /// Substring of the device description to use (`liquidctl --match`); every device found when `None`.
    pub matching: Option<String>,
    /// Lighting channels as `(liquidctl channel name, LED count)`; `led` with one LED when empty.
    pub channels: Vec<(String, usize)>,
}

impl Default for CoolerConfig {
    fn default() -> Self {
        CoolerConfig { binary: "liquidctl".into(), matching: None, channels: Vec::new() }
    }
}

/// `RRGGBB` for liquidctl.
pub fn hex(c: [u8; 3]) -> String {
    format!("{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The arguments of the `set` call that shows `pixels` on `channel`.
pub fn set_args(description: &str, channel: &str, pixels: &[[u8; 3]]) -> Vec<String> {
    let mut a: Vec<String> = vec!["--match".into(), description.into(), "set".into(), channel.into(), "color".into()];
    if pixels.len() <= 1 {
        a.push("fixed".into());
        a.push(hex(pixels.first().copied().unwrap_or([0; 3])));
    } else {
        a.push("super-fixed".into());
        a.extend(pixels.iter().map(|&c| hex(c)));
    }
    a
}

/// What `liquidctl list --json` reports, reduced to what matters here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub description: String,
    pub serial: Option<String>,
}

pub fn parse_list(json: &str) -> Vec<Found> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| Some(Found { description: d["description"].as_str()?.to_string(), serial: d["serial_number"].as_str().filter(|s| !s.is_empty()).map(str::to_string) }))
                .collect()
        })
        .unwrap_or_default()
}

async fn run(binary: &str, args: &[String]) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(20), Command::new(binary).args(args).output())
        .await
        .map_err(|_| Error::Timeout(format!("{binary} {}", args.join(" "))))?
        .map_err(|e| Error::Disconnected(format!("cannot run {binary}: {e} (is liquidctl installed?)")))?;
    if !out.status.success() {
        return Err(Error::Protocol(format!("{binary} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub struct CoolerDevice {
    binary: String,
    description: String,
    info: DeviceInfo,
    shown: Vec<Option<Vec<[u8; 3]>>>,
}

impl CoolerDevice {
    pub fn new(binary: String, found: &Found, channels: &[(String, usize)]) -> CoolerDevice {
        let caps = Capabilities { max_fps: 3.0, ..Default::default() };
        let descs = channels.iter().map(|(n, leds)| ChannelDesc::new(n.clone(), if *leds <= 1 { Shape::Single } else { Shape::strip(*leds) }).caps(caps.clone())).collect();
        let id = format!("coolers:{}", found.serial.clone().unwrap_or_else(|| found.description.clone()));
        let mut info = DeviceInfo::new(id, found.description.clone(), "coolers", descs);
        info.model = Some("via liquidctl".into());
        CoolerDevice { binary, description: found.description.clone(), info, shown: vec![None; channels.len()] }
    }
}

#[async_trait]
impl Device for CoolerDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        // most devices have to be initialised before they take lighting commands
        run(&self.binary, &["--match".into(), self.description.clone(), "initialize".into()]).await?;
        self.shown.iter_mut().for_each(|s| *s = None);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(p) = pixels else { return Err(Error::Protocol("coolers take RGB pixels".into())) };
            if self.shown.get(*channel).is_none_or(|shown| shown.as_deref() == Some(p)) {
                continue;
            }
            let name = self.info.channels[*channel].name.clone();
            run(&self.binary, &set_args(&self.description, &name, p)).await?;
            self.shown[*channel] = Some(p.clone());
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct CoolersBackend {
    pub config: CoolerConfig,
}

#[async_trait]
impl Backend for CoolersBackend {
    fn name(&self) -> &'static str {
        "coolers"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let listed = match run(&self.config.binary, &["list".into(), "--json".into()]).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(error = %e, "liquidctl is not available");
                return Ok(Vec::new());
            }
        };
        let channels = if self.config.channels.is_empty() { vec![("led".to_string(), 1)] } else { self.config.channels.clone() };
        Ok(parse_list(&listed)
            .into_iter()
            .filter(|f| self.config.matching.as_ref().is_none_or(|m| f.description.to_lowercase().contains(&m.to_lowercase())))
            .map(|f| Box::new(CoolerDevice::new(self.config.binary.clone(), &f, &channels)) as Box<dyn Device>)
            .collect())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const LIST: &str = r#"[{"description":"NZXT Smart Device V2","vendor_id":7793,"serial_number":"ABC123"},{"description":"Corsair Commander Pro","serial_number":""}]"#;

    /// A stand-in `liquidctl` that records its arguments and answers `list --json`.
    fn fake(dir: &std::path::Path) -> String {
        let path = dir.join("liquidctl");
        std::fs::write(&path, format!("#!/bin/sh\necho \"$@\" >> {}/calls\nif [ \"$1\" = list ]; then cat <<'E'\n{LIST}\nE\nfi\n", dir.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn sub(channel: usize, p: Vec<[u8; 3]>) -> Submission {
        Submission { frames: vec![ChannelFrame { channel, pixels: Pixels::Rgb(p) }], at: None }
    }

    #[test]
    fn arguments_and_list_parsing() {
        assert_eq!(set_args("Dev", "led", &[[255, 0, 16]]), ["--match", "Dev", "set", "led", "color", "fixed", "ff0010"]);
        assert_eq!(set_args("Dev", "led2", &[[1, 2, 3], [4, 5, 6]]), ["--match", "Dev", "set", "led2", "color", "super-fixed", "010203", "040506"]);
        assert_eq!(parse_list(LIST), vec![Found { description: "NZXT Smart Device V2".into(), serial: Some("ABC123".into()) }, Found { description: "Corsair Commander Pro".into(), serial: None }]);
        assert!(parse_list("not json").is_empty());
    }

    #[tokio::test]
    async fn devices_are_found_initialised_and_only_changes_are_sent() {
        let dir = std::env::temp_dir().join(format!("coolers-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let backend = CoolersBackend { config: CoolerConfig { binary: fake(&dir), matching: Some("nzxt".into()), channels: vec![("led1".into(), 1), ("led2".into(), 3)] } };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1, "the match filter keeps only the NZXT");
        let dev = &mut devices[0];
        assert_eq!((dev.info().id.as_str(), dev.info().channels.len()), ("coolers:ABC123", 2));
        dev.connect().await.unwrap();
        dev.submit(&sub(1, vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]])).await.unwrap();
        dev.submit(&sub(1, vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]])).await.unwrap();
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(calls, vec!["list --json", "--match NZXT Smart Device V2 initialize", "--match NZXT Smart Device V2 set led2 color super-fixed ff0000 00ff00 0000ff"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_missing_liquidctl_means_no_devices_not_an_error() {
        let backend = CoolersBackend { config: CoolerConfig { binary: "/nonexistent/liquidctl".into(), ..Default::default() } };
        assert!(backend.discover(Duration::from_secs(1)).await.unwrap().is_empty());
    }
}
