// The welcome screen over the whole window: the blurred board (between two blur strengths),
// darkened. Fully sharp and light, it's see-through = gone. Premultiplied output; a little noise against
// banding, which dark soft gradients show a lot.

struct U {
    // How much of the blurred board shows through the dark (the rest is `dark`), mix between
    // the weaker and the stronger blur, 1 = the weaker one is the sharp picture under us
    // (board + HUD).
    light: f32,
    blend: f32,
    sharp: f32,
    unused: f32,
    dark: vec4<f32>,
};

@group(0) @binding(0) var weak: texture_2d<f32>;
@group(0) @binding(1) var strong: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> u: U;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VOut;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let a = textureSample(weak, samp, in.uv).rgb * (1.0 - u.sharp);
    let b = textureSample(strong, samp, in.uv).rgb;
    let noise = fract(52.9829189 * fract(dot(in.pos.xy, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
    let c = mix(a, b, u.blend) * u.light + u.dark.rgb * (1.0 - u.light) + noise / 255.0;
    // What's under us counts as the weaker picture: it's let through, darkened the same way.
    let under = u.sharp * (1.0 - u.blend) * u.light;
    return vec4<f32>(c, 1.0 - under);
}
