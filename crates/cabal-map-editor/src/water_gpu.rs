//! Translucent water surface of the 3D viewport. Self-contained (own uniform, shader and pipeline) so the terrain/model
//! renderer only calls `sync`, `prepare` and `draw`. Drawn after all opaque and blended models: depth test on, depth write off.
//! The surface is one indexed grid over the union of the tiles: shared vertices (no T-junction cracks) and no overlap (no double blend).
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
    ib: Option<wgpu::Buffer>,
    indices: u32,
    /// World Y of the (highest) water plane; blended models below it are drawn before the water, the rest after.
    plane: Option<f32>,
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
            depth_stencil: Some(wgpu::DepthStencilState { format: depth_fmt, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::LessEqual), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: color_fmt, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });
        WaterGpu { pipe, uni, bind, vb: None, ib: None, indices: 0, plane: None, hash: u64::MAX, color: [0.1, 0.3, 0.5, 0.5], speed: 0.0, t0: Instant::now(), enabled: true }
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
        let (v, idx) = grid_mesh(&rects);
        self.plane = rects.iter().map(|r| r[4]).max_by(f32::total_cmp);
        self.indices = idx.len() as u32;
        let mk = |label, usage, bytes: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytes, usage });
        self.vb = (!v.is_empty()).then(|| mk("water vb", wgpu::BufferUsages::VERTEX, bytemuck::cast_slice(&v)));
        self.ib = (!idx.is_empty()).then(|| mk("water ib", wgpu::BufferUsages::INDEX, bytemuck::cast_slice(&idx)));
    }

    /// Y of the water plane while the water is drawn.
    pub fn plane_y(&self) -> Option<f32> {
        self.present().then_some(self.plane).flatten()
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
        if let (true, Some(vb), Some(ib)) = (self.enabled, &self.vb, &self.ib) {
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.indices, 0, 0..1);
        }
    }
}

/// Triangle mesh of the union of disjoint `[x0, z0, x1, z1, y]` rectangles. Per height the distinct x / z edges form one vertex grid,
/// so neighbouring rectangles of different size still share every vertex they touch.
fn grid_mesh(rects: &[[f32; 5]]) -> (Vec<[f32; 3]>, Vec<u32>) {
    let (mut verts, mut idx) = (Vec::new(), Vec::new());
    let mut ys: Vec<f32> = rects.iter().map(|r| r[4]).collect();
    ys.sort_by(f32::total_cmp);
    ys.dedup();
    let axis = |rs: &[&[f32; 5]], a: usize, b: usize| {
        let mut v: Vec<f32> = rs.iter().flat_map(|r| [r[a], r[b]]).collect();
        v.sort_by(f32::total_cmp);
        v.dedup();
        v
    };
    for y in ys {
        let rs: Vec<&[f32; 5]> = rects.iter().filter(|r| r[4] == y).collect();
        let (xs, zs) = (axis(&rs, 0, 2), axis(&rs, 1, 3));
        let at = |v: &[f32], c: f32| v.binary_search_by(|p| p.total_cmp(&c)).unwrap();
        let mut covered = vec![false; (xs.len() - 1) * (zs.len() - 1)];
        for r in &rs {
            for i in at(&xs, r[0])..at(&xs, r[2]) {
                for j in at(&zs, r[1])..at(&zs, r[3]) {
                    covered[j * (xs.len() - 1) + i] = true;
                }
            }
        }
        let base = verts.len() as u32;
        let nx = xs.len() as u32;
        verts.extend(zs.iter().flat_map(|&z| xs.iter().map(move |&x| [x, y, z])));
        for j in 0..zs.len() - 1 {
            for i in 0..xs.len() - 1 {
                if covered[j * (xs.len() - 1) + i] {
                    let a = base + j as u32 * nx + i as u32;
                    idx.extend([a, a + 1, a + nx + 1, a, a + nx + 1, a + nx]);
                }
            }
        }
    }
    (verts, idx)
}

#[cfg(test)]
mod tests {
    use super::grid_mesh;

    #[test]
    fn neighbours_of_different_size_share_vertices() {
        // a 2x2 block next to two stacked 1x1 tiles: the shared edge has a vertex in the middle on both sides
        let (v, i) = grid_mesh(&[[0.0, 0.0, 2.0, 2.0, 5.0], [2.0, 0.0, 3.0, 1.0, 5.0], [2.0, 1.0, 3.0, 2.0, 5.0]]);
        assert_eq!(v.len(), 9);
        assert_eq!(i.len(), 4 * 6);
        let mut seen = std::collections::HashSet::new();
        assert!(v.iter().all(|p| seen.insert((p[0].to_bits(), p[2].to_bits()))));
        let area: f32 = i.chunks(3).map(|t| { let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]); ((b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2])).abs() / 2.0 }).sum();
        assert_eq!(area, 6.0);
    }

    #[test]
    fn holes_stay_open() {
        let (_, i) = grid_mesh(&[[0.0, 0.0, 1.0, 1.0, 0.0], [2.0, 0.0, 3.0, 1.0, 0.0]]);
        assert_eq!(i.len(), 12);
    }
}
