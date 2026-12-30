//! `spectrify [--gpu | --cpu] [--audio] [--remote HOST[:PORT][@TOKEN]] [--audio-from HOST[:PORT]=SOURCE] [--lead MS] [--list-effects] [--openrgb [HOST]] [--wled HOST] [--linux-leds] [--discover] [host:leds ...]`
//!
//! The lights come from the `devices` section of the configuration plus whatever is given here (`host:leds` is a
//! NightDriver strip). Each one is placed on the virtual canvas (or where the saved layout put it) and the active
//! scene's effects run at its LEDs, on the GPU when there is one, else on the CPU. Layout, scenes, devices and your
//! own effects (`*.slang` in the config folder's `effects/`) live in the config folder.

use anyhow::Context;

use config::{Config, Devices, NightDriverEntry, OpenRgbEntry, RuntimeChoice, WledEntry};
use effects::{stdlib, EffectSpec, Scene};
use engine::Engine;
use rgb::FixtureConfig;
use std::time::Duration;
use tracing::{info, warn};

struct Args {
    runtime: Option<RuntimeChoice>,
    audio: bool,
    list_effects: bool,
    list_devices: bool,
    /// Sound to react to from other computers (`HOST[:PORT]=SOURCE`), and `local=...` for this one.
    audio_from: Vec<String>,
    /// How long after a frame is computed every device shows it, so devices on different computers and networks change together.
    lead_ms: Option<u64>,
    /// Devices named on the command line, added to the configured ones.
    extra: Devices,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut a = Args { runtime: None, audio: false, list_effects: false, list_devices: false, audio_from: Vec::new(), lead_ms: None, extra: Devices::default() };
    let mut argv = std::env::args().skip(1).peekable();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--gpu" => a.runtime = Some(RuntimeChoice::Gpu),
            "--cpu" => a.runtime = Some(RuntimeChoice::Cpu),
            "--audio" => a.audio = true,
            "--list-effects" => a.list_effects = true,
            "--list-devices" => a.list_devices = true,
            "--linux-leds" => a.extra.linux_leds = true,
            "--graphics-card" => a.extra.gpu = true,
            "--hid" => a.extra.hid = Some(Default::default()),
            "--discover" => {
                a.extra.discover_lan = true;
                a.extra.remote_auto = true;
            }
            "--remote" => {
                // HOST[:PORT][@TOKEN]: another Spectrify in Remote Control whose lights are driven from here
                let spec = argv.next().context("--remote needs HOST[:PORT][@TOKEN]")?;
                let (addr, token) = spec.split_once('@').map(|(a, t)| (a, Some(t.to_string()))).unwrap_or((spec.as_str(), None));
                let (host, port) = match addr.rsplit_once(':') {
                    Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse().ok()),
                    _ => (addr, None),
                };
                a.extra.remote.push(config::RemoteEntry { host: host.into(), port, name: None, token });
            }
            "--audio-from" => a.audio_from.push(argv.next().context("--audio-from needs HOST[:PORT]=SOURCE (or local=SOURCE)")?),
            "--lead" => a.lead_ms = Some(argv.next().context("--lead needs milliseconds")?.parse().context("the lead")?),
            "--openrgb" => {
                let host = argv.next_if(|n| !n.starts_with("--") && !n.contains(':') || n.parse::<std::net::IpAddr>().is_ok()).unwrap_or_else(|| "127.0.0.1".into());
                a.extra.openrgb.push(OpenRgbEntry { host, ..Default::default() });
            }
            "--wled" => {
                let host = argv.next().context("--wled needs a host")?;
                a.extra.wled.push(WledEntry { host, port: None, name: None, leds: None, width: None, height: None });
            }
            other => {
                let (host, leds) = other.split_once(':').with_context(|| format!("expected host:leds, got `{other}`"))?;
                a.extra.nightdriver.push(NightDriverEntry { host: host.into(), port: None, name: None, leds: Some(leds.parse().context("LED count")?), width: None, height: None });
            }
        }
    }
    Ok(a)
}

