//! wgpu renderer of the 3D viewport. Renders into an off-screen colour+depth target that egui shows as an image.
//! Terrain: one 33x33 mesh per 32x32 block (frustum culled), textured with the block's colour map; blocked cells, grids and
//! the brush ring are drawn in the terrain shader. Entities: instanced meshes per model (box fallback from the stuff bounds).
use crate::models::{self, is_blend, key_of, CpuModel, Lru, ModelCache, ModelKind, PickMesh};
use crate::util::*;
use crate::xform;
use cabal_ebm::{AlphaMode, StuffKind};
use bytemuck::{Pod, Zeroable};
use cabal_map::ground::{self, BlockGround, GroundDiag, GroundTextures, NO_TEX};
use cabal_map::mcl::*;
use cabal_map::surface::Surface;
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use eframe::wgpu::{self, util::DeviceExt};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

mod thumb;
pub use thumb::Ghost;
mod anim;

const COLOR_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_proj: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub light: [f32; 4],
    /// x grid, y blocked overlay, z ground mode (0 textured, 1 colour map, 2 flat), w unused
    pub flags: [f32; 4],
    /// brush ring: centre x, centre z, radius (0 = off)
    pub ring: [f32; 4],
    /// highlight rect (world x0,z0,x1,z1; x1 <= x0 = off)
    pub rect_a: [f32; 4],
    pub rect_b: [f32; 4],
    pub tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vert {
    pos: [f32; 3],
    nrm: [f32; 3],
    uv: [f32; 2],
}

