use linux_leds::LinuxLedsBackend;
use rgb::{Backend, Color, ColorModel, Fixture, FixtureConfig, Frame};
use std::path::Path;
use std::time::Duration;

fn led(root: &Path, name: &str, files: &[(&str, &str)]) {
    let d = root.join(name);
    std::fs::create_dir_all(&d).unwrap();
    for (f, c) in files {
        std::fs::write(d.join(f), c).unwrap();
    }
}

#[tokio::test]
async fn finds_lighting_leds_and_writes_colours_in_the_devices_channel_order() {
    let root = std::env::temp_dir().join(format!("spectrify-sysfs-{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    led(&root, "rgb:kbd_backlight", &[("brightness", "0"), ("max_brightness", "100"), ("multi_index", "green red blue\n"), ("multi_intensity", "0 0 0")]);
    led(&root, "platform::kbd_backlight", &[("brightness", "0"), ("max_brightness", "3")]);
    led(&root, "input3::capslock", &[("brightness", "0"), ("max_brightness", "1")]); // an indicator, not lighting
    led(&root, "broken", &[("brightness", "0")]); // no max_brightness: skipped
    let mut devs = LinuxLedsBackend { root: root.clone() }.discover(Duration::from_secs(1)).await.unwrap();
    assert_eq!(devs.iter().map(|d| d.info().name.as_str()).collect::<Vec<_>>(), vec!["platform::kbd_backlight", "rgb:kbd_backlight"]);
    assert_eq!(devs[0].info().channels[0].caps.color, ColorModel::Mono);
    assert_eq!(devs[1].info().channels[0].caps.color, ColorModel::Rgb);

    let rgb_fx = Fixture::spawn(devs.remove(1), FixtureConfig::default());
    let mono_fx = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(1.0, 0.5, 0.0);
    rgb_fx.present(&f);
    f[0] = Color::gray(1.0);
    mono_fx.present(&f);
    tokio::time::sleep(Duration::from_millis(300)).await;
    // intensities in the order the driver listed: green red blue; 100 is full scale
    assert_eq!(std::fs::read_to_string(root.join("rgb:kbd_backlight/multi_intensity")).unwrap(), "50 100 0");
    assert_eq!(std::fs::read_to_string(root.join("rgb:kbd_backlight/brightness")).unwrap(), "100");
    assert_eq!(std::fs::read_to_string(root.join("platform::kbd_backlight/brightness")).unwrap(), "3");
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn a_machine_without_sysfs_leds_is_quietly_empty() {
    assert!(LinuxLedsBackend { root: "/definitely/not/here".into() }.discover(Duration::from_secs(1)).await.unwrap().is_empty());
}