fn list_effects() {
    for p in stdlib::all() {
        println!("{:<14} {}{}", p.id, p.description, if p.audio_reactive { "  [audio]" } else { "" });
        for d in &p.params {
            println!("    {:<12} {:?} default {:?}  {}", d.name, d.ty, d.default, d.description);
        }
    }
}

/// A usable GPU and a display for the engine's (hidden) window.
fn gpu_available() -> bool {
    let display = cfg!(not(target_os = "linux")) || std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    display && !sturdy::device::enumerate_adapters().is_empty()
}

/// `spectrify remote-control [--name NAME] [--port PORT] [--token TOKEN] [--no-announce] [--no-audio] [--discover]`: no effects, no window; this computer's lights (the
/// ones configured, plus what `--discover` and the other flags of the normal mode find) are driven by another Spectrify until this is stopped.
fn slave(args: Vec<String>) -> anyhow::Result<()> {
    let mut config = Config::load(&Config::default_path()?)?;
    let mut name = None;
    let (mut port, mut token, mut announce, mut share_audio) = (backends::remote::DEFAULT_PORT, None, true, true);
    let mut argv = args.into_iter();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--name" => name = Some(argv.next().context("--name needs a name")?),
            "--port" => port = argv.next().context("--port needs a number")?.parse().context("the port")?,
            "--token" => token = Some(argv.next().context("--token needs a value")?),
            "--no-announce" => announce = false,
            "--no-audio" => share_audio = false,
            "--discover" => config.devices.discover_lan = true,
            "--linux-leds" => config.devices.linux_leds = true,
            "--graphics-card" => config.devices.gpu = true,
            "--hid" => config.devices.hid = Some(Default::default()),
            other => anyhow::bail!("unknown option `{other}` (spectrify remote-control [--name NAME] [--port PORT] [--token TOKEN] [--no-announce] [--no-audio] [--discover] [--linux-leds] [--graphics-card] [--hid])"),
        }
    }
    // what is lent is this computer's own hardware, never lights it borrows from another
    config.devices.remote.clear();
    let tokio = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    tokio.block_on(async move {
        let found = registry::build(&config.devices).devices(Duration::from_secs(4)).await;
        if found.is_empty() {
            // not an error: a light that is not ready yet (a graphics card OpenRGB has not found, a bus) is lent when it is found
            tracing::warn!("no lights were found to lend yet: configure some under \"devices\" or add --discover, --linux-leds, --graphics-card, --hid; looking again");
        }
        let host = std::env::var("HOSTNAME").ok().or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string())).filter(|h| !h.is_empty()).unwrap_or_else(|| "Spectrify".into());
        let mut slave_config = backends::remote::SlaveConfig::new(name.unwrap_or(host));
        slave_config.bind = ([0, 0, 0, 0], port).into();
        slave_config.token = token;
        slave_config.advertise = announce;
        slave_config.allow_audio = share_audio;
        let devices = config.devices.clone();
        let slave = backends::remote::Slave::start(found, slave_config).await.context("starting Remote Control")?;
        slave.keep_looking(Duration::from_secs(5), Duration::from_secs(60), move || {
            let devices = devices.clone();
            async move { registry::build(&devices).devices(Duration::from_secs(4)).await }
        });
        info!(port = slave.local_addr().port(), "Remote Control: Ctrl+C to stop");
        tokio::signal::ctrl_c().await?;
        Ok(())
    })
}

