//! The F3 overlay: why the app draws and what it costs (Illia, 25 Dec: the whole PC stuttered while
//! the app was open). Counters are cheap atomics, read once a second; the overlay and the log
//! line (`stats:`, debug level) show the last second.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Frames that came out of the decoders (all clips together).
pub static DECODED: AtomicU64 = AtomicU64::new(0);
/// Bytes written into textures.
pub static UPLOADED: AtomicU64 = AtomicU64::new(0);
/// Bytes in our textures now (media, notes, clips).
pub static TEXTURES: AtomicI64 = AtomicI64::new(0);

pub fn decoded() {
    DECODED.fetch_add(1, Relaxed);
}

pub fn uploaded(bytes: usize) {
    UPLOADED.fetch_add(bytes as u64, Relaxed);
}

/// Why a frame was drawn: several at once.
pub mod why {
    pub const INPUT: u16 = 1 << 0;
    /// The interface asked (a hover fading, a menu opening).
    pub const UI: u16 = 1 << 1;
    /// A video frame was due.
    pub const VIDEO: u16 = 1 << 2;
    /// The view gliding or zooming, fades, GIFs, the welcome screen, a tab switch.
    pub const MOTION: u16 = 1 << 3;
    /// Live board: changes and cursors of others.
    pub const LIVE: u16 = 1 << 4;
    /// Background work to look after: loading, proxies, saving, downloads.
    pub const WORK: u16 = 1 << 5;
    /// A message is showing.
    pub const MESSAGE: u16 = 1 << 6;
    pub const TEST: u16 = 1 << 7;
    /// Woken by something else (another thread).
    pub const OTHER: u16 = 1 << 8;
    /// The overlay itself shows new numbers (once a second).
    pub const OVERLAY: u16 = 1 << 9;
    pub const NAMES: [&str; 10] = ["input", "ui", "video", "motion", "live", "work", "message", "test", "other", "overlay"];
}

#[derive(Default, Clone)]
pub struct Shown {
    pub frames: u32,
    pub why: [u32; 10],
    pub cpu_ms: f64,
    pub cpu_max: f64,
    /// The graphics card's own time for a frame (its clock, from the first pass to the last).
    pub gpu_ms: f64,
    pub gpu_max: f64,
    /// Running decoders: small copies on the processor, originals on the processor, on the card.
    pub decoders: [usize; 3],
    /// Of those on the card: how many really got the card (the rest fell back to the processor).
    pub hw_ok: usize,
    pub decoded: u64,
    pub upload_mb: f64,
    pub tex_mb: f64,
    /// This process's video memory (Windows' count), MB.
    pub vram_mb: Option<f64>,
    /// Clips: playing, paused by view (out of view, not decoding), paused by the user.
    pub clips: [usize; 3],
    pub focused: bool,
    pub minimized: bool,
}

pub struct Stats {
    /// Window events by kind (test copies that log, to find what wakes it).
    pub events: std::collections::BTreeMap<String, u32>,
    pub overlay: bool,
    /// `stats:` lines in the log every second, also while nothing is drawn (test copies:
    /// ELMNTL_TEST_STATS=1).
    pub log: bool,
    pub shown: Shown,
    since: Instant,
    frames: u32,
    why: [u32; 10],
    cpu: (f64, f64),
    gpu: Arc<Mutex<(f64, f64, u32)>>,
    decoded: u64,
    uploaded: u64,
}

impl Stats {
    pub fn new() -> Self {
        Self {
            events: Default::default(),
            overlay: false,
            log: crate::ffmpeg::test_copy() && std::env::var_os("ELMNTL_TEST_STATS").is_some(),
            shown: Shown::default(),
            since: Instant::now(),
            frames: 0,
            why: [0; 10],
            cpu: (0.0, 0.0),
            gpu: Arc::new(Mutex::new((0.0, 0.0, 0))),
            decoded: DECODED.load(Relaxed),
            uploaded: UPLOADED.load(Relaxed),
        }
    }

    /// A frame was drawn, for these reasons, taking `cpu_ms` on the processor.
    pub fn frame(&mut self, why: u16, cpu_ms: f64) {
        self.frames += 1;
        for (i, n) in self.why.iter_mut().enumerate() {
            if why & (1 << i) != 0 {
                *n += 1;
            }
        }
        self.cpu.0 += cpu_ms;
        self.cpu.1 = self.cpu.1.max(cpu_ms);
    }

    /// The card's time of a frame (`GpuTimer`).
    pub fn gpu_frame(&self, ms: f64) {
        let mut g = self.gpu.lock().unwrap();
        g.0 += ms;
        g.1 = g.1.max(ms);
        g.2 += 1;
    }

    /// New numbers are due (the overlay or the log wants them).
    pub fn due(&self, now: Instant) -> bool {
        (self.overlay || self.log) && now - self.since >= Duration::from_secs(1)
    }

    /// When the next numbers are due (None: nobody wants them).
    pub fn next_tick(&self) -> Option<Instant> {
        (self.overlay || self.log).then(|| self.since + Duration::from_secs(1))
    }

