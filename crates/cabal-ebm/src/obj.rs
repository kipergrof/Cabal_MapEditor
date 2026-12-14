//! Wavefront OBJ/MTL export (right-handed: z negated from the game's left-handed space, winding kept).
use crate::{tex, Ebm};
use std::fmt::Write as _;
use std::path::Path;

/// Writes `<out>.obj`, `<out>.mtl` and `<stem>_tN.png`. Returns the number of triangles written.
pub fn export(ebm: &Ebm, out: &Path) -> std::io::Result<usize> {
    let stem = out.file_stem().and_then(|s| s.to_str()).unwrap_or("model").to_string();
    let dir = out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mats = ebm.materials();
    let texs = ebm.textures();
    let mut mtl = String::new();
    for (i, m) in mats.iter().enumerate() {
        let _ = writeln!(mtl, "newmtl mat{i}\nKd {} {} {}\nd {}", m.diffuse[0], m.diffuse[1], m.diffuse[2], 1.0);
        if let Some(t) = m.texture {
            let name = format!("{stem}_t{t}.png");
            tex::write_png(&dir.join(&name), texs[t].width, texs[t].height, &texs[t].rgba)?;
            let _ = writeln!(mtl, "map_Kd {name}");
            if matches!(m.alpha_mode, crate::AlphaMode::AlphaTest) {
                let _ = writeln!(mtl, "map_d {name}");
            }
        }
    }
    std::fs::write(dir.join(format!("{stem}.mtl")), mtl)?;
    let mut o = format!("mtllib {stem}.mtl\n");
    let mut base = 1usize;
    let mut tris = 0;
    for m in ebm.static_meshes() {
        let _ = writeln!(o, "o {}", m.name.replace(' ', "_"));
        for p in &m.positions {
            let _ = writeln!(o, "v {} {} {}", p[0], p[1], -p[2]);
        }
        for n in &m.normals {
            let _ = writeln!(o, "vn {} {} {}", n[0], n[1], -n[2]);
        }
        for t in &m.uvs {
            let _ = writeln!(o, "vt {} {}", t[0], 1.0 - t[1]); // OBJ v=0 is the bottom row
        }
        let _ = writeln!(o, "usemtl mat{}", m.material.unwrap_or(0));
        for t in m.indices.chunks_exact(3) {
            let f = |i: u32| base + i as usize;
            let _ = writeln!(o, "f {0}/{0}/{0} {1}/{1}/{1} {2}/{2}/{2}", f(t[0]), f(t[1]), f(t[2]));
            tris += 1;
        }
        base += m.positions.len();
    }
    std::fs::write(out, o)?;
    Ok(tris)
}
