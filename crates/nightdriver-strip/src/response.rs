use crate::encode::RESPONSE_SIZE;
use crate::error::{Error, Result};

/// The 72-byte status record the device sends after each accepted frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Response {
    /// Firmware build number.
    pub flash_version: u32,
    /// Frames the device can buffer.
    pub buffer_size: u32,
    /// Frames currently queued.
    pub buffer_pos: u32,
    /// Device frames per second.
    pub fps: u32,
    /// Estimated power draw.
    pub watts: u32,
    /// Response sequence number.
    pub sequence: u64,
    /// Device clock (seconds).
    pub clock: f64,
    /// Seconds until the oldest queued frame is due.
    pub oldest_packet: f64,
    /// Seconds until the newest queued frame is due.
    pub newest_packet: f64,
    /// Brightness.
    pub brightness: f64,
    /// WiFi RSSI.
    pub wifi_signal: f64,
}

impl Response {
    /// Longest lead (seconds) you can stamp frames ahead at `frames_per_second` before the device's
    /// ring of `buffer_size` frames wraps and overwrites the frames about to be shown. The device
    /// reports the ring of channel 0; leave headroom (half of this is a good ceiling).
    pub fn max_lead(&self, frames_per_second: f64) -> f64 {
        if frames_per_second > 0.0 && self.buffer_size > 1 {
            (self.buffer_size - 1) as f64 / frames_per_second
        } else {
            0.0
        }
    }
}

/// Decode one status record (the first [`RESPONSE_SIZE`] bytes of `input`).
pub fn parse_response(input: &[u8]) -> Result<Response> {
    let p = input.get(..RESPONSE_SIZE).ok_or(Error::ResponseTooShort)?;
    let u32_at = |o: usize| u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
    let u64_at = |o: usize| u64::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3], p[o + 4], p[o + 5], p[o + 6], p[o + 7]]);
    let f64_at = |o: usize| f64::from_bits(u64_at(o));
    if u32_at(0) as usize != RESPONSE_SIZE {
        return Err(Error::ResponseBadSize);
    }
    Ok(Response {
        sequence: u64_at(4),
        flash_version: u32_at(12),
        clock: f64_at(16),
        oldest_packet: f64_at(24),
        newest_packet: f64_at(32),
        brightness: f64_at(40),
        wifi_signal: f64_at(48),
        buffer_size: u32_at(56),
        buffer_pos: u32_at(60),
        fps: u32_at(64),
        watts: u32_at(68),
    })
}
