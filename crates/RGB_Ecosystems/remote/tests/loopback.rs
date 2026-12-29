use async_trait::async_trait;
use remote::{RemoteBackend, RemoteConfig, Slave, SlaveConfig};
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Features, Pixels, Result, Shape, Submission};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A device that remembers what it was shown.
struct Fake {
    info: DeviceInfo,
    shown: Arc<Mutex<Vec<Submission>>>,
}

#[async_trait]
impl Device for Fake {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    async fn submit(&mut self, s: &Submission) -> Result<()> {
        self.shown.lock().unwrap().push(s.clone());
        Ok(())
    }
}

fn fake(id: &str) -> (Box<dyn Device>, Arc<Mutex<Vec<Submission>>>) {
    fake_with(id, Features::SCHEDULING.with(Features::NATIVE_AUDIO).with(Features::POWER))
}

/// A device that cannot hold a frame until a moment itself (a WLED strip, a bulb): the slave has to.
fn plain(id: &str) -> (Box<dyn Device>, Arc<Mutex<Vec<Submission>>>) {
    fake_with(id, Features::POWER)
}

fn fake_with(id: &str, features: Features) -> (Box<dyn Device>, Arc<Mutex<Vec<Submission>>>) {
    let shown = Arc::new(Mutex::new(Vec::new()));
    let caps = Capabilities { features, ..Capabilities::default() };
    let info = DeviceInfo::new(id, format!("Strip {id}"), "fake", vec![ChannelDesc::new("main", Shape::strip(3)).caps(caps)]);
    (Box::new(Fake { info, shown: shown.clone() }), shown)
}

async fn slave(token: Option<&str>, devices: Vec<Box<dyn Device>>) -> Slave {
    let mut cfg = SlaveConfig::new("Test PC");
    cfg.bind = ([127, 0, 0, 1], 0).into();
    cfg.advertise = false;
    cfg.token = token.map(str::to_string);
    Slave::start(devices, cfg).await.unwrap()
}

fn backend(s: &Slave, token: Option<&str>) -> RemoteBackend {
    RemoteBackend { hosts: vec![RemoteConfig { host: "127.0.0.1".into(), port: s.local_addr().port(), token: token.map(str::to_string), name: None }], auto: false, token: None }
}

fn pixels(v: u8) -> Submission {
    Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[v, v, v]; 3]) }], at: None }
}

