//! What the ESP32 on the other end expects and sends back. Everything here is derived from the
//! NightDriverStrip firmware (`socketserver.cpp`, `network.cpp`, `ledbuffer.cpp`, `drawing.cpp`);
//! see `documentation.md`, "Device behaviour".
//!
//! * [`Topology`] describes the device's channels so a frame is validated *before* it is sent (the
//!   firmware answers an oversized frame by dropping the TCP connection)
//! * [`peak_packet`] audio band packets for the sound-reactive effects
//! * [`ResponseDecoder`] incremental decoder for the 72-byte status records the device sends back
//! * [`PreviewDecoder`] incremental decoder for the device's LED preview stream (TCP port 12000)
//! * [`DeviceClock`] maps your clock onto the device's so timestamped frames show on time

use alloc::vec::Vec;
use core::time::Duration;

use crate::color::Color;
use crate::encode::{wrap_compressed_impl, HEADER_SIZE, RESPONSE_SIZE};
use crate::error::{Error, Result};
use crate::response::{parse_response, Response};
use crate::surface::{Layout, Matrix, Strip, Surface};
use crate::types::{Channels, Compression, Options, Timestamp};

/// TCP port of the device's LED preview stream (device to client).
pub const PREVIEW_PORT: u16 = 12000;
/// Silence for this long and the device closes your connection (`SO_RCVTIMEO`).
pub const SOCKET_IDLE_TIMEOUT_SECONDS: u32 = 3;
/// After dropping a connection the device re-opens its listener roughly this much later.
pub const DEVICE_RECONNECT_DELAY_MS: u32 = 500;
const PREVIEW_MAGIC: u32 = 0x434C_5244;
const PREVIEW_HEADER_SIZE: usize = 12;
const MAX_PREVIEW_PIXELS: usize = 1 << 20;
const CMD_PEAKDATA: u16 = 4;

// ---------------------------------------------------------------- Topology

/// How strictly a frame must match its channel.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Fit {
    /// Pixel count and width must equal the channel's (recommended; HUB75 shows stale pixels otherwise).
    #[default]
    Exact,
    /// Strips only: fewer LEDs allowed. WS281x outputs just those and blacks the rest (HUB75 would
    /// keep stale pixels, and on matrices the firmware blanks the tail in physical, not logical, order).
    Prefix,
}

/// Dimensions of one device channel (a strip is `height == 1`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ChannelShape {
    /// Width in pixels (strip: the LED count).
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
}

impl ChannelShape {
    /// From dimensions.
    pub const fn new(width: usize, height: usize) -> Self {
        ChannelShape { width, height }
    }
    /// Total pixels.
    pub const fn pixels(self) -> usize {
        self.width * self.height
    }
}

/// The device's channels (WS281x builds have up to 8 identical ones, HUB75 one matrix) and, if audio
/// is enabled, its band count (`NUM_BANDS`, 16 by default). Query the live values from the device
/// (REST `/settings`, `/statistics/static`) rather than assuming: width and height can be changed at
/// runtime.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let device = Topology::matrix(64, 32, 1).audio(16);
/// let frame = Matrix::new(64, 32);
/// let bytes = device.packet(&frame, Channels::first()).unwrap();
/// assert_eq!(device.packet(&Matrix::new(32, 32), ()).unwrap_err(), Error::ShapeMismatch);
/// # assert!(bytes.len() > 24);
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Topology {
    channels: Vec<ChannelShape>,
    bands: usize,
}

impl Topology {
    /// `channels` identical strips of `leds` LEDs.
    pub fn strip(leds: usize, channels: usize) -> Self {
        Self::matrix(leds, 1, channels)
    }
    /// `channels` identical matrices.
    pub fn matrix(width: usize, height: usize, channels: usize) -> Self {
        Topology { channels: alloc::vec![ChannelShape::new(width, height); channels], bands: 0 }
    }
    /// Heterogeneous channels, in channel order.
    pub fn from_channels(channels: impl IntoIterator<Item = ChannelShape>) -> Self {
        Topology { channels: channels.into_iter().collect(), bands: 0 }
    }
    /// Enable audio validation: peak packets must carry exactly `bands` values.
    pub fn audio(mut self, bands: usize) -> Self {
        self.bands = bands;
        self
    }

