use std::ops::Range;

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Default)]
pub struct Globals {
    pub viewport: [f32; 2],
    pub _pad: [f32; 2],
    pub grid0: [f32; 4],
    pub grid1: [f32; 4],
    pub bg: [f32; 4],
    pub dot: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct Instance {
    /// x, y, w, h in screen pixels.
    pub rect: [f32; 4],
    /// Multiplied with the texture (linear RGBA).
    pub color: [f32; 4],
    /// The part of the texture: left, top, right, bottom (0..1).
    pub uv: [f32; 4],
    /// Effects (see `shaders/quad.wgsl`): blur radius in pixels (for kind 1: 1 = the screen wants
    /// linear colours), kind (0 = picture, 1 = download card with dot clouds, 2 = dot clouds only),
    /// seconds for the clouds' motion, dot spacing in pixels. `NO_FX` = a plain picture.
    pub fx: [f32; 4],
}

/// `Instance::fx` for a plain picture.
pub const NO_FX: [f32; 4] = [0.0; 4];

/// One piece of a pen stroke (see `shaders/stroke.wgsl`).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct Seg {
    /// From x, y to x, y in screen pixels.
    pub ends: [f32; 4],
    /// Linear RGBA.
    pub color: [f32; 4],
    /// Half the line width in pixels; or for a filled shape (`ends` its box), the corner radius
    /// 1 (rectangle) or 2 (ellipse), and how far it's turned (radians). The rest is unused.
    pub width: [f32; 4],
}

/// What to draw, in order.
pub enum Batch<'a> {
    /// Quads with this texture.
    Quads(&'a wgpu::BindGroup, Range<u32>),
    /// Pieces of pen strokes.
    Segs(Range<u32>),
}

pub struct GpuTexture {
    pub texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        crate::stats::TEXTURES.fetch_sub(texture_bytes(&self.texture), std::sync::atomic::Ordering::Relaxed);
    }
}

/// (Mip levels: a third more.)
fn texture_bytes(t: &wgpu::Texture) -> i64 {
    let base = t.width() as i64 * t.height() as i64 * 4;
    if t.mip_level_count() > 1 { base * 4 / 3 } else { base }
}

