// Dual-Kawase blur: a chain of half-size "down" passes, then "up" passes.
// Used for the frosted-glass HUD panels (CSS backdrop-blur in the design).

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    // One triangle covering the whole target.
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VOut;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

@fragment
fn down(in: VOut) -> @location(0) vec4<f32> {
    let h = 0.5 / vec2<f32>(textureDimensions(src));
    var c = textureSample(src, samp, in.uv) * 4.0;
    c += textureSample(src, samp, in.uv + vec2<f32>(-h.x, -h.y));
    c += textureSample(src, samp, in.uv + vec2<f32>(h.x, -h.y));
    c += textureSample(src, samp, in.uv + vec2<f32>(-h.x, h.y));
    c += textureSample(src, samp, in.uv + vec2<f32>(h.x, h.y));
    return vec4<f32>((c / 8.0).rgb, 1.0);
}

@fragment
fn up(in: VOut) -> @location(0) vec4<f32> {
    let h = 0.5 / vec2<f32>(textureDimensions(src));
    var c = textureSample(src, samp, in.uv + vec2<f32>(-h.x * 2.0, 0.0));
    c += textureSample(src, samp, in.uv + vec2<f32>(-h.x, h.y)) * 2.0;
    c += textureSample(src, samp, in.uv + vec2<f32>(0.0, h.y * 2.0));
    c += textureSample(src, samp, in.uv + vec2<f32>(h.x, h.y)) * 2.0;
    c += textureSample(src, samp, in.uv + vec2<f32>(h.x * 2.0, 0.0));
    c += textureSample(src, samp, in.uv + vec2<f32>(h.x, -h.y)) * 2.0;
    c += textureSample(src, samp, in.uv + vec2<f32>(0.0, -h.y * 2.0));
    c += textureSample(src, samp, in.uv + vec2<f32>(-h.x, -h.y)) * 2.0;
    return vec4<f32>((c / 12.0).rgb, 1.0);
}
