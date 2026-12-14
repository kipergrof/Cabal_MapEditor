//! Off-screen model thumbnails and the placement ghost. Both reuse the viewport's pipelines, shaders and material
//! handling (alpha modes, textures), so a thumbnail looks like the model does in the map.
use super::*;

/// A model drawn at the cursor while a placement is pending. `pos` is the final world position (terrain height included).
pub struct Ghost {
    pub key: String,
    pub name: String,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    pub scale: [f32; 3],
    /// Stuff bounds, used for the box shown until the real model has loaded.
    pub lo: [f32; 3],
    pub hi: [f32; 3],
}

pub(super) struct GhostGpu {
    spec: Ghost,
    buf: wgpu::Buffer,
    boxed: Option<GpuModel>,
}

pub(super) struct ThumbTarget {
    px: u32,
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    readback: wgpu::Buffer,
}

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}

const FOV_Y: f32 = 0.9;
/// Neutral grey so both dark and light models stand out.
const BG: wgpu::Color = wgpu::Color { r: 0.36, g: 0.37, b: 0.40, a: 1.0 };

/// Camera for a 3/4 view that frames the bounds: returns (eye, forward, right, up, near, far).
fn frame_bounds(lo: V3, hi: V3, pts: &[[f32; 3]]) -> (V3, V3, V3, V3, f32, f32) {
    let (yaw, pitch) = (0.55f32, -0.42f32);
    let fwd = [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()];
    let right = norm(cross([0.0, 1.0, 0.0], fwd));
    let up = cross(fwd, right);
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let radius = (dot([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]], [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]).sqrt() / 2.0).max(1.0);
    // the real vertices (not the box corners) so thin or irregular models fill the frame
    let cam: Vec<[f32; 3]> = pts.iter().map(|p| {
        let d = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        [dot(d, right), dot(d, up), dot(d, fwd)]
    }).collect();
    // centre the projected extents, then back off until every corner fits with a margin
    let (xm, ym) = {
        let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for p in &cam {
            x0 = x0.min(p[0]);
            x1 = x1.max(p[0]);
            y0 = y0.min(p[1]);
            y1 = y1.max(p[1]);
        }
        ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
    };
    let t = (FOV_Y / 2.0).tan() * 0.93;
    let mut dist = radius * 1.5;
    for p in &cam {
        dist = dist.max((p[0] - xm).abs().max((p[1] - ym).abs()) / t - p[2]);
    }
    let target = [c[0] + right[0] * xm + up[0] * ym, c[1] + right[1] * xm + up[1] * ym, c[2] + right[2] * xm + up[2] * ym];
    let eye = [target[0] - fwd[0] * dist, target[1] - fwd[1] * dist, target[2] - fwd[2] * dist];
    ((eye), fwd, right, up, (dist - radius * 1.3).max(dist * 0.02), dist + radius * 1.5)
}