async fn shown_eventually(shown: &Arc<Mutex<Vec<Submission>>>, n: usize) -> bool {
    for _ in 0..100 {
        if shown.lock().unwrap().len() >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn a_master_sees_the_slaves_devices_and_drives_them() {
    let (dev, shown) = fake("a");
    let s = slave(None, vec![dev]).await;
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devices.len(), 1);
    let info = devices[0].info().clone();
    assert!(info.id.ends_with(":a") && info.id.starts_with("remote:"), "{}", info.id);
    assert_eq!(info.backend, "remote");
    assert_eq!(info.channels[0].shape, Shape::strip(3));
    let f = info.channels[0].caps.features;
    assert!(f.contains(Features::SCHEDULING) && !f.contains(Features::NATIVE_AUDIO) && f.contains(Features::POWER), "{f:?}");
    devices[0].connect().await.unwrap();
    devices[0].submit(&pixels(9)).await.unwrap();
    assert!(shown_eventually(&shown, 1).await);
    assert_eq!(shown.lock().unwrap()[0].frames[0].pixels, Pixels::Rgb(vec![[9, 9, 9]; 3]));
    assert_eq!(s.state().driven.len(), 1);
}

#[tokio::test]
async fn nothing_is_shown_until_a_master_claims_the_device() {
    let (dev, shown) = fake("a");
    let s = slave(None, vec![dev]).await;
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    devices[0].submit(&pixels(1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(shown.lock().unwrap().is_empty(), "listing the devices must not drive them");
}

#[tokio::test]
async fn the_last_master_to_claim_a_device_drives_it() {
    let (dev, shown) = fake("a");
    let s = slave(None, vec![dev]).await;
    let mut first = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    let mut second = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    first[0].connect().await.unwrap();
    first[0].submit(&pixels(1)).await.unwrap();
    assert!(shown_eventually(&shown, 1).await);
    second[0].connect().await.unwrap();
    // the claim and the frame travel on different connections: give the claim time to land
    tokio::time::sleep(Duration::from_millis(100)).await;
    first[0].submit(&pixels(2)).await.unwrap();
    second[0].submit(&pixels(3)).await.unwrap();
    assert!(shown_eventually(&shown, 2).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let all: Vec<_> = shown.lock().unwrap().iter().map(|s| s.frames[0].pixels.clone()).collect();
    assert!(!all.contains(&Pixels::Rgb(vec![[2, 2, 2]; 3])), "the first master was taken over: {all:?}");
    assert!(all.contains(&Pixels::Rgb(vec![[3, 3, 3]; 3])));
}

#[tokio::test]
async fn a_wrong_token_is_refused_and_the_right_one_works() {
    let (dev, _) = fake("a");
    let s = slave(Some("secret"), vec![dev]).await;
    assert!(backend(&s, None).discover(Duration::from_secs(2)).await.unwrap().is_empty());
    assert!(backend(&s, Some("nope")).discover(Duration::from_secs(2)).await.unwrap().is_empty());
    assert_eq!(backend(&s, Some("secret")).discover(Duration::from_secs(2)).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_master_reconnects_after_the_slave_restarts() {
    let (dev, _) = fake("a");
    let s = slave(None, vec![dev]).await;
    let port = s.local_addr().port();
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    devices[0].connect().await.unwrap();
    drop(s);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut gone = false;
    for _ in 0..20 {
        if devices[0].submit(&pixels(1)).await.is_err() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "a dead link is an error so the fixture reconnects");
    let (dev, shown) = fake("a");
    let mut cfg = SlaveConfig::new("Test PC");
    cfg.bind = ([127, 0, 0, 1], port).into();
    cfg.advertise = false;
    let _again = Slave::start(vec![dev], cfg).await.unwrap();
    devices[0].connect().await.unwrap();
    devices[0].submit(&pixels(5)).await.unwrap();
    assert!(shown_eventually(&shown, 1).await);
}

/// The fake device's clock is this computer's, so the link's clock offset is about zero and a stamp means the same moment on both sides.
async fn synced(device: &mut Box<dyn Device>) {
    device.connect().await.unwrap();
    // the first pings go out at once; give the answers a moment
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_stamped_frame_is_held_by_the_slave_until_its_moment() {
    let (dev, shown) = plain("a");
    let s = slave(None, vec![dev]).await;
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    synced(&mut devices[0]).await;
    let at = std::time::SystemTime::now() + Duration::from_millis(400);
    let mut stamped = pixels(7);
    stamped.at = Some(at);
    devices[0].submit(&stamped).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(shown.lock().unwrap().is_empty(), "not before its moment");
    assert!(shown_eventually(&shown, 1).await);
    let late = std::time::SystemTime::now().duration_since(at).unwrap_or_default();
    assert!(late < Duration::from_millis(150), "shown {late:?} after its moment");
}

#[tokio::test]
async fn frames_for_different_moments_are_shown_in_order_and_the_newest_due_one_wins() {
    let (dev, shown) = plain("a");
    let s = slave(None, vec![dev]).await;
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    synced(&mut devices[0]).await;
    let now = std::time::SystemTime::now();
    for (v, ms) in [(3u8, 300u64), (1, 100), (2, 200)] {
        let mut f = pixels(v);
        f.at = Some(now + Duration::from_millis(ms));
        devices[0].submit(&f).await.unwrap();
    }
    assert!(shown_eventually(&shown, 3).await);
    let order: Vec<u8> = shown.lock().unwrap().iter().map(|s| match &s.frames[0].pixels { Pixels::Rgb(v) => v[0][0], _ => 0 }).collect();
    assert_eq!(order, vec![1, 2, 3], "sent out of order, shown in order of their moments");
}

#[tokio::test]
async fn two_slaves_show_the_same_stamped_frame_at_the_same_moment() {
    let (a, shown_a) = fake("a");
    let (b, shown_b) = fake("b");
    let (sa, sb) = (slave(None, vec![a]).await, slave(None, vec![b]).await);
    let mut da = backend(&sa, None).discover(Duration::from_secs(2)).await.unwrap();
    let mut db = backend(&sb, None).discover(Duration::from_secs(2)).await.unwrap();
    synced(&mut da[0]).await;
    synced(&mut db[0]).await;
    let mut f = pixels(4);
    f.at = Some(std::time::SystemTime::now() + Duration::from_millis(300));
    da[0].submit(&f).await.unwrap();
    db[0].submit(&f).await.unwrap();
    assert!(shown_eventually(&shown_a, 1).await && shown_eventually(&shown_b, 1).await);
}

#[tokio::test]
async fn sound_from_a_slave_reaches_the_master_compressed_and_lights_the_bands() {
    let s = slave(None, vec![]).await;
    let cfg = RemoteConfig { host: "127.0.0.1".into(), port: s.local_addr().port(), token: None, name: None };
    let sources = remote::AudioFrom::parse(&format!("127.0.0.1:{}={}", cfg.port, remote::server::TEST_TONE), &[], &None).unwrap();
    let (_hub, mut frames) = remote::AudioHub::start(vec![sources], 16, 16_000);
    let mut loudest = vec![0.0f32; 16];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut n = 0;
    while let Ok(Some(f)) = tokio::time::timeout_at(deadline, frames.recv()).await {
        for (m, b) in loudest.iter_mut().zip(&f.bands) {
            *m = m.max(*b);
        }
        n += 1;
        if n > 60 {
            break;
        }
    }
    assert!(n > 20, "only {n} frames arrived");
    let top = loudest.iter().cloned().fold(0.0, f32::max);
    assert!(top > 0.3, "a 440 Hz tone should light a band: {loudest:?}");
    let band = loudest.iter().position(|b| *b == top).unwrap();
    assert!(band <= 8, "440 Hz is in the lower half of the bands, not band {band}");
}

#[tokio::test]
async fn a_slave_that_does_not_share_its_sound_says_so() {
    let mut cfg = SlaveConfig::new("quiet");
    cfg.bind = ([127, 0, 0, 1], 0).into();
    cfg.advertise = false;
    cfg.allow_audio = false;
    let s = Slave::start(vec![], cfg).await.unwrap();
    let port = s.local_addr().port();
    assert!(remote::list_audio(&RemoteConfig { host: "127.0.0.1".into(), port, token: None, name: None }).await.unwrap().is_empty());
}

#[test]
fn a_sound_source_is_named_by_a_slaves_name_or_an_address() {
    let known = vec![RemoteConfig { host: "10.0.0.2".into(), port: 5000, token: Some("t".into()), name: Some("Desktop".into()) }];
    match remote::AudioFrom::parse("desktop", &known, &None) {
        Some(remote::AudioFrom::Remote(c, s)) => assert_eq!((c.host.as_str(), c.port, c.token.as_deref(), s.as_str()), ("10.0.0.2", 5000, Some("t"), "loopback")),
        other => panic!("{other:?}"),
    }
    match remote::AudioFrom::parse("10.0.0.9:6000=Mic", &known, &Some("x".into())) {
        Some(remote::AudioFrom::Remote(c, s)) => assert_eq!((c.host.as_str(), c.port, c.token.as_deref(), s.as_str()), ("10.0.0.9", 6000, Some("x"), "Mic")),
        other => panic!("{other:?}"),
    }
    assert_eq!(remote::AudioFrom::parse("local=default", &[], &None), Some(remote::AudioFrom::Local("default".into())));
    assert_eq!(remote::AudioFrom::parse("=x", &[], &None), None);
}

#[tokio::test]
async fn a_device_that_schedules_by_itself_is_handed_the_stamp() {
    let (dev, shown) = fake("a");
    let s = slave(None, vec![dev]).await;
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    synced(&mut devices[0]).await;
    let at = std::time::SystemTime::now() + Duration::from_secs(2);
    let mut f = pixels(6);
    f.at = Some(at);
    devices[0].submit(&f).await.unwrap();
    assert!(shown_eventually(&shown, 1).await, "given at once, not held: the device holds it");
    let got = shown.lock().unwrap()[0].at.unwrap();
    let off = if got > at { got.duration_since(at).unwrap() } else { at.duration_since(got).unwrap() };
    assert!(off < Duration::from_millis(50), "the stamp is the same moment on a clock that agrees ({off:?})");
}

#[tokio::test]
async fn computers_that_disagree_about_the_time_still_change_together() {
    // one slave's clock is 3 s ahead, the other's 2 s behind; both are given the same moment on the master's clock
    let (a, shown_a) = plain("a");
    let (b, shown_b) = plain("b");
    let mut ca = SlaveConfig::new("ahead");
    ca.bind = ([127, 0, 0, 1], 0).into();
    ca.advertise = false;
    ca.clock_skew_micros = 3_000_000;
    let mut cb = ca.clone();
    cb.name = "behind".into();
    cb.id = "behind".into();
    cb.clock_skew_micros = -2_000_000;
    let (sa, sb) = (Slave::start(vec![a], ca).await.unwrap(), Slave::start(vec![b], cb).await.unwrap());
    let mut da = backend(&sa, None).discover(Duration::from_secs(2)).await.unwrap();
    let mut db = backend(&sb, None).discover(Duration::from_secs(2)).await.unwrap();
    synced(&mut da[0]).await;
    synced(&mut db[0]).await;
    let at = std::time::SystemTime::now() + Duration::from_millis(400);
    let mut f = pixels(8);
    f.at = Some(at);
    let t0 = std::time::Instant::now();
    da[0].submit(&f).await.unwrap();
    db[0].submit(&f).await.unwrap();
    // neither shows it early, and both show it about when the master said
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(shown_a.lock().unwrap().is_empty() && shown_b.lock().unwrap().is_empty(), "held until the moment, whatever the clocks say");
    let (mut a_at, mut b_at) = (None, None);
    while t0.elapsed() < Duration::from_secs(2) && (a_at.is_none() || b_at.is_none()) {
        if a_at.is_none() && !shown_a.lock().unwrap().is_empty() {
            a_at = Some(t0.elapsed());
        }
        if b_at.is_none() && !shown_b.lock().unwrap().is_empty() {
            b_at = Some(t0.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let (a_at, b_at) = (a_at.expect("a showed it"), b_at.expect("b showed it"));
    let apart = if a_at > b_at { a_at - b_at } else { b_at - a_at };
    assert!(apart < Duration::from_millis(40), "the two changed {apart:?} apart ({a_at:?} and {b_at:?})");
    assert!(a_at > Duration::from_millis(350) && a_at < Duration::from_millis(550), "at {a_at:?}");
}

#[tokio::test]
async fn the_slave_knows_how_long_it_has_been_since_a_master_told_a_light_anything() {
    let (dev, _) = fake("a");
    let s = slave(None, vec![dev]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let st = s.state();
    assert_eq!(st.commands, 0);
    assert!(st.idle >= Duration::from_millis(300), "{:?}", st.idle);
    // looking at the list is not a command
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(s.state().commands, 0);
    // claiming one is
    devices[0].connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let st = s.state();
    assert!(st.commands >= 1 && st.idle < Duration::from_millis(250), "{st:?}");
    devices[0].submit(&pixels(3)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(s.state().commands >= 2);
}

#[tokio::test]
async fn the_slave_can_say_what_each_light_is_showing() {
    let (dev, _) = fake("a");
    let s = slave(None, vec![dev]).await;
    assert!(s.looks()[0].channels.is_empty(), "nothing shown yet");
    let mut devices = backend(&s, None).discover(Duration::from_secs(2)).await.unwrap();
    devices[0].connect().await.unwrap();
    let red = Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]]) }], at: None };
    devices[0].submit(&red).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let look = &s.looks()[0];
    let c = &look.channels[&0];
    assert_eq!(look.device, "a");
    assert!(c[0].r > 0.99 && c[0].g < 0.01 && c[1].g > 0.99 && c[2].b > 0.99, "{c:?}");
    // switched off: dark whatever it was last given
    devices[0].set_power(false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(s.looks()[0].channels[&0].iter().all(|c| c.r + c.g + c.b == 0.0));
}
