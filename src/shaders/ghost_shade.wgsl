// ghost_shade.wgsl — 2.5D shading for the spark detail layer (Part B).
//
// Height = blurred alpha of a detail texture (2–3 tap radii) → rounded
// bevel/dome on every shape; plateau clamps it to a flat top with bevel.
// Normals by finite differences, lit with the SAME rig as the jewel skin:
// key light orbiting at `light_angle`, fixed fill, analytic sky reflection.
//
// fs_ghost: composites the (already distorted, fed-back) ghost texture
//           under the crisp sparks — premultiplied over.
// fs_crisp: re-lights the crisp sparks in place from the undistorted spark
//           layer: out.rgb is added (highlights), out.a multiplies the
//           destination (shade) — blend = One + Dst·SrcAlpha.

struct Sh {
    opacity: f32, tint_r: f32, tint_g: f32, tint_b: f32,
    light_angle: f32, three_d: f32, depth: f32, light: f32,
    ambient: f32, specular: f32, gloss: f32, reflection: f32,
    ao: f32, shade_contrast: f32, bevel_px: f32, plateau: f32,
    texel_x: f32, texel_y: f32, shade_on: f32, spec_scale: f32,
};
@group(0) @binding(0) var<uniform> S: Sh;
@group(0) @binding(1) var tex:  texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    return VsOut(vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0), vec2<f32>(x, 1.0 - y));
}

fn a_at(q: vec2<f32>) -> f32 { return textureSampleLevel(tex, samp, q, 0.0).a; }

// Box of 4 diagonal taps at radius r texels.
fn ring(q: vec2<f32>, r: f32) -> f32 {
    let o = vec2<f32>(S.texel_x, S.texel_y) * r;
    return 0.25 * (a_at(q + o) + a_at(q - o)
                 + a_at(q + vec2<f32>(o.x, -o.y)) + a_at(q + vec2<f32>(-o.x, o.y)));
}

fn height(q: vec2<f32>) -> f32 {
    let b = max(S.bevel_px, 0.5);
    var h = 0.40 * a_at(q) + 0.35 * ring(q, b) + 0.25 * ring(q, b * 2.5);
    let pl = clamp(S.plateau, 0.05, 1.0);
    return min(h, pl) / pl;
}

struct Lit { shade: f32, spec: f32, env: f32 };

fn light_it(q: vec2<f32>) -> Lit {
    let b  = max(S.bevel_px, 0.5);
    let dx = vec2<f32>(S.texel_x * b, 0.0);
    let dy = vec2<f32>(0.0, S.texel_y * b);
    let h0  = height(q);
    let hx1 = height(q + dx); let hx0 = height(q - dx);
    let hy1 = height(q - dy); let hy0 = height(q + dy);   // screen y up
    let k = S.depth * S.three_d * 2.0;
    let n = normalize(vec3<f32>(-(hx1 - hx0) * k, -(hy1 - hy0) * k, 1.0));
    let v = vec3<f32>(0.0, 0.0, 1.0);
    let la = S.light_angle;
    let l1 = normalize(vec3<f32>(cos(la) * 0.7, sin(la) * 0.7, 0.75));
    let l2 = normalize(vec3<f32>(-0.5, -0.6, 0.6));
    let diff = (max(dot(n, l1), 0.0) * 0.85 + max(dot(n, l2), 0.0) * 0.3) * S.light;
    let shin = mix(12.0, 160.0, S.gloss);
    let spec = (pow(max(dot(n, normalize(l1 + v)), 0.0), shin)
             + 0.4 * pow(max(dot(n, normalize(l2 + v)), 0.0), shin)) * S.specular * S.three_d;
    let r = reflect(-v, n);
    let env = (smoothstep(-0.2, 0.9, r.y) * 0.6
             + smoothstep(0.92, 0.99, 1.0 - abs(r.x - 0.35)) * 0.8) * S.reflection;
    let lap = hx1 + hx0 + hy1 + hy0 - 4.0 * h0;
    let ao = pow(clamp(1.0 - max(lap, 0.0) * 6.0 * S.depth, 0.35, 1.0), S.ao * S.three_d);
    // Shade contrast: S-curve on the shading term only.
    let sc = S.shade_contrast * mix(1.0, S.three_d, 0.5);
    var shade = clamp(mix(0.5, (S.ambient + diff) * ao, sc), 0.0, 1.6);
    let s1 = min(shade, 1.0);
    shade = mix(shade, s1 * s1 * (3.0 - 2.0 * s1) + max(shade - 1.0, 0.0), clamp(sc - 1.0, 0.0, 1.0));
    return Lit(shade, spec, env * (1.0 - n.z) * 2.0);
}

@fragment
fn fs_ghost(in: VsOut) -> @location(0) vec4<f32> {
    let g = textureSampleLevel(tex, samp, in.uv, 0.0);       // premultiplied
    if g.a < 0.002 { return vec4<f32>(0.0); }
    let tint = vec3<f32>(S.tint_r, S.tint_g, S.tint_b);
    var col = g.rgb * tint;
    if S.shade_on > 0.5 {
        let L = light_it(in.uv);
        col = col * L.shade + (vec3<f32>(L.spec * S.spec_scale) + L.env * 0.3 * tint) * g.a;
    }
    return vec4<f32>(col, g.a) * S.opacity;
}

@fragment
fn fs_crisp(in: VsOut) -> @location(0) vec4<f32> {
    let a = a_at(in.uv);
    if a < 0.01 { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }    // dst untouched
    let L = light_it(in.uv);
    let cover = smoothstep(0.01, 0.25, a);
    let add = vec3<f32>(L.spec * S.spec_scale + L.env * 0.25) * cover;
    return vec4<f32>(add, mix(1.0, L.shade, cover));
}
