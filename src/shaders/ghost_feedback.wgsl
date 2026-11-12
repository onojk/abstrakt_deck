// ghost_feedback.wgsl — spaghettification feedback for the spark ghost.
//
// new = D + (1 - D.a) * decay * prev(p')        (premultiplied "over")
//
// D is the spark layer AFTER the existing distortion chain (Distortion Plus,
// Micro Swirl). prev is last frame's ghost, sampled through a tidal map
// around the active centres: radial pull (s_r < 1) plus a short blur along
// the radial axis only, so trails stretch into noodles and stay thin
// across. Two fixed-size ping-pong textures; nothing grows.

struct Fb {
    aspect: f32, decay: f32, snap: f32, blur: f32,
    c0x: f32, c0y: f32, c0w: f32, stretch: f32,
    c1x: f32, c1y: f32, c1w: f32, vort_w: f32,
    ms_density: f32, rot: f32, texel_x: f32, texel_y: f32,
};
@group(0) @binding(0) var<uniform> F: Fb;
@group(0) @binding(1) var cur_tex:  texture_2d<f32>;
@group(0) @binding(2) var prev_tex: texture_2d<f32>;
@group(0) @binding(3) var samp:     sampler;

struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    return VsOut(vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0), vec2<f32>(x, 1.0 - y));
}

fn rot2(a: f32) -> mat2x2<f32> {
    let c = cos(a); let s = sin(a);
    return mat2x2<f32>(c, s, -s, c);
}

// One tidal step around centre c (uv) with weight w. Returns the new sample
// position and accumulates the local radial axis (for the stretch blur).
struct Tidal { q: vec2<f32>, axis: vec2<f32>, k: f32 };
fn tidal(t: Tidal, c: vec2<f32>, w: f32) -> Tidal {
    if w <= 0.0 { return t; }
    let asp = vec2<f32>(F.aspect, 1.0);
    let d = (t.q - c) * asp;
    let r = length(d);
    if r < 1e-4 { return t; }
    let rh = d / r;
    // Strength rises as r shrinks; s_r < 1 pulls samples toward the centre.
    let k = clamp(F.stretch * w * 0.035 / (r + 0.12), 0.0, 0.25);
    let s_r = 1.0 - k;
    let d2 = rot2(k * F.rot) * (rh * (r * s_r));
    var o = t;
    o.q = c + d2 / asp;
    o.axis = normalize(t.axis * t.k + rh * k + vec2<f32>(1e-6, 0.0));
    o.k = max(t.k, k);
    return o;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d_now = textureSample(cur_tex, samp, in.uv);
    var t = Tidal(in.uv, vec2<f32>(1.0, 0.0), 0.0);
    t = tidal(t, vec2<f32>(F.c0x, F.c0y), F.c0w);
    t = tidal(t, vec2<f32>(F.c1x, F.c1y), F.c1w);
    // Micro Swirl vortices: nearest swirl-cell centre (same grid as the pass).
    if F.vort_w > 0.0 && F.ms_density > 0.0 {
        let sq = vec2<f32>(in.uv.x * F.aspect, in.uv.y);
        let ctr_sq = (floor(sq * F.ms_density) + 0.5) / F.ms_density;
        t = tidal(t, vec2<f32>(ctr_sq.x / F.aspect, ctr_sq.y), F.vort_w);
    }
    // Blur along the stretch (radial) axis only — motion-blur noodles.
    let step = t.axis * vec2<f32>(F.texel_x, F.texel_y) * (1.0 + 6.0 * t.k / 0.25) * F.blur;
    let prev = 0.25 * textureSample(prev_tex, samp, t.q - step)
             + 0.50 * textureSample(prev_tex, samp, t.q)
             + 0.25 * textureSample(prev_tex, samp, t.q + step);
    if F.snap > 0.5 { return d_now; }
    let out = d_now + (1.0 - d_now.a) * F.decay * prev;
    return clamp(out, vec4<f32>(0.0), vec4<f32>(1.0));
}
