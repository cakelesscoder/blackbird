//! Progressive decoding with symphonia into a [`TrackBuffer`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::track::TrackBuffer;

/// Hard cap on in-memory length (3 hours) so a bogus header can't eat all RAM.
const MAX_SECS: usize = 3 * 60 * 60;

/// Probe `source`, allocate a buffer, hand it to `on_ready`, then keep decoding
/// into it until the stream ends. Blocks the calling thread for the whole decode.
pub fn decode_progressive(
    source: Box<dyn MediaSource>,
    ext: Option<&str>,
    duration_hint_secs: Option<f64>,
    cancelled: Arc<AtomicBool>,
    on_ready: impl FnOnce(Arc<TrackBuffer>),
) -> anyhow::Result<Arc<TrackBuffer>> {
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(e) = ext {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions { enable_gapless: true, ..Default::default() },
            &MetadataOptions::default(),
        )
        .context("unsupported or corrupt audio file")?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let track_id = track.id;
    let params = track.codec_params.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .context("unsupported codec")?;

    let rate = params.sample_rate.unwrap_or(44100);
    let max_frames = MAX_SECS * rate as usize;
    let hint_frames = duration_hint_secs.map(|d| (d * rate as f64) as usize);
    let expected = params
        .n_frames
        .map(|n| n as usize)
        .or(hint_frames)
        .unwrap_or(0)
        .min(max_frames);
    // Leave generous headroom: n_frames/duration metadata is sometimes a bit short.
    let capacity = if expected > 0 {
        (expected + expected / 20 + rate as usize * 10).min(max_frames)
    } else {
        (rate as usize * 60 * 20).min(max_frames)
    };

    let buf = Arc::new(TrackBuffer::new(rate, capacity, expected, cancelled.clone()));
    on_ready(buf.clone());

    let mut sample_buf: Option<SampleBuffer<i16>> = None;
    let mut stereo: Vec<i16> = Vec::new();
    loop {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => {
                // Mid-stream failure: keep what we have rather than failing the track.
                if buf.decoded_frames() > 0 {
                    eprintln!("decode stopped early: {e}");
                    break;
                }
                buf.finish();
                return Err(e.into());
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(SymError::IoError(_)) => break,
            Err(e) => {
                buf.finish();
                return Err(e.into());
            }
        };
        let spec = *decoded.spec();
        let needed = decoded.capacity() as u64;
        if sample_buf.as_ref().map_or(true, |b| b.capacity() < needed as usize) {
            sample_buf = Some(SampleBuffer::<i16>::new(needed, spec));
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(decoded);
        let ch = spec.channels.count().max(1);
        let samples = sb.samples();
        stereo.clear();
        if ch == 2 {
            stereo.extend_from_slice(samples);
        } else {
            for f in samples.chunks_exact(ch) {
                let (l, r) = if ch == 1 { (f[0], f[0]) } else { (f[0], f[1]) };
                stereo.push(l);
                stereo.push(r);
            }
        }
        if !buf.push(&stereo) {
            eprintln!("track longer than allocated buffer; truncating");
            break;
        }
    }
    buf.finish();
    Ok(buf)
}
