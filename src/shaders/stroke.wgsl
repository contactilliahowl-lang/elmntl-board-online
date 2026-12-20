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
    // A filled shape: its box in pixels, and (kind, corner radius). Kind 0: a line.
    @location(3) @interpolate(flat) box: vec4<f32>,
    @location(4) @interpolate(flat) shape: vec2<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) ends: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) width: vec4<f32>,
) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let c = corners[vi];
    var out: VOut;
    out.color = color;
    out.box = ends;
    out.shape = vec2<f32>(width.y, width.x);
    if width.y > 0.5 {
        // A filled rectangle or ellipse: its box and a pixel around it.
        let px = mix(ends.xy - 1.0, ends.zw + 1.0, vec2<f32>(c.x, c.y * 0.5 + 0.5));
        // Turned around its middle (width.z, radians); `local` stays in the unturned box.
        let mid = (ends.xy + ends.zw) * 0.5;
        let q = px - mid;
        let cs = cos(width.z);
        let sn = sin(width.z);
        let at = mid + vec2<f32>(q.x * cs - q.y * sn, q.x * sn + q.y * cs);
        out.pos = vec4<f32>(at.x / g.viewport.x * 2.0 - 1.0, 1.0 - at.y / g.viewport.y * 2.0, 0.0, 1.0);
        out.local = px;
        out.lr = vec2<f32>(0.0, 0.0);
        return out;
    }
    let a = ends.xy;
    let d = ends.zw - a;
    let len = length(d);
    var dir = vec2<f32>(1.0, 0.0);
    if len > 1e-4 {
        dir = d / len;
    }
    let n = vec2<f32>(-dir.y, dir.x);
    let e = max(width.x, 0.5) + 1.0;
    let along = mix(-e, len + e, c.x);
    let across = c.y * e;
    let px = a + dir * along + n * across;
    out.pos = vec4<f32>(px.x / g.viewport.x * 2.0 - 1.0, 1.0 - px.y / g.viewport.y * 2.0, 0.0, 1.0);
    out.local = vec2<f32>(along, across);
    out.lr = vec2<f32>(len, width.x);
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    if in.shape.x > 0.5 {
        let c = (in.box.xy + in.box.zw) * 0.5;
        let h = max(abs(in.box.zw - in.box.xy) * 0.5, vec2<f32>(1e-3));
        let p = in.local - c;
        var dist = 0.0;
        if in.shape.x < 1.5 {
            let r = clamp(in.shape.y, 0.0, min(h.x, h.y));
            let q = abs(p) - h + r;
            dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
        } else {
            let k = length(p / h);
            let gr = length(p / (h * h));
            dist = select(-min(h.x, h.y), k * (k - 1.0) / gr, gr > 1e-6);
        }
        let fa = clamp(0.5 - dist, 0.0, 1.0);
        if fa <= 0.0 {
            discard;
        }
        return vec4<f32>(in.color.rgb, in.color.a * fa);
    }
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