impl Renderer3D {
    /// Sets (or clears) the placement ghost; requests the model through the normal loader when it is not resident.
    pub fn set_ghost(&mut self, g: Option<Ghost>) {
        let Some(g) = g else {
            self.ghost = None;
            return;
        };
        if self.settings.models && !self.slots.contains_key(&g.key) && self.cache.request(&g.key, &g.name) {
            self.slots.insert(g.key.clone(), Slot::Loading);
        }
        self.lru.touch(&g.key, self.frame_no);
        let inst = Inst { pos: [g.pos[0], g.pos[1], g.pos[2], 0.0], scale: [g.scale[0], g.scale[1], g.scale[2], 0.0], quat: g.quat, col: [0.55, 1.0, 0.65, 1.0] };
        let old = self.ghost.take();
        let same_box = old.as_ref().map_or(false, |o| o.spec.key == g.key && o.spec.lo == g.lo && o.spec.hi == g.hi);
        let (buf, boxed) = match old {
            Some(o) if same_box => {
                self.queue.write_buffer(&o.buf, 0, bytemuck::bytes_of(&inst));
                (o.buf, o.boxed)
            }
            _ => {
                let b = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("ghost"), contents: bytemuck::bytes_of(&inst), usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST });
                let (lo, hi) = sane_bounds(g.lo, g.hi);
                (b, Some(self.box_model(lo, hi)))
            }
        };
        self.ghost = Some(GhostGpu { spec: g, buf, boxed });
    }

    pub fn ghost_ready(&self) -> bool {
        self.ghost.as_ref().map_or(false, |g| matches!(self.slots.get(&g.spec.key), Some(Slot::Ready { .. })))
    }

    pub(super) fn draw_ghost(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(g) = &self.ghost else { return };
        let real = match self.slots.get(&g.spec.key) {
            Some(Slot::Ready { gpu, .. }) => Some(gpu),
            _ => None,
        };
        let Some(m) = real.or(g.boxed.as_ref()) else { return };
        pass.set_bind_group(0, &self.bind0, &[]);
        pass.set_bind_group(2, &self.ground_bind, &[]);
        pass.set_vertex_buffer(1, g.buf.slice(..));
        pass.set_vertex_buffer(0, m.vb.slice(..));
        pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
        self.draw_parts(pass, m);
    }

    /// Opaque and alpha-tested parts first, then the blended ones, each with the pipeline of its alpha mode.
    fn draw_parts(&self, pass: &mut wgpu::RenderPass<'_>, m: &GpuModel) {
        let blended = |mode: AlphaMode| is_blend(mode);
        for blend_pass in [false, true] {
            for p in m.parts.iter().filter(|p| blended(p.mode) == blend_pass) {
                pass.set_pipeline(match p.mode {
                    AlphaMode::Opaque => &self.pipe_opaque,
                    AlphaMode::AlphaTest => &self.pipe_test,
                    AlphaMode::Additive => &self.pipe_add,
                    AlphaMode::BlendColor => &self.pipe_blend_color,
                    AlphaMode::Blend => &self.pipe_blend,
                });
                pass.set_bind_group(1, p.bind.and_then(|b| m.binds.get(b)).unwrap_or(&self.white), &[]);
                pass.draw_indexed(p.first..p.first + p.count, 0, 0..1);
            }
        }
    }

    fn thumb_target(&mut self, px: u32) -> &ThumbTarget {
        if self.thumb_target.as_ref().map_or(true, |t| t.px != px) {
            let mk = |fmt, usage| self.device.create_texture(&wgpu::TextureDescriptor { label: Some("thumb"), size: wgpu::Extent3d { width: px, height: px, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: fmt, usage, view_formats: &[] });
            let color = mk(COLOR_FMT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
            let depth = mk(DEPTH_FMT, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("thumb readback"), size: (px * px * 4) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            self.thumb_target = Some(ThumbTarget { px, color_view: color.create_view(&Default::default()), depth_view: depth.create_view(&Default::default()), color, readback });
        }
        self.thumb_target.as_ref().unwrap()
    }

    /// Renders one decoded model into an RGBA8 square (`px` must be a multiple of 64). Blocks until the GPU is done.
    pub fn render_thumbnail(&mut self, m: &CpuModel, px: u32) -> Result<Vec<u8>, String> {
        if m.positions.is_empty() || m.indices.is_empty() {
            return Err("no geometry".into());
        }
        assert!(px % 64 == 0, "row pitch must be 256-byte aligned");
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &m.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if lo.iter().chain(hi.iter()).any(|v| !v.is_finite()) {
            return Err("bounds are not finite".into());
        }
        let gpu = self.upload_model(m);
        let (eye, f, r, u, near, far) = frame_bounds(lo, hi, &m.positions);
        let t = 1.0 / (FOV_Y / 2.0).tan();
        let (a, b) = (far / (far - near), -near * far / (far - near));
        let rows = [
            [r[0] * t, r[1] * t, r[2] * t, -dot(r, eye) * t],
            [u[0] * t, u[1] * t, u[2] * t, -dot(u, eye) * t],
            [f[0] * a, f[1] * a, f[2] * a, -dot(f, eye) * a + b],
            [f[0], f[1], f[2], -dot(f, eye)],
        ];
        let l = norm([0.45, 0.85, 0.3]);
        let g = Globals {
            view_proj: [
                [rows[0][0], rows[1][0], rows[2][0], rows[3][0]],
                [rows[0][1], rows[1][1], rows[2][1], rows[3][1]],
                [rows[0][2], rows[1][2], rows[2][2], rows[3][2]],
                [rows[0][3], rows[1][3], rows[2][3], rows[3][3]],
            ],
            eye: [eye[0], eye[1], eye[2], 1.0],
            light: [l[0], l[1], l[2], 0.0],
            flags: [0.0; 4],
            ring: [0.0; 4],
            rect_a: [0.0; 4],
            rect_b: [0.0; 4],
            tint: [1.0; 4],
        };
        // the viewport writes its own globals again at the start of its next frame; this submit completes first
        self.queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&g));
        let inst = Inst { pos: [0.0; 4], scale: [1.0, 1.0, 1.0, 0.0], quat: [0.0, 0.0, 0.0, 1.0], col: [1.0; 4] };
        let ibuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::bytes_of(&inst), usage: wgpu::BufferUsages::VERTEX });
        self.thumb_target(px);
        let tg = self.thumb_target.as_ref().unwrap();
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("thumb"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tg.color_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(BG), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &tg.depth_view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.bind0, &[]);
            pass.set_bind_group(2, &self.ground_bind, &[]);
            pass.set_vertex_buffer(1, ibuf.slice(..));
            pass.set_vertex_buffer(0, gpu.vb.slice(..));
            pass.set_index_buffer(gpu.ib.slice(..), wgpu::IndexFormat::Uint32);
            self.draw_parts(&mut pass, &gpu);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &tg.color, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &tg.readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(px * 4), rows_per_image: Some(px) } },
            wgpu::Extent3d { width: px, height: px, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = tg.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let mut out = slice.get_mapped_range().map_err(|e| e.to_string())?.to_vec();
        tg.readback.unmap();
        for p in out.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Ok(out)
    }
}
