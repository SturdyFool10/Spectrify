//! Windows Dynamic Lighting (Windows 11 23H2 and later): the OS's own lighting API, which drives every device that implements the HID
//! LampArray standard (Razer, Logitech, SteelSeries, Corsair and many others ship firmware for it) with no vendor software.
//!
//! Each LampArray is a point cloud: the OS reports a bounding box and every lamp's position in it, and that becomes the lamp's place on the
//! canvas. Windows only lets an app drive the lights while it is in the foreground unless the user grants it background control in
//! Settings > Personalization > Dynamic Lighting ("Background light control"), so without that grant the lights follow the window focus.
//! Releasing the arrays on disconnect hands them back to the user's own settings.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::sync::Arc;
use std::time::Duration;

/// What the OS reports about one LampArray.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayInfo {
    pub id: String,
    pub name: String,
    /// Lamp positions in the unit cube, in lamp-index order.
    pub lamps: Vec<[f32; 3]>,
    pub min_update_interval: Duration,
}

/// The OS side, so the device logic is testable anywhere.
pub trait LampArrays: Send + Sync {
    fn list(&self) -> Result<Vec<ArrayInfo>>;
    fn set(&self, id: &str, colours: &[[u8; 3]]) -> Result<()>;
    fn release(&self, id: &str);
}

/// Positions in a bounding box (micrometres or metres: any unit) as fractions of it; y is flipped to the canvas's downward direction.
pub fn unit_positions(positions: &[[f32; 3]], bounds: [f32; 3]) -> Vec<[f32; 3]> {
    let unit = |v: f32, a: usize| if bounds[a] > 0.0 { (v / bounds[a]).clamp(0.0, 1.0) } else { 0.5 };
    positions.iter().map(|p| [unit(p[0], 0), 1.0 - unit(p[1], 1), unit(p[2], 2)]).collect()
}

pub struct LampArrayDevice {
    os: Arc<dyn LampArrays>,
    info: DeviceInfo,
    id: String,
    lamps: usize,
}

impl LampArrayDevice {
    pub fn new(os: Arc<dyn LampArrays>, a: ArrayInfo) -> LampArrayDevice {
        let max_fps = (1.0 / a.min_update_interval.as_secs_f32().max(1.0 / 60.0)).clamp(1.0, 60.0);
        let caps = Capabilities { max_fps, ..Default::default() };
        let shape = if a.lamps.is_empty() { Shape::Single } else { Shape::Points(a.lamps.clone()) };
        let mut info = DeviceInfo::new(format!("dynamic-lighting:{}", a.id), a.name.clone(), "dynamic-lighting", vec![ChannelDesc::new("lamps", shape).caps(caps)]);
        info.model = Some(format!("LampArray, {} lamps", a.lamps.len()));
        LampArrayDevice { os, info, id: a.id, lamps: a.lamps.len().max(1) }
    }
}

#[async_trait]
impl Device for LampArrayDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("lamp arrays take RGB pixels".into())) };
        let mut colours = p.clone();
        colours.resize(self.lamps, [0; 3]);
        let (os, id) = (self.os.clone(), self.id.clone());
        tokio::task::spawn_blocking(move || os.set(&id, &colours)).await.map_err(|e| Error::Other(e.to_string()))?
    }

    async fn disconnect(&mut self) {
        let (os, id) = (self.os.clone(), self.id.clone());
        let _ = tokio::task::spawn_blocking(move || os.release(&id)).await;
    }
}

#[cfg(windows)]
mod real {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Lights::LampArray;
    use windows::UI::Color;

    #[derive(Default)]
    pub struct Os {
        open: Mutex<HashMap<String, LampArray>>,
    }

    fn err(e: windows::core::Error) -> Error {
        Error::Disconnected(e.to_string())
    }

    impl LampArrays for Os {
        fn list(&self) -> Result<Vec<ArrayInfo>> {
            let selector = LampArray::GetDeviceSelector().map_err(err)?;
            let found = DeviceInformation::FindAllAsyncAqsFilter(&selector).map_err(err)?.join().map_err(err)?;
            let mut out = Vec::new();
            for d in found {
                let id = d.Id().map_err(err)?;
                let Ok(array) = LampArray::FromIdAsync(&id).and_then(|op| op.join()) else { continue };
                let b = array.BoundingBox().map_err(err)?;
                let n = array.LampCount().map_err(err)?;
                let mut pos = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let p = array.GetLampInfo(i).map_err(err)?.Position().map_err(err)?;
                    pos.push([p.x, p.y, p.z]);
                }
                let interval = array.MinUpdateInterval().map_err(err)?;
                let id = id.to_string_lossy();
                out.push(ArrayInfo {
                    name: d.Name().map(|n| n.to_string_lossy()).unwrap_or_else(|_| "Dynamic Lighting device".into()),
                    lamps: unit_positions(&pos, [b.x, b.y, b.z]),
                    min_update_interval: Duration::from_nanos(interval.duration.max(0) as u64 * 100),
                    id: id.clone(),
                });
                self.open.lock().unwrap().insert(id, array);
            }
            Ok(out)
        }

