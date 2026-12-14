//! "Game" look of the 3D viewport: sky box, distance fog and the map's own light. Self-contained like `water_gpu`: the terrain and
//! model shaders only read the `EnvU` uniform (bound by `render3d`), the sky has its own pipeline and is drawn first.
use bytemuck::{Pod, Zeroable};
use cabal_map::env::{Environment, Look};
use cabal_map::mcl::Mcl;
use cabal_map::sky;
use eframe::wgpu::{self, util::DeviceExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LightMode {
    /// Flat, clear editing look (the default): invented light, fixed dark background.
    Editor,
    /// Sky, fog and light from the map's environment.
    Game,
}

impl LightMode {
    pub const ALL: [LightMode; 2] = [LightMode::Editor, LightMode::Game];

    pub fn label(self) -> &'static str {
        match self {
            LightMode::Editor => "Editor (flat, clear)",
            LightMode::Game => "Game (sky, fog, light)",
        }
    }

    pub fn parse(s: &str) -> Option<LightMode> {
        match s.to_lowercase().as_str() {
            "editor" | "flat" | "clear" => Some(LightMode::Editor),
            "game" => Some(LightMode::Game),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnvView {
    pub mode: LightMode,
    /// Fog range multiplier for the free editor camera (1 = the game's range).
    pub fog_scale: f32,
    pub sky: bool,
}

impl Default for EnvView {
    fn default() -> Self {
        EnvView { mode: LightMode::Editor, fog_scale: 4.0, sky: true }
    }
}

/// Shared with the terrain, model and water shaders. `to_light.w` = 1 in game mode; `fog_col.w` = 1 when fog is on.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct EnvU {
    pub fog_col: [f32; 4],
    /// start, end (already scaled)
    pub fog_rng: [f32; 4],
    pub to_light: [f32; 4],
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
}

/// WGSL shared by every shader that reads the environment (each declares its own `var<uniform>` binding).
pub const WGSL: &str = r#"
struct EnvU { fog_col: vec4<f32>, fog_rng: vec4<f32>, to_light: vec4<f32>, ambient: vec4<f32>, diffuse: vec4<f32> };
// D3D-style linear fog on the distance to the eye
fn env_fog(e: EnvU, wp: vec3<f32>, eye: vec3<f32>) -> f32 {
  if (e.fog_col.w < 0.5) { return 0.0; }
  return clamp((distance(wp, eye) - e.fog_rng.x) / max(e.fog_rng.y - e.fog_rng.x, 1.0), 0.0, 1.0);
}
"#;

const SKY_SHADER: &str = r#"
struct SkyU { view_proj: mat4x4<f32>, eye: vec4<f32>, p: vec4<f32> };
@group(0) @binding(0) var<uniform> u: SkyU;
@group(0) @binding(1) var<uniform> env: EnvU;
@group(0) @binding(2) var tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) dir: vec3<f32>, @location(1) uv: vec2<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> VOut {
  var o: VOut;
  var c = u.view_proj * vec4<f32>(u.eye.xyz + p * u.eye.w, 1.0);
  // always at the far side of everything else
  c.z = c.w * 0.9999;
  o.pos = c; o.dir = p; o.uv = uv;
  return o;
}
@fragment fn fs(i: VOut) -> @location(0) vec4<f32> {
  let h = normalize(i.dir).y;
  let fogc = env.fog_col.rgb;
  var c = fogc;
  if (u.p.x > 0.5) {
    c = textureSample(tex, samp, i.uv).rgb;
  } else {
    // no sky texture: gradient from the fog colour at the horizon to a darker zenith
    c = mix(fogc, fogc * 0.65, smoothstep(0.0, 0.8, h));
  }
  // haze towards the fog colour at the horizon (u.p.y), full fog colour below it
  c = mix(c, fogc, u.p.y * (1.0 - smoothstep(0.0, 0.3, h)));
  c = mix(c, fogc, clamp(-h / 0.25, 0.0, 1.0));
  return vec4<f32>(c, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkyU {
    view_proj: [[f32; 4]; 4],
    /// xyz eye, w box scale
    eye: [f32; 4],
    /// x = has texture, y = horizon haze
    p: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkyVert {
    pos: [f32; 3],
    uv: [f32; 2],
}

pub struct EnvGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// bound by `render3d` (group 0, binding 6) and by the water pass
    pub buf: wgpu::Buffer,
    sky_pipe: wgpu::RenderPipeline,
    sky_bgl: wgpu::BindGroupLayout,
    sky_uni: wgpu::Buffer,
    sky_bind: wgpu::BindGroup,
    sky_vb: wgpu::Buffer,
    sky_verts: u32,
    sampler: wgpu::Sampler,
    sky_key: Option<(Option<PathBuf>, String)>,
    has_sky: bool,
    /// What the sky lookup did (shown in the Environment panel).
    pub sky_status: String,
    look_ver: u64,
    pub look: Look,
    pub view: EnvView,
    u: EnvU,
}

fn upload_rgba(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, rgba: &[u8]) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sky"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        rgba,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    tex
}

impl EnvGpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, color_fmt: wgpu::TextureFormat, depth_fmt: wgpu::TextureFormat) -> EnvGpu {
        let u = EnvU { fog_col: [0.0; 4], fog_rng: [0.0; 4], to_light: [0.0; 4], ambient: [0.0; 4], diffuse: [0.0; 4] };
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("env"), contents: bytemuck::bytes_of(&u), usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("sky"), source: wgpu::ShaderSource::Wgsl(format!("{WGSL}{SKY_SHADER}").into()) });
        let ub = |b: u32| wgpu::BindGroupLayoutEntry { binding: b, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let sky_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                ub(0),
                ub(1),
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&sky_bgl)], immediate_size: 0 });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];
        let sky_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<SkyVert>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs })] },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: depth_fmt, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: color_fmt, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });
        let sky_uni = device.create_buffer(&wgpu::BufferDescriptor { label: Some("sky uniform"), size: std::mem::size_of::<SkyU>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..Default::default() });
        let verts: Vec<SkyVert> = sky::sky_box().into_iter().map(|(pos, uv)| SkyVert { pos, uv }).collect();
        let sky_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("sky box"), contents: bytemuck::cast_slice(&verts), usage: wgpu::BufferUsages::VERTEX });
        let mut g = EnvGpu {
            device: device.clone(),
            queue: queue.clone(),
            buf,
            sky_pipe,
            sky_bgl,
            sky_uni,
            sky_bind: placeholder_bind(device),
            sky_vb,
            sky_verts: verts.len() as u32,
            sampler,
            sky_key: None,
            has_sky: false,
            sky_status: String::new(),
            look_ver: u64::MAX,
            look: Environment::of(&cabal_map::testdata::tiny_mcl()).look(),
            view: EnvView::default(),
            u,
        };
        g.set_sky(None);
        g
    }

    fn set_sky(&mut self, img: Option<&sky::SkyImage>) {
        let tex = match img {
            Some(s) => upload_rgba(&self.device, &self.queue, s.w as u32, s.h as u32, &s.rgba),
            None => upload_rgba(&self.device, &self.queue, 1, 1, &[0, 0, 0, 255]),
        };
        self.has_sky = img.is_some();
        let view = tex.create_view(&Default::default());
        self.sky_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.sky_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.sky_uni.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
    }

    /// Re-derives the look when the map changed and reloads the sky when the map or Data folder changed.
    pub fn update(&mut self, view: &EnvView, m: &Mcl, ver: u64, data: Option<&Path>, stem: &str) {
        self.view = view.clone();
        if ver != self.look_ver {
            self.look_ver = ver;
            self.look = Environment::of(m).look();
        }
        let key = (data.map(Path::to_path_buf), stem.to_string());
        if view.mode == LightMode::Game && self.sky_key.as_ref() != Some(&key) {
            let r = data.map(|d| sky::load_sky(d, stem));
            self.sky_status = match &r {
                None => "no Data folder: gradient from the fog colour".into(),
                Some(Ok(Some(s))) => format!("ENV\\{stem}.dds ({}x{})", s.w, s.h),
                Some(Ok(None)) => match data.and_then(|d| sky::sky_file(d, stem)) {
                    Some(_) => format!("ENV\\{stem}.dds is a 1x1 placeholder (no sky): gradient from the fog colour"),
                    None => format!("no ENV\\{stem}.dds: gradient from the fog colour"),
                },
                Some(Err(e)) => format!("ENV\\{stem}.dds unreadable ({e}): gradient from the fog colour"),
            };
            let img = r.and_then(|r| r.ok()).flatten();
            self.set_sky(img.as_ref());
            self.sky_key = Some(key);
        }
        let l = &self.look;
        let game = view.mode == LightMode::Game;
        let (start, end) = l.fog.unwrap_or((0.0, 1.0));
        self.u = if game {
            EnvU {
                fog_col: [l.fog_color[0], l.fog_color[1], l.fog_color[2], l.fog.is_some() as i32 as f32],
                fog_rng: [start * view.fog_scale, end * view.fog_scale, 0.0, 0.0],
                to_light: [l.to_light[0], l.to_light[1], l.to_light[2], 1.0],
                ambient: [l.ambient[0], l.ambient[1], l.ambient[2], 0.0],
                diffuse: [l.diffuse[0], l.diffuse[1], l.diffuse[2], 0.0],
            }
        } else {
            EnvU { fog_col: [0.0; 4], fog_rng: [0.0; 4], to_light: [0.0; 4], ambient: [0.0; 4], diffuse: [0.0; 4] }
        };
        self.queue.write_buffer(&self.buf, 0, bytemuck::bytes_of(&self.u));
    }

    pub fn game(&self) -> bool {
        self.view.mode == LightMode::Game
    }

    /// Background colour of the frame.
    pub fn clear_color(&self) -> wgpu::Color {
        if self.game() {
            let c = self.look.fog_color;
            wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: 1.0 }
        } else {
            wgpu::Color { r: 0.10, g: 0.12, b: 0.17, a: 1.0 }
        }
    }

    pub fn sky_present(&self) -> bool {
        self.game() && self.view.sky
    }

    pub fn prepare(&self, view_proj: [[f32; 4]; 4], eye: [f32; 4]) {
        if !self.sky_present() {
            return;
        }
        let haze = if self.look.fog.is_some() { 0.6 } else { 0.0 };
        let u = SkyU { view_proj, eye: [eye[0], eye[1], eye[2], 1000.0], p: [self.has_sky as i32 as f32, haze, 0.0, 0.0] };
        self.queue.write_buffer(&self.sky_uni, 0, bytemuck::bytes_of(&u));
    }

    pub fn draw_sky(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.sky_present() {
            pass.set_pipeline(&self.sky_pipe);
            pass.set_bind_group(0, &self.sky_bind, &[]);
            pass.set_vertex_buffer(0, self.sky_vb.slice(..));
            pass.draw(0..self.sky_verts, 0..1);
        }
    }
}

fn placeholder_bind(device: &wgpu::Device) -> wgpu::BindGroup {
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[] });
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &[] })
}
