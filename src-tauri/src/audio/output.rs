//! cpal output stream. The stream lives on its own thread because it isn't Send.

use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use parking_lot::Mutex;

use super::engine::Engine;

pub fn start(engine: Arc<Mutex<Engine>>) -> anyhow::Result<u32> {
    let (tx, rx) = std::sync::mpsc::channel::<anyhow::Result<u32>>();
    std::thread::Builder::new().name("audio-out".into()).spawn(move || {
        let result = (|| -> anyhow::Result<(cpal::Stream, u32)> {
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
            let on_err = move |e: cpal::StreamError| {
                eprintln!("audio stream error: {e}");
                err_engine.lock().output_error = Some(e.to_string());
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
        })();
        match result {
            Ok((stream, rate)) => {
                let _ = tx.send(Ok(rate));
                // Keep the stream alive for the life of the process.
                let _keep = stream;
                loop {
                    std::thread::park();
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
    })?;
    rx.recv()?
}
