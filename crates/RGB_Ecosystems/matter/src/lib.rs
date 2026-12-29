//! Matter lights through Project CHIP's `chip-tool`, the reference controller.
//!
//! Matter has no simple local protocol: every message is a CASE-secured session with a node that has been *commissioned* into a fabric. The
//! Rust `rs-matter` stack implements the device side, not a controller, so this backend drives `chip-tool` and leaves commissioning to it:
//! pair the light once (`chip-tool pairing code <node-id> <setup-code> --storage-directory <dir>`), then name the node, endpoint and
//! storage directory here.
//!
//! Each change is up to three `chip-tool` invocations (colour, level, on/off; only what changed is sent), and each opens a fresh secure
//! session, so a light updates about once a second: ambient colour, not fast effects. (`chip-tool interactive` would keep one session, but
//! its completion output is not documented, so it is not used.) The commands are:
//! `colorcontrol move-to-hue-and-saturation <hue 0-254> <sat 0-254> <transition> <mask> <override> <node> <endpoint>`,
//! `levelcontrol move-to-level <level 1-254> <transition> <mask> <override> <node> <endpoint>` and `onoff on|off <node> <endpoint>`.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Color, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;

#[derive(Clone, Debug)]
pub struct MatterConfig {
    pub name: String,
    pub node_id: u64,
    pub endpoint: u16,
    /// `chip-tool`'s `--storage-directory`: where the fabric (the commissioning) is kept.
    pub storage_directory: PathBuf,
    /// The `chip-tool` executable.
    pub binary: String,
}

impl MatterConfig {
    pub fn new(name: impl Into<String>, node_id: u64, storage_directory: impl Into<PathBuf>) -> Self {
        MatterConfig { name: name.into(), node_id, endpoint: 1, storage_directory: storage_directory.into(), binary: "chip-tool".into() }
    }
}

/// What a colour needs on a Matter light: power, hue and saturation (0-254) and level (1-254).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Off,
    On { hue: u8, saturation: u8, level: u8 },
}

pub fn setting(c: [u8; 3]) -> Setting {
    let (h, s, v) = Color::from_u8(c[0], c[1], c[2]).to_hsv();
    if v <= 0.0 {
        return Setting::Off;
    }
    let q = |x: f32| (x.clamp(0.0, 1.0) * 254.0).round() as u8;
    Setting::On { hue: q(h), saturation: q(s), level: q(v).max(1) }
}

/// The `chip-tool` invocations (arguments after the binary) that bring a light from `from` (what it was last told, `None` if unknown) to `to`.
/// Only what changed is sent: every invocation opens a new secure session, so a colour change costs one process, not three.
pub fn commands(cfg: &MatterConfig, from: Option<Setting>, to: Setting) -> Vec<Vec<String>> {
    let dest = [cfg.node_id.to_string(), cfg.endpoint.to_string()];
    let storage = ["--storage-directory".to_string(), cfg.storage_directory.display().to_string()];
    let build = |words: &[&str], args: &[String]| -> Vec<String> { words.iter().map(|w| w.to_string()).chain(args.iter().cloned()).chain(dest.iter().cloned()).chain(storage.iter().cloned()).collect() };
    match to {
        Setting::Off => {
            if from == Some(Setting::Off) {
                vec![]
            } else {
                vec![build(&["onoff", "off"], &[])]
            }
        }
        Setting::On { hue, saturation, level } => {
            let was = match from {
                Some(Setting::On { hue, saturation, level }) => Some((hue, saturation, level)),
                _ => None,
            };
            let mut out = Vec::new();
            if was.is_none_or(|(h, s, _)| (h, s) != (hue, saturation)) {
                out.push(build(&["colorcontrol", "move-to-hue-and-saturation"], &[hue.to_string(), saturation.to_string(), "0".into(), "0".into(), "0".into()]));
            }
            if was.is_none_or(|(_, _, l)| l != level) {
                out.push(build(&["levelcontrol", "move-to-level"], &[level.to_string(), "0".into(), "0".into(), "0".into()]));
            }
            if was.is_none() {
                out.push(build(&["onoff", "on"], &[]));
            }
            out
        }
    }
}

pub struct MatterDevice {
    cfg: MatterConfig,
    info: DeviceInfo,
    shown: Option<Setting>,
}

