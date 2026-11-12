//! Spark ghost ("spaghettification" underlay) + 2.5D detail shading.
//!
//! Layer order, bottom → top:
//!   1. scene (skin, shapes, kaleido, distortion chain, blackhole…)
//!   2. GHOST — the spark layer re-rendered at half res, fed through the
//!      SAME Distortion Plus and Micro Swirl pipelines, then a tidal-stretch
//!      feedback (noodles) and 2.5D shading; composited premultiplied-over.
//!   3. crisp sparks — the existing explosion overlay, unchanged; optionally
//!      re-lit in place (Part B) from the undistorted half-res spark layer.
//!
//! All depth is illusion: heights come from blurred alpha, never geometry.
//! Memory: 5 half-res textures (spark src, DP out, MS out, 2× feedback).

use bytemuck::{Pod, Zeroable};

use crate::explosion_overlay::ExplosionOverlay;
use crate::micro_swirl::MicroSwirl;

// ── Parameters ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum GhostFollows {
    /// Blackhole centre (screen centre when the blackhole is off).
    Blackhole,
    /// Screen centre + Micro Swirl cell centres.
    Vortices,
    /// Everything active.
    #[default]
    All,
}

impl GhostFollows {
    pub const ALL: [GhostFollows; 3] = [GhostFollows::Blackhole, GhostFollows::Vortices, GhostFollows::All];
    pub fn name(self) -> &'static str {
        match self {
            GhostFollows::Blackhole => "Blackhole",
            GhostFollows::Vortices  => "Vortices",
            GhostFollows::All       => "All distortion",
        }
    }
}

/// 2.5D shading block (Part B). Same controls as the jewel skin's.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ShadeParams {
    pub three_d:        f32,
    pub depth:          f32,
    pub light:          f32,
    pub ambient:        f32,
    pub specular:       f32,
    pub gloss:          f32,
    pub reflection:     f32,
    pub ao:             f32,
    pub shade_contrast: f32,
    /// Bevel width in half-res texels.
    pub bevel:          f32,
    /// 1 = rounded dome; lower = flat top with a bevel.
    pub plateau:        f32,
}

impl Default for ShadeParams {
    fn default() -> Self {
        Self {
            three_d: 1.0, depth: 1.0, light: 1.0, ambient: 0.45, specular: 1.0,
            gloss: 0.6, reflection: 0.6, ao: 1.0, shade_contrast: 1.0,
            bevel: 1.5, plateau: 1.0,
        }
    }
}

