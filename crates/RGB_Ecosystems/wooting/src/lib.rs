//! Wooting analog keyboards through the Wooting RGB SDK (Windows, macOS and Linux; the SDK talks USB HID itself, so Wootility need not
//! be running).
//!
//! The keyboard is a 21 x 6 matrix; positions without a key are ignored by the firmware. The SDK keeps the keyboard's own lighting aside and
//! puts it back on `reset`, which runs on disconnect, so stopping the application gives the keyboard its colours back.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::time::Duration;

pub const COLUMNS: usize = 21;
pub const ROWS: usize = 6;

/// What the device needs from the SDK, so it can be tested without a keyboard.
pub trait Keyboard: Send {
    fn connected(&self) -> bool;
    /// Sets the whole colour array `(row, column, rgb)`; returns whether anything changed.
    fn set_full(&mut self, keys: &[((u8, u8), (u8, u8, u8))]) -> bool;
    fn update(&mut self) -> bool;
    /// Gives the keyboard its own lighting back.
    fn reset(&mut self) -> bool;
}

struct Sdk(wooting_rgb::RgbKeyboard);

impl Keyboard for Sdk {
    fn connected(&self) -> bool {
        wooting_rgb::is_wooting_keyboard_connected()
    }
    fn set_full(&mut self, keys: &[((u8, u8), (u8, u8, u8))]) -> bool {
        self.0.array_set_full(keys)
    }
    fn update(&mut self) -> bool {
        self.0.array_update()
    }
    fn reset(&mut self) -> bool {
        self.0.reset_all()
    }
}

pub type Opener = Box<dyn Fn() -> Box<dyn Keyboard> + Send + Sync>;

pub struct WootingDevice {
    info: DeviceInfo,
    open: Opener,
    kb: Option<Box<dyn Keyboard>>,
}

impl WootingDevice {
    pub fn new(open: Opener) -> WootingDevice {
        let caps = Capabilities { max_fps: 60.0, ..Default::default() };
        let mut info = DeviceInfo::new("wooting:keyboard", "Wooting keyboard", "wooting", vec![ChannelDesc::new("keys", Shape::matrix(COLUMNS, ROWS)).caps(caps)]);
        info.model = Some("Wooting RGB SDK".into());
        WootingDevice { info, open, kb: None }
    }

    /// The device over the real SDK.
    pub fn sdk() -> WootingDevice {
        WootingDevice::new(Box::new(|| Box::new(Sdk(wooting_rgb::RgbKeyboard::default()))))
    }
}

#[async_trait]
impl Device for WootingDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let kb = (self.open)();
        if !kb.connected() {
            return Err(Error::Disconnected("no Wooting keyboard is connected".into()));
        }
        self.kb = Some(kb);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let kb = self.kb.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        if !kb.connected() {
            self.kb = None;
            return Err(Error::Disconnected("the keyboard was unplugged".into()));
        }
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a keyboard takes RGB pixels".into())) };
        let keys: Vec<((u8, u8), (u8, u8, u8))> = p.iter().take(COLUMNS * ROWS).enumerate().map(|(i, c)| (((i / COLUMNS) as u8, (i % COLUMNS) as u8), (c[0], c[1], c[2]))).collect();
        kb.set_full(&keys);
        kb.update();
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut kb) = self.kb.take() {
            kb.reset();
        }
    }
}

/// Finds a Wooting keyboard on USB through the SDK.
#[derive(Default)]
pub struct WootingBackend;

#[async_trait]
impl Backend for WootingBackend {
    fn name(&self) -> &'static str {
        "wooting"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let present = tokio::task::spawn_blocking(wooting_rgb::is_wooting_keyboard_connected).await.unwrap_or(false);
        Ok(if present { vec![Box::new(WootingDevice::sdk())] } else { Vec::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct State {
        keys: Vec<((u8, u8), (u8, u8, u8))>,
        updates: usize,
        resets: usize,
        plugged: bool,
    }

    struct Fake(Arc<Mutex<State>>);

    impl Keyboard for Fake {
        fn connected(&self) -> bool {
            self.0.lock().unwrap().plugged
        }
        fn set_full(&mut self, keys: &[((u8, u8), (u8, u8, u8))]) -> bool {
            self.0.lock().unwrap().keys = keys.to_vec();
            true
        }
        fn update(&mut self) -> bool {
            self.0.lock().unwrap().updates += 1;
            true
        }
        fn reset(&mut self) -> bool {
            self.0.lock().unwrap().resets += 1;
            true
        }
    }

    fn device(state: &Arc<Mutex<State>>) -> WootingDevice {
        let s = state.clone();
        WootingDevice::new(Box::new(move || Box::new(Fake(s.clone()))))
    }

    fn sub(p: Vec<[u8; 3]>) -> Submission {
        Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(p) }], at: None }
    }

    #[tokio::test]
    async fn the_matrix_is_row_major_and_reset_gives_the_lighting_back() {
        let state = Arc::new(Mutex::new(State { plugged: true, ..Default::default() }));
        let mut dev = device(&state);
        assert_eq!(dev.info().channels[0].shape, Shape::matrix(21, 6));
        dev.connect().await.unwrap();
        let mut frame = vec![[0u8; 3]; COLUMNS * ROWS];
        frame[COLUMNS + 2] = [1, 2, 3]; // row 1, column 2
        frame[COLUMNS * ROWS - 1] = [9, 9, 9];
        dev.submit(&sub(frame)).await.unwrap();
        {
            let s = state.lock().unwrap();
            assert_eq!(s.keys.len(), 126);
            assert!(s.keys.contains(&((1, 2), (1, 2, 3))));
            assert!(s.keys.contains(&((5, 20), (9, 9, 9))));
            assert_eq!(s.updates, 1);
        }
        dev.disconnect().await;
        assert_eq!(state.lock().unwrap().resets, 1);
    }

    #[tokio::test]
    async fn no_keyboard_means_a_disconnect_error_the_fixture_can_retry() {
        let state = Arc::new(Mutex::new(State::default()));
        let mut dev = device(&state);
        assert!(matches!(dev.connect().await, Err(Error::Disconnected(_))));
        state.lock().unwrap().plugged = true;
        dev.connect().await.unwrap();
        state.lock().unwrap().plugged = false;
        assert!(matches!(dev.submit(&sub(vec![[0; 3]; 126])).await, Err(Error::Disconnected(_))));
    }
}
