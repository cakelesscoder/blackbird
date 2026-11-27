//! cpal output stream. The stream lives on its own thread because it isn't Send.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use parking_lot::Mutex;

use super::engine::Engine;

pub fn start(engine: Arc<Mutex<Engine>>) -> anyhow::Result<u32> {
    let (tx, rx) = std::sync::mpsc::channel::<anyhow::Result<u32>>();
    std::thread::Builder::new().name("audio-out".into()).spawn(move || {
        let broken = Arc::new(AtomicBool::new(false));
        let mut first = Some(tx);
        let mut delay = Duration::from_millis(500);
        let mut last_err = String::new();
        loop {
            broken.store(false, Ordering::Release);
            match build(&engine, &broken) {
                Ok((stream, rate)) => {
                    match first.take() {
                        Some(tx) => {
                            let _ = tx.send(Ok(rate));
                        }
                        None => {
                            eprintln!("audio output reopened ({rate} Hz)");
                            engine.lock().output_error = None;
                        }
                    }
                    delay = Duration::from_millis(500);
                    last_err.clear();
                    while !broken.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg != last_err {
                        eprintln!("audio output unavailable: {msg} (retrying)");
                        engine.lock().output_error = Some(msg.clone());
                        last_err = msg;
                    }
                    if let Some(tx) = first.take() {
                        let _ = tx.send(Err(e));
                    }
                }
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    })?;
    rx.recv()?
}

fn build(engine: &Arc<Mutex<Engine>>, broken: &Arc<AtomicBool>) -> anyhow::Result<(cpal::Stream, u32)> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow::anyhow!("no audio output device"))?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels as usize;
        let rate = config.sample_rate.0;
        engine.lock().set_out_rate(rate);

        let err_engine = engine.clone();
        let broken = broken.clone();
        // A dead device (unplugged, suspended, PipeWire restarted) reports an error on
        // every poll: note it once and let the supervisor reopen the output.
        let on_err = move |e: cpal::StreamError| {
            if !broken.swap(true, Ordering::AcqRel) {
                eprintln!("audio stream error: {e}");
                err_engine.lock().output_error = Some(e.to_string());
            }
        };

        let stream = match format {
            SampleFormat::F32 => {
                let eng = engine.clone();
                device.build_output_stream(
                    &config,
                    move |data: &mut [f32], _| eng.lock().render(data, channels),
                    on_err,
                    None,
                )?
            }
            SampleFormat::I16 => {
                let eng = engine.clone();
                let mut scratch = Vec::<f32>::new();
                device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        scratch.resize(data.len(), 0.0);
                        eng.lock().render(&mut scratch, channels);
                        for (o, s) in data.iter_mut().zip(&scratch) {
                            *o = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    },
                    on_err,
                    None,
                )?
            }
            SampleFormat::U16 => {
                let eng = engine.clone();
                let mut scratch = Vec::<f32>::new();
                device.build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        scratch.resize(data.len(), 0.0);
                        eng.lock().render(&mut scratch, channels);
                        for (o, s) in data.iter_mut().zip(&scratch) {
                            *o = ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                        }
                    },
                    on_err,
                    None,
                )?
            }
            other => anyhow::bail!("unsupported output sample format {other:?}"),
        };
        stream.play()?;
    Ok((stream, rate))
}
