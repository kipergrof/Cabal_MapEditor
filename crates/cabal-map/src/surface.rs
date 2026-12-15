//! The two terrain height layers of a map.
//!
//! * `Mcl::height` ("Heightmap2", the client's collision / step layer) is what the client adds to an entity's Y and what
//!   characters stand on. Under stepable objects (house floors, stairs, roofs) it is raised to the object's surface.
//! * The vertex Y of the terrain meshes ("Heightmap1", the visual surface) is the ground that is drawn. It never contains
//!   the step raise: houses stand on this surface, the step layer only lies inside their footprints.
//!
//! Rendering, picking, hill shading, water level and "on the ground" placement use [`Surface`]; walking and the client's
//! height-relative Y of entities use the step layer (`place::client_height`). The two are equal everywhere except where a
//! stepable raised the step layer.
use crate::mcl::*;
use crate::place::client_height_with;

/// Visual height at every grid point (`[x*257+z]`).
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub h: Vec<f32>,
}

impl Surface {
    /// Mesh vertex Y at each grid point; points no mesh vertex sits on (cells without a ground layer) keep the step layer.
    pub fn of(m: &Mcl) -> Surface {
        let mut h = m.height.clone();
        if h.len() != H_DIM * H_DIM {
            return Surface { h };
        }
        for blk in &m.blocks {
            for mesh in [&blk.mesh1, &blk.mesh2] {
                if !mesh.exists() || mesh.verts.len() % mesh.stride() != 0 {
                    continue;
                }
                for i in 0..mesh.num_verts() {
                    let p = mesh.vert_pos(i);
                    let (fx, fz) = (p[0] / CELL - (m.index_x * 256) as f32, p[2] / CELL - (m.index_z * 256) as f32);
                    let (gx, gz) = (fx.round(), fz.round());
                    if (fx - gx).abs() < 1e-3 && (fz - gz).abs() < 1e-3 && (0.0..=256.0).contains(&gx) && (0.0..=256.0).contains(&gz) {
                        h[gx as usize * H_DIM + gz as usize] = p[1];
                    }
                }
            }
        }
        Surface { h }
    }

    pub fn at(&self, x: usize, z: usize) -> f32 {
        self.h[x * H_DIM + z]
    }

    /// Interpolated like the client's terrain (triangle split along the (x,z)-(x+1,z+1) diagonal).
    pub fn height(&self, x: f32, z: f32) -> f32 {
        client_height_with(|ix, iz| self.at(ix, iz), x, z)
    }

    /// Raise of the step layer over the visual surface at (x, z); 0 away from stepable objects.
    pub fn step(&self, m: &Mcl, x: f32, z: f32) -> f32 {
        crate::place::client_height(m, x, z) - self.height(x, z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::tiny_mcl;

    #[test]
    fn surface_reads_mesh_not_step_layer() {
        let mut m = tiny_mcl();
        let base = Surface::of(&m);
        assert_eq!(base.h, m.height);
        // raise the step layer only
        for x in 10..14 {
            for z in 10..14 {
                m.height[x * H_DIM + z] += 300.0;
            }
        }
        let s = Surface::of(&m);
        assert_eq!(s.h, base.h);
        assert!((s.step(&m, 1150.0, 1150.0) - 300.0).abs() < 1e-3);
        assert_eq!(s.step(&m, 5000.0, 5000.0), 0.0);
    }
}