pub struct Renderer {
    grid_pipeline: wgpu::RenderPipeline,
    quad_pipeline: wgpu::RenderPipeline,
    globals_buf: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    tex_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
    seg_pipeline: wgpu::RenderPipeline,
    seg_buf: wgpu::Buffer,
    seg_cap: usize,
    pub white: GpuTexture,
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let globals_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("media texture"),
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

        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &globals_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("media sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let grid_shader = device.create_shader_module(wgpu::include_wgsl!("shaders/grid.wgsl"));
        let quad_shader = device.create_shader_module(wgpu::include_wgsl!("shaders/quad.wgsl"));

        let grid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid"),
            bind_group_layouts: &[Some(&globals_bgl)],
            immediate_size: 0,
        });
        let quad_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("quad"),
            bind_group_layouts: &[Some(&globals_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });

        let grid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: Some(&grid_layout),
            vertex: wgpu::VertexState {
                module: &grid_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &grid_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let instance_attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
        let quad_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("quad"),
            layout: Some(&quad_layout),
            vertex: wgpu::VertexState {
                module: &quad_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attrs,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &quad_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let instance_cap = 1024;
        let instance_buf = Self::make_buffer::<Instance>(device, instance_cap);

        let seg_shader = device.create_shader_module(wgpu::include_wgsl!("shaders/stroke.wgsl"));
        let seg_attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
        let seg_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stroke"),
            bind_group_layouts: &[Some(&globals_bgl)],
            immediate_size: 0,
        });
        let seg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("stroke"),
            layout: Some(&seg_layout),
            vertex: wgpu::VertexState {
                module: &seg_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Seg>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &seg_attrs,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &seg_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let seg_cap = 1024;
        let seg_buf = Self::make_buffer::<Seg>(device, seg_cap);

        let white = build_texture(device, queue, &tex_bgl, &sampler, &[(1, 1, &[255, 255, 255, 255])]);

        Self {
            grid_pipeline,
            quad_pipeline,
            globals_buf,
            globals_bg,
            tex_bgl,
            sampler,
            instance_buf,
            instance_cap,
            seg_pipeline,
            seg_buf,
            seg_cap,
            white,
        }
    }

    fn make_buffer<T>(device: &wgpu::Device, cap: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (cap * std::mem::size_of::<T>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Create a texture from a mip chain: `levels[0]` is full size, each next level half.
    pub fn create_texture(&self, device: &wgpu::Device, queue: &wgpu::Queue, levels: &[(u32, u32, &[u8])]) -> GpuTexture {
        build_texture(device, queue, &self.tex_bgl, &self.sampler, levels)
    }

    /// Replace the pixels of a single-level texture (used for animation frames).
    pub fn update_texture(&self, queue: &wgpu::Queue, tex: &GpuTexture, data: &[u8]) {
        write_level(queue, &tex.texture, 0, tex.width, tex.height, data);
    }

    /// Upload per-frame data. Call before the render pass begins.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, globals: &Globals, instances: &[Instance], segs: &[Seg]) {
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(globals));
        if instances.len() > self.instance_cap {
            self.instance_cap = instances.len().next_power_of_two();
            self.instance_buf = Self::make_buffer::<Instance>(device, self.instance_cap);
        }
        if !instances.is_empty() {
            queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(instances));
        }
        if segs.len() > self.seg_cap {
            self.seg_cap = segs.len().next_power_of_two();
            self.seg_buf = Self::make_buffer::<Seg>(device, self.seg_cap);
        }
        if !segs.is_empty() {
            queue.write_buffer(&self.seg_buf, 0, bytemuck::cast_slice(segs));
        }
    }

    /// Draw the grid, then the media quads (in batches that share a texture) and strokes.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, batches: &[Batch<'_>]) {
        pass.set_bind_group(0, &self.globals_bg, &[]);
        pass.set_pipeline(&self.grid_pipeline);
        pass.draw(0..3, 0..1);

        let mut quads: Option<bool> = None; // which pipeline is set: quads or strokes
        for b in batches {
            match b {
                Batch::Quads(bind_group, range) => {
                    if quads != Some(true) {
                        pass.set_pipeline(&self.quad_pipeline);
                        pass.set_vertex_buffer(0, self.instance_buf.slice(..));
                        quads = Some(true);
                    }
                    pass.set_bind_group(1, *bind_group, &[]);
                    pass.draw(0..6, range.clone());
                }
                Batch::Segs(range) => {
                    if quads != Some(false) {
                        pass.set_pipeline(&self.seg_pipeline);
                        pass.set_vertex_buffer(0, self.seg_buf.slice(..));
                        quads = Some(false);
                    }
                    pass.draw(0..6, range.clone());
                }
            }
        }
    }
}

fn build_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    levels: &[(u32, u32, &[u8])],
) -> GpuTexture {
    let (width, height, _) = levels[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("media"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (w, h, data)) in levels.iter().enumerate() {
        write_level(queue, &texture, level as u32, *w, *h, data);
    }
    crate::stats::TEXTURES.fetch_add(texture_bytes(&texture), std::sync::atomic::Ordering::Relaxed);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("media"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    GpuTexture { texture, bind_group, width, height }
}

fn write_level(queue: &wgpu::Queue, texture: &wgpu::Texture, level: u32, w: u32, h: u32, data: &[u8]) {
    crate::stats::uploaded(data.len());
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

/// sRGB (0..1) -> linear, for colors written into an sRGB render target.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn rgb_hex(hex: u32, linear: bool) -> [f32; 4] {
    let f = |v: u32| {
        let c = v as f32 / 255.0;
        if linear { srgb_to_linear(c) } else { c }
    };
    [f((hex >> 16) & 0xff), f((hex >> 8) & 0xff), f(hex & 0xff), 1.0]
}