    /// Number of channels.
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
    /// Shape of channel `index`.
    pub fn channel(&self, index: usize) -> Option<ChannelShape> {
        self.channels.get(index).copied()
    }

    /// The device's `MAXIMUM_PACKET_SIZE`: header plus the largest channel (an assumption: the
    /// firmware sizes it from its compile-time `NUM_LEDS`).
    pub fn max_packet_size(&self) -> usize {
        HEADER_SIZE + 3 * self.channels.iter().map(|c| c.pixels()).max().unwrap_or(0)
    }

    /// Would the device accept this frame on these channels? Checks every selected channel.
    pub fn check<S: Surface>(&self, frame: &S, channels: Channels, fit: Fit) -> Result<()> {
        let (w, h) = (frame.width(), frame.height());
        let n = frame.pixels().len();
        for c in 0..Channels::MAX {
            if !channels.contains(c) {
                continue;
            }
            let shape = self.channels.get(c as usize).ok_or(Error::UnknownChannel)?;
            let same = w == shape.width && h == shape.height;
            let prefix = fit == Fit::Prefix && n <= shape.pixels() && h == 1 && shape.height == 1;
            if !same && !prefix {
                return Err(Error::ShapeMismatch);
            }
        }
        if HEADER_SIZE + 3 * n > self.max_packet_size() {
            return Err(Error::PacketTooLarge);
        }
        Ok(())
    }

    /// `check` (exact fit) then build. Never produces a packet the device would reject.
    pub fn packet<S: Surface>(&self, frame: &S, opts: impl Into<Options>) -> Result<Vec<u8>> {
        self.packet_with(frame, opts, Fit::Exact)
    }

    /// [`packet`](Self::packet) with an explicit [`Fit`]. Allocation failure is an error, not an abort.
    pub fn packet_with<S: Surface>(&self, frame: &S, opts: impl Into<Options>, fit: Fit) -> Result<Vec<u8>> {
        let opts = opts.into();
        self.check(frame, opts.channels, fit)?;
        let mut out = Vec::new();
        frame.append_to(&mut out, &opts, true)?;
        Ok(out)
    }

    /// Audio band packet validated against [`audio`](Self::audio).
    pub fn peak_packet(&self, bands: &[f32], at: Timestamp) -> Result<Vec<u8>> {
        self.peak_packet_with(bands, at, Compression::None)
    }

    /// [`peak_packet`](Self::peak_packet) with optional compression.
    pub fn peak_packet_with(&self, bands: &[f32], at: Timestamp, compression: Compression) -> Result<Vec<u8>> {
        if self.bands != 0 && bands.len() != self.bands {
            return Err(Error::BadBandCount);
        }
        // Like every packet, peak data must fit the firmware's MAXIMUM_PACKET_SIZE (header + 3 * NUM_LEDS).
        if HEADER_SIZE + bands.len() * 4 > self.max_packet_size() {
            return Err(Error::PacketTooLarge);
        }
        peak_packet_with(bands, at, compression)
    }
}

// ---------------------------------------------------------------- Raw packets (escape hatch)