fn main() -> anyhow::Result<()> {
    logger::init();
    if matches!(std::env::args().nth(1).as_deref(), Some("slave" | "remote-control")) {
        return slave(std::env::args().skip(2).collect());
    }
    info!(version = sturdy::VERSION, engine = %sturdy::engine_version(), "SturdyEngine linked");
    let args = parse_args()?;
    let path = Config::default_path()?;
    let mut config = Config::load(&path)?;
    // devices named on the command line are for this run only: the saved configuration keeps what was configured
    let configured = config.devices.clone();
    merge(&mut config.devices, &args.extra);
    if args.list_devices {
        return list_devices(&config.devices);
    }
    if args.list_effects || config.devices.is_empty() {
        list_effects();
        println!("\nNo lights are configured: add some under \"devices\" in {} or name them on the command line (--wled HOST, --openrgb, --linux-leds, host:leds).", path.display());
        return Ok(());
    }
    let choice = args.runtime.unwrap_or(config.runtime);
    let want_gpu = match choice {
        RuntimeChoice::Cpu => false,
        RuntimeChoice::Gpu => true,
        RuntimeChoice::Auto => gpu_available(),
    };

    if !want_gpu {
        return run_app(Box::new(runtime_cpu::CpuRuntime::new(0)), config, configured, args, &path, None);
    }

    // The engine's RHI belongs to the engine's own loop, which must own the main thread: it runs the GPU host while
    // the application runs on a thread of its own.
    let (gpu, host) = runtime_gpu::channel();
    let stop = gpu.shutdown_handle();
    let app = {
        let (path, stop, strict, configured) = (path.clone(), stop.clone(), choice == RuntimeChoice::Gpu, configured);
        std::thread::spawn(move || {
            let result = match run_app(Box::new(gpu), config.clone(), configured.clone(), clone_args(&args), &path, Some(strict)) {
                Err(e) if !strict => {
                    warn!(error = %e, "the GPU runtime did not work; continuing on the CPU");
                    run_app(Box::new(runtime_cpu::CpuRuntime::new(0)), config, configured, args, &path, None)
                }
                other => other,
            };
            stop.shutdown();
            result
        })
    };
    let _ = sturdy::run(runtime_gpu::GpuHost::config(), host);
    app.join().map_err(|_| anyhow::anyhow!("application thread panicked"))?
}

fn clone_args(a: &Args) -> Args {
    Args { runtime: a.runtime, audio: a.audio, list_effects: a.list_effects, list_devices: a.list_devices, audio_from: a.audio_from.clone(), lead_ms: a.lead_ms, extra: a.extra.clone() }
}

fn run_app(runtime: Box<dyn effects::Runtime>, mut config: Config, configured: Devices, args: Args, path: &std::path::Path, _gpu_strict: Option<bool>) -> anyhow::Result<()> {
    let tokio = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    tokio.block_on(async move {
        let engine = Engine::new(runtime, config.fps).context("starting the effect engine")?;
        info!(runtime = engine.runtime_name(), effects = engine.programs().len(), "engine ready");

        // user effects: a broken one is reported and skipped, never fatal
        for (id, source) in config.user_effects()? {
            match engine.register_program(&id, &source) {
                Ok(p) => info!(effect = %p.id, "user effect loaded"),
                Err(e) => warn!(effect = %id, error = %e, "user effect rejected"),
            }
        }

        // the saved layout first, so devices we already know keep their place; new ones are placed automatically
        engine.edit_canvas(|c| *c = config.canvas.clone());
        let registry = registry::build(&config.devices);
        let fixtures = registry.discover(Duration::from_secs(3), &FixtureConfig { lead: Duration::from_millis(args.lead_ms.unwrap_or(150)), dither: true, ..Default::default() }).await;
        for f in fixtures {
            if let Some(s) = config.fixtures.get(f.id()) {
                f.configure(|c| {
                    c.brightness = s.brightness;
                    c.gamma = s.gamma;
                    c.dither = s.dither;
                    c.lead = Duration::from_millis(s.lead_ms as u64);
                });
                f.set_power(s.enabled);
            }
            info!(device = f.id(), channels = f.channel_count(), "fixture ready");
            engine.add_fixture(f, 1.0);
        }
        engine.set_scene(config.scene().filter(|s| s.all_specs().next().is_some()).cloned().unwrap_or_else(|| Scene::all(EffectSpec::new("rainbow").float("speed", 0.1))));

        let _frames = engine.spawn();
        // sound for the effects: this computer's, other computers' (slaves record and send it), or several at once
        let _sound = {
            let remotes: Vec<backends::remote::RemoteConfig> = config.devices.remote.iter().map(|e| backends::remote::RemoteConfig { host: e.host.clone(), port: e.port.unwrap_or(backends::remote::DEFAULT_PORT), token: e.token.clone(), name: e.name.clone() }).collect();
            let mut sources: Vec<backends::remote::AudioFrom> = args.audio_from.iter().filter_map(|s| backends::remote::AudioFrom::parse(s, &remotes, &config.devices.remote_token).or_else(|| { warn!(source = %s, "not a sound source: HOST[:PORT]=SOURCE or local=SOURCE"); None })).collect();
            if sources.is_empty() && (args.audio || engine.needs_audio()) {
                sources.push(backends::remote::AudioFrom::Local("loopback".into()));
            }
            (!sources.is_empty()).then(|| {
                let (hub, mut frames) = backends::remote::AudioHub::start(sources, 16, 32_000);
                let engine = engine.clone();
                tokio::spawn(async move {
                    while let Some(f) = frames.recv().await {
                        engine.push_audio(f);
                    }
                });
                hub
            })
        };

        tokio::signal::ctrl_c().await?;
        // remember where everything ended up
        config.canvas = engine.canvas();
        config.devices = configured;
        if let Err(e) = config.save(path) {
            warn!(error = %e, "could not save the configuration");
        }
        Ok(())
    })
}

