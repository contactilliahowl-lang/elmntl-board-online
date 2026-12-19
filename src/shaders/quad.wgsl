// Instanced textured quads. Each instance is a screen-space rect in pixels
// (computed on the CPU in f64, then cast), so far-away items never jitter.

struct Globals {
    viewport: vec2<f32>,
    _pad: vec2<f32>,
    grid0: vec4<f32>,
    grid1: vec4<f32>,
    bg: vec4<f32>,
    dot: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec4<f32>,
) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let c = corners[vi];
    let px = rect.xy + c * rect.zw;
    var out: VOut;
    out.pos = vec4<f32>(px.x / g.viewport.x * 2.0 - 1.0, 1.0 - px.y / g.viewport.y * 2.0, 0.0, 1.0);
    out.uv = mix(uv.xy, uv.zw, c);
    out.color = color;
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let one = textureSample(tex, samp, in.uv);
    // Playing clips have no smaller versions of their picture (mip levels): shown small, one
    // sample a pixel misses most of it and flickers. So: the average of what's under the pixel.
    let under = vec2<f32>(abs(dpdx(in.uv.x)), abs(dpdy(in.uv.y)));
    let n = clamp(vec2<i32>(ceil(under * vec2<f32>(textureDimensions(tex)) * 0.5)), vec2<i32>(1), vec2<i32>(10));
    if (textureNumLevels(tex) > 1u || n.x * n.y == 1) {
        return one * in.color;
    }
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < n.y; y++) {
        for (var x = 0; x < n.x; x++) {
            let at = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(n) - 0.5;
            sum += textureSampleLevel(tex, samp, in.uv + at * under, 0.0);
        }
    }
    return sum / f32(n.x * n.y) * in.color;
}