/// The typed API only builds packets the firmware is documented to accept. [`raw_packet`] and
/// [`wrap_compressed`] build **any** packet, so every byte sequence the device can receive is
/// expressible: the legacy "channel 0" mask (`field = 0`), frames whose pixel count disagrees with the
/// payload, unknown or future commands, inner packets with trailing bytes, envelopes with a non-zero
/// reserved word, or deliberate garbage for testing how the device reacts. Nothing here validates.
///
/// `24-byte header + payload`: `u16 command | u16 field | u32 length | u64 seconds | u64 micros | payload`.
/// `field` is the channel mask for command 3 and the band count for command 4.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// // the legacy zero channel mask, which the firmware treats as channel 0
/// let p = raw_packet(3, 0, 1, Timestamp::immediate(), &[255, 0, 0]);
/// assert_eq!(&p[2..4], &[0, 0]);
/// ```
pub fn raw_packet(command: u16, field: u16, length: u32, at: Timestamp, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(&command.to_le_bytes());
    out.extend_from_slice(&field.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&at.seconds.to_le_bytes());
    out.extend_from_slice(&at.micros.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Whether [`wrap_compressed`] may return its input unchanged.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Wrap {
    /// Envelope only if it is smaller than the input and at least 24 bytes (the device needs 24 to
    /// frame it); otherwise the input unchanged.
    #[default]
    Auto,
    /// Always the envelope, even when larger (one under 24 bytes desynchronises the device's stream).
    Always,
}

/// Wrap any complete packet (typed or raw) in the zlib envelope. The firmware ignores `reserved`,
/// sends a status reply for **any** enveloped packet (even audio, which gets none when sent raw), and
/// requires the envelope to fit its `MAXIMUM_PACKET_SIZE`.
pub fn wrap_compressed(inner: &[u8], mode: Wrap, reserved: u32) -> Result<Vec<u8>> {
    wrap_compressed_impl(inner, mode == Wrap::Always, reserved)
}

// ---------------------------------------------------------------- Audio (PEAKDATA)

/// Audio peak packet: `u16 command=4 | u16 numBands | u32 byteLength (=4*numBands) | u64 seconds |
/// u64 micros | f32 * numBands` (IEEE-754, little-endian). The firmware requires `numBands` to equal
/// its compile-time `NUM_BANDS` (16 by default), feeds the values straight into its sound analyzer
/// (so the sound-reactive effects follow your audio) and ignores the timestamp. It sends **no**
/// status reply to peak packets, and discards them silently on builds without `ENABLE_AUDIO`.
pub fn peak_packet(bands: &[f32], at: Timestamp) -> Result<Vec<u8>> {
    peak_packet_with(bands, at, Compression::None)
}

/// [`peak_packet`] with optional compression. `Compression::Auto` envelopes it only when smaller; note the
/// device then **also sends a status reply**, which it does not for a raw audio packet.
pub fn peak_packet_with(bands: &[f32], at: Timestamp, compression: Compression) -> Result<Vec<u8>> {
    if bands.is_empty() || bands.len() > 0xFFFF {
        return Err(Error::BadBandCount);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(HEADER_SIZE + bands.len() * 4).map_err(|_| Error::OutOfMemory)?;
    out.extend_from_slice(&CMD_PEAKDATA.to_le_bytes());
    out.extend_from_slice(&(bands.len() as u16).to_le_bytes());
    out.extend_from_slice(&((bands.len() * 4) as u32).to_le_bytes());
    out.extend_from_slice(&at.seconds.to_le_bytes());
    out.extend_from_slice(&at.micros.to_le_bytes());
    for b in bands {
        out.extend_from_slice(&b.to_le_bytes());
    }
    match compression {
        Compression::None => Ok(out),
        Compression::Auto => wrap_compressed(&out, Wrap::Auto, 0),
    }
}

// ---------------------------------------------------------------- Response decoder

/// The device writes one 72-byte record per accepted pixel frame (never for peak packets). TCP
/// delivers them in arbitrary pieces, so [`push`](Self::push) whatever `read()` returns and iterate
/// to pop complete records. Bytes that can't start a record are skipped (resync), counted in
/// [`skipped`](Self::skipped).
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let mut decoder = ResponseDecoder::new();
/// decoder.push(&[]);                    // feed socket bytes here
/// for status in &mut decoder { println!("{} fps", status.fps); }
/// ```
#[derive(Clone, Default, Debug)]
pub struct ResponseDecoder {
    buf: Vec<u8>,
    pos: usize,
    skipped: usize,
}

impl ResponseDecoder {
    /// An empty decoder.
    pub fn new() -> Self {
        Self::default()
    }
    /// Append bytes read from the socket.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
    /// Bytes buffered but not yet decoded.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.pos
    }
    /// Bytes discarded while re-synchronizing.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
    fn compact(&mut self) {
        if self.pos > 0 && (self.pos == self.buf.len() || self.pos >= 4096) {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }
}

impl Iterator for ResponseDecoder {
    type Item = Response;
    fn next(&mut self) -> Option<Response> {
        while self.buf.len() - self.pos >= 4 {
            let p = &self.buf[self.pos..];
            if u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize != RESPONSE_SIZE {
                self.pos += 1;
                self.skipped += 1;
                continue;
            }
            if p.len() < RESPONSE_SIZE {
                break;
            }
            let r = parse_response(&p[..RESPONSE_SIZE]);
            self.pos += RESPONSE_SIZE;
            self.compact();
            if let Ok(r) = r {
                return Some(r);
            }
        }
        self.compact();
        None
    }
}

// ---------------------------------------------------------------- Preview decoder

/// One frame of the device's LED preview (the colors it is currently showing on channel 0), in the
/// device's **physical** LED order. For WS281x matrices that is column-major
/// ([`Layout::ColumnMajor`], or [`Layout::ColumnSerpentine`] when the panel is configured
/// serpentine); for HUB75 and strips it is row-major.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PreviewFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height` pixels in physical order.
    pub pixels: Vec<Color>,
}

impl PreviewFrame {
    /// Re-order into a logical, row-major [`Matrix`]: `(x, y)` is what you see on the panel and what
    /// you would send back. `physical` is how the device numbers its LEDs.
    pub fn to_matrix(&self, physical: Layout) -> Matrix {
        let (w, h) = (self.width as usize, self.height as usize);
        let numbering = Matrix::with_layout(w, h, physical);
        let mut out = Matrix::new(w, h);
        for y in 0..h {
            for x in 0..w {
                out[(x, y)] = self.pixels[numbering.index_of(x, y)];
            }
        }
        out
    }
    /// The pixels as a [`Strip`] (use for single-row channels).
    pub fn to_strip(&self) -> Strip {
        Strip::from(self.pixels.as_slice())
    }
}

/// Preview stream (connect to [`PREVIEW_PORT`]; the device pushes frames and never reads): `u32 magic
/// 0x434C5244 | u32 width | u32 height | width*height RGB triplets`. The device drops frames, never
/// truncates them, when you read too slowly. [`push`](Self::push) socket bytes and iterate; garbage
/// between frames is skipped by searching for the magic.
#[derive(Clone, Default, Debug)]
pub struct PreviewDecoder {
    buf: Vec<u8>,
    pos: usize,
    skipped: usize,
}

impl PreviewDecoder {
    /// An empty decoder.
    pub fn new() -> Self {
        Self::default()
    }
    /// Append bytes read from the socket.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
    /// Bytes buffered but not yet decoded.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.pos
    }
    /// Bytes discarded while re-synchronizing.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
    fn compact(&mut self) {
        if self.pos > 0 && (self.pos == self.buf.len() || self.pos >= 1 << 16) {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }
}

impl Iterator for PreviewDecoder {
    type Item = PreviewFrame;
    fn next(&mut self) -> Option<PreviewFrame> {
        let rd = |p: &[u8]| u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
        while self.buf.len() - self.pos >= PREVIEW_HEADER_SIZE {
            let p = &self.buf[self.pos..];
            let (magic, w, h) = (rd(p), rd(&p[4..]), rd(&p[8..]));
            let (wu, hu) = (w as usize, h as usize);
            let sane = magic == PREVIEW_MAGIC && w != 0 && h != 0 && wu <= MAX_PREVIEW_PIXELS && hu <= MAX_PREVIEW_PIXELS && wu * hu <= MAX_PREVIEW_PIXELS;
            if !sane {
                self.pos += 1;
                self.skipped += 1;
                continue;
            }
            let total = PREVIEW_HEADER_SIZE + wu * hu * 3;
            if p.len() < total {
                break;
            }
            let pixels = p[PREVIEW_HEADER_SIZE..total].chunks_exact(3).map(|c| Color::new(c[0], c[1], c[2])).collect();
            self.pos += total;
            self.compact();
            return Some(PreviewFrame { width: w, height: h, pixels });
        }
        self.compact();
        None
    }
}

// ---------------------------------------------------------------- Device clock

/// The device shows a timestamped frame when **its** wall clock (NTP-synced) passes the stamp, and
/// plays frames from an unsynced clock in arrival order, ignoring stamps. Your clock and the
/// device's differ by some offset, so measure it from the status records:
///
/// 1. send any frame (`Timestamp::immediate()`) and note when you sent it and when its reply arrived
/// 2. `clock.observe(sent_at, received_at, &response)` (repeat; it keeps the best sample)
/// 3. `clock.show_at(Timestamp::now(), Duration::from_millis(200))` is the stamp for a frame 200 ms ahead
///
/// If the device's clock was never set (no NTP/internet), [`show_at`](Self::show_at) returns
/// [`Timestamp::immediate`]: pace the sends yourself, which is also what the firmware would do.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeviceClock {
    offset: i64,
    best_rtt: i64,
    has: bool,
    device_set: bool,
}

/// A change of offset bigger than this (microseconds) is a clock that was set, not measurement noise.
const _STEP: i64 = 250_000;
const MIN_PLAUSIBLE_CLOCK: f64 = 1.6e9; // 2020-09; an unset ESP32 clock reads seconds since boot

impl DeviceClock {
    const STEP_LIMIT: i64 = _STEP;

    /// A clock with no samples.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one request/reply pair: when you sent the frame, when its reply arrived, and the reply.
    pub fn observe(&mut self, sent_at: Timestamp, received_at: Timestamp, r: &Response) {
        if r.clock.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) || !r.clock.is_finite() {
            return;
        }
        let (sent, recv) = (sent_at.to_unix_micros() as i64, received_at.to_unix_micros() as i64);
        let rtt = recv - sent;
        if rtt < 0 {
            return;
        }
        self.device_set = r.clock >= MIN_PLAUSIBLE_CLOCK;
        // Keep the sample with the least queueing delay (like NTP's minimum-delay filter), but let the
        // bound relax a little each time so slow clock drift is eventually re-measured.
        let device = (r.clock * 1e6 + 0.5) as i64;
        let measured = device - (recv - rtt / 2);
        if !self.has {
            self.offset = measured;
            self.best_rtt = rtt;
            self.has = true;
        } else if rtt <= self.best_rtt {
            // A better sample. Frames are stamped with this offset, so a jump in it moves every frame after it by the same amount: on a
            // wireless link two good samples differ by milliseconds, which shows as a stutter each time. Move towards the new value
            // instead (a big difference, a clock that was really stepped, is followed at once).
            let error = measured - self.offset;
            self.offset += if error.abs() > Self::STEP_LIMIT { error } else { error / 8 };
            self.best_rtt = rtt;
        } else if rtt <= self.best_rtt + self.best_rtt / 4 {
            // Nearly as good: still tells about drift, at a lower weight.
            let error = measured - self.offset;
            if error.abs() <= Self::STEP_LIMIT {
                self.offset += error / 32;
            }
            self.best_rtt += self.best_rtt / 128 + 1;
        } else {
            self.best_rtt += self.best_rtt / 128 + 1;
        }
    }

    /// Whether any sample has been observed.
    pub fn has_sample(&self) -> bool {
        self.has
    }
    /// True once the device reports a real wall-clock time, i.e. NTP has set it.
    pub fn device_clock_set(&self) -> bool {
        self.has && self.device_set
    }
    /// Device clock minus your clock, microseconds.
    pub fn offset_micros(&self) -> i64 {
        self.offset
    }
    /// Best (smallest) round trip seen, microseconds.
    pub fn round_trip_micros(&self) -> i64 {
        self.best_rtt
    }

    /// Your wall-clock time expressed on the device's clock.
    pub fn to_device(&self, local: Timestamp) -> Timestamp {
        let us = local.to_unix_micros() as i64 + self.offset;
        Timestamp::from_unix_micros(if us > 0 { us as u64 } else { 0 })
    }

    /// Stamp for "show this `lead` after `local_now`", or `immediate()` when stamps would be ignored.
    pub fn show_at(&self, local_now: Timestamp, lead: Duration) -> Timestamp {
        if !self.device_clock_set() {
            return Timestamp::immediate();
        }
        let lead_us = lead.as_micros().min(u64::MAX as u128) as u64;
        self.to_device(Timestamp::from_unix_micros(local_now.to_unix_micros().saturating_add(lead_us)))
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    fn reply(clock_secs: f64) -> Response {
        Response { flash_version: 0, buffer_size: 24, buffer_pos: 0, fps: 30, watts: 0, sequence: 0, clock: clock_secs, oldest_packet: 0.0, newest_packet: 0.0, brightness: 1.0, wifi_signal: -50.0 }
    }

    /// A sample as the link produced it: sent at `sent` (unix micros), `rtt` later its reply arrived, and the device's clock read `device_micros`.
    fn sample(c: &mut DeviceClock, sent: u64, rtt: u64, device_micros: u64) {
        c.observe(Timestamp::from_unix_micros(sent), Timestamp::from_unix_micros(sent + rtt), &reply(device_micros as f64 / 1e6));
    }

    const T0: u64 = 1_800_000_000_000_000;

    #[test]
    fn a_better_sample_nudges_the_offset_instead_of_jumping_it() {
        let mut c = DeviceClock::new();
        // the device runs 1 s ahead; the first reply took 60 ms, so its midpoint guess is off by a few ms
        sample(&mut c, T0, 60_000, T0 + 1_000_000 + 33_000);
        let first = c.offset_micros();
        // a faster reply says the offset is 4 ms different
        sample(&mut c, T0 + 1_000_000, 40_000, T0 + 1_000_000 + 1_000_000 + 24_000);
        let second = c.offset_micros();
        let truth_for_second = 1_000_000 + 24_000 - 20_000 + 0; // device - (recv - rtt/2) as the clock computes it
        assert!(second != first, "it moved");
        assert!((second - first).abs() < 1_000, "by an eighth of the difference, not all of it: {first} -> {second}");
        let _ = truth_for_second;
        // many good samples converge on the measurement
        for k in 2..60u64 {
            sample(&mut c, T0 + k * 1_000_000, 40_000, T0 + k * 1_000_000 + 1_000_000 + 24_000);
        }
        assert!((c.offset_micros() - (1_000_000 + 24_000 - 20_000)).abs() < 300, "{}", c.offset_micros());
    }

    #[test]
    fn a_clock_that_was_really_set_is_followed_at_once() {
        let mut c = DeviceClock::new();
        sample(&mut c, T0, 40_000, T0 + 1_000_000 + 20_000);
        // NTP steps the device by a minute
        sample(&mut c, T0 + 1_000_000, 40_000, T0 + 1_000_000 + 61_000_000 + 20_000);
        assert!((c.offset_micros() - 61_000_000).abs() < 2_000, "{}", c.offset_micros());
    }

    #[test]
    fn noisy_slow_replies_do_not_move_it() {
        let mut c = DeviceClock::new();
        sample(&mut c, T0, 40_000, T0 + 1_000_000 + 20_000);
        let before = c.offset_micros();
        for k in 1..20u64 {
            // replies that queued for 150 ms: their midpoint is off by 60 ms
            sample(&mut c, T0 + k * 1_000_000, 150_000, T0 + k * 1_000_000 + 1_000_000 + 95_000);
        }
        assert!((c.offset_micros() - before).abs() < 200, "{} vs {before}", c.offset_micros());
    }
}
