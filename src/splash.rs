//! Welcome screen: at launch the board is dark and very blurred, with a greeting for the
//! time of day. Any press dissolves it in `OUT_SECS`: the board gets sharp through all blur
//! strengths (no sharp picture ghosting through a blurred one) while the dark and the text fade.
//!
//! egui draws it as the top layer (`Paint`, a wgpu callback) with the text over it; the blurred
//! pictures come from `SplashGpu::run`, after the canvas pass of the same frame, so videos
//! keep moving behind it.

use crate::blur::{Kawase, Level};

/// From the press until it's gone.
const OUT_SECS: f32 = 1.07;
/// The greeting fades in.
const TEXT_IN_SECS: f32 = 0.9;
/// A slow frame (big pictures arriving) doesn't make the animation jump.
const MAX_STEP: f32 = 1.0 / 30.0;
/// How much of the blurred board shows through the dark, and that dark (from the design).
const LIGHT: f32 = 0.13;
const DARK: f32 = 10.0 / 255.0;
/// Blur strength in halvings, on a window 1080 px high.
const STRENGTH: f32 = 6.6;

pub fn greeting(hour: u32) -> &'static str {
    match hour {
        5..12 => "Good morning, early bird",
        12..18 => "Hope your day's going well",
        18..23 => "The day's not over yet, right?",
        _ => "Late-night thoughts, incoming?",
    }
}

/// The hour on this PC's clock.
fn local_hour() -> u32 {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(t: *mut [u16; 8]);
        }
        let mut t = [0u16; 8]; // SYSTEMTIME: year, month, weekday, day, hour, ...
        // SAFETY: SYSTEMTIME is eight u16.
        unsafe { GetLocalTime(&mut t) };
        t[4] as u32
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("date").arg("+%H").output().ok();
        out.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(12)
    }
}

pub struct Splash {
    pub text: &'static str,
    /// Seconds since it's been on the screen.
    shown: f32,
    /// Seconds since something was pressed.
    out: Option<f32>,
    /// Test copies: stay at this moment of dissolving.
    hold: Option<f32>,
}

/// How it looks right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The dark (1 = all of it) and the text.
    pub dark: f32,
    pub text: f32,
    /// 1 = full blur, 0 = sharp.
    blur: f32,
}

impl Splash {
    /// Every launch; test copies only with ELMNTL_TEST_SPLASH=<hour>[,<seconds since the press>].
    pub fn at_launch() -> Option<Splash> {
        let test = std::env::var("ELMNTL_TEST_SPLASH").ok();
        if crate::ffmpeg::test_copy() && test.is_none() {
            return None;
        }
        let mut t = test.iter().flat_map(|s| s.split(','));
        let hour = t.next().and_then(|h| h.parse().ok()).unwrap_or_else(local_hour);
        Some(Splash { text: greeting(hour), shown: 0.0, out: None, hold: t.next().and_then(|s| s.parse().ok()) })
    }

    /// Something was pressed. True: the press was for us (the board doesn't get it).
    pub fn dismiss(&mut self) -> bool {
        let first = self.out.is_none();
        if first {
            log::info!("welcome screen: dissolving");
            self.out = Some(0.0);
        }
        first
    }

