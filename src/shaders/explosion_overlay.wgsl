// Explosion overlay: additively blends chunk quads over the scene.
//
// Each quad vertex carries a clip-space position, a scene UV to sample, and
// an alpha weight. The fragment samples the scene texture at that UV and
// returns (scene_color, alpha) — the pipeline's SrcAlpha/One blend does the rest.

struct VsOut {
    @builtin(position) clip:  vec4<f32>,
    @location(0)       uv:    vec2<f32>,
    @location(1)       alpha: f32,
    @location(2)       flash: f32,
}

@vertex
fn vs_main(
    @location(0) pos:   vec2<f32>,
    @location(1) uv:    vec2<f32>,
    @location(2) alpha: f32,
    @location(3) flash: f32,
) -> VsOut {
    return VsOut(vec4<f32>(pos, 0.0, 1.0), uv, alpha, flash);
}

// Beat flash (details only): scale + optional white-hot core.
struct Flash { scale: f32, white_core: f32, _p0: f32, _p1: f32 };
@group(1) @binding(0) var<uniform> u_flash: Flash;

@group(0) @binding(0) var scene_tex:  texture_2d<f32>;
@group(0) @binding(1) var scene_samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv    = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let color = textureSample(scene_tex, scene_samp, uv);
    let f = in.flash * u_flash.scale;
    if f <= 0.0 {
        return vec4<f32>(color.rgb, in.alpha);   // unchanged when not flashing
    }
    // Emissive boost that keeps hue: scale, then renormalise if a channel clips.
    var rgb = color.rgb * (1.0 + 1.6 * f) + vec3<f32>(0.04 * f);
    let m = max(rgb.r, max(rgb.g, rgb.b));
    if m > 1.0 { rgb = rgb / m; }
    // Specular spike / brief white-hot core, capped so it never washes out.
    rgb = mix(rgb, vec3<f32>(1.0), clamp(f * 0.22 * u_flash.white_core, 0.0, 0.3));
    return vec4<f32>(rgb, in.alpha);
}
