// Infinite dot grid. The CPU picks two grid levels (fine + coarse) and passes
// their on-screen spacing/offset in pixels, so precision never degrades.

struct Globals {
    viewport: vec2<f32>,
    _pad: vec2<f32>,
    // x = spacing (px), y = alpha, zw = offset (px)
    grid0: vec4<f32>,
    grid1: vec4<f32>,
    bg: vec4<f32>,
    // rgb = dot color, w = dot radius (px)
    dot: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // Fullscreen triangle.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn dots(p: vec2<f32>, lvl: vec4<f32>, r: f32) -> f32 {
    let s = lvl.x;
    if (s <= 0.0) {
        return 0.0;
    }
    let q = p - lvl.zw;
    let n = q - round(q / s) * s;
    let d = length(n);
    return (1.0 - smoothstep(r - 0.6, r + 0.6, d)) * lvl.y;
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let a = max(dots(pos.xy, g.grid0, g.dot.w), dots(pos.xy, g.grid1, g.dot.w * 1.35));
    return vec4<f32>(mix(g.bg.rgb, g.dot.rgb, a), 1.0);
}
