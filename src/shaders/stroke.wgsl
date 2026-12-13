// Pen strokes: each instance is one piece of a line, from `a` to `b` in screen pixels, with
// round ends (so pieces join round). The edge is smoothed over one pixel.

struct Globals {
    viewport: vec2<f32>,
    _pad: vec2<f32>,
    grid0: vec4<f32>,
    grid1: vec4<f32>,
    bg: vec4<f32>,
    dot: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    // Along the piece from `a`, and across it (pixels).
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Length of the piece, half the line width.
    @location(2) lr: vec2<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) ends: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) width: vec4<f32>,
) -> VOut {
    let a = ends.xy;
    let d = ends.zw - a;
    let len = length(d);
    var dir = vec2<f32>(1.0, 0.0);
    if len > 1e-4 {
        dir = d / len;
    }
    let n = vec2<f32>(-dir.y, dir.x);
    let e = max(width.x, 0.5) + 1.0;
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let c = corners[vi];
    let along = mix(-e, len + e, c.x);
    let across = c.y * e;
    let px = a + dir * along + n * across;
    var out: VOut;
    out.pos = vec4<f32>(px.x / g.viewport.x * 2.0 - 1.0, 1.0 - px.y / g.viewport.y * 2.0, 0.0, 1.0);
    out.local = vec2<f32>(along, across);
    out.color = color;
    out.lr = vec2<f32>(len, width.x);
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let r0 = in.lr.y;
    let r = max(r0, 0.5);
    let t = clamp(in.local.x, 0.0, in.lr.x);
    let dist = length(vec2<f32>(in.local.x - t, in.local.y));
    var a = clamp(r - dist + 0.5, 0.0, 1.0);
    if r0 < 0.5 {
        a = a * r0 * 2.0; // thinner than a pixel: fainter instead
    }
    if a <= 0.0 {
        discard;
    }
    return vec4<f32>(in.color.rgb, in.color.a * a);
}
