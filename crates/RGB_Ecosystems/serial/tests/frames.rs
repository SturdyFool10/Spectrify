use rgb::{Color, Device, Fixture, FixtureConfig, Frame};
use serial::{adalight_frame, enttec_frame, Protocol, SerialConfig, SerialDevice};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn adalight_header_and_checksum() {
    // 300 LEDs: count - 1 = 299 = 0x012B; checksum = 0x01 ^ 0x2B ^ 0x55 = 0x7F
    let f = adalight_frame(&vec![[1, 2, 3]; 300]);
    assert_eq!(&f[..6], b"Ada\x01\x2B\x7F");
    assert_eq!(f.len(), 6 + 900);
    assert_eq!(&f[6..9], &[1, 2, 3]);
    assert_eq!(&adalight_frame(&[[9, 9, 9]])[..6], b"Ada\x00\x00\x55");
}

#[test]
fn enttec_widget_framing() {
    let f = enttec_frame(&[10, 20, 30]);
    assert_eq!(f, vec![0x7E, 6, 4, 0, 0, 10, 20, 30, 0xE7]);
    assert_eq!(enttec_frame(&vec![0; 600]).len(), 5 + 512 + 1, "one universe at most");
}

#[tokio::test]
async fn the_baud_rate_limits_the_frame_rate_and_frames_reach_the_port() {
    let slow = SerialDevice::new(SerialConfig::adalight("x", "/dev/null", 115_200, 300));
    assert!(slow.info().channels[0].caps.max_fps < 13.0, "300 LEDs at 115200 baud: {}", slow.info().channels[0].caps.max_fps);
    let fast = SerialDevice::new(SerialConfig::adalight("x", "/dev/null", 2_000_000, 60));
    assert_eq!(fast.info().channels[0].caps.max_fps, 60.0);

    let sink = Sink::default();
    let cfg = SerialConfig { order: rgb::ColorOrder::Grb, protocol: Protocol::Adalight, ..SerialConfig::adalight("Strip", "test", 1_000_000, 4) };
    let fixture = Fixture::spawn(Box::new(SerialDevice::with_writer(cfg, Box::new(sink.clone()))), FixtureConfig::default());
    let mut f = Frame::strip(4);
    f.fill(Color::new(1.0, 0.0, 0.0));
    fixture.present(&f);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let bytes = sink.0.lock().unwrap().clone();
    assert_eq!(&bytes[..6], b"Ada\x00\x03\x56");
    assert_eq!(&bytes[6..9], &[0, 255, 0], "red in GRB order");
}

#[tokio::test]
async fn a_missing_port_is_a_reconnectable_error_not_a_panic() {
    let mut d = SerialDevice::new(SerialConfig::adalight("x", "/dev/does-not-exist", 115_200, 4));
    let err = Device::connect(&mut d).await.unwrap_err();
    assert!(err.is_transient() && err.to_string().contains("does-not-exist"), "{err}");
}
