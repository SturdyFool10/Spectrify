//! Audio capture through cpal. Microphones and line-ins everywhere; *system loopback* ("what you hear") through
//! the platform's own mechanism: on Windows the default output device is opened as an input (WASAPI loopback),
//! on Linux PipeWire/PulseAudio expose `*.monitor` sources as ordinary inputs, and macOS needs a virtual device
//! such as BlackHole (macOS has no built-in loopback).

use crate::analyzer::{Analyzer, AnalyzerConfig};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat};
use rgb::AudioFrame;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use thiserror::Error;
use tokio::sync::mpsc as tokio_mpsc;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("no audio device: {0}")]
    NoDevice(String),
    #[error("audio device error: {0}")]
    Device(String),
    #[error("unsupported sample format {0}")]
    Format(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The default input (microphone / line-in).
    DefaultInput,
    /// Whatever the default output is playing (WASAPI loopback on Windows; on Linux prefer picking a monitor
    /// source from [`list_sources`]).
    Loopback,
    /// A device by the name [`list_sources`] returned.
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceInfo {
    pub name: String,
    pub input: bool,
    pub output: bool,
    /// Recording it records what an output is playing (a monitor), not a microphone.
    pub loopback: bool,
}

pub fn list_sources() -> Vec<SourceInfo> {
    // Linux: the sound server's own list (microphones, and a monitor of every output), which is what can be recorded and is short and readable.
    // ALSA's list is long, repeats itself and cannot record an output.
    #[cfg(target_os = "linux")]
    {
        let pulse = crate::pulse::sources();
        if !pulse.is_empty() {
            return pulse.into_iter().map(|s| SourceInfo { name: s.description, input: true, output: s.monitor, loopback: s.monitor }).collect();
        }
    }
    let host = cpal::default_host();
    host.devices()
        .map(|devs| {
            devs.filter_map(|d| {
                let desc = d.description().ok()?;
                let (input, output) = (desc.supports_input(), desc.supports_output());
                // an output opened as an input is WASAPI loopback
                Some(SourceInfo { name: desc.name().to_owned(), input, output, loopback: output && !input })
            })
            .collect()
        })
        .unwrap_or_default()
}

/// A running capture. Frames arrive on [`Capture::frames`]; dropping it stops the audio stream.
pub struct Capture {
    pub frames: tokio_mpsc::UnboundedReceiver<AudioFrame>,
    pub sample_rate: u32,
    stop: Arc<AtomicBool>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Capture {
    /// Open `source` and start analysing. `configure` can adjust band count, sensitivity, ... before it starts.
    pub fn start(source: Source, configure: impl FnOnce(&mut AnalyzerConfig) + Send + 'static) -> Result<Capture, CaptureError> {
        let (frames_tx, frames) = tokio_mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, CaptureError>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();

        // The stream is owned by its own thread (cpal streams are not Send on every platform).
        std::thread::Builder::new().name("audio-capture".into()).spawn(move || {
            let (samples_tx, samples_rx) = mpsc::channel::<Vec<f32>>();
            let stream = match open(&source, samples_tx) {
                Ok((stream, rate)) => {
                    let _ = ready_tx.send(Ok(rate));
                    (stream, rate)
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let mut cfg = AnalyzerConfig::new(stream.1);
            configure(&mut cfg);
            let mut analyzer = Analyzer::new(cfg);
            // Analysis happens here, off the realtime audio callback.
            while !stop_thread.load(Ordering::Relaxed) {
                match samples_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(chunk) => {
                        for f in analyzer.push(&chunk) {
                            if frames_tx.send(f).is_err() {
                                return;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            drop(stream);
        }).map_err(|e| CaptureError::Device(e.to_string()))?;

        let sample_rate = ready_rx.recv().map_err(|_| CaptureError::Device("capture thread died".into()))??;
        Ok(Capture { frames, sample_rate, stop })
    }
}

/// What keeps a recording going until it is dropped.
pub(crate) enum Held {
    Cpal(#[allow(dead_code)] cpal::Stream),
    #[cfg(target_os = "linux")]
    Pulse(#[allow(dead_code)] crate::pulse::Held),
}

pub(crate) fn open(source: &Source, tx: mpsc::Sender<Vec<f32>>) -> Result<(Held, u32), CaptureError> {
    #[cfg(target_os = "linux")]
    if let Some(r) = crate::pulse::open(source, tx.clone()) {
        return r.map(|(h, rate)| (Held::Pulse(h), rate));
    }
    let host = cpal::default_host();
    let device = match source {
        Source::DefaultInput => host.default_input_device().ok_or_else(|| CaptureError::NoDevice("no default input".into()))?,
        Source::Loopback => host.default_output_device().ok_or_else(|| CaptureError::NoDevice("no default output".into()))?,
        Source::Named(name) => host
            .devices()
            .map_err(|e| CaptureError::Device(e.to_string()))?
            .find(|d| d.description().map(|x| x.name() == name).unwrap_or(false))
            .ok_or_else(|| CaptureError::NoDevice(name.clone()))?,
    };
    // An output device opened as an input is WASAPI loopback.
    let config = if device.supports_input() { device.default_input_config() } else { device.default_output_config() }.map_err(|e| CaptureError::Device(e.to_string()))?;
    let (channels, rate, format) = (config.channels() as usize, config.sample_rate(), config.sample_format());
    let stream_config: cpal::StreamConfig = config.into();
    let err = |e: cpal::Error| tracing::warn!(error = %e, "audio stream error");

    fn build<T: cpal::SizedSample + Send + 'static>(device: &cpal::Device, cfg: cpal::StreamConfig, channels: usize, tx: mpsc::Sender<Vec<f32>>, err: impl FnMut(cpal::Error) + Send + 'static) -> Result<cpal::Stream, CaptureError>
    where
        f32: FromSample<T>,
    {
        device
            .build_input_stream::<T, _, _>(
                cfg,
                move |data: &[T], _| {
                    // downmix to mono
                    let mono = data.chunks(channels.max(1)).map(|f| f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / f.len() as f32).collect();
                    let _ = tx.send(mono);
                },
                err,
                None,
            )
            .map_err(|e| CaptureError::Device(e.to_string()))
    }

    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, stream_config, channels, tx, err)?,
        SampleFormat::I16 => build::<i16>(&device, stream_config, channels, tx, err)?,
        SampleFormat::I32 => build::<i32>(&device, stream_config, channels, tx, err)?,
        SampleFormat::U16 => build::<u16>(&device, stream_config, channels, tx, err)?,
        other => return Err(CaptureError::Format(other.to_string())),
    };
    stream.play().map_err(|e| CaptureError::Device(e.to_string()))?;
    Ok((Held::Cpal(stream), rate))
}

/// A recording of raw sound, for sending somewhere else to be analysed (or for any use that wants the samples, not the bands): mono samples
/// from the device in chunks, at the device's own rate. Dropping it stops the stream.
pub struct Recorder {
    pub chunks: tokio_mpsc::UnboundedReceiver<Vec<f32>>,
    pub sample_rate: u32,
    stop: Arc<AtomicBool>,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Recorder {
    pub fn start(source: Source) -> Result<Recorder, CaptureError> {
        let (chunks_tx, chunks) = tokio_mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, CaptureError>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        std::thread::Builder::new()
            .name("audio-record".into())
            .spawn(move || {
                let (samples_tx, samples_rx) = mpsc::channel::<Vec<f32>>();
                let stream = match open(&source, samples_tx) {
                    Ok((stream, rate)) => {
                        let _ = ready_tx.send(Ok(rate));
                        stream
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                while !stop_thread.load(Ordering::Relaxed) {
                    match samples_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                        Ok(chunk) => {
                            if chunks_tx.send(chunk).is_err() {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                drop(stream);
            })
            .map_err(|e| CaptureError::Device(e.to_string()))?;
        let sample_rate = ready_rx.recv().map_err(|_| CaptureError::Device("recording thread died".into()))??;
        Ok(Recorder { chunks, sample_rate, stop })
    }
}

impl Source {
    /// The name a client or a configuration uses: `default` (the default input), `loopback` (what the default output plays), or a device's name.
    pub fn parse(text: &str) -> Source {
        match text.trim().to_lowercase().as_str() {
            "" | "default" => Source::DefaultInput,
            "loopback" => Source::Loopback,
            _ => Source::Named(text.trim().to_string()),
        }
    }
}
