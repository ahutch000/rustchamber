//! Microphone capture for dictation.
//!
//! Windows and macOS use the system input device through a small, isolated
//! capture thread. Other platforms (including Linux builds, where audio
//! backends need extra system libraries) fall back to transcribing an audio
//! file from disk.

use std::sync::mpsc;
use std::time::Duration;

/// Maximum recording length before the UI stops and transcribes automatically.
pub const MAX_RECORDING: Duration = Duration::from_secs(120);

/// Whether this build can capture from a microphone.
pub fn capture_supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

/// Plain-language explanation shown when microphone capture is unavailable.
pub fn capture_unavailable_reason() -> Option<&'static str> {
    if capture_supported() {
        None
    } else {
        Some(
            "Microphone capture is unavailable in this build. Choose an audio file (WAV, MP3, M4A, WebM, OGG or FLAC) to transcribe instead.",
        )
    }
}

fn start_error() -> String {
    capture_unavailable_reason()
        .unwrap_or("Microphone capture is unavailable on this system.")
        .to_string()
}

/// Handle to an in-progress recording. Dropping it stops the capture thread.
pub struct RecorderHandle {
    stop: Option<mpsc::Sender<()>>,
    result: mpsc::Receiver<Result<Vec<u8>, String>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl RecorderHandle {
    pub fn start() -> Result<Self, String> {
        if !capture_supported() {
            return Err(start_error());
        }
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (result_tx, result_rx) = mpsc::channel::<Result<Vec<u8>, String>>();
        let join = std::thread::Builder::new()
            .name("rchamber-dictation-capture".into())
            .spawn(move || {
                let outcome = record_blocking(ready_tx, stop_rx);
                let _ = result_tx.send(outcome);
            })
            .map_err(|error| format!("Could not start the recording thread: {error}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                stop: Some(stop_tx),
                result: result_rx,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                drop(stop_tx);
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                drop(stop_tx);
                let _ = join.join();
                Err("The microphone did not start in time. Check that it is connected and not in use, then try again.".to_string())
            }
        }
    }

    /// Stop recording and return a 16 kHz mono WAV file.
    pub fn stop(mut self) -> Result<Vec<u8>, String> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let outcome = self
            .result
            .recv_timeout(Duration::from_secs(6))
            .unwrap_or_else(|_| Err("The recording did not stop in time.".to_string()));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        outcome
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn record_blocking(
    ready: mpsc::Sender<Result<(), String>>,
    stop: mpsc::Receiver<()>,
) -> Result<Vec<u8>, String> {
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample};

    fn push_samples<T>(data: &[T], buffer: &Arc<Mutex<Vec<f32>>>)
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        if let Ok(mut guard) = buffer.lock() {
            guard.extend(data.iter().map(|&sample| f32::from_sample(sample)));
        }
    }

    let fail = |message: String| {
        let _ = ready.send(Err(message.clone()));
        Err(message)
    };

    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        return fail(
            "No microphone was found. Connect an input device, or transcribe an audio file instead."
                .to_string(),
        );
    };
    let supported = match device.default_input_config() {
        Ok(config) => config,
        Err(error) => {
            return fail(format!(
                "Could not read the microphone settings: {error}. Check that a microphone is connected and allowed for this app."
            ));
        }
    };
    let sample_format = supported.sample_format();
    let stream_config: cpal::StreamConfig = supported.into();
    let sample_rate = stream_config.sample_rate;
    let channels = stream_config.channels;
    let samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let stream_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let err_flag = Arc::clone(&stream_error);
    let err_fn = move |error: cpal::Error| {
        if let Ok(mut slot) = err_flag.lock()
            && slot.is_none()
        {
            *slot = Some(error.to_string());
        }
    };

    let stream = match sample_format {
        SampleFormat::I8 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[i8], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        SampleFormat::I32 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        SampleFormat::F32 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        SampleFormat::F64 => {
            let buffer = Arc::clone(&samples);
            device.build_input_stream(
                stream_config,
                move |data: &[f64], _: &cpal::InputCallbackInfo| push_samples(data, &buffer),
                err_fn,
                None,
            )
        }
        other => {
            return fail(format!(
                "This microphone uses an unsupported sample format ({other}). Choose another input device or transcribe an audio file."
            ));
        }
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(error) => {
            return fail(format!(
                "Could not open the microphone: {error}. Check that it is connected and not in use by another app."
            ));
        }
    };
    if let Err(error) = stream.play() {
        return fail(format!("Could not start the microphone: {error}"));
    }
    if ready.send(Ok(())).is_err() {
        return Err("Recording was cancelled.".to_string());
    }
    // A closed stop channel (UI dropped or cancelled) also ends the capture.
    let _ = stop.recv_timeout(MAX_RECORDING);
    drop(stream);
    if let Ok(slot) = stream_error.lock()
        && let Some(message) = slot.as_ref()
        && samples.lock().map(|guard| guard.is_empty()).unwrap_or(true)
    {
        return Err(format!("The microphone stopped unexpectedly: {message}"));
    }
    let data = samples
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if data.is_empty() {
        return Err(
            "No audio was captured from the microphone. Check that it is not muted, then try again."
                .to_string(),
        );
    }
    Ok(rchamber_app::voice::encode_wav(
        &data,
        sample_rate,
        channels,
    ))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn record_blocking(
    ready: mpsc::Sender<Result<(), String>>,
    stop: mpsc::Receiver<()>,
) -> Result<Vec<u8>, String> {
    let _ = stop;
    let message = start_error();
    let _ = ready.send(Err(message.clone()));
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_reason_matches_platform_support() {
        if capture_supported() {
            assert!(capture_unavailable_reason().is_none());
        } else {
            assert!(capture_unavailable_reason().is_some_and(|text| text.contains("audio file")));
            let error = RecorderHandle::start()
                .err()
                .expect("unsupported capture fails");
            assert!(error.contains("unavailable"));
        }
    }
}