        fn set(&self, id: &str, colours: &[[u8; 3]]) -> Result<()> {
            let open = self.open.lock().unwrap();
            let array = open.get(id).ok_or_else(|| Error::Disconnected(format!("{id} is gone")))?;
            if !array.IsConnected().map_err(err)? {
                return Err(Error::Disconnected(format!("{id} is unplugged")));
            }
            let cs: Vec<Color> = colours.iter().map(|c| Color { A: 255, R: c[0], G: c[1], B: c[2] }).collect();
            let idx: Vec<i32> = (0..cs.len() as i32).collect();
            array.SetColorsForIndices(&cs, &idx).map_err(err)
        }

        fn release(&self, id: &str) {
            // dropping the LampArray gives the lights back to the user's own settings
            self.open.lock().unwrap().remove(id);
        }
    }
}

/// Every LampArray the OS lists (Windows 11 only; empty elsewhere).
pub struct DynamicLightingBackend {
    /// A prepared OS, mostly for tests; the real one is used on Windows when `None`.
    pub os: Option<Arc<dyn LampArrays>>,
}

impl Default for DynamicLightingBackend {
    fn default() -> Self {
        DynamicLightingBackend { os: None }
    }
}

#[async_trait]
impl Backend for DynamicLightingBackend {
    fn name(&self) -> &'static str {
        "dynamic-lighting"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let os: Option<Arc<dyn LampArrays>> = match &self.os {
            Some(o) => Some(o.clone()),
            #[cfg(windows)]
            None => Some(Arc::new(real::Os::default())),
            #[cfg(not(windows))]
            None => None,
        };
        let Some(os) = os else { return Ok(Vec::new()) };
        let o = os.clone();
        match tokio::task::spawn_blocking(move || o.list()).await {
            Ok(Ok(list)) => Ok(list.into_iter().map(|a| Box::new(LampArrayDevice::new(os.clone(), a)) as Box<dyn Device>).collect()),
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "Dynamic Lighting is not available");
                Ok(Vec::new())
            }
            Err(e) => Err(Error::Other(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        sets: Mutex<Vec<(String, Vec<[u8; 3]>)>>,
        released: Mutex<Vec<String>>,
    }

    impl LampArrays for Fake {
        fn list(&self) -> Result<Vec<ArrayInfo>> {
            Ok(vec![ArrayInfo { id: "usb#vid_1532".into(), name: "Razer keyboard".into(), lamps: vec![[0.0, 1.0, 0.5], [1.0, 0.0, 0.5]], min_update_interval: Duration::from_millis(33) }])
        }
        fn set(&self, id: &str, c: &[[u8; 3]]) -> Result<()> {
            self.sets.lock().unwrap().push((id.into(), c.to_vec()));
            Ok(())
        }
        fn release(&self, id: &str) {
            self.released.lock().unwrap().push(id.into());
        }
    }

    #[test]
    fn positions_become_fractions_of_the_bounding_box() {
        assert_eq!(unit_positions(&[[0.0, 0.0, 0.0], [100.0, 40.0, 0.0]], [100.0, 40.0, 0.0]), vec![[0.0, 1.0, 0.5], [1.0, 0.0, 0.5]]);
    }

    #[tokio::test]
    async fn arrays_become_point_clouds_that_are_released_on_disconnect() {
        let os = Arc::new(Fake::default());
        let backend = DynamicLightingBackend { os: Some(os.clone()) };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1);
        let d = &mut devices[0];
        assert_eq!((d.info().id.as_str(), d.info().name.as_str()), ("dynamic-lighting:usb#vid_1532", "Razer keyboard"));
        assert!(matches!(&d.info().channels[0].shape, Shape::Points(p) if p.len() == 2));
        assert!((d.info().channels[0].caps.max_fps - 30.3).abs() < 0.1, "the OS's minimum update interval sets the frame rate");
        d.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[1, 2, 3]]) }], at: None }).await.unwrap();
        d.disconnect().await;
        assert_eq!(os.sets.lock().unwrap()[0].1, vec![[1, 2, 3], [0, 0, 0]], "a short frame is padded with black");
        assert_eq!(*os.released.lock().unwrap(), vec!["usb#vid_1532".to_string()]);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn without_the_os_api_there_are_no_devices() {
        assert!(DynamicLightingBackend::default().discover(Duration::from_secs(1)).await.unwrap().is_empty());
    }
}