    pub fn tick(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, MAX_STEP);
        self.shown += dt;
        if let Some(t) = &mut self.out {
            *t += dt;
        }
        if let Some(t) = self.hold {
            (self.shown, self.out) = (TEXT_IN_SECS, Some(t));
        }
    }

    pub fn animating(&self) -> bool {
        self.out.is_some() || self.shown < TEXT_IN_SECS
    }

    pub fn done(&self) -> bool {
        self.out.is_some_and(|t| t >= OUT_SECS)
    }

    pub fn look(&self) -> Look {
        look(self.shown, self.out)
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn look(shown: f32, out: Option<f32>) -> Look {
    let t = out.unwrap_or(0.0) / OUT_SECS;
    Look {
        dark: 1.0 - smooth(t),
        text: smooth(shown / TEXT_IN_SECS) * (1.0 - smooth((t - 0.2) / 0.8)),
        // Sharp a bit before the rest is gone, as in the design's middle picture.
        blur: 1.0 - smooth(t / 0.9),
    }
}

/// `blur` halvings as (weaker, stronger, mix). Level 0 is the sharp picture.
fn levels(blur: f32) -> (usize, usize, f32) {
    let weak = blur.max(0.0).floor();
    (weak as usize, weak as usize + 1, blur.max(0.0) - weak)
}

/// Covers the whole window where it's painted.
pub struct Paint;

impl egui_wgpu::CallbackTrait for Paint {
    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &egui_wgpu::CallbackResources) {
        if let Some(g) = res.get::<SplashGpu>()
            && let Some(bind) = &g.bind
        {
            pass.set_pipeline(&g.pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Lives in the egui renderer's `callback_resources` while the screen is there.
pub struct SplashGpu {
    kawase: Kawase,
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    size: (u32, u32),
    strength: f32,
    /// 1/2, 1/4, ... of the window.
    downs: Vec<Level>,
    /// Per blur strength (1 = first): the way back up to 1/2 or 1/4 size.
    ups: Vec<Vec<Level>>,
    bind: Option<wgpu::BindGroup>,
}

/// Finer than the screen's 8 bits: it's darkened and spread over the whole window.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

impl SplashGpu {
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let tex = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let uniform =
            wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splash"),
            entries: &[
                entry(0, tex),
                entry(1, tex),
                entry(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                entry(3, uniform),
            ],
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("shaders/splash.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splash"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("splash"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splash"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        SplashGpu {
            kawase: Kawase::new(device, FORMAT),
            pipeline,
            bgl,
            uniforms,
            size: (0, 0),
            strength: 0.0,
            downs: Vec::new(),
            ups: Vec::new(),
            bind: None,
        }
    }

    fn resize(&mut self, device: &wgpu::Device, (w, h): (u32, u32)) {
        if self.size == (w, h) {
            return;
        }
        self.size = (w, h);
        self.strength = (STRENGTH + (h as f32 / 1080.0).log2()).clamp(3.0, 9.0);
        let count = self.strength.floor() as u32 + 1;
        let level = |k: u32| self.kawase.level(device, w >> k, h >> k);
        let downs = (1..=count).map(level).collect();
        let ups = (1..=count).map(|d| (if d <= 3 { 1 } else { 2 }..d).rev().map(level).collect()).collect();
        (self.downs, self.ups) = (downs, ups);
    }

    /// Blur `source` (this frame's board) as strong as `look` wants it, for `Paint`.
    pub fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        size: (u32, u32),
        look: Look,
    ) {
        self.resize(device, size);
        let (weak, strong, mix) = levels(look.blur * self.strength);
        let strong = strong.min(self.downs.len());
        let k = &self.kawase;
        let first = k.bind(device, source);
        for i in 0..strong {
            let input = if i == 0 { &first } else { &self.downs[i - 1].bind };
            k.pass(encoder, &k.down, input, &self.downs[i].view);
        }
        for d in [weak, strong].into_iter().filter(|d| *d > 0) {
            let mut input = &self.downs[d - 1].bind;
            for up in &self.ups[d - 1] {
                k.pass(encoder, &k.up, input, &up.view);
                input = &up.bind;
            }
        }
        let result = |d: usize| &self.ups[d - 1].last().unwrap_or(&self.downs[d - 1]).view;
        let u: [f32; 8] = [1.0 - (1.0 - LIGHT) * look.dark, mix, if weak == 0 { 1.0 } else { 0.0 }, 0.0, DARK, DARK, DARK, 1.0];
        let bytes: Vec<u8> = u.iter().flat_map(|f| f.to_ne_bytes()).collect();
        queue.write_buffer(&self.uniforms, 0, &bytes);
        self.bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splash"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(result(weak.max(1))) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(result(strong)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&k.sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: self.uniforms.as_entire_binding() },
            ],
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greetings_by_the_clock() {
        let starts = [
            (5, "Good"),
            (11, "Good"),
            (12, "Hope"),
            (17, "Hope"),
            (18, "The day"),
            (22, "The day"),
            (23, "Late"),
            (0, "Late"),
            (4, "Late"),
        ];
        for (h, t) in starts {
            assert!(greeting(h).starts_with(t), "{h}");
        }
        assert!(local_hour() < 24);
    }

    #[test]
    fn dissolves_once_and_smoothly() {
        let mut s = Splash { text: "", shown: 0.0, out: None, hold: None };
        assert_eq!(s.look().text, 0.0);
        for _ in 0..200 {
            s.tick(0.01);
        }
        assert!(!s.animating() && !s.done());
        assert_eq!(s.look(), Look { dark: 1.0, text: 1.0, blur: 1.0 });
        assert!(s.dismiss());
        assert!(!s.dismiss(), "the next press is the board's");
        let mut last = s.look();
        let mut frames = 0;
        while !s.done() {
            s.tick(1.0); // (a hitch counts as one short step)
            let l = s.look();
            assert!(l.dark <= last.dark && l.blur <= last.blur && l.text <= last.text);
            assert!(last.dark - l.dark < 0.06 && last.text - l.text < 0.06 && last.blur - l.blur < 0.06, "no jumps");
            (last, frames) = (l, frames + 1);
        }
        assert!(frames >= 30);
        assert!(last.dark < 0.001 && last.text < 0.001 && last.blur == 0.0);
    }

    #[test]
    fn blur_levels() {
        assert_eq!(levels(0.0), (0, 1, 0.0));
        assert_eq!(levels(2.5), (2, 3, 0.5));
    }
}
