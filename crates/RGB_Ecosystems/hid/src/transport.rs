//! The one thing the protocols need from a HID device, so they can be tested against an in-memory fake and run over hidapi for real.

use rgb::{Error, Result};
use std::sync::{Arc, Mutex};

pub trait Transport: Send {
    /// An output report: `data[0]` is the report id (0 when the device has none).
    fn write(&mut self, data: &[u8]) -> Result<()>;
    /// The next input report, or `None` when nothing arrives within `timeout_ms`.
    fn read(&mut self, timeout_ms: i32) -> Result<Option<Vec<u8>>>;
    /// A feature report: `data[0]` is the report id.
    fn send_feature(&mut self, data: &[u8]) -> Result<()>;
    /// A feature report of `len` bytes including the leading id.
    fn get_feature(&mut self, id: u8, len: usize) -> Result<Vec<u8>>;
    fn descriptor(&mut self) -> Result<Vec<u8>>;
}

pub struct HidTransport(pub hidapi::HidDevice);

fn dead(e: hidapi::HidError) -> Error {
    Error::Disconnected(e.to_string())
}

impl Transport for HidTransport {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.0.write(data).map(|_| ()).map_err(dead)
    }

    fn read(&mut self, timeout_ms: i32) -> Result<Option<Vec<u8>>> {
        let mut buf = [0u8; 256];
        let n = self.0.read_timeout(&mut buf, timeout_ms).map_err(dead)?;
        Ok(if n == 0 { None } else { Some(buf[..n].to_vec()) })
    }

    fn send_feature(&mut self, data: &[u8]) -> Result<()> {
        self.0.send_feature_report(data).map_err(dead)
    }

    fn get_feature(&mut self, id: u8, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len.max(1)];
        buf[0] = id;
        let n = self.0.get_feature_report(&mut buf).map_err(dead)?;
        buf.truncate(n);
        Ok(buf)
    }

    fn descriptor(&mut self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
        let n = self.0.get_report_descriptor(&mut buf).map_err(dead)?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// Opens a transport; called again on every reconnect.
pub type Opener = Arc<dyn Fn() -> Result<Box<dyn Transport>> + Send + Sync>;

/// A transport shared between the async device and the blocking calls it makes.
#[derive(Clone)]
pub struct Link(Arc<Mutex<Option<Box<dyn Transport>>>>);

impl Link {
    pub fn new() -> Link {
        Link(Arc::new(Mutex::new(None)))
    }

    pub fn set(&self, t: Box<dyn Transport>) {
        *self.0.lock().unwrap() = Some(t);
    }

    pub fn close(&self) {
        *self.0.lock().unwrap() = None;
    }

    /// Runs `f` on a blocking thread with the open transport; a closed link is `Disconnected`, and a failed call closes it.
    pub async fn with<T: Send + 'static>(&self, f: impl FnOnce(&mut dyn Transport) -> Result<T> + Send + 'static) -> Result<T> {
        let me = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = me.lock().unwrap();
            let t = guard.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
            let r = f(t.as_mut());
            if matches!(r, Err(Error::Disconnected(_))) {
                *guard = None;
            }
            r
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }
}

impl Default for Link {
    fn default() -> Self {
        Link::new()
    }
}
