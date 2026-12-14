//! Translucent water surface of the 3D viewport. Self-contained (own uniform, shader and pipeline) so the terrain/model
//! renderer only calls `sync`, `prepare` and `draw`. Drawn after all opaque and blended models: depth test on, depth write off.
//! The rectangles are the disjoint union of the water tiles, so overlapping tiles do not blend twice.
use bytemuck::{Pod, Zeroable};
use cabal_map::mcl::Mcl;
use cabal_map::water::Water;
use eframe::wgpu::{self, util::DeviceExt};
use std::time::Instant;

const SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, eye: vec4<f32>, color: vec4<f32>, anim: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<uniform> env: EnvU;
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) wp: vec3<f32> };
@vertex fn vs(@location(0) p: vec3<f32>) -> VOut {
  var o: VOut;
  o.pos = u.view_proj * vec4<f32>(p, 1.0);
  o.wp = p;
  return o;
}
@fragment fn fs(i: VOut) -> @location(0) vec4<f32> {
  // two drifting wave layers (anim.x = seconds * speed)
  let t = u.anim.x;
  let a = sin(i.wp.x * 0.011 + t * 1.3) * sin(i.wp.z * 0.013 - t * 0.9);
  let b = sin((i.wp.x + i.wp.z) * 0.027 + t * 2.1);
  let shade = 1.0 + 0.07 * a + 0.04 * b;
  // flatter view angles reflect more: more opaque towards the horizon
  let v = normalize(u.eye.xyz - i.wp);
  let fres = pow(1.0 - clamp(abs(v.y), 0.0, 1.0), 3.0);
  let alpha = clamp(u.color.a + (1.0 - u.color.a) * 0.6 * fres, 0.0, 1.0);
  // game mode: far water melts into the fog
  let f = env_fog(env, i.wp, u.eye.xyz);
  let rgb = mix(clamp(u.color.rgb * shade, vec3<f32>(0.0), vec3<f32>(1.0)), env.fog_col.rgb, f);
  return vec4<f32>(rgb, mix(alpha, 1.0, f));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uni {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    color: [f32; 4],
    anim: [f32; 4],
}

pub struct WaterGpu {
    pipe: wgpu::RenderPipeline,
    uni: wgpu::Buffer,
    bind: wgpu::BindGroup,
    vb: Option<wgpu::Buffer>,
    verts: u32,
    hash: u64,
    color: [f32; 4],
    speed: f32,
    t0: Instant,
    /// Layer toggle.
    pub enabled: bool,
}

impl WaterGpu {
    pub fn new(device: &wgpu::Device, color_fmt: wgpu::TextureFormat, depth_fmt: wgpu::TextureFormat, env: &wgpu::Buffer) -> WaterGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("water"), source: wgpu::ShaderSource::Wgsl(format!("{}{}", crate::env_gpu::WGSL, SHADER).into()) });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[0, 1].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let uni = device.create_buffer(&wgpu::BufferDescriptor { label: Some("water uniform"), size: std::mem::size_of::<Uni>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &[wgpu::BindGroupEntry { binding: 0, resource: uni.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: env.as_entire_binding() }] });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3];
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("water"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs })] },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: depth_fmt, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: color_fmt, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });
        WaterGpu { pipe, uni, bind, vb: None, verts: 0, hash: u64::MAX, color: [0.1, 0.3, 0.5, 0.5], speed: 0.0, t0: Instant::now(), enabled: true }
    }

    /// Re-uploads the geometry when the map's water changed.
    pub fn sync(&mut self, device: &wgpu::Device, m: &Mcl) {
        let w = Water::of(m);
        let rects = w.union_rects();
        let h = rects.iter().flatten().fold(w.argb as u64 ^ ((w.speed.to_bits() as u64) << 32), |a, v| a.rotate_left(7) ^ v.to_bits() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        if h == self.hash {
            return;
        }
        self.hash = h;
        self.color = w.rgba();
        self.speed = w.speed;
        let mut v: Vec<[f32; 3]> = Vec::with_capacity(rects.len() * 6);
        for r in &rects {
            let (a, b, c, d) = ([r[0], r[4], r[1]], [r[2], r[4], r[1]], [r[2], r[4], r[3]], [r[0], r[4], r[3]]);
            v.extend([a, b, c, a, c, d]);
        }
        self.verts = v.len() as u32;
        self.vb = (!v.is_empty()).then(|| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("water"), contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::VERTEX }));
    }

    pub fn present(&self) -> bool {
        self.enabled && self.vb.is_some()
    }

    /// True while the surface moves (the caller keeps repainting).
    pub fn animating(&self) -> bool {
        self.present() && self.speed > 0.0
    }

    pub fn prepare(&self, queue: &wgpu::Queue, view_proj: [[f32; 4]; 4], eye: [f32; 4]) {
        if !self.present() {
            return;
        }
        // original speed values are 0..4; scaled so the default sea drifts slowly
        let t = self.t0.elapsed().as_secs_f32() * (0.25 + self.speed * 0.5);
        queue.write_buffer(&self.uni, 0, bytemuck::bytes_of(&Uni { view_proj, eye, color: self.color, anim: [t, 0.0, 0.0, 0.0] }));
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let (true, Some(vb)) = (self.enabled, &self.vb) {
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.draw(0..self.verts, 0..1);
        }
    }
}