/// Terrain vertex: four per cell (corner k = dx*2+dz); layers index the ground texture array.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TVert {
    pos: [f32; 3],
    nrm: [f32; 3],
    uv: [f32; 2],
    uv1: [f32; 2],
    uv2: [f32; 2],
    alpha: f32,
    lay: [u16; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Inst {
    pos: [f32; 4],
    scale: [f32; 4],
    quat: [f32; 4],
    col: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LineVert {
    pub pos: [f32; 3],
    pub col: [f32; 4],
}

const SHADER: &str = r#"
struct Globals {
  view_proj: mat4x4<f32>, eye: vec4<f32>, light: vec4<f32>, flags: vec4<f32>,
  ring: vec4<f32>, rect_a: vec4<f32>, rect_b: vec4<f32>, tint: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var attr_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var samp_n: sampler;
@group(0) @binding(4) var samp_w: sampler;
@group(0) @binding(5) var samp_g: sampler;
@group(0) @binding(6) var<uniform> env: EnvU;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(0) var ground: texture_2d_array<f32>;

fn qrot(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
  let t = 2.0 * cross(q.xyz, v);
  return v + q.w * t + cross(q.xyz, t);
}

struct TOut {
  @builtin(position) pos: vec4<f32>, @location(0) wp: vec3<f32>, @location(1) nrm: vec3<f32>, @location(2) uv: vec2<f32>,
  @location(3) uv1: vec2<f32>, @location(4) uv2: vec2<f32>, @location(5) alpha: f32,
  @location(6) @interpolate(flat) lay: vec2<u32>,
};

// lay = (tile1 layer, tile2 layer) in the ground array, 0xFFFF = cell without usable textures (colour map only)
@vertex fn vs_terrain(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>,
    @location(3) uv1: vec2<f32>, @location(4) uv2: vec2<f32>, @location(5) alpha: f32, @location(6) lay: vec2<u32>) -> TOut {
  var o: TOut;
  o.pos = g.view_proj * vec4<f32>(p, 1.0);
  o.wp = p; o.nrm = n; o.uv = uv; o.uv1 = uv1; o.uv2 = uv2; o.alpha = alpha; o.lay = lay;
  return o;
}

fn grid_line(cell: vec2<f32>, fw: vec2<f32>, period: f32, width_px: f32) -> f32 {
  let c = cell / period;
  let f = fw / period;
  let d = abs(fract(c - 0.5) - 0.5) / max(f, vec2<f32>(1e-6));
  return 1.0 - clamp(min(d.x, d.y) - width_px + 1.0, 0.0, 1.0);
}

@fragment fn fs_terrain(i: TOut) -> @location(0) vec4<f32> {
  // flags.z: 0 textured, 1 colour map only, 2 flat
  let cm = textureSample(tex, samp, i.uv).rgb;
  let valid = i.lay.y != 0xFFFFu;
  let l1 = select(0u, i.lay.x, valid);
  let l2 = select(0u, i.lay.y, valid);
  let t1 = textureSample(ground, samp_g, i.uv1, l1).rgb;
  let t2 = textureSample(ground, samp_g, i.uv2, l2).rgb;
  var base = cm;
  var shade = 0.5 + 0.62 * max(dot(normalize(i.nrm), g.light.xyz), 0.0);
  if (g.flags.z > 1.5) {
    base = vec3<f32>(0.42);
  } else if (g.flags.z < 0.5 && valid) {
    // MODULATE2X: tile * map * 2 (0x80 neutral); add-signed crushed shadowed maps to black
    base = clamp(mix(t1, t2, i.alpha) * cm * 2.0, vec3<f32>(0.0), vec3<f32>(1.0));
    // the colour map already carries the baked slope light and shadows: no second shading
    shade = 1.0;
  }
  var c = base * shade;
  if (env.to_light.w > 0.5) {
    // game mode: no light on terrain, the colour map already carries the baked ambient + diffuse * N.L; fog only
    c = base;
    c = mix(c, env.fog_col.rgb, env_fog(env, i.wp, g.eye.xyz));
  }
  let cell = i.wp.xz / 100.0;
  let fw = fwidth(cell);
  let px = max(fwidth(i.wp.x), fwidth(i.wp.z));
  if (g.flags.y > 0.5) {
    let a = textureSampleLevel(attr_tex, samp_n, i.wp.xz / 25600.0, 0.0);
    c = mix(c, a.rgb, a.a);
  }
  if (g.flags.x > 0.5) {
    let fine = select(0.0, grid_line(cell, fw, 1.0, 1.0) * 0.28, max(fw.x, fw.y) < 0.2);
    let mid = select(0.0, grid_line(cell, fw, 8.0, 1.0) * 0.4, max(fw.x, fw.y) < 0.9);
    let blk = grid_line(cell, fw, 32.0, 1.5) * 0.85;
    c = mix(c, vec3<f32>(1.0, 1.0, 0.9), max(max(fine, mid), blk));
  }
  if (g.ring.z > 0.0) {
    let d = length(i.wp.xz - g.ring.xy);
    let e = abs(d - g.ring.z) / max(px, 1e-4);
    c = mix(c, vec3<f32>(1.0, 1.0, 1.0), 1.0 - clamp(e - 0.5, 0.0, 1.0));
    if (d < g.ring.z) { c = mix(c, g.tint.rgb, 0.22); }
  }
  if (g.rect_a.z > g.rect_a.x) {
    let inside = i.wp.x >= g.rect_a.x && i.wp.x <= g.rect_a.z && i.wp.z >= g.rect_a.y && i.wp.z <= g.rect_a.w;
    let ex = min(abs(i.wp.x - g.rect_a.x), abs(i.wp.x - g.rect_a.z));
    let ez = min(abs(i.wp.z - g.rect_a.y), abs(i.wp.z - g.rect_a.w));
    let inx = i.wp.x >= g.rect_a.x - 2.0 * px && i.wp.x <= g.rect_a.z + 2.0 * px;
    let inz = i.wp.z >= g.rect_a.y - 2.0 * px && i.wp.z <= g.rect_a.w + 2.0 * px;
    if (inside) { c = mix(c, g.tint.rgb, 0.22); }
    if ((inx && inz) && min(ex, ez) < 1.5 * px) { c = vec3<f32>(1.0, 0.9, 0.2); }
  }
  if (g.rect_b.z > g.rect_b.x) {
    let ex = min(abs(i.wp.x - g.rect_b.x), abs(i.wp.x - g.rect_b.z));
    let ez = min(abs(i.wp.z - g.rect_b.y), abs(i.wp.z - g.rect_b.w));
    let inx = i.wp.x >= g.rect_b.x - 2.0 * px && i.wp.x <= g.rect_b.z + 2.0 * px;
    let inz = i.wp.z >= g.rect_b.y - 2.0 * px && i.wp.z <= g.rect_b.w + 2.0 * px;
    if ((inx && inz) && min(ex, ez) < 1.5 * px) { c = vec3<f32>(0.3, 0.9, 1.0); }
  }
  return vec4<f32>(c, 1.0);
}

struct MOut { @builtin(position) pos: vec4<f32>, @location(0) nrm: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) col: vec4<f32>, @location(3) hl: f32, @location(4) wp: vec3<f32> };

@vertex fn vs_model(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>,
    @location(3) ipos: vec4<f32>, @location(4) iscale: vec4<f32>, @location(5) iquat: vec4<f32>, @location(6) icol: vec4<f32>) -> MOut {
  var o: MOut;
  let w = ipos.xyz + qrot(iquat, p * iscale.xyz);
  o.pos = g.view_proj * vec4<f32>(w, 1.0);
  o.nrm = qrot(iquat, n);
  o.uv = uv; o.col = icol; o.hl = iscale.w; o.wp = w;
  return o;
}

// two-sided lambert; hl 1 = selected (yellow), 2 = hover (white)
fn lit(i: MOut, t: vec4<f32>) -> vec3<f32> {
  let nl = abs(dot(normalize(i.nrm), select(g.light.xyz, env.to_light.xyz, env.to_light.w > 0.5)));
  var l = vec3<f32>(0.42 + 0.7 * nl);
  if (env.to_light.w > 0.5) { l = env.ambient.rgb + env.diffuse.rgb * nl; }
  return t.rgb * i.col.rgb * l;
}
fn hilite(c0: vec3<f32>, hl: f32) -> vec3<f32> {
  var c = c0;
  if (hl > 1.5) { c = mix(c, vec3<f32>(1.0, 1.0, 1.0), 0.35); }
  else if (hl > 0.5) { c = mix(c, vec3<f32>(1.0, 0.85, 0.2), 0.45); }
  return c;
}
fn shade_nofog(i: MOut, t: vec4<f32>) -> vec3<f32> { return hilite(lit(i, t), i.hl); }
fn shade(i: MOut, t: vec4<f32>) -> vec3<f32> {
  return hilite(mix(lit(i, t), env.fog_col.rgb, env_fog(env, i.wp, g.eye.xyz)), i.hl);
}

@fragment fn fs_opaque(i: MOut) -> @location(0) vec4<f32> {
  let t = textureSample(tex, samp_w, i.uv);
  return vec4<f32>(shade(i, t), 1.0);
}
// client alpha test: ALPHAREF 200, GREATER
@fragment fn fs_test(i: MOut) -> @location(0) vec4<f32> {
  let t = textureSample(tex, samp_w, i.uv);
  if (t.a * 255.0 <= 200.5) { discard; }
  return vec4<f32>(shade(i, t), 1.0);
}
// SS_ALPHA: alpha test ref 1 stays on
@fragment fn fs_blend(i: MOut) -> @location(0) vec4<f32> {
  let t = textureSample(tex, samp_w, i.uv);
  if (t.a * 255.0 <= 1.5) { discard; }
  // blended / additive: fade out into the fog instead of tinting towards it
  return vec4<f32>(shade_nofog(i, t), t.a * (1.0 - env_fog(env, i.wp, g.eye.xyz)));
}

struct LOut { @builtin(position) pos: vec4<f32>, @location(0) col: vec4<f32> };
@vertex fn vs_line(@location(0) p: vec3<f32>, @location(1) c: vec4<f32>) -> LOut {
  var o: LOut;
  o.pos = g.view_proj * vec4<f32>(p, 1.0);
  o.col = c;
  return o;
}
@fragment fn fs_line(i: LOut) -> @location(0) vec4<f32> { return i.col; }
"#;

struct BlockGpu {
    vb: wgpu::Buffer,
    tex: wgpu::Texture,
    bind: wgpu::BindGroup,
    h_hash: u64,
    c_hash: u64,
    /// hash of the terrain mesh faces (tile ids); `u64::MAX` = rebuild
    g_hash: u64,
    min_y: f32,
    max_y: f32,
}

struct GpuPart {
    first: u32,
    count: u32,
    /// Index into `GpuModel::binds`, `None` = white.
    bind: Option<usize>,
    mode: AlphaMode,
}

struct GpuModel {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    parts: Vec<GpuPart>,
    binds: Vec<wgpu::BindGroup>,
    has_blend: bool,
    /// Present for animated models: the vertex buffer is rewritten while they play.
    anim: Option<AnimGpu>,
}

pub(crate) struct AnimGpu {
    pub data: Arc<models::AnimData>,
    /// True while the vertex buffer holds the bind pose.
    pub rest: Cell<bool>,
}

enum Slot {
    Loading,
    Ready { gpu: GpuModel, pick: Arc<PickMesh>, kind: ModelKind, bytes: usize },
    Failed { reason: String, unsupported_kind: bool },
}

/// One placed object, in draw order grouped by stuff.
struct InstRec {
    /// Entity index for selection highlight, `u32::MAX` for stepables / NPCs.
    ent: u32,
    pos: [f32; 3],
    scale: [f32; 3],
    quat: [f32; 4],
    centre: [f32; 3],
    radius: f32,
}

struct Group {
    key: String,
    name: String,
    kind: StuffKind,
    lo: [f32; 3],
    hi: [f32; 3],
    recs: std::ops::Range<usize>,
}

#[derive(Clone)]
pub struct RenderSettings {
    pub draw_distance: f32,
    pub gpu_budget_mb: u32,
    pub max_loads: usize,
    pub cull_small: bool,
    pub show_unsupported: bool,
    /// draw effect / glass objects (`.efx .eps .els .egs .efk .mfx .gls`) as static translucent stand-ins
    pub show_effects: bool,
    /// play model animations (CPU skinning); off = bind pose exactly as before
    pub animate: bool,
    pub anim_speed: f32,
    pub anim_paused: bool,
    /// vertices skinned per frame at most; farther models freeze on their last pose
    pub anim_budget: usize,
    /// false = boxes only (no model loading)
    pub models: bool,
    /// wait for the GPU after submit so frame times include it (benchmark only)
    pub bench_wait: bool,
    /// sky / fog / light of the map ("Lighting" mode)
    pub env: crate::env_gpu::EnvView,
}

impl Default for RenderSettings {
    fn default() -> Self {
        RenderSettings { draw_distance: 14000.0, gpu_budget_mb: 768, max_loads: 4, cull_small: true, show_unsupported: false, show_effects: true, animate: true, anim_speed: 1.0, anim_paused: false, anim_budget: 120_000, models: true, bench_wait: false, env: Default::default() }
    }
}

#[derive(Default, Clone)]
pub struct Stats {
    pub instances: usize,
    pub visible: usize,
    pub drawn_mesh: usize,
    pub drawn_box: usize,
    pub hidden_unsupported: usize,
    pub draw_calls: usize,
    pub ready: usize,
    pub loading: usize,
    pub failed: usize,
    pub unsupported: usize,
    pub gpu_bytes: usize,
    pub evicted_total: usize,
    /// models in view stay boxes because the GPU budget is used up
    pub budget_full: bool,
    pub prepare_ms: f32,
    pub frame_ms: f32,
    /// last build of the ground texture array (CPU decode + mips)
    pub ground_ms: f32,
    /// animated models posed this frame, their vertices, CPU time in ms
    pub anim_models: usize,
    pub anim_verts: usize,
    pub anim_ms: f32,
}

pub struct ModelRow {
    pub name: String,
    pub state: String,
    pub bytes: usize,
    pub instances: usize,
    pub failed: bool,
}

pub struct Frame<'a> {
    pub size_px: (u32, u32),
    pub globals: Globals,
    pub lines: &'a [LineVert],
    /// lines drawn without depth test (selection)
    pub top_lines: &'a [LineVert],
    pub frustum: [[f32; 4]; 6],
    pub eye: [f32; 3],
    pub fwd: [f32; 3],
    pub selected: Option<usize>,
    pub hover: Option<usize>,
}

enum DrawModel {
    Real(String),
    Box(String),
}

struct DrawItem {
    model: DrawModel,
    start: u32,
    count: u32,
}

pub struct Renderer3D {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub tex_id: Option<egui::TextureId>,
    target: Option<(wgpu::Texture, wgpu::TextureView, wgpu::TextureView, (u32, u32))>,
    globals_buf: wgpu::Buffer,
    bind0: wgpu::BindGroup,
    attr_tex: wgpu::Texture,
    tex_bgl: wgpu::BindGroupLayout,
    terrain_pipe: wgpu::RenderPipeline,
    pipe_opaque: wgpu::RenderPipeline,
    pipe_test: wgpu::RenderPipeline,
    pipe_blend: wgpu::RenderPipeline,
    pipe_add: wgpu::RenderPipeline,
    pipe_blend_color: wgpu::RenderPipeline,
    line_pipe: wgpu::RenderPipeline,
    top_line_pipe: wgpu::RenderPipeline,
    blocks: Vec<BlockGpu>,
    /// per-block cell tables of the ground look
    ground_blocks: Vec<BlockGround>,
    ground_tex_hash: u64,
    ground_layer_of: Vec<u16>,
    ground_bind: wgpu::BindGroup,
    ground_bgl: wgpu::BindGroupLayout,
    pub ground_diag: GroundDiag,
    index_buf: wgpu::Buffer,
    index_count: u32,
    white: wgpu::BindGroup,
    // models
    cache: ModelCache,
    slots: HashMap<String, Slot>,
    lru: Lru,
    boxes: HashMap<String, GpuModel>,
    groups: Vec<Group>,
    recs: Vec<InstRec>,
    inst_buf: Option<wgpu::Buffer>,
    inst_cap: usize,
    draws: Vec<DrawItem>,
    blend_draws: Vec<(DrawModel, u32)>,
    /// Leading `blend_draws` that lie below the water plane (drawn before the water).
    blend_under: usize,
    pub settings: RenderSettings,
    frame_no: u64,
    last_ver: u64,
    attr_hash: u64,
    /// Autofill preview per cell (cx*256+cz): 0 none, 1 would block, 2 would unblock; tinted into the attribute overlay.
    pub preview: Vec<u8>,
    preview_hash: u64,
    ent_hash: u64,
    heights_dirty: bool,
    pub stats: Stats,
    pub adapter_info: String,
    /// True while models are still loading (the app keeps repainting).
    pub busy: bool,
    pub water: crate::water_gpu::WaterGpu,
    ghost: Option<thumb::GhostGpu>,
    thumb_target: Option<thumb::ThumbTarget>,
    pub env: crate::env_gpu::EnvGpu,
    /// Animation clock in seconds (advances in `render` unless paused).
    pub anim_clock: f32,
    last_render: Option<Instant>,
}

fn make_texture(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, rgba: &[u8]) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOR_FMT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    write_texture(queue, &tex, 0, w, h, rgba);
    tex
}

