//! Model animation in the viewport: one shared pose per model and frame (every instance of a model plays in
//! phase), skinned on the CPU into the model's dynamic vertex buffer. Only models drawn this frame are posed,
//! nearest first, within a vertex budget; the rest keep their last pose.
use super::*;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VertOut {
    pos: [f32; 3],
    nrm: [f32; 3],
    uv: [f32; 2],
}

impl Renderer3D {
    /// Advances the clock by the wall time since the last frame (capped, so a stall does not jump the animation).
    pub(super) fn advance_anim_clock(&mut self) {
        let now = Instant::now();
        let dt = self.last_render.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        self.last_render = Some(now);
        if self.settings.animate && !self.settings.anim_paused {
            self.anim_clock = (self.anim_clock + dt * self.settings.anim_speed.max(0.0)) % 86_400.0;
        }
    }

    /// True while the picture changes by itself (the app keeps repainting).
    pub fn animating(&self) -> bool {
        self.settings.animate && !self.settings.anim_paused && self.stats.anim_models > 0
    }

    fn write_pose(&self, key: &str, pos: &[[f32; 3]], nrm: &[[f32; 3]], uvs: &[[f32; 2]]) {
        if let Some(Slot::Ready { gpu, .. }) = self.slots.get(key) {
            let v: Vec<VertOut> = pos.iter().zip(nrm).zip(uvs).map(|((p, n), uv)| VertOut { pos: *p, nrm: *n, uv: *uv }).collect();
            self.queue.write_buffer(&gpu.vb, 0, bytemuck::cast_slice(&v));
        }
    }

    /// Poses the visible animated models (`todo` = nearest distance, key) or, with animation off, restores any
    /// model that still holds a moving pose to its bind pose.
    pub(super) fn animate_models(&mut self, mut todo: Vec<(f32, String)>, st: &mut Stats) {
        let t0 = Instant::now();
        if !self.settings.animate {
            let keys: Vec<String> = self.slots.iter().filter_map(|(k, s)| match s {
                Slot::Ready { gpu: GpuModel { anim: Some(a), .. }, .. } if !a.rest.get() => Some(k.clone()),
                _ => None,
            }).collect();
            for k in keys {
                if let Some(Slot::Ready { gpu: GpuModel { anim: Some(a), .. }, .. }) = self.slots.get(&k) {
                    let d = a.data.clone();
                    self.write_pose(&k, &d.rest_pos, &d.rest_nrm, &d.uvs);
                    a.rest.set(true);
                }
            }
            return;
        }
        todo.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let t = self.anim_clock;
        let (mut pos, mut nrm) = (Vec::new(), Vec::new());
        let mut spent = 0usize;
        for (_, key) in todo {
            let Some(Slot::Ready { gpu: GpuModel { anim: Some(a), .. }, .. }) = self.slots.get(&key) else { continue };
            let n = a.data.animator.vertex_count();
            if spent > 0 && spent + n > self.settings.anim_budget {
                continue;
            }
            spent += n;
            let d = a.data.clone();
            d.animator.pose(t, &mut pos, &mut nrm);
            a.rest.set(false);
            self.write_pose(&key, &pos, &nrm, &d.uvs);
            st.anim_models += 1;
        }
        st.anim_verts = spent;
        st.anim_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }
}

impl Renderer3D {
    /// (clip duration in seconds, vertex count) of a loaded animated model.
    pub fn anim_info(&self, name: &str) -> Option<(f32, usize)> {
        match self.slots.get(&key_of(name)) {
            Some(Slot::Ready { gpu: GpuModel { anim: Some(a), .. }, .. }) => Some((a.data.animator.duration(), a.data.animator.vertex_count())),
            _ => None,
        }
    }
}