/// Adds the command-line devices to the configured ones, leaving duplicates out.
fn merge(into: &mut Devices, extra: &Devices) {
    fn add<T: PartialEq + Clone>(v: &mut Vec<T>, more: &[T]) {
        for m in more {
            if !v.contains(m) {
                v.push(m.clone());
            }
        }
    }
    add(&mut into.nightdriver, &extra.nightdriver);
    add(&mut into.openrgb, &extra.openrgb);
    add(&mut into.remote, &extra.remote);
    add(&mut into.wled, &extra.wled);
    if into.hid.is_none() {
        into.hid = extra.hid.clone();
    }
    into.gpu |= extra.gpu;
    into.linux_leds |= extra.linux_leds;
    into.discover_lan |= extra.discover_lan;
    into.remote_auto |= extra.remote_auto;
}

/// Finds every configured device and prints what it is: the same descriptions a UI would show.
fn list_devices(devices: &Devices) -> anyhow::Result<()> {
    let tokio = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    tokio.block_on(async {
        let registry = registry::build(devices);
        if registry.backends().next().is_none() {
            println!("No lights are configured.");
            return Ok(());
        }
        println!("Backends: {}", registry.backends().collect::<Vec<_>>().join(", "));
        let fixtures = registry.discover(Duration::from_secs(4), &FixtureConfig::default()).await;
        if fixtures.is_empty() {
            println!("Nothing found.");
        }
        if devices.discover_lan {
            // things that are on the network but have to be paired first
            let t = Duration::from_secs(3);
            let (hue, leaf, ha) = tokio::join!(backends::hue::find(t), backends::nanoleaf::find(t), backends::homeassistant::find(t));
            for c in hue.into_iter().chain(leaf).chain(ha) {
                println!("{} \"{}\" at {}:{} was found but is not set up: {}.", c.kind, c.name, c.host, c.port, c.how_to_pair);
            }
        }
        for f in &fixtures {
            let i = f.info();
            println!("{}  [{}]  {}", i.name, i.backend, i.model.as_deref().unwrap_or(""));
            println!("    id {}{}", i.id, i.address.as_ref().map(|a| format!("  at {a}")).unwrap_or_default());
            for (n, c) in i.channels.iter().enumerate() {
                let shape = match &c.shape {
                    rgb::Shape::Single => "one light".to_string(),
                    rgb::Shape::Strip { len } => format!("strip of {len}"),
                    rgb::Shape::Matrix { width, height } => format!("{width}x{height} grid"),
                    rgb::Shape::Points(p) => format!("{} points", p.len()),
                };
                println!("    channel {n} '{}': {shape}, {:?}, up to {} fps", c.name, c.caps.color, c.caps.max_fps);
            }
        }
        Ok(())
    })
}
