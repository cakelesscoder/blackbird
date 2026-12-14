//! A decoded track held in memory as interleaved stereo i16.
//!
//! The buffer is filled progressively by a decoder thread while the audio thread
//! is already reading from it, which is what lets playback start before the whole
//! file has downloaded/decoded. There's exactly one writer; readers only look at
//! frames below `decoded` (published with Release/Acquire).

use std::sync::atomic::{AtomicBool, AtomicI16, AtomicUsize, Ordering};

pub struct TrackBuffer {
    pub sample_rate: u32,
    data: Box<[AtomicI16]>,
    capacity_frames: usize,
    decoded: AtomicUsize,
    done: AtomicBool,
    /// Rough length before decoding finishes (from codec params / server metadata).
    pub expected_frames: usize,
    /// Set when this buffer is replaced so the decoder/downloader can stop early.
    pub cancelled: std::sync::Arc<AtomicBool>,
}

/// A zeroed slice whose pages only become real memory once written: the buffer is sized
/// generously up front (songs of unknown length get 20 minutes), and filling it with zeros
/// by hand would make all of it resident even when the song is three minutes long.
fn zeroed(len: usize) -> Box<[AtomicI16]> {
    if len == 0 {
        return Box::new([]);
    }
    let layout = std::alloc::Layout::array::<AtomicI16>(len).expect("track buffer too large");
    // SAFETY: AtomicI16 is valid when all-zero, and the layout matches what Box frees with.
    unsafe {
        let p = std::alloc::alloc_zeroed(layout) as *mut AtomicI16;
        if p.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len))
    }
}

impl TrackBuffer {
    pub fn new(
        sample_rate: u32,
        capacity_frames: usize,
        expected_frames: usize,
        cancelled: std::sync::Arc<AtomicBool>,
    ) -> Self {
        Self {
            sample_rate,
            data: zeroed(capacity_frames * 2),
            capacity_frames,
            decoded: AtomicUsize::new(0),
            done: AtomicBool::new(false),
            expected_frames,
            cancelled,
        }
    }

    /// Append interleaved stereo frames. Returns false if the buffer is full.
    pub fn push(&self, interleaved: &[i16]) -> bool {
        let start = self.decoded.load(Ordering::Relaxed);
        let frames = interleaved.len() / 2;
        let n = frames.min(self.capacity_frames - start);
        for i in 0..n * 2 {
            self.data[start * 2 + i].store(interleaved[i], Ordering::Relaxed);
        }
        self.decoded.store(start + n, Ordering::Release);
        n == frames
    }

    pub fn finish(&self) {
        self.done.store(true, Ordering::Release);
    }

    #[inline(always)]
    pub fn decoded_frames(&self) -> usize {
        self.decoded.load(Ordering::Acquire)
    }

    #[inline(always)]
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// Best known length: exact once decoding is done, otherwise the estimate.
    pub fn length_frames(&self) -> usize {
        if self.is_done() {
            self.decoded_frames()
        } else {
            self.expected_frames.max(self.decoded_frames())
        }
    }

    pub fn length_secs(&self) -> f64 {
        self.length_frames() as f64 / self.sample_rate as f64
    }

    /// Read one stereo frame as f32. Caller guarantees `i < decoded_frames()`.
    #[inline(always)]
    pub fn frame(&self, i: usize) -> (f32, f32) {
        const S: f32 = 1.0 / 32768.0;
        let l = self.data[i * 2].load(Ordering::Relaxed) as f32 * S;
        let r = self.data[i * 2 + 1].load(Ordering::Relaxed) as f32 * S;
        (l, r)
    }

    /// Mono sample for analysis.
    #[inline(always)]
    pub fn mono(&self, i: usize) -> f32 {
        let (l, r) = self.frame(i);
        (l + r) * 0.5
    }
}
