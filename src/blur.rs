//! Frosted glass for the HUD: a blurred copy of the canvas (this frame's), drawn by egui
//! inside the panels (the design's `backdrop-blur`).
//!
//! After the canvas pass, the surface is shrunk by half again and again (1/2 .. 1/64) and
//! grown back to 1/4 size with the dual-Kawase filter, twice: from 1/16 for the light blur
//! (tabs, zoom pill) and from 1/64 for the heavy one (File panel, download card, notification).
//! The deeper it goes, the blurrier. egui then draws those textures under the
//! panels' translucent fills, with UVs = the panel's place on screen. Blurring happens on
//! gamma-encoded colours (like browsers/Figma do), in `Rgba8Unorm` textures (what egui
//! expects for native textures).

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Halvings for the light blur (1/2 .. 1/16) and the heavy one (.. 1/64).
const LIGHT: u32 = 4;
const HEAVY: u32 = 6;
/// Results are grown back to 1 / 2^FINAL of the window size.
const FINAL: u32 = 2;

/// The blur filter: half-size "down" passes, then "up" passes, between textures of `format`.
pub struct Kawase {
    pub down: wgpu::RenderPipeline,
    pub up: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    pub sampler: wgpu::Sampler,
    format: wgpu::TextureFormat,
}

pub struct Blur {
    kawase: Kawase,
    size: (u32, u32),
    /// Down levels 1..=HEAVY (index 0 = 1/2 size).
    downs: Vec<Level>,
    /// Up levels LIGHT-1 .. FINAL, and HEAVY-1 .. FINAL (last of each = the result).
    ups_light: Vec<Level>,
    ups_heavy: Vec<Level>,
    /// The results, registered with egui.
    pub texture_id: Option<egui::TextureId>,
    pub heavy_id: Option<egui::TextureId>,
}

pub struct Level {
    pub view: wgpu::TextureView,
    /// Bind group that samples this level (input of the next pass).
    pub bind: wgpu::BindGroup,
}

impl Kawase {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blur"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("shaders/blur.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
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
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self { down: pipeline("down"), up: pipeline("up"), bgl, sampler, format }
    }

    /// A texture to blur into.
    pub fn level(&self, device: &wgpu::Device, width: u32, height: u32) -> Level {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blur level"),
            size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind = self.bind(device, &view);
        Level { view, bind }
    }

    pub fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    pub fn pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        input: &wgpu::BindGroup,
        target: &wgpu::TextureView,
    ) {
        let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        p.set_pipeline(pipeline);
        p.set_bind_group(0, input, &[]);
        p.draw(0..3, 0..1);
    }
}

impl Blur {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            kawase: Kawase::new(device, FORMAT),
            size: (0, 0),
            downs: Vec::new(),
            ups_light: Vec::new(),
            ups_heavy: Vec::new(),
            texture_id: None,
            heavy_id: None,
        }
    }

    /// (Re)create the levels for a window of `width` x `height` and tell egui about the result.
    pub fn resize(&mut self, device: &wgpu::Device, egui_renderer: &mut egui_wgpu::Renderer, width: u32, height: u32) {
        if self.size == (width, height) && self.texture_id.is_some() {
            return;
        }
        self.size = (width, height);
        let level = |k: u32| self.kawase.level(device, width >> k, height >> k);
        let downs: Vec<Level> = (1..=HEAVY).map(&level).collect();
        let ups_light: Vec<Level> = (FINAL..LIGHT).rev().map(&level).collect();
        let ups_heavy: Vec<Level> = (FINAL..HEAVY).rev().map(&level).collect();
        self.downs = downs;
        self.ups_light = ups_light;
        self.ups_heavy = ups_heavy;
        let register = |slot: &mut Option<egui::TextureId>, view: &wgpu::TextureView, r: &mut egui_wgpu::Renderer| match *slot {
            Some(id) => r.update_egui_texture_from_wgpu_texture(device, view, wgpu::FilterMode::Linear, id),
            None => *slot = Some(r.register_native_texture(device, view, wgpu::FilterMode::Linear)),
        };
        register(&mut self.texture_id, &self.ups_light.last().expect("LIGHT > FINAL").view, egui_renderer);
        register(&mut self.heavy_id, &self.ups_heavy.last().expect("HEAVY > FINAL").view, egui_renderer);
    }

    /// Blur `source` (this frame's canvas; a non-sRGB view of the surface) into the result.
    pub fn run(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, source: &wgpu::TextureView) {
        if self.downs.is_empty() {
            return;
        }
        let k = &self.kawase;
        let src_bind = k.bind(device, source);
        k.pass(encoder, &k.down, &src_bind, &self.downs[0].view);
        for i in 1..self.downs.len() {
            k.pass(encoder, &k.down, &self.downs[i - 1].bind, &self.downs[i].view);
        }
        for (from, ups) in [(LIGHT, &self.ups_light), (HEAVY, &self.ups_heavy)] {
            let mut input = &self.downs[from as usize - 1].bind;
            for up in ups {
                k.pass(encoder, &k.up, input, &up.view);
                input = &up.bind;
            }
        }
    }
}