impl MatterDevice {
    pub fn new(cfg: MatterConfig) -> MatterDevice {
        let caps = Capabilities { max_fps: 1.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("matter:{}:{}", cfg.node_id, cfg.endpoint), cfg.name.clone(), "matter", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.model = Some("via chip-tool".into());
        MatterDevice { cfg, info, shown: None }
    }

    async fn run(&self, args: &[String]) -> Result<()> {
        let out = tokio::time::timeout(Duration::from_secs(30), Command::new(&self.cfg.binary).args(args).output())
            .await
            .map_err(|_| Error::Timeout(format!("{} {}", self.cfg.binary, args.join(" "))))?
            .map_err(|e| Error::Disconnected(format!("cannot run {}: {e} (is chip-tool installed?)", self.cfg.binary)))?;
        if !out.status.success() {
            return Err(Error::Protocol(format!("chip-tool {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or(""))));
        }
        Ok(())
    }
}

#[async_trait]
impl Device for MatterDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a Matter light takes RGB pixels".into())) };
        let want = setting(p.first().copied().unwrap_or([0; 3]));
        if self.shown == Some(want) {
            return Ok(());
        }
        for c in commands(&self.cfg, self.shown, want) {
            self.run(&c).await?; // a failure leaves `shown` as it was, so the next frame sends the difference again
        }
        self.shown = Some(want);
        Ok(())
    }
}

pub struct MatterBackend {
    pub devices: Vec<MatterConfig>,
}

#[async_trait]
impl Backend for MatterBackend {
    fn name(&self) -> &'static str {
        "matter"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(MatterDevice::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn colours_map_to_matter_ranges() {
        assert_eq!(setting([255, 0, 0]), Setting::On { hue: 0, saturation: 254, level: 254 });
        assert_eq!(setting([0, 0, 255]), Setting::On { hue: 169, saturation: 254, level: 254 });
        assert_eq!(setting([0, 0, 0]), Setting::Off);
        assert!(matches!(setting([1, 0, 0]), Setting::On { level: 1, .. }), "a dim colour is not off");
    }

    #[test]
    fn commands_follow_chip_tools_argument_order() {
        let cfg = MatterConfig::new("lamp", 5, "/var/matter");
        let c = commands(&cfg, None, Setting::On { hue: 10, saturation: 20, level: 30 });
        assert_eq!(c[0].join(" "), "colorcontrol move-to-hue-and-saturation 10 20 0 0 0 5 1 --storage-directory /var/matter");
        assert_eq!(c[1].join(" "), "levelcontrol move-to-level 30 0 0 0 5 1 --storage-directory /var/matter");
        assert_eq!(c[2].join(" "), "onoff on 5 1 --storage-directory /var/matter");
        assert_eq!(commands(&cfg, None, Setting::Off)[0].join(" "), "onoff off 5 1 --storage-directory /var/matter");
        // from a known state only the difference is sent
        let was = Setting::On { hue: 10, saturation: 20, level: 30 };
        assert_eq!(commands(&cfg, Some(was), Setting::On { hue: 99, saturation: 20, level: 30 }).len(), 1, "only the colour changed");
        assert_eq!(commands(&cfg, Some(was), Setting::On { hue: 10, saturation: 20, level: 200 })[0][0], "levelcontrol");
        assert!(commands(&cfg, Some(was), was).is_empty());
        assert_eq!(commands(&cfg, Some(Setting::Off), Setting::On { hue: 10, saturation: 20, level: 30 }).last().unwrap()[0], "onoff", "switching on comes last, after colour and level are set");
        assert!(commands(&cfg, Some(Setting::Off), Setting::Off).is_empty());
    }

    #[tokio::test]
    async fn a_light_runs_its_commands_once_per_change_and_reports_failures() {
        let dir = std::env::temp_dir().join(format!("matter-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("chip-tool");
        std::fs::write(&tool, format!("#!/bin/sh\necho \"$@\" >> {d}/calls\nif [ -f {d}/fail ]; then echo 'CHIP Error 0x32: Timeout' >&2; exit 1; fi\n", d = dir.display())).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut dev = MatterDevice::new(MatterConfig { binary: tool.display().to_string(), ..MatterConfig::new("lamp", 7, &dir) });
        let sub = |c| Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![c]) }], at: None };
        dev.submit(&sub([0, 255, 0])).await.unwrap();
        dev.submit(&sub([0, 255, 0])).await.unwrap();
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 3, "colour, level, on: and nothing for the repeated frame");
        dev.submit(&sub([0, 0, 255])).await.unwrap();
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 4, "a new colour at the same brightness is one more command");
        assert!(calls.lines().last().unwrap().starts_with("colorcontrol move-to-hue-and-saturation 169"));
        assert!(calls.lines().next().unwrap().starts_with("colorcontrol move-to-hue-and-saturation 85 254 0 0 0 7 1"));
        std::fs::write(dir.join("fail"), "").unwrap();
        let err = dev.submit(&sub([255, 0, 0])).await.unwrap_err();
        assert!(err.to_string().contains("Timeout"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