fn write_texture(queue: &wgpu::Queue, tex: &wgpu::Texture, mip: u32, w: u32, h: u32, rgba: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: mip, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        rgba,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

/// Stuff bounds can be sentinels (1e10 .. -1e10) for characters; fall back to a small box.
fn sane_bounds(lo: [f32; 3], hi: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let ok = (0..3).all(|k| lo[k].is_finite() && hi[k].is_finite() && lo[k] <= hi[k] && lo[k].abs() < 1.0e6 && hi[k].abs() < 1.0e6);
    if ok { (lo, hi) } else { ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]) }
}

fn norm_plane(p: [f32; 4]) -> [f32; 4] {
    let l = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-9);
    [p[0] / l, p[1] / l, p[2] / l, p[3] / l]
}

impl Renderer3D {
    pub fn new(rs: &RenderState, data_dir: Option<PathBuf>) -> Renderer3D {
        let device = rs.device.clone();
        let queue = rs.queue.clone();
        let water_device = device.clone();
        let info = rs.adapter.get_info();
        let adapter_info = format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("map3d"), source: wgpu::ShaderSource::Wgsl(format!("{}{}", crate::env_gpu::WGSL, SHADER).into()) });
        let uni = |b: u32| wgpu::BindGroupLayoutEntry {
            binding: b,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let tex_entry = |b: u32| wgpu::BindGroupLayoutEntry {
            binding: b,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let samp_entry = |b: u32| wgpu::BindGroupLayoutEntry { binding: b, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
        let bgl0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[uni(0), tex_entry(1), samp_entry(2), samp_entry(3), samp_entry(4), samp_entry(5), uni(6)] });
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[tex_entry(0)] });
        let ground_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl0), Some(&tex_bgl), Some(&ground_bgl)], immediate_size: 0 });

        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("globals"), size: std::mem::size_of::<Globals>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..Default::default() });
        let sampler_n = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Nearest, min_filter: wgpu::FilterMode::Nearest, ..Default::default() });
        // model textures wrap, trilinear + anisotropic
        let sampler_w = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        // ground tiles: wrap, trilinear, 16x anisotropic
        let sampler_g = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        // 256x256 attribute overlay, filled by sync
        let attr_tex = make_texture(&device, &queue, 256, 256, &vec![0u8; 256 * 256 * 4]);
        let attr_view = attr_tex.create_view(&Default::default());
        let env = crate::env_gpu::EnvGpu::new(&device, &queue, COLOR_FMT, DEPTH_FMT);
        let bind0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl0,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&attr_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler_n) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler_w) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&sampler_g) },
                wgpu::BindGroupEntry { binding: 6, resource: env.buf.as_entire_binding() },
            ],
        });
        let ground_bind = Self::ground_bind_group(&device, &queue, &ground_bgl, &GroundTextures { size: 4, layer_of: Vec::new(), layers: vec![vec![vec![128u8; 64], vec![128u8; 16], vec![128u8; 4]]] });
        let white_tex = make_texture(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let white = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &tex_bgl, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&white_tex.create_view(&Default::default())) }] });

        let vattrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let vlayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vert>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vattrs };
        let iattrs = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4];
        let ilayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Inst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &iattrs };
        let lattrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        let llayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<LineVert>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &lattrs };
        let depth = |write: bool, cmp: wgpu::CompareFunction| wgpu::DepthStencilState { format: DEPTH_FMT, depth_write_enabled: Some(write), depth_compare: Some(cmp), stencil: Default::default(), bias: Default::default() };
        let comp = |src, dst| wgpu::BlendComponent { src_factor: src, dst_factor: dst, operation: wgpu::BlendOperation::Add };
        use wgpu::BlendFactor as BF;
        let pipe = |vs: &str, fs: &str, bufs: &[Option<wgpu::VertexBufferLayout>], topo: wgpu::PrimitiveTopology, ds: wgpu::DepthStencilState, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some(vs), compilation_options: Default::default(), buffers: bufs },
                primitive: wgpu::PrimitiveState { topology: topo, cull_mode: None, ..Default::default() },
                depth_stencil: Some(ds),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(fs), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: COLOR_FMT, blend, write_mask: wgpu::ColorWrites::ALL })] }),
                multiview_mask: None,
                cache: None,
            })
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let tattrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x2, 4 => Float32x2, 5 => Float32, 6 => Uint16x2];
        let tlayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<TVert>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &tattrs };
        let terrain_pipe = pipe("vs_terrain", "fs_terrain", &[Some(tlayout)], tri, depth(true, wgpu::CompareFunction::Less), None);
        let mpipe = |fs: &str, write: bool, blend: Option<wgpu::BlendState>| pipe("vs_model", fs, &[Some(vlayout.clone()), Some(ilayout.clone())], tri, depth(write, wgpu::CompareFunction::Less), blend);
        let pipe_opaque = mpipe("fs_opaque", true, None);
        let pipe_test = mpipe("fs_test", true, None);
        let alpha = comp(BF::One, BF::OneMinusSrcAlpha);
        // SS_ALPHA: SRCALPHA / INVSRCALPHA, z-write on
        let pipe_blend = mpipe("fs_blend", true, Some(wgpu::BlendState { color: comp(BF::SrcAlpha, BF::OneMinusSrcAlpha), alpha }));
        // SS_RADIATING: SRCALPHA / ONE, z-write off
        let pipe_add = mpipe("fs_blend", false, Some(wgpu::BlendState { color: comp(BF::SrcAlpha, BF::One), alpha }));
        // SS_ALPHA2: SRCCOLOR / INVSRCALPHA, z-write off
        let pipe_blend_color = mpipe("fs_blend", false, Some(wgpu::BlendState { color: comp(BF::Src, BF::OneMinusSrcAlpha), alpha }));
        let line_pipe = pipe("vs_line", "fs_line", &[Some(llayout.clone())], wgpu::PrimitiveTopology::LineList, depth(false, wgpu::CompareFunction::LessEqual), Some(wgpu::BlendState::ALPHA_BLENDING));
        let top_line_pipe = pipe("vs_line", "fs_line", &[Some(llayout)], wgpu::PrimitiveTopology::LineList, depth(false, wgpu::CompareFunction::Always), Some(wgpu::BlendState::ALPHA_BLENDING));

        // shared index buffer: 4 vertices per cell (corner k = dx*2+dz, cell = lx*32+lz), diagonal 0-3
        let mut idx: Vec<u16> = Vec::with_capacity(32 * 32 * 6);
        for c in 0..32 * 32u16 {
            let a = c * 4;
            idx.extend_from_slice(&[a, a + 2, a + 3, a, a + 3, a + 1]);
        }
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("block idx"), contents: bytemuck::cast_slice(&idx), usage: wgpu::BufferUsages::INDEX });
        let settings = RenderSettings::default();
        let mut cache = ModelCache::new(data_dir);
        cache.max_in_flight = settings.max_loads;
        Renderer3D {
            device,
            queue,
            tex_id: None,
            target: None,
            globals_buf,
            bind0,
            attr_tex,
            tex_bgl,
            terrain_pipe,
            pipe_opaque,
            pipe_test,
            pipe_blend,
            pipe_add,
            pipe_blend_color,
            line_pipe,
            top_line_pipe,
            blocks: Vec::new(),
            ground_blocks: Vec::new(),
            ground_tex_hash: 0,
            ground_layer_of: Vec::new(),
            ground_bind,
            ground_bgl,
            ground_diag: GroundDiag::default(),
            index_buf,
            index_count: idx.len() as u32,
            white,
            cache,
            slots: HashMap::new(),
            lru: Lru::new(settings.gpu_budget_mb as usize * 1024 * 1024),
            boxes: HashMap::new(),
            groups: Vec::new(),
            recs: Vec::new(),
            inst_buf: None,
            inst_cap: 0,
            draws: Vec::new(),
            blend_draws: Vec::new(),
            blend_under: 0,
            settings,
            frame_no: 0,
            last_ver: u64::MAX,
            attr_hash: 0,
            preview: Vec::new(),
            preview_hash: 0,
            ent_hash: u64::MAX,
            water: crate::water_gpu::WaterGpu::new(&water_device, COLOR_FMT, DEPTH_FMT, &env.buf),
            env,
            heights_dirty: false,
            stats: Stats::default(),
            adapter_info,
            busy: false,
            ghost: None,
            thumb_target: None,
            anim_clock: 0.0,
            last_render: None,
        }
    }

    /// Feeds the map's environment (light, fog, sky of `stem`) to the game-look pass; `settings.env` selects the mode.
    pub fn update_env(&mut self, m: &Mcl, ver: u64, stem: &str) {
        let dd = self.cache.data_dir().map(|p| p.to_path_buf());
        self.env.update(&self.settings.env, m, ver, dd.as_deref(), stem);
    }

    /// Tile2 texture id of a cell in the GPU ground table (`None` = colour-map fallback / not built).
    pub fn ground_tile(&self, cx: i32, cz: i32) -> Option<u16> {
        let (cx, cz) = (usize::try_from(cx).ok()?, usize::try_from(cz).ok()?);
        let t = self.ground_blocks.get(cx / 32 * 8 + cz / 32)?.cells.get(cx % 32 * 32 + cz % 32)?.t2;
        (t != NO_TEX).then_some(t)
    }

    pub fn data_dir(&self) -> Option<&std::path::Path> {
        self.cache.data_dir()
    }

    /// New model source: drops every loaded model (loads still in flight are discarded with the old cache).
    pub fn set_data_dir(&mut self, dd: Option<PathBuf>) {
        self.cache = ModelCache::new(dd);
        self.cache.max_in_flight = self.settings.max_loads;
        self.slots.clear();
        self.lru.clear();
        self.ent_hash = u64::MAX;
        self.last_ver = u64::MAX;
    }

    pub fn reset_map(&mut self) {
        self.blocks.clear();
        self.ground_blocks.clear();
        self.ground_layer_of.clear();
        self.ground_tex_hash = 0;
        self.slots.clear();
        self.lru.clear();
        self.boxes.clear();
        self.groups.clear();
        self.recs.clear();
        self.ent_hash = u64::MAX;
        self.attr_hash = 0;
        self.last_ver = u64::MAX;
    }

    /// Triangles of a loaded model for picking (`None` while loading / failed / unsupported).
    pub fn pick_mesh(&self, name: &str) -> Option<Arc<PickMesh>> {
        match self.slots.get(&key_of(name)) {
            Some(Slot::Ready { pick, .. }) => Some(pick.clone()),
            _ => None,
        }
    }

    /// True when the object is not drawn at all (non-geometry kind with the toggle off).
    pub fn is_hidden(&self, name: &str) -> bool {
        match StuffKind::from_path(name) {
            StuffKind::Mesh | StuffKind::Billboard | StuffKind::Unknown => false,
            k if cabal_ebm::fx::is_effect_kind(k) => !self.settings.show_effects,
            _ => !self.settings.show_unsupported,
        }
    }

    pub fn stats_text(&self) -> String {
        let s = &self.stats;
        let full = if s.budget_full { "GPU budget full, some models stay boxes: raise \"GPU MB\" (left panel, 3D models) | " } else { "" };
        format!(
            "{full}{} inst, {} visible ({} mesh, {} box), {} draws | models {} ready {} loading {} failed {} non-geometry | GPU {:.0} MB | prep {:.1} ms | {} (textures built in {:.0} ms)",
            s.instances, s.visible, s.drawn_mesh, s.drawn_box, s.draw_calls, s.ready, s.loading, s.failed, s.unsupported, s.gpu_bytes as f64 / 1048576.0, s.prepare_ms, self.ground_diag.text(), s.ground_ms
        )
    }

    /// One row per distinct model of the open map (Models panel).
    pub fn model_report(&self) -> Vec<ModelRow> {
        let mut rows: HashMap<&str, ModelRow> = HashMap::new();
        for g in &self.groups {
            let n = g.recs.len();
            let (state, bytes, failed) = match self.slots.get(&g.key) {
                Some(Slot::Ready { bytes, kind, .. }) => (format!("ok ({})", match kind { ModelKind::Mesh => "mesh", ModelKind::Effect => "effect", _ => "billboard" }), *bytes, false),
                Some(Slot::Failed { reason, unsupported_kind }) => (reason.clone(), 0, !*unsupported_kind),
                Some(Slot::Loading) => ("loading".into(), 0, false),
                None if self.is_hidden(&g.name) => (format!("not geometry: {}", models::kind_label(g.kind)), 0, false),
                None => ("not requested (off screen / too far)".into(), 0, false),
            };
            rows.entry(&g.key).and_modify(|r| r.instances += n).or_insert(ModelRow { name: g.name.clone(), state, bytes, instances: n, failed });
        }
        let mut v: Vec<ModelRow> = rows.into_values().collect();
        v.sort_by(|a, b| b.failed.cmp(&a.failed).then(b.instances.cmp(&a.instances)).then(a.name.cmp(&b.name)));
        v
    }

    /// 4 vertices per cell (see the shared index buffer), heights and normals from the grid, tile data from `g`.
    fn block_verts(sf: &Surface, j: usize, g: &BlockGround, layer_of: &[u16]) -> (Vec<TVert>, f32, f32) {
        let (x0, z0) = ((j / 8) * 32, (j % 8) * 32);
        // the drawn ground is the visual surface; the step layer (raised under stepable objects) is never drawn
        let hg = |x: i64, z: i64| sf.at(x.clamp(0, 256) as usize, z.clamp(0, 256) as usize);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        let mut pn: Vec<([f32; 3], [f32; 3])> = Vec::with_capacity(33 * 33);
        for i in 0..=32usize {
            for k in 0..=32usize {
                let (x, z) = ((x0 + i) as i64, (z0 + k) as i64);
                let h = hg(x, z);
                lo = lo.min(h);
                hi = hi.max(h);
                let (dx, dz) = (hg(x + 1, z) - hg(x - 1, z), hg(x, z + 1) - hg(x, z - 1));
                let n = [-dx, 2.0 * CELL, -dz];
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                pn.push(([x as f32 * CELL, h, z as f32 * CELL], [n[0] / l, n[1] / l, n[2] / l]));
            }
        }
        let mut v = Vec::with_capacity(32 * 32 * 4);
        for i in 0..32usize {
            for k in 0..32usize {
                let cell = &g.cells[i * 32 + k];
                let lay_of = |t: u16| layer_of.get(t as usize).copied().filter(|l| *l != NO_TEX);
                let (l1, l2) = (lay_of(cell.t1), lay_of(cell.t2));
                let lay = match (l1, l2) {
                    (_, None) => [NO_TEX, NO_TEX],
                    (Some(a), Some(b)) => [a as u16, b as u16],
                    (None, Some(b)) => [b as u16, b as u16],
                };
                for c in 0..4usize {
                    let (dx, dz) = (c / 2, c % 2);
                    let (p, n) = pn[(i + dx) * 33 + k + dz];
                    v.push(TVert {
                        pos: p,
                        nrm: n,
                        uv: [(i + dx) as f32 / 32.0, (k + dz) as f32 / 32.0],
                        uv1: cell.uv1[c],
                        uv2: cell.uv2[c],
                        alpha: if l1.is_some() { cell.a[c] as f32 / 255.0 } else { 1.0 },
                        lay,
                    });
                }
            }
        }
        (v, lo, hi)
    }

    fn ground_bind_group(device: &wgpu::Device, queue: &wgpu::Queue, bgl: &wgpu::BindGroupLayout, g: &GroundTextures) -> wgpu::BindGroup {
        let n = g.layers.len().max(1) as u32;
        let mips = g.mips() as u32;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ground"),
            size: wgpu::Extent3d { width: g.size as u32, height: g.size as u32, depth_or_array_layers: n },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FMT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for l in 0..mips as usize {
            let s = (g.size >> l).max(1) as u32;
            let data: Vec<u8> = g.layers.iter().flat_map(|m| m[l].iter().copied()).collect();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: l as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(s * 4), rows_per_image: Some(s) },
                wgpu::Extent3d { width: s, height: s, depth_or_array_layers: g.layers.len() as u32 },
            );
        }
        let view = tex.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: bgl, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }] })
    }

    fn height_hash(m: &Mcl, sf: &Surface, j: usize) -> u64 {
        let (x0, z0) = ((j / 8) * 32, (j % 8) * 32);
        let mut v = Vec::with_capacity(35 * 35);
        for x in x0.saturating_sub(1)..=(x0 + 33).min(256) {
            for z in z0.saturating_sub(1)..=(z0 + 33).min(256) {
                v.push(sf.at(x, z));
                v.push(m.hget(x, z));
            }
        }
        hash_f32s(&v)
    }

    fn upload_geometry(&self, positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32], dynamic: bool) -> (wgpu::Buffer, wgpu::Buffer) {
        let verts: Vec<Vert> = positions.iter().enumerate().map(|(i, p)| Vert { pos: *p, nrm: normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]), uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]) }).collect();
        let vb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&verts), usage: if dynamic { wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST } else { wgpu::BufferUsages::VERTEX } });
        let ib = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(indices), usage: wgpu::BufferUsages::INDEX });
        (vb, ib)
    }

    fn upload_model(&self, m: &CpuModel) -> GpuModel {
        let (vb, ib) = self.upload_geometry(&m.positions, &m.normals, &m.uvs, &m.indices, m.anim.is_some());
        let binds: Vec<wgpu::BindGroup> = m
            .textures
            .iter()
            .map(|t| {
                let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: t.w, height: t.h, depth_or_array_layers: 1 },
                    mip_level_count: t.mips.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: COLOR_FMT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                for (l, data) in t.mips.iter().enumerate() {
                    write_texture(&self.queue, &tex, l as u32, (t.w >> l).max(1), (t.h >> l).max(1), data);
                }
                self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.tex_bgl, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&tex.create_view(&Default::default())) }] })
            })
            .collect();
        let parts: Vec<GpuPart> = m.parts.iter().map(|p| GpuPart { first: p.first_index, count: p.index_count, bind: p.texture, mode: p.mode }).collect();
        GpuModel { vb, ib, has_blend: m.has_blend(), parts, binds, anim: m.anim.clone().map(|data| AnimGpu { data, rest: Cell::new(true) }) }
    }

    fn box_model(&self, lo: [f32; 3], hi: [f32; 3]) -> GpuModel {
        // 24 vertices (per-face normals), 36 indices
        let faces: [([f32; 3], [usize; 4]); 6] = [([0.0, 0.0, -1.0], [0, 1, 3, 2]), ([0.0, 0.0, 1.0], [4, 5, 7, 6]), ([-1.0, 0.0, 0.0], [0, 2, 4, 6]), ([1.0, 0.0, 0.0], [1, 3, 5, 7]), ([0.0, -1.0, 0.0], [0, 1, 4, 5]), ([0.0, 1.0, 0.0], [2, 3, 6, 7])];
        let corner = |k: usize| [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
        let (mut positions, mut normals, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (n, c) in faces {
            let base = positions.len() as u32;
            for (q, uv) in c.iter().zip([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]) {
                positions.push(corner(*q));
                normals.push(n);
                uvs.push(uv);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base + 1, base + 3, base + 2]);
        }
        let (vb, ib) = self.upload_geometry(&positions, &normals, &uvs, &indices, false);
        GpuModel { vb, ib, has_blend: false, anim: None, binds: Vec::new(), parts: vec![GpuPart { first: 0, count: indices.len() as u32, bind: None, mode: AlphaMode::Opaque }] }
    }

    /// Brings GPU data in line with the document (hash compares; only changed blocks / entities are re-uploaded).
    pub fn sync(&mut self, ver: u64, m: &Mcl, sf: &Surface, names: &[String]) {
        if ver == self.last_ver && hash_bytes(&self.preview) == self.preview_hash {
            return;
        }
        self.last_ver = ver;
        // tile textures: rebuilt only when a DDS blob changed
        let mut th: u64 = m.textures.len() as u64;
        for t in &m.textures {
            th = th.rotate_left(13) ^ hash_bytes(t);
        }
        let tex_changed = th != self.ground_tex_hash || self.ground_blocks.is_empty();
        if tex_changed {
            let t0 = Instant::now();
            let g = GroundTextures::build(m);
            self.ground_bind = Self::ground_bind_group(&self.device, &self.queue, &self.ground_bgl, &g);
            self.ground_layer_of = g.layer_of.clone();
            self.ground_tex_hash = th;
            self.stats.ground_ms = t0.elapsed().as_secs_f32() * 1000.0;
        }
        if self.ground_blocks.len() != BLOCKS {
            self.ground_blocks = (0..BLOCKS).map(|j| ground::block_ground(m, j)).collect();
            self.ground_diag = GroundDiag::of(&self.ground_blocks);
        }
        self.water.sync(&self.device, m);
        if self.blocks.is_empty() {
            for j in 0..BLOCKS {
                let (v, lo, hi) = Self::block_verts(sf, j, &self.ground_blocks[j], &self.ground_layer_of);
                let vb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST });
                let tex = make_texture(&self.device, &self.queue, 256, 256, &vec![128u8; 256 * 256 * 4]);
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.tex_bgl, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&tex.create_view(&Default::default())) }] });
                self.blocks.push(BlockGpu { vb, tex, bind, h_hash: Self::height_hash(m, sf, j), c_hash: 0, g_hash: ground::block_key(m, j), min_y: lo, max_y: hi });
            }
            self.heights_dirty = true;
        }
        let mut ground_changed = false;
        for j in 0..BLOCKS {
            let hh = Self::height_hash(m, sf, j);
            let gh = ground::block_key(m, j);
            let regen = gh != self.blocks[j].g_hash;
            if regen {
                self.ground_blocks[j] = ground::block_ground(m, j);
                self.blocks[j].g_hash = gh;
                ground_changed = true;
            }
            if hh != self.blocks[j].h_hash || regen || tex_changed {
                let (v, lo, hi) = Self::block_verts(sf, j, &self.ground_blocks[j], &self.ground_layer_of);
                self.queue.write_buffer(&self.blocks[j].vb, 0, bytemuck::cast_slice(&v));
                self.blocks[j].h_hash = hh;
                self.blocks[j].min_y = lo;
                self.blocks[j].max_y = hi;
                self.heights_dirty = true;
            }
            let ch = hash_bytes(&m.color_maps[j]);
            if ch != self.blocks[j].c_hash {
                self.blocks[j].c_hash = ch;
                if let Ok(img) = cabal_map::dxt::decode_dxt1(&m.color_maps[j]) {
                    let mut rgba = Vec::with_capacity(img.w * img.h * 4);
                    for p in img.rgb.chunks_exact(3) {
                        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                    }
                    write_texture(&self.queue, &self.blocks[j].tex, 0, img.w as u32, img.h as u32, &rgba);
                }
            }
        }
        if ground_changed {
            self.ground_diag = GroundDiag::of(&self.ground_blocks);
        }
        let ah = hash_u32s(&m.attr);
        let ph = hash_bytes(&self.preview);
        if ah != self.attr_hash || ph != self.preview_hash {
            self.attr_hash = ah;
            self.preview_hash = ph;
            let mut px = vec![0u8; 256 * 256 * 4];
            for cz in 0..256 {
                for cx in 0..256 {
                    let a = m.aget(cx, cz);
                    let pv = self.preview.get(cx * 256 + cz).copied().unwrap_or(0);
                    let c: [u8; 4] = if pv == 1 {
                        [255, 230, 0, 190]
                    } else if pv == 2 {
                        [60, 140, 255, 190]
                    } else if a & 1 != 0 {
                        [230, 30, 30, 110]
                    } else if a & 0x04 != 0 {
                        [240, 220, 40, 70]
                    } else if a & 0x02 != 0 {
                        [60, 120, 255, 70]
                    } else if a & 0x18 != 0 {
                        [255, 150, 30, 70]
                    } else {
                        [0, 0, 0, 0]
                    };
                    px[(cz * 256 + cx) * 4..][..4].copy_from_slice(&c);
                }
            }
            write_texture(&self.queue, &self.attr_tex, 0, 256, 256, &px);
        }
        let flat = |v: &[Placed]| v.iter().flat_map(|e| e.pos.into_iter().chain(e.rot).chain(e.scale).chain([e.stuff as f32])).collect::<Vec<f32>>();
        let mut all = flat(&m.entities);
        all.extend(flat(&m.stepables));
        all.extend(m.npcs.iter().flat_map(|n| n.pos.into_iter().chain(n.rot).chain(n.scale).chain([n.stuff as f32])));
        let eh = hash_f32s(&all) ^ ((m.stuffs.len() as u64) << 40) ^ ((m.entities.len() as u64) << 20) ^ ((names.len() as u64) << 8);
        if eh != self.ent_hash || self.heights_dirty {
            self.ent_hash = eh;
            self.heights_dirty = false;
            self.rebuild_instances(m, names);
        }
    }

    fn rebuild_instances(&mut self, m: &Mcl, names: &[String]) {
        let n = m.stuffs.len();
        let mut per: Vec<Vec<InstRec>> = (0..n).map(|_| Vec::new()).collect();
        let mut add = |stuff: i32, ent: u32, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3]| {
            let Some(g) = usize::try_from(stuff).ok().and_then(|i| per.get_mut(i)) else { return };
            let st = &m.stuffs[stuff as usize];
            let (lo, hi) = sane_bounds(st.vmin, st.vmax);
            // the client adds the terrain height under (x, z) to pos.y
            let ground = xform::base_height(m, stuff, pos[0], pos[2]);
            let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
            let centre = xform::place_point(pos, rot, scale, ground, mid);
            let ext = [(hi[0] - lo[0]) * scale[0].abs(), (hi[1] - lo[1]) * scale[1].abs(), (hi[2] - lo[2]) * scale[2].abs()];
            let radius = (ext[0] * ext[0] + ext[1] * ext[1] + ext[2] * ext[2]).sqrt() / 2.0;
            g.push(InstRec { ent, pos: [pos[0], pos[1] + ground, pos[2]], scale, quat: rot, centre, radius });
        };
        for (i, e) in m.entities.iter().enumerate() {
            add(e.stuff, i as u32, e.pos, e.rot, e.scale);
        }
        for e in &m.stepables {
            add(e.stuff, u32::MAX, e.pos, e.rot, e.scale);
        }
        for e in &m.npcs {
            add(e.stuff, u32::MAX, e.pos, e.rot, e.scale);
        }
        self.groups.clear();
        self.recs.clear();
        for (i, v) in per.into_iter().enumerate() {
            if v.is_empty() {
                continue;
            }
            let name = names.get(i).cloned().unwrap_or_default();
            let st = &m.stuffs[i];
            let (lo, hi) = sane_bounds(st.vmin, st.vmax);
            let first = self.recs.len();
            self.recs.extend(v);
            self.groups.push(Group { key: key_of(&name), kind: StuffKind::from_path(&name), name, lo, hi, recs: first..self.recs.len() });
        }
        self.stats.instances = self.recs.len();
    }

    fn ensure_target(&mut self, rs: &RenderState, size: (u32, u32)) {
        if self.target.as_ref().map_or(false, |t| t.3 == size) {
            return;
        }
        let mk = |fmt, usage| self.device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: fmt, usage, view_formats: &[] });
        let color = mk(COLOR_FMT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = mk(DEPTH_FMT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let cv = color.create_view(&Default::default());
        let dv = depth.create_view(&Default::default());
        let mut r = rs.renderer.write();
        match self.tex_id {
            Some(id) => r.update_egui_texture_from_wgpu_texture(&self.device, &cv, wgpu::FilterMode::Linear, id),
            None => self.tex_id = Some(r.register_native_texture(&self.device, &cv, wgpu::FilterMode::Linear)),
        }
        self.target = Some((color, cv, dv, size));
    }

    fn block_visible(&self, j: usize, fr: &[[f32; 4]; 6]) -> bool {
        let b = &self.blocks[j];
        let (x0, z0) = ((j / 8) as f32 * 3200.0, (j % 8) as f32 * 3200.0);
        let (mn, mx) = ([x0, b.min_y, z0], [x0 + 3200.0, b.max_y, z0 + 3200.0]);
        for p in fr {
            // positive vertex test against inward-pointing planes
            let q = [if p[0] >= 0.0 { mx[0] } else { mn[0] }, if p[1] >= 0.0 { mx[1] } else { mn[1] }, if p[2] >= 0.0 { mx[2] } else { mn[2] }];
            if p[0] * q[0] + p[1] * q[1] + p[2] * q[2] + p[3] < 0.0 {
                return false;
            }
        }
        true
    }

    /// Finished background loads -> GPU (a few per frame so a burst cannot stall the UI), then LRU eviction.
    fn integrate_loads(&mut self) {
        self.cache.max_in_flight = self.settings.max_loads;
        self.lru.budget = self.settings.gpu_budget_mb as usize * 1024 * 1024;
        for d in self.cache.poll(6) {
            match d.result {
                Ok(m) => {
                    let gpu = self.upload_model(&m);
                    self.lru.insert(&d.key, m.bytes, self.frame_no);
                    self.slots.insert(d.key, Slot::Ready { gpu, pick: m.pick.clone(), kind: m.kind, bytes: m.bytes });
                }
                Err(e) => {
                    self.slots.insert(d.key, Slot::Failed { reason: e.reason, unsupported_kind: e.unsupported_kind });
                }
            }
        }
        // runs before this frame's culling: what the last frame drew counts as in use, or visible models reload forever
        for k in self.lru.evict(self.frame_no.saturating_sub(1)) {
            self.slots.remove(&k);
            self.stats.evicted_total += 1;
        }
    }

    /// Culls and groups the instances for this frame, requests missing models nearest first.
    fn prepare(&mut self, f: &Frame) {
        let t0 = Instant::now();
        self.frame_no += 1;
        self.integrate_loads();
        let planes: Vec<[f32; 4]> = f.frustum.iter().map(|p| norm_plane(*p)).collect();
        let s = self.settings.clone();
        let (eye, fwd) = (f.eye, f.fwd);
        let mut insts: Vec<Inst> = Vec::with_capacity(self.recs.len().min(65536));
        self.draws.clear();
        self.blend_draws.clear();
        self.blend_under = 0;
        let mut blend_cand: Vec<(f32, usize, u32, f32)> = Vec::new();
        let mut want: Vec<(f32, String, String)> = Vec::new();
        let mut anim_todo: Vec<(f32, String)> = Vec::new();
        let mut st = Stats { instances: self.recs.len(), evicted_total: self.stats.evicted_total, ..Default::default() };
        for (gi, g) in self.groups.iter().enumerate() {
            let slot = if s.models { self.slots.get(&g.key) } else { None };
            let is_fx = cabal_ebm::fx::is_effect_kind(g.kind);
            let non_geometry = !matches!(g.kind, StuffKind::Mesh | StuffKind::Billboard | StuffKind::Unknown) && !is_fx;
            // (real model, box colour, hidden)
            let (real, box_col, hidden): (Option<(&GpuModel, ModelKind)>, [f32; 4], bool) = match slot {
                Some(Slot::Ready { gpu, kind, .. }) => (Some((gpu, *kind)), [1.0; 4], false),
                Some(Slot::Failed { unsupported_kind, .. }) => (None, [0.42, 0.40, 0.40, 1.0], *unsupported_kind && !s.show_unsupported),
                _ => {
                    let c = model_colour(&g.key);
                    let tint = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0];
                    (None, if non_geometry { [0.42, 0.40, 0.40, 1.0] } else { tint }, non_geometry && !s.show_unsupported)
                }
            };
            if matches!(slot, Some(Slot::Ready { .. })) {
                self.lru.touch(&g.key, self.frame_no);
            }
            if hidden || (is_fx && !s.show_effects) {
                st.hidden_unsupported += g.recs.len();
                continue;
            }
            let start = insts.len() as u32;
            let mut near = f32::MAX;
            for r in &self.recs[g.recs.clone()] {
                let mut inside = true;
                for p in &planes {
                    if p[0] * r.centre[0] + p[1] * r.centre[1] + p[2] * r.centre[2] + p[3] < -r.radius {
                        inside = false;
                        break;
                    }
                }
                if !inside {
                    continue;
                }
                let d = ((r.centre[0] - eye[0]).powi(2) + (r.centre[1] - eye[1]).powi(2) + (r.centre[2] - eye[2]).powi(2)).sqrt();
                if d - r.radius > s.draw_distance * (1.0 + r.radius / 400.0) {
                    continue;
                }
                if s.cull_small && r.radius < d * 0.0016 {
                    continue;
                }
                near = near.min(d);
                let hl = if f.selected == Some(r.ent as usize) { 1.0 } else if f.hover == Some(r.ent as usize) { 2.0 } else { 0.0 };
                let quat = match real {
                    // cylinder/sphere billboards face the camera: yaw about Y so that the
                    // quad normal (+Z) points along the view direction
                    Some((_, ModelKind::BillboardFacing)) => {
                        let th = fwd[0].atan2(fwd[2]) * 0.5;
                        [0.0, th.sin(), 0.0, th.cos()]
                    }
                    _ => r.quat,
                };
                insts.push(Inst { pos: [r.pos[0], r.pos[1], r.pos[2], 0.0], scale: [r.scale[0], r.scale[1], r.scale[2], hl], quat, col: box_col });
            }
            let count = insts.len() as u32 - start;
            if s.models && slot.is_none() {
                want.push((near, g.key.clone(), g.name.clone()));
            }
            if count == 0 {
                continue;
            }
            st.visible += count as usize;
            match real {
                Some((gpu, _)) => {
                    st.drawn_mesh += count as usize;
                    if gpu.anim.is_some() {
                        anim_todo.push((near, g.key.clone()));
                    }
                    if gpu.has_blend {
                        for i in start..start + count {
                            let p = insts[i as usize].pos;
                            blend_cand.push(((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2), gi, i, p[1]));
                        }
                    }
                    self.draws.push(DrawItem { model: DrawModel::Real(g.key.clone()), start, count });
                }
                None => {
                    st.drawn_box += count as usize;
                    self.draws.push(DrawItem { model: DrawModel::Box(g.key.clone()), start, count });
                }
            }
        }
        self.animate_models(anim_todo, &mut st);
        // back-to-front blended instances (one instance per draw; the nearest 6000 are kept)
        blend_cand.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        if blend_cand.len() > 6000 {
            blend_cand.drain(..blend_cand.len() - 6000);
        }
        // blended models under the water plane go first so the translucent water covers them; the rest is drawn after the water
        // (their depth writes would otherwise punch holes into it)
        let plane = self.water.plane_y().unwrap_or(f32::NEG_INFINITY);
        for under in [true, false] {
            for &(_, gi, i, _) in blend_cand.iter().filter(|c| (c.3 < plane) == under) {
                self.blend_draws.push((DrawModel::Real(self.groups[gi].key.clone()), i));
            }
            if under {
                self.blend_under = self.blend_draws.len();
            }
        }
        want.retain(|w| w.0 < f32::MAX);
        want.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        st.budget_full = self.lru.full() && !want.is_empty();
        for (_, key, name) in want {
            if self.lru.full() || !self.cache.request(&key, &name) {
                break;
            }
            self.slots.insert(key, Slot::Loading);
        }
        for sl in self.slots.values() {
            match sl {
                Slot::Ready { .. } => st.ready += 1,
                Slot::Loading => st.loading += 1,
                Slot::Failed { unsupported_kind: true, .. } => st.unsupported += 1,
                Slot::Failed { .. } => st.failed += 1,
            }
        }
        st.gpu_bytes = self.lru.used;
        self.busy = st.loading > 0 || self.cache.in_flight > 0;
        // box models for every group drawn as a box
        let mut missing: Vec<String> = Vec::new();
        for d in &self.draws {
            if let DrawModel::Box(k) = &d.model {
                if !self.boxes.contains_key(k) {
                    missing.push(k.clone());
                }
            }
        }
        for k in missing {
            if let Some(g) = self.groups.iter().find(|g| g.key == k) {
                let b = self.box_model(g.lo, g.hi);
                self.boxes.insert(k, b);
            }
        }
        // instance buffer
        if !insts.is_empty() {
            if insts.len() > self.inst_cap || self.inst_buf.is_none() {
                self.inst_cap = (insts.len() * 5 / 4).max(4096);
                self.inst_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("instances"), size: (self.inst_cap * std::mem::size_of::<Inst>()) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }));
            }
            self.queue.write_buffer(self.inst_buf.as_ref().unwrap(), 0, bytemuck::cast_slice(&insts));
        }
        st.prepare_ms = t0.elapsed().as_secs_f32() * 1000.0;
        st.frame_ms = self.stats.frame_ms;
        let gm = self.stats.ground_ms;
        self.stats = st;
        self.stats.ground_ms = gm;
    }

    /// Draws one frame into the off-screen target and returns the egui texture to show.
    pub fn render(&mut self, rs: &RenderState, f: &Frame) -> Option<egui::TextureId> {
        let t_frame = Instant::now();
        let size = (f.size_px.0.max(8), f.size_px.1.max(8));
        self.advance_anim_clock();
        self.ensure_target(rs, size);
        self.prepare(f);
        self.queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&f.globals));
        self.water.prepare(&self.queue, f.globals.view_proj, f.globals.eye);
        self.env.prepare(f.globals.view_proj, f.globals.eye);
        let mk_lines = |l: &[LineVert]| (!l.is_empty()).then(|| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(l), usage: wgpu::BufferUsages::VERTEX }));
        let lines = mk_lines(f.lines);
        let top_lines = mk_lines(f.top_lines);
        let (_, cv, dv, _) = self.target.as_ref()?;
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut calls = 0usize;
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("map3d"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: cv, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(self.env.clear_color()), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: dv, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.env.draw_sky(&mut pass);
            pass.set_bind_group(0, &self.bind0, &[]);
            pass.set_bind_group(2, &self.ground_bind, &[]);
            if !self.blocks.is_empty() {
                pass.set_pipeline(&self.terrain_pipe);
                pass.set_index_buffer(self.index_buf.slice(..), wgpu::IndexFormat::Uint16);
                for j in 0..BLOCKS {
                    if self.block_visible(j, &f.frustum) {
                        pass.set_bind_group(1, &self.blocks[j].bind, &[]);
                        pass.set_vertex_buffer(0, self.blocks[j].vb.slice(..));
                        pass.draw_indexed(0..self.index_count, 0, 0..1);
                        calls += 1;
                    }
                }
            }
            let model_of = |m: &DrawModel| -> Option<&GpuModel> {
                match m {
                    DrawModel::Real(k) => match self.slots.get(k) {
                        Some(Slot::Ready { gpu, .. }) => Some(gpu),
                        _ => None,
                    },
                    DrawModel::Box(k) => self.boxes.get(k),
                }
            };
            // blended / additive models, back to front; additive and colour blend do not write depth
            let draw_blend = |pass: &mut wgpu::RenderPass<'_>, list: &[(DrawModel, u32)]| {
                for (m, i) in list {
                    let Some(gm) = model_of(m) else { continue };
                    pass.set_vertex_buffer(0, gm.vb.slice(..));
                    pass.set_index_buffer(gm.ib.slice(..), wgpu::IndexFormat::Uint32);
                    for p in gm.parts.iter().filter(|p| is_blend(p.mode)) {
                        pass.set_pipeline(match p.mode {
                            AlphaMode::Additive => &self.pipe_add,
                            AlphaMode::BlendColor => &self.pipe_blend_color,
                            _ => &self.pipe_blend,
                        });
                        pass.set_bind_group(1, p.bind.and_then(|b| gm.binds.get(b)).unwrap_or(&self.white), &[]);
                        pass.draw_indexed(p.first..p.first + p.count, 0, *i..*i + 1);
                    }
                }
            };
            if let Some(ib) = &self.inst_buf {
                pass.set_vertex_buffer(1, ib.slice(..));
                // pass 1/2: opaque, then alpha-tested (depth write on)
                for (pipe, mode) in [(&self.pipe_opaque, AlphaMode::Opaque), (&self.pipe_test, AlphaMode::AlphaTest)] {
                    pass.set_pipeline(pipe);
                    for d in &self.draws {
                        let Some(m) = model_of(&d.model) else { continue };
                        let mut bound = false;
                        for p in m.parts.iter().filter(|p| p.mode == mode) {
                            if !bound {
                                pass.set_vertex_buffer(0, m.vb.slice(..));
                                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                                bound = true;
                            }
                            pass.set_bind_group(1, p.bind.and_then(|b| m.binds.get(b)).unwrap_or(&self.white), &[]);
                            pass.draw_indexed(p.first..p.first + p.count, 0, d.start..d.start + d.count);
                            calls += 1;
                        }
                    }
                }
                draw_blend(&mut pass, &self.blend_draws[..self.blend_under]);
                calls += self.blend_under;
            }
            // translucent water after everything opaque and the blended models below its plane; group 0 must be rebound afterwards
            if self.water.present() {
                self.water.draw(&mut pass);
                pass.set_bind_group(0, &self.bind0, &[]);
                pass.set_bind_group(2, &self.ground_bind, &[]);
                calls += 1;
            }
            if self.inst_buf.is_some() {
                pass.set_vertex_buffer(1, self.inst_buf.as_ref().unwrap().slice(..));
                draw_blend(&mut pass, &self.blend_draws[self.blend_under..]);
                calls += self.blend_draws.len() - self.blend_under;
            }
            self.draw_ghost(&mut pass);
            for (buf, n, pipe) in [(&lines, f.lines.len(), &self.line_pipe), (&top_lines, f.top_lines.len(), &self.top_line_pipe)] {
                if let Some(b) = buf {
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(1, &self.white, &[]);
                    pass.set_vertex_buffer(0, b.slice(..));
                    pass.draw(0..n as u32, 0..1);
                    calls += 1;
                }
            }
        }
        self.queue.submit([enc.finish()]);
        if self.settings.bench_wait {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }
        self.stats.draw_calls = calls;
        self.stats.frame_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
        self.tex_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::testdata::{real_map, skipped, tiny_mcl};

    /// Corner Y of every drawn cell, as (grid x, grid z, y).
    fn drawn_corners(m: &Mcl, sf: &Surface, j: usize) -> Vec<(usize, usize, f32)> {
        let g = ground::block_ground(m, j);
        let (v, _, _) = Renderer3D::block_verts(sf, j, &g, &[]);
        let (x0, z0) = ((j / 8) * 32, (j % 8) * 32);
        let mut out = Vec::new();
        for i in 0..32usize {
            for k in 0..32usize {
                for c in 0..4usize {
                    out.push((x0 + i + c / 2, z0 + k + c % 2, v[(i * 32 + k) * 4 + c].pos[1]));
                }
            }
        }
        out
    }

    #[test]
    fn ground_is_drawn_from_the_visual_layer_not_the_step_layer() {
        let mut m = tiny_mcl();
        let flat = Surface::of(&m);
        for x in 8..=12 {
            for z in 8..=12 {
                m.height[x * H_DIM + z] += 300.0;
            }
        }
        let sf = Surface::of(&m);
        assert_eq!(sf, flat, "a step raise does not change the visual layer");
        for (x, z, y) in drawn_corners(&m, &sf, 0) {
            assert_eq!(y, flat.at(x, z), "vertex ({x},{z}) must not follow the step layer");
        }
        // the height hash sees step-layer changes too (entities are placed on it)
        let (a, b) = (Renderer3D::height_hash(&tiny_mcl(), &flat, 0), Renderer3D::height_hash(&m, &sf, 0));
        assert_ne!(a, b);
    }

    #[test]
    fn real_world_01_ground_vertices_equal_the_mesh_heights() {
        let Some(p) = real_map(1) else { return skipped("rendered ground heights") };
        let m = Mcl::load(&p).unwrap();
        let sf = Surface::of(&m);
        let mut mesh_y = vec![f32::NAN; H_DIM * H_DIM];
        for b in &m.blocks {
            for me in [&b.mesh1, &b.mesh2] {
                if me.exists() {
                    for i in 0..me.num_verts() {
                        let v = me.vert_pos(i);
                        mesh_y[(v[0] / CELL).round() as usize * H_DIM + (v[2] / CELL).round() as usize] = v[1];
                    }
                }
            }
        }
        let (mut checked, mut above) = (0usize, 0usize);
        for j in 0..BLOCKS {
            for (x, z, y) in drawn_corners(&m, &sf, j) {
                let w = mesh_y[x * H_DIM + z];
                if !w.is_nan() {
                    assert_eq!(y, w, "block {j} vertex ({x},{z})");
                    checked += 1;
                    above += (m.hget(x, z) - w > 1.0) as usize;
                }
            }
        }
        assert!(checked > 100_000);
        assert!(above > 100, "the map has step-layer points that would have been drawn as walls ({above})");
    }
}
