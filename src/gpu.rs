use std::sync::Arc;

use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

pub struct Gpu {
    pub surface: wgpu::Surface<'static>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub config: wgpu::SurfaceConfiguration,
    pub max_texture_side: u32,
    /// sRGB view of the surface, used by the canvas pass (correct image colors + blending).
    /// egui draws to the plain (non-sRGB) view, which is what it prefers.
    pub canvas_format: wgpu::TextureFormat,
    /// The surface can be sampled (needed for the frosted-glass HUD blur).
    pub can_blur: bool,
    /// Pixels of the surface can be read back (eyedropper).
    pub can_pick: bool,
}

impl Gpu {
    pub fn new(event_loop: &ActiveEventLoop, window: Arc<Window>) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone()).expect("failed to create surface");

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("no compatible GPU adapter found");

        let adapter_info = adapter.get_info();
        log::info!("GPU: {} ({:?})", adapter_info.name, adapter_info.backend);

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("elmntl-board device"),
            // (The F3 overlay's frame time on the card, where it has the clock: `stats::GpuTimer`.)
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("failed to create GPU device");

        let caps = surface.get_capabilities(&adapter);
        // Prefer a non-sRGB surface (egui wants that) with an sRGB view for the canvas.
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        let canvas_format = format.add_srgb_suffix();
        let size = window.inner_size();
        // The HUD's frosted glass samples this frame's canvas straight from the surface.
        let can_blur = !format.is_srgb() && caps.usages.contains(wgpu::TextureUsages::TEXTURE_BINDING);
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if can_blur {
            usage |= wgpu::TextureUsages::TEXTURE_BINDING;
        }
        let can_pick = caps.usages.contains(wgpu::TextureUsages::COPY_SRC) && crate::picker::readable(format);
        if can_pick {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: if canvas_format != format { vec![canvas_format] } else { vec![] },
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let max_texture_side = device.limits().max_texture_dimension_2d.min(8192);

        Self { surface, device, queue, config, max_texture_side, canvas_format, can_blur, can_pick }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn reconfigure(&self) {
        self.surface.configure(&self.device, &self.config);
    }
}