impl ShadeParams {
    /// "Match skin": take the lighting/contrast values from the jewel skin.
    pub fn from_jewel(j: &crate::jewel::JewelSkinParams, own: &ShadeParams) -> Self {
        Self {
            three_d: j.three_d, depth: j.depth, light: j.light, ambient: j.ambient,
            specular: j.specular, gloss: j.gloss, reflection: j.reflection,
            ao: j.ao, shade_contrast: j.shade_contrast,
            bevel: own.bevel, plateau: own.plateau,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GhostParams {
    pub enabled:        bool,
    pub opacity:        f32,
    pub tint:           [f32; 3],
    /// Tidal stretch strength.
    pub stretch:        f32,
    /// Feedback decay per frame (trail length), 0.80–0.97.
    pub decay:          f32,
    /// Blur along the stretch axis.
    pub blur:           f32,
    pub follows:        GhostFollows,
    pub snap_on_onset:  bool,
    pub audio_amount:   f32,
    /// Part B: shade the ghost (after distortion, from its own alpha).
    pub ghost_shade:    bool,
    /// Part B: re-light the crisp sparks. Off = crisp sparks pixel-identical to before.
    pub crisp_shade:    bool,
    /// Link the detail shading block to the jewel skin's values.
    pub match_skin:     bool,
    pub shade:          ShadeParams,
}

impl Default for GhostParams {
    fn default() -> Self {
        Self {
            enabled: true,
            opacity: 0.65,
            tint: [0.70, 0.62, 1.0],
            stretch: 0.6,
            decay: 0.90,
            blur: 0.6,
            follows: GhostFollows::All,
            snap_on_onset: true,
            audio_amount: 1.0,
            ghost_shade: true,
            crisp_shade: true,
            match_skin: false,
            shade: ShadeParams::default(),
        }
    }
}

impl GhostParams {
    /// Random within tasteful ranges; on/off and shading toggles are left alone.
    pub fn randomize(&mut self, rng: &mut impl rand::Rng) {
        self.opacity = rng.gen_range(0.4..0.8);
        self.stretch = rng.gen_range(0.3..1.2);
        self.decay   = rng.gen_range(0.85..0.95);
        self.blur    = rng.gen_range(0.3..1.2);
        self.follows = GhostFollows::ALL[rng.gen_range(0..GhostFollows::ALL.len())];
        // Pastel tint from a random hue.
        let h = rng.gen_range(0.0..1.0f32);
        let c = |o: f32| 0.65 + 0.35 * (std::f32::consts::TAU * (h + o)).cos().max(-1.0);
        self.tint = [c(0.0), c(0.33), c(0.67)];
    }
}

// ── GPU uniforms (flat f32, whole vec4s — CLAUDE.md) ─────────────────────────

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FbUniforms {
    aspect: f32, decay: f32, snap: f32, blur: f32,
    c0x: f32, c0y: f32, c0w: f32, stretch: f32,
    c1x: f32, c1y: f32, c1w: f32, vort_w: f32,
    ms_density: f32, rot: f32, texel_x: f32, texel_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShUniforms {
    opacity: f32, tint_r: f32, tint_g: f32, tint_b: f32,
    light_angle: f32, three_d: f32, depth: f32, light: f32,
    ambient: f32, specular: f32, gloss: f32, reflection: f32,
    ao: f32, shade_contrast: f32, bevel_px: f32, plateau: f32,
    texel_x: f32, texel_y: f32, shade_on: f32, spec_scale: f32,
}

impl ShUniforms {
    fn new(s: &ShadeParams, light_angle: f32, texel: [f32; 2]) -> Self {
        Self {
            opacity: 1.0, tint_r: 1.0, tint_g: 1.0, tint_b: 1.0,
            light_angle, three_d: s.three_d.clamp(0.0, 2.0), depth: s.depth, light: s.light,
            ambient: s.ambient, specular: s.specular, gloss: s.gloss, reflection: s.reflection,
            ao: s.ao, shade_contrast: s.shade_contrast, bevel_px: s.bevel.max(0.5),
            plateau: s.plateau.clamp(0.05, 1.0),
            texel_x: texel[0], texel_y: texel[1], shade_on: 1.0, spec_scale: 1.0,
        }
    }
}

/// Distortion Plus pipeline pieces borrowed from GpuState (reused, not copied).
pub struct DpRef<'a> {
    pub pipeline: &'a wgpu::RenderPipeline,
    pub bgl:      &'a wgpu::BindGroupLayout,
    pub uniforms: &'a wgpu::Buffer,
}

/// Everything one ghost update needs from the frame.
pub struct GhostFrame<'a> {
    /// Texture the crisp sparks sample (so the ghost carries the same pixels).
    pub scene_view: &'a wgpu::TextureView,
    pub n_verts:    u32,
    pub dp:         Option<DpRef<'a>>,
    pub ms:         Option<&'a MicroSwirl>,
    pub ms_density: f32,
    pub blackhole:  Option<[f32; 2]>,
    pub bass:       f32,
    pub beat:       f32,
    pub dt:         f32,
}

struct Tex { _t: wgpu::Texture, v: wgpu::TextureView }

fn make_tex(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, label: &str) -> Tex {
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let v = t.create_view(&wgpu::TextureViewDescriptor::default());
    Tex { _t: t, v }
}

const FB_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Distortion Plus renders into Rgba8Unorm (its pipeline's target).
const DP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct SparkGhost {
    format: wgpu::TextureFormat,
    w: u32,
    h: u32,
    src: Tex,
    dp_out: Tex,
    ms_out: Tex,
    fb: [Tex; 2],
    cur: usize,
    sampler: wgpu::Sampler,
    fb_bgl: wgpu::BindGroupLayout,
    fb_pipeline: wgpu::RenderPipeline,
    fb_buf: wgpu::Buffer,
    sh_bgl: wgpu::BindGroupLayout,
    ghost_pipeline: wgpu::RenderPipeline,
    crisp_pipeline: wgpu::RenderPipeline,
    ghost_buf: wgpu::Buffer,
    crisp_buf: wgpu::Buffer,
    needs_clear: bool,
    /// Frames since sparks were last present; the ghost keeps running while
    /// its trails are still visible.
    idle_frames: u32,
    beat_env: f32,
    prev_beat: f32,
    onset_cd: f32,
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding, visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn uni_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding, visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None,
        },
        count: None,
    }
}
fn samp_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding, visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// Visible-trail horizon: after this many spark-free frames the ghost idles.
const IDLE_LIMIT: u32 = 240;

impl SparkGhost {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Ghost sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let fb_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Ghost feedback BGL"),
            entries: &[uni_entry(0), tex_entry(1), tex_entry(2), samp_entry(3)],
        });
        let sh_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Ghost shade BGL"),
            entries: &[uni_entry(0), tex_entry(1), samp_entry(2)],
        });
        let fb_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Ghost feedback shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/ghost_feedback.wgsl").into()),
        });
        let sh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Ghost shade shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/ghost_shade.wgsl").into()),
        });
        let pipe = |label: &str, bgl: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule,
                    entry: &str, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None, bind_group_layouts: &[bgl], push_constant_ranges: &[],
                })),
                vertex: wgpu::VertexState {
                    module, entry_point: "vs_main", buffers: &[], compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module, entry_point: entry,
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        let fb_pipeline = pipe("Ghost feedback pipeline", &fb_bgl, &fb_shader, "fs_main", FB_FORMAT,
                               Some(wgpu::BlendState::REPLACE));
        // Premultiplied over.
        let ghost_pipeline = pipe("Ghost composite pipeline", &sh_bgl, &sh_shader, "fs_ghost", format,
                                  Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        // rgb' = src.rgb + dst.rgb·src.a  (add highlights, multiply shade); alpha kept.
        let crisp_pipeline = pipe("Crisp spark shade pipeline", &sh_bgl, &sh_shader, "fs_crisp", format,
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::SrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }));
        let ubuf = |label: &str, size: usize| device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label), size: size as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (w, h) = (1, 1);
        Self {
            format, w, h,
            src: make_tex(device, w, h, format, "Ghost spark src"),
            dp_out: make_tex(device, w, h, DP_FORMAT, "Ghost DP out"),
            ms_out: make_tex(device, w, h, format, "Ghost MS out"),
            fb: [make_tex(device, w, h, FB_FORMAT, "Ghost fb A"), make_tex(device, w, h, FB_FORMAT, "Ghost fb B")],
            cur: 0,
            sampler, fb_bgl, fb_pipeline,
            fb_buf: ubuf("Ghost fb uniforms", std::mem::size_of::<FbUniforms>()),
            sh_bgl, ghost_pipeline, crisp_pipeline,
            ghost_buf: ubuf("Ghost shade uniforms", std::mem::size_of::<ShUniforms>()),
            crisp_buf: ubuf("Crisp shade uniforms", std::mem::size_of::<ShUniforms>()),
            needs_clear: true,
            idle_frames: IDLE_LIMIT,
            beat_env: 0.0, prev_beat: 0.0, onset_cd: 0.0,
        }
    }

    /// Resize to half of the output target. Resizing clears the trails.
    pub fn ensure_size(&mut self, device: &wgpu::Device, out_w: u32, out_h: u32) {
        let (w, h) = ((out_w / 2).max(1), (out_h / 2).max(1));
        if (w, h) == (self.w, self.h) { return; }
        self.w = w; self.h = h;
        self.src = make_tex(device, w, h, self.format, "Ghost spark src");
        self.dp_out = make_tex(device, w, h, DP_FORMAT, "Ghost DP out");
        self.ms_out = make_tex(device, w, h, self.format, "Ghost MS out");
        self.fb = [make_tex(device, w, h, FB_FORMAT, "Ghost fb A"), make_tex(device, w, h, FB_FORMAT, "Ghost fb B")];
        self.needs_clear = true;
        log::info!("[ghost] half-res targets {w}×{h}");
    }

    /// Drop all trails (export start, toggles).
    pub fn reset(&mut self) {
        self.needs_clear = true;
        self.idle_frames = IDLE_LIMIT;
        self.beat_env = 0.0; self.prev_beat = 0.0; self.onset_cd = 0.0;
    }

    /// Whether anything needs drawing this frame (sparks present, or trails
    /// still fading out).
    pub fn wants_frame(&self, n_verts: u32, p: &GhostParams) -> bool {
        p.enabled && (n_verts > 0 || self.idle_frames < IDLE_LIMIT)
    }

    fn texel(&self) -> [f32; 2] { [1.0 / self.w as f32, 1.0 / self.h as f32] }

    /// Spark layer → half-res src → Distortion Plus → Micro Swirl → tidal
    /// feedback. Deterministic in `f.dt` (export passes 1/fps).
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        overlay: &ExplosionOverlay,
        f: &GhostFrame,
        p: &GhostParams,
    ) {
        self.idle_frames = if f.n_verts > 0 { 0 } else { (self.idle_frames + 1).min(IDLE_LIMIT) };

        // 1. Spark layer (same pipeline, verts and scene as the crisp sparks).
        {
            let scene_bg = overlay.make_scene_bind_group(device, f.scene_view);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ghost spark layer pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.src.v, resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None, occlusion_query_set: None, timestamp_writes: None,
            });
            if f.n_verts > 0 { overlay.render_ghost(&mut pass, &scene_bg, f.n_verts); }
        }
        let mut chain: &wgpu::TextureView = &self.src.v;

        // 2. Distortion Plus — the existing pipeline + its live uniforms.
        if let Some(dp) = &f.dp {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Ghost DP BG"),
                layout: dp.bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: dp.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(chain) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ghost DistortionPlus pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.dp_out.v, resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None, occlusion_query_set: None, timestamp_writes: None,
            });
            pass.set_pipeline(dp.pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            chain = &self.dp_out.v;
        }

        // 3. Micro Swirl — the existing pipeline + its live uniforms.
        if let Some(ms) = f.ms {
            let bg = ms.make_bind_group(device, chain);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ghost MicroSwirl pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.ms_out.v, resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None, occlusion_query_set: None, timestamp_writes: None,
            });
            pass.set_pipeline(&ms.pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            chain = &self.ms_out.v;
        }

        // 4. Audio: bass → stretch, beat → decay pulse, big onset → snap.
        let amt = p.audio_amount.max(0.0);
        let dt = f.dt.max(0.0);
        self.beat_env = (self.beat_env * (-3.0 * dt).exp()).max(f.beat.clamp(0.0, 1.0) * amt);
        self.onset_cd = (self.onset_cd - dt).max(0.0);
        let onset = f.beat > 0.9 && self.prev_beat < 0.5 && f.bass > 0.6 && amt > 0.0;
        self.prev_beat = f.beat;
        let mut snap = self.needs_clear;
        if onset && p.snap_on_onset && self.onset_cd <= 0.0 {
            snap = true;
            self.onset_cd = 2.0;
        }
        self.needs_clear = false;

        // `decay` is specified per 60 Hz frame; convert so trail length is
        // the same in seconds at any frame rate (and per export frame).
        let decay = p.decay.clamp(0.0, 0.985);
        let decay = decay + (0.985 - decay) * 0.6 * self.beat_env;
        let decay = decay.powf(dt * 60.0);
        let stretch = p.stretch.max(0.0) * (1.0 + 1.5 * f.bass.clamp(0.0, 2.0) * amt);
        let use_bh = matches!(p.follows, GhostFollows::Blackhole | GhostFollows::All);
        let use_vort = matches!(p.follows, GhostFollows::Vortices | GhostFollows::All);
        let (c0, c0w) = match (use_bh, f.blackhole) {
            (true, Some(c)) => (c, 1.0),
            _ => ([0.5, 0.5], 0.0),
        };
        // Screen centre = the kaleidoscope's own vortex; used when nothing
        // else is pulling (blackhole off) or when following vortices.
        let c1w = if use_vort || c0w == 0.0 { 0.8 } else { 0.0 };
        let vort_w = if use_vort && f.ms.is_some() { 0.45 } else { 0.0 };
        let t = self.texel();
        let u = FbUniforms {
            aspect: self.w as f32 / self.h as f32,
            decay, snap: if snap { 1.0 } else { 0.0 }, blur: p.blur.max(0.0),
            c0x: c0[0], c0y: c0[1], c0w, stretch,
            c1x: 0.5, c1y: 0.5, c1w, vort_w,
            ms_density: f.ms_density, rot: 0.6, texel_x: t[0], texel_y: t[1],
        };
        queue.write_buffer(&self.fb_buf, 0, bytemuck::bytes_of(&u));

        // 5. Feedback ping-pong: write fb[next] from chain + fb[cur].
        let next = 1 - self.cur;
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Ghost feedback BG"),
            layout: &self.fb_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.fb_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(chain) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.fb[self.cur].v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Ghost feedback pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.fb[next].v, resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None, occlusion_query_set: None, timestamp_writes: None,
        });
        pass.set_pipeline(&self.fb_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.cur = next;
    }

    #[allow(clippy::too_many_arguments)]
    fn shade_pass(
        &self, device: &wgpu::Device, enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline,
        buf: &wgpu::Buffer, src: &wgpu::TextureView, label: &str,
    ) {
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.sh_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target, resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None, occlusion_query_set: None, timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Composite the ghost UNDER the crisp sparks (call before drawing them).
    #[allow(clippy::too_many_arguments)]
    pub fn composite(
        &self, device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView, p: &GhostParams, shade: &ShadeParams, light_angle: f32,
    ) {
        let mut u = ShUniforms::new(shade, light_angle, self.texel());
        u.opacity = p.opacity.clamp(0.0, 1.0);
        u.tint_r = p.tint[0]; u.tint_g = p.tint[1]; u.tint_b = p.tint[2];
        u.shade_on = if p.ghost_shade { 1.0 } else { 0.0 };
        u.spec_scale = 0.5;   // ghost: lower spec than the crisp details
        queue.write_buffer(&self.ghost_buf, 0, bytemuck::bytes_of(&u));
        self.shade_pass(device, enc, target, &self.ghost_pipeline, &self.ghost_buf,
                        &self.fb[self.cur].v, "Ghost composite pass");
    }

    /// Re-light the crisp sparks in place (call after drawing them). Uses the
    /// undistorted half-res spark layer from this frame's `update`.
    pub fn crisp_shade(
        &self, device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView, shade: &ShadeParams, light_angle: f32,
    ) {
        let u = ShUniforms::new(shade, light_angle, self.texel());
        queue.write_buffer(&self.crisp_buf, 0, bytemuck::bytes_of(&u));
        self.shade_pass(device, enc, target, &self.crisp_pipeline, &self.crisp_buf,
                        &self.src.v, "Crisp spark shade pass");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_are_whole_vec4s() {
        assert_eq!(std::mem::size_of::<FbUniforms>(), 4 * 16);
        assert_eq!(std::mem::size_of::<ShUniforms>(), 5 * 16);
    }

    #[test]
    fn params_deserialize_from_empty_object() {
        let p: GhostParams = serde_json::from_str("{}").unwrap();
        assert_eq!(p, GhostParams::default());
    }
}