    /// Once a second: the numbers of the second that passed (true = new numbers).
    pub fn tick(&mut self, now: Instant, fill: impl FnOnce(&mut Shown)) -> bool {
        if !self.due(now) {
            return false;
        }
        let secs = (now - self.since).as_secs_f64();
        self.since = now;
        let (d, u) = (DECODED.load(Relaxed), UPLOADED.load(Relaxed));
        let (g, gmax, gn) = std::mem::take(&mut *self.gpu.lock().unwrap());
        let mut s = Shown {
            frames: (self.frames as f64 / secs).round() as u32,
            why: self.why.map(|n| (n as f64 / secs).round() as u32),
            cpu_ms: if self.frames > 0 { self.cpu.0 / self.frames as f64 } else { 0.0 },
            cpu_max: self.cpu.1,
            gpu_ms: if gn > 0 { g / gn as f64 } else { 0.0 },
            gpu_max: gmax,
            decoded: ((d - self.decoded) as f64 / secs).round() as u64,
            upload_mb: (u - self.uploaded) as f64 / secs / 1e6,
            tex_mb: TEXTURES.load(Relaxed).max(0) as f64 / 1e6,
            vram_mb: vram_mb(),
            ..Default::default()
        };
        fill(&mut s);
        (self.decoded, self.uploaded) = (d, u);
        self.frames = 0;
        self.why = [0; 10];
        self.cpu = (0.0, 0.0);
        log::debug!("stats: {}", line(&s));
        if self.log {
            log::debug!("events: {:?}", std::mem::take(&mut self.events));
        }
        self.shown = s;
        true
    }
}

/// The graphics card's clock at the start of the first pass and the end of the last (timestamp
/// queries, where the card has them). One frame at a time: while its numbers are on their way back,
/// the next frames aren't timed.
pub struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period: f64,
    /// 0 free, 1 written (on its way back), 2 back.
    state: Arc<std::sync::atomic::AtomicU8>,
}

impl GpuTimer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("frame time"), ty: wgpu::QueryType::Timestamp, count: 2 });
        let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some("frame time"), size: 16, usage, mapped_at_creation: false });
        let resolve = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
        let read = buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
        let period = queue.get_timestamp_period() as f64;
        Some(Self { set, resolve, read, period, state: Arc::new(std::sync::atomic::AtomicU8::new(0)) })
    }

    /// This frame is timed: write here at the start of the first pass (0) and the end of the last (1).
    pub fn writes(&self, index: u32) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        (self.state.load(Relaxed) == 0).then_some(wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: (index == 0).then_some(0),
            end_of_pass_write_index: (index == 1).then_some(1),
        })
    }

    /// After the passes, before `finish` (only if `writes` gave something this frame).
    pub fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.resolve_query_set(&self.set, 0..2, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.read, 0, 16);
    }

    /// After `submit`.
    pub fn submitted(&self) {
        self.state.store(1, Relaxed);
        let state = self.state.clone();
        self.read.map_async(wgpu::MapMode::Read, .., move |r| state.store(if r.is_ok() { 2 } else { 0 }, Relaxed));
    }

    /// The last timed frame's time on the card, once it's back (ms).
    pub fn take(&self) -> Option<f64> {
        if self.state.load(Relaxed) != 2 {
            return None;
        }
        let ms = self.read.get_mapped_range(..).ok().map(|v| {
            let t: [u64; 2] = [u64::from_le_bytes(v[0..8].try_into().unwrap()), u64::from_le_bytes(v[8..16].try_into().unwrap())];
            t[1].saturating_sub(t[0]) as f64 * self.period / 1e6
        });
        self.read.unmap();
        self.state.store(0, Relaxed);
        ms
    }
}

/// One line: what the overlay shows.
pub fn line(s: &Shown) -> String {
    let why: Vec<String> = s.why.iter().zip(why::NAMES).filter(|(n, _)| **n > 0).map(|(n, w)| format!("{w} {n}")).collect();
    format!(
        "redraws {}/s ({}), cpu {:.1} ms (max {:.1}), gpu {:.1} ms (max {:.1}), decoders {} small / {} soft / {} gpu ({} hw), \
         decoded {}/s, uploads {:.1} MB/s, textures {:.0} MB, vram {}, clips {} playing / {} out of view / {} paused, {}{}",
        s.frames,
        if why.is_empty() { "-".into() } else { why.join(", ") },
        s.cpu_ms,
        s.cpu_max,
        s.gpu_ms,
        s.gpu_max,
        s.decoders[0],
        s.decoders[1],
        s.decoders[2],
        s.hw_ok,
        s.decoded,
        s.upload_mb,
        s.tex_mb,
        s.vram_mb.map_or("?".into(), |v| format!("{v:.0} MB")),
        s.clips[0],
        s.clips[1],
        s.clips[2],
        if s.focused { "focused" } else { "not focused" },
        if s.minimized { ", minimized" } else { "" },
    )
}

/// The video memory this process uses (all graphics cards together), from Windows.
#[cfg(windows)]
fn vram_mb() -> Option<f64> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut total = 0u64;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(a3) = a.cast::<IDXGIAdapter3>() else { continue };
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).is_ok() {
                total += info.CurrentUsage;
            }
        }
        Some(total as f64 / 1e6)
    }
}

#[cfg(not(windows))]
fn vram_mb() -> Option<f64> {
    None
}
