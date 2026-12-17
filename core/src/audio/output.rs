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
            let asked = engine.lock().want_rate;
            match build(&engine, &broken, asked) {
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
                    // Reopen when it breaks, or when hi-res output wants another rate.
                    while !broken.load(Ordering::Acquire) && engine.lock().want_rate == asked {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    if !broken.load(Ordering::Acquire) {
                        eprintln!("audio output: switching from {rate} Hz");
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

/// Hi-res output: let PipeWire run the sound card at the common music rates (it's normally
/// held at 48 kHz, so everything is resampled to that), or put back what it allowed before.
/// Runtime only: a PipeWire restart forgets it, and Blackbird sets it again when it starts.
pub fn allow_rate_switching(on: bool) {
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        const RATES: &str = "[ 44100 48000 88200 96000 176400 192000 ]";
        static BEFORE: Mutex<Option<String>> = Mutex::new(None);
        let current = || -> Option<String> {
            let out = Command::new("pw-metadata").args(["-n", "settings", "0", "clock.allowed-rates"]).stderr(Stdio::null()).output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            Some(text.split("value:'").nth(1)?.split('\'').next()?.to_string())
        };
        let set = |v: &str| {
            let _ = Command::new("pw-metadata").args(["-n", "settings", "0", "clock.allowed-rates", v]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        };
        let squash = |v: &str| v.split_whitespace().collect::<String>();
        if on {
            let mut b = BEFORE.lock();
            if b.is_none() {
                *b = current().filter(|v| squash(v) != squash(RATES));
            }
            set(RATES);
        } else {
            let before = BEFORE.lock().take().unwrap_or_else(|| "[ 48000 ]".into());
            set(&before);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = on;
}

fn build(engine: &Arc<Mutex<Engine>>, broken: &Arc<AtomicBool>, want: Option<u32>) -> anyhow::Result<(cpal::Stream, u32)> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow::anyhow!("no audio output device"))?;
        let default = device.default_output_config()?;
        // Hi-res output: the track's own rate, if the device takes it (else its default).
        let supported = want
            .and_then(|r| {
                let rate = cpal::SampleRate(r);
                let configs: Vec<_> = device.supported_output_configs().ok()?.filter(|c| c.channels() == default.channels() && c.min_sample_rate() <= rate && rate <= c.max_sample_rate()).collect();
                let pick = configs.iter().find(|c| c.sample_format() == default.sample_format()).or(configs.first())?;
                Some(pick.clone().with_sample_rate(rate))
            })
            .unwrap_or(default);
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
