// Instanced textured quads. Each instance is a screen-space rect in pixels
// (computed on the CPU in f64, then cast), so far-away items never jitter.
// `fx` (see render::Instance): blur radius in px, kind (0 picture, 1 download card,
// 2 dot clouds only), seconds for the clouds' motion, dot spacing in px.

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
    // 0..1 across the rect, and the rect's size in pixels.
    @location(2) local: vec2<f32>,
    @location(3) size: vec2<f32>,
    @location(4) fx: vec4<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) fx: vec4<f32>,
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
    out.local = c;
    out.size = rect.zw;
    out.fx = fx;
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let one = textureSample(tex, samp, in.uv);
    let under = vec2<f32>(abs(dpdx(in.uv.x)), abs(dpdy(in.uv.y)));
    if (in.fx.y > 0.5) {
        return clouds(in);
    }
    if (in.fx.x > 0.0) {
        return soft(in, under) * in.color;
    }
    // Playing clips have no smaller versions of their picture (mip levels): shown small, one
    // sample a pixel misses most of it and flickers. So: the average of what's under the pixel.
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

// A downloaded picture coming into focus: blurred by `fx.x` pixels, colours a little stronger
// while it's blurry. Samples on a spiral, from a smaller mip level when there is one.
fn soft(in: VOut, under: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    let r_uv = in.fx.x * under;
    let r_tex = max(r_uv.x * dims.x, r_uv.y * dims.y);
    let levels = textureNumLevels(tex);
    var lod = 0.0;
    if (levels > 1u) {
        lod = clamp(log2(max(r_tex, 1.0) / 4.0), 0.0, f32(levels - 1u));
    }
    var sum = vec4<f32>(0.0);
    var weight = 0.0;
    for (var i = 0; i < 24; i++) {
        let f = (f32(i) + 0.5) / 24.0;
        let a = f32(i) * 2.39996;
        let o = vec2<f32>(cos(a), sin(a)) * sqrt(f);
        let w = 1.0 - 0.6 * f;
        sum += textureSampleLevel(tex, samp, in.uv + o * r_uv, lod) * w;
        weight += w;
    }
    let c = sum / weight;
    let k = clamp(in.fx.x / 30.0, 0.0, 1.0);
    let l = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return vec4<f32>(clamp(mix(vec3<f32>(l), c.rgb, 1.0 + 0.4 * k), vec3<f32>(0.0), vec3<f32>(1.0)), c.a);
}

const PI: f32 = 3.14159265;

// Goes from -1 to 1 and back, easing at both ends, in `period` seconds each way.
fn swing(t: f32, period: f32) -> f32 {
    return -cos(PI * t / period);
}

// A soft round cloud: 1 in its middle third, fading out to 0 at `reach` of its box.
fn blob(p: vec2<f32>, centre: vec2<f32>, half: vec2<f32>, reach: f32) -> f32 {
    let d = length((p - centre) / half) / reach;
    return 1.0 - smoothstep(1.0 / 3.0, 1.0, d);
}

// Dot clouds: a 6 px halftone grid (faint everywhere), and two drifting clouds where the dots
// are bright, bigger in their middle. Kind 1 also draws the card under them (rounded corners).
fn clouds(in: VOut) -> vec4<f32> {
    let t = in.fx.z;
    let sp = max(in.fx.w, 2.0);
    let s = sp / 6.0;
    let p = in.local;
    let px = in.local * in.size;
    let cell = (floor(px / sp) + 0.5) * sp;
    let dist = length(px - cell);

    // Cloud A and cloud B wander across the card in opposite directions.
    let grow = 0.85 * 1.5;
    let sa = vec2<f32>(0.72 + 0.06 * swing(t, 6.1), 0.72 - 0.06 * swing(t, 6.1)) * grow;
    let pa = vec2<f32>(0.5 + 0.70 * swing(t, 8.1) + 0.66 * swing(t, 13.1),
                       0.5 + 0.70 * swing(t, 11.7) + 0.66 * swing(t, 6.7));
    let sb = vec2<f32>(0.72 - 0.05 * swing(t, 8.9), 0.72 + 0.05 * swing(t, 8.9)) * grow;
    let pb = vec2<f32>(0.5 - 0.70 * swing(t, 15.1) - 0.66 * swing(t, 9.7),
                       0.5 - 0.70 * swing(t, 10.9) - 0.66 * swing(t, 14.3));
    let ca = pa * (1.0 - sa) + sa * 0.5;
    let cb = pb * (1.0 - sb) + sb * 0.5;

    // Three dot sizes: small ones reach furthest, big ones only in the middle.
    var reach = array<f32, 3>(1.0, 0.74, 0.47);
    var radius = array<f32, 3>(0.8, 1.3, 1.8);
    var clear = 1.0;
    for (var i = 0; i < 3; i++) {
        let a = blob(p, ca, sa * 0.5, reach[i]);
        let b = blob(p, cb, sb * 0.5, reach[i]);
        let m = a + b - a * b;
        let r = radius[i] * s;
        let dot_ = 1.0 - smoothstep(r - 0.5, r + 0.5, dist);
        clear *= 1.0 - dot_ * m * 0.5; // white dots at half strength
    }
    let breathe = 0.55 + 0.45 * (0.5 - 0.5 * cos(2.0 * PI * t / 1.9));
    let cloud = (1.0 - clear) * breathe;
    let r0 = 0.7 * s;
    let faint = (1.0 - smoothstep(r0 - 0.5, r0 + 0.5, dist)) * 0.1;
    let dots = 1.0 - (1.0 - cloud) * (1.0 - faint);

    if (in.fx.y < 1.5) {
        // The card: its colour, rounded corners, the dots on top.
        let rr = min(12.0 * s, min(in.size.x, in.size.y) * 0.5);
        let q = abs(px - in.size * 0.5) - (in.size * 0.5 - rr);
        let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
        let inside = clamp(0.5 - d, 0.0, 1.0);
        return vec4<f32>(mix(in.color.rgb, vec3<f32>(1.0), dots), in.color.a * inside);
    }
    return vec4<f32>(1.0, 1.0, 1.0, dots * in.color.a);
}
