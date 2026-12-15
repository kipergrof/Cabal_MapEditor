# CABAL `.ebm` mesh format (as implemented by `crates/cabal-ebm`)

Observed on a 2011-era client and an EP39 client (3D Studio Max exporter output). Versions 0x3ED-0x3F1 parse; older documentation that lists only 0x3E8-0x3EB is outdated.

All values little-endian, packed, no padding. `datastr` = u16 length + CP949 bytes, no NUL.

## Layout

```
Header (38 B)   sign u8 (=3) | version u32 | stuff_type u8 (=1 mesh) | styles u32 | vmin f32x3 | vmax f32x3 | reserved u32
Materials       sig u32 0x41470201 | count u16 | count x Material
Bones           sig u32 0x41470203 | count u16 | count x Bone
Meshes          sig u32 0x41470202 | count u16 | count x MeshNode
Animations      sig u32 0x41470204 | count u16 | ...
```

- Material: D3DMATERIAL9 (diffuse, ambient, specular, emissive RGBA f32 + power f32 = 68 B) | texname datastr | tex_len i32 | tex bytes (embedded image file, 0 = none) | env0 u8 | dx0 f32 | dy0 f32 | tex_index1 i32 | env1 u8 | dx1 f32 | dy1 f32 | operation u32.
- Bone: name datastr | parent i32 | nodeTMInverse 4x4 f32 | parentTM 4x4 f32 (D3DXMATRIX, row vectors, translation in row 3).
- MeshNode: name datastr | nodeTMInverse (64 B) | parentTM (64 B) | parent i32 | **material id u8** | nverts u16 | nfaces u16 | **v >= 0x3F1 only: datastr "frame ext"** | then, only if nverts > 0: nverts x Vertex (pos f32x3, normal f32x3, uv f32x2 = 32 B) | nfaces x 3 x u16 | skin sig u32 0x41470205 | skin flag u16 | if flag: for each of the file's `bone count` bones: n i32 | n x u32 vertex index | n x f32 weight. Dummy nodes (nverts = 0) end after the header (material id 255).
- Animations: count == 0 -> nothing (v0x3EE: still a trailing u16, see below). Else per animation: name datastr | node count u16 | per node: name datastr | npos i32 | npos x 16 B (time, xyz) | nrot i32 | nrot x 20 B (time, xyzw). The loader consumes them and the crate skips them.
- **Version 0x3EE** stores animations as D3DX compressed sets: after the count a u16 (animated bones, written even with count 0), then per animation: name datastr | blob len i32 | blob. 48 shipped files, none with animations.
- Parsing ends exactly at EOF for 3749 of 3757 `.ebm` (see survey); `Ebm::parse` errors with `Trailing{pos,len}` otherwise.

## Versions

Client rejects `version < 0x3ED`. Features by version: 0x3EE compressed anims; 0x3F0 new animation key handling; 0x3F1 per-mesh `frame ext` string.

| version | map-referenced (of 2712) | whole Object tree (of 3757) |
|---|---|---|
| 0x3ED | 1898 | 2488 |
| 0x3EE | 21 | 48 |
| 0x3EF | 530 | 953 |
| 0x3F0 | 11 | 11 |
| 0x3F1 | 252 | 249 |
| zeroed header (corrupt, unreferenced) | 0 | 8 |

Map-referenced: 2712/2712 parse to EOF. Tree: 3749/3757; the 8 failures are all-zero-header files (1 MB, e.g. `lake_tower/MOUSE/MOUSE_BA.EBM`) that no map references and the client would reject (version 0).

## Coordinates and conventions (what the editor needs)

- **Space**: DirectX left-handed, **Y up**, +X right, +Z forward. 1 unit = 1 game unit; a map cell = 100 units (the `.mcl` entity `pos` is in the same units, X/Z ground plane). The exporter swaps Max (Z up, right-handed) to D3D with `(x, z, y)`.
- **Vertices are stored in model space already**. For a static draw the client uses the vertices as stored: world = entity TM. Bone/node `nodeTMInverse` only matters for animation: at the bind pose `nodeTMInverse * animTM(0)` is identity. So **bind pose = stored vertices**, no node transform is applied by `Ebm::static_meshes`.
- **Header scale**: `reserved` = uniform scale in percent (0 or 100 = none), becomes `m_LocalTM`. `static_meshes()` bakes it into the positions. Header and `.mcl` bounds include it. Seen: 10, 40, 110, 140, 200, 300.
- **Winding**: the exporter flips triangles to clockwise-front for the left-handed space - D3D default front face. The client never culls anyway: `D3DRS_CULLMODE = D3DCULL_NONE` globally, so `SS_TWOSIDED` is not consulted; every material reports `two_sided = true`. For a right-handed editor: negate Z (this also restores CCW-front), as `export-obj` does.
- **UV**: D3D convention, v = 0 at the top row of the image. Textures are used top row first, wrap addressing. Flip v for OpenGL-style bottom-up sampling. `export-obj` writes `1 - v`.
- **Placing** with `.mcl` entities: `world = T(pos) * R(quat xyzw) * S(scale) * model` with the quaternion/scale/pos from the entity; the stuff table only caches `vmin/vmax`. Verified against the client: the entity matrix is built with `D3DXMatrixTransformation(NULL, NULL, &scale, NULL, &quat, &pos)` = S * R(q) * T on row vectors, which is the plain `q v q*` rotation (a different quaternion matrix is used for animation keys only); the terrain height under (x, z) is added to `y` (triangle interpolation along the (x,z)-(x+1,z+1) diagonal). Evidence (`cabal-map-editor --align-report`, share of wall-triangle samples lying on a blocked cell, objects with yaw not 0/180): world 13 client 94.9 % vs yaw-flipped 80.4 %, X-mirrored 85.9 %, +90 degrees 79.8 %, shifted 1.5 cells 86.0 % (base rate of blocked cells 36.5 %); world 28 93.9 / 89.0 / 92.2 / 78.4 / 87.7 %; world 1 96.2 / 92.0 / 95.4 / 90.3 / 92.6 %.
- **Bounds**: header `vmin/vmax` equals the computed bind-pose bounds (tolerance 0.5 + 0.1%) for 3519/3749 tree files (94%) and 2610/2712 map-referenced (96%); the rest are mostly animated models (the header covers the animation sweep; e.g. `flower.EBM`) plus ~35 static map-referenced models whose header/mcl bounds are off by a few units in one coordinate (stale after a re-export, e.g. `boss/2.EBM`, `desert/f_6gak.EBM`; `Ebm::computed_bounds` is the reliable value). The `.mcl` stuff-table bounds equal the header bounds except 18/2712 (10 `Character\*` entries with the sentinel `1e10 .. -1e10` or stale values, a few stale entries); vs bind-pose computed 111 differ (the same plus animated). The client overwrites a model's `vMin/vMax` with the mcl copy and culls by it, so prefer the mcl bounds for placed objects.

## Styles and alpha

Per file (not per material). Effective styles = header styles | `SS_COLORKEYED` if any texture file name ends with `_t.<ext>`. Client behaviour:

| condition (first match) | `AlphaMode` | client state |
|---|---|---|
| `SS_RADIATING` (1<<2) | `Additive` | `SB_ALPHA`, SRCALPHA/**ONE**, z-write off (1590-1594) |
| `SS_ALPHA2` (1<<19) | `BlendColor` | SRC = SRCCOLOR (if caps), dest INVSRCALPHA, z-write off (1595-1601) |
| `SS_ALPHA` (1<<1) | `Blend` | `SB_ALPHA` SRCALPHA/INVSRCALPHA; alpha test stays enabled with ref 1, func GREATER |
| `SS_COLORKEYED` (1<<10) or `SS_ALPHATEST` (1<<15) | `AlphaTest` | `SB_NORMAL`, ALPHAREF 200, GREATER: texel alpha > 200 passes (1614) |
| else | `Opaque` | alpha test disabled (1617) |

Also: `SS_LIGHTEFFECTED` (1<<6) = D3D lighting on, else lit by vertex-baked light only; `SS_COLOREFFECTED` (1<<7) = lightmap on stage 1; `SS_NOZBUFF` (1<<20) = z test off; `SS_AUTOALPHA` (1<<18) = distance/camera fade; `SS_MAPOBJECT` (1<<17) = camera-collision object; `SS_ALWAYSANIMATION` (1<<21). Styles seen (map-referenced): mostly 0xC0/0xD0-0xDB with optional 0x400xx (AUTOALPHA) and 0x80xxx. Blended objects are sorted into separate passes by `CEntity`; the crate does not sort.

## Materials

- `texture`: index into `Ebm::textures()` (only materials with embedded data get a slot; same order). All embedded textures in the tree are **DDS** files (`DDS ` header 128 B): map-referenced: DXT1 2993 / DXT3 630 / DXT5 92 / 32 bpp 63 / 8 bpp 1; whole tree: DXT1 3687 / DXT3 1111 / DXT5 105 / 32 bpp (masks 00FF0000/0000FF00/000000FF, alpha when flagged) 396 / 8 bpp 1. Only the top mip is decoded. BMP/TGA/PNG decoders exist for completeness (the game accepts any D3DX format).
- DXT1 with c0 <= c1 has punch-through alpha (index 3 transparent). It only matters for `AlphaTest`/`Blend`; `Opaque` ignores texture alpha.
- `diffuse` etc.: D3DMATERIAL9; lighting is off for most map objects (styles 0xC0 have LIGHTEFFECTED set, so it is on for those - the rasteriser ignores lighting).
- `env0`: 1 = sphere/reflection map on stage 0, 2 = screen-distortion ("optical") material rendered in the glass pass with a vertex shader (1836). Present in the tree (24 + 4 materials), none map-referenced.
- `scroll` (dx0, dy0) / `layer2.scroll`: UV velocity in units per second, `tx = time * dx`. 86 tree materials.
- `layer2`: stage-1 texture of material `tex_index1` combined with D3DTEXTUREOP `operation` (e.g. MODULATE 4, ADDSIGNED2X 8, BLENDCURRENTALPHA 0x10); `env_map` = reflection-vector coordinates (2047-2067). Present on 472 tree materials (0 for map-referenced v0x3EE-0x3F1; 3 for v0x3ED). The rasteriser ignores it.
- Material id of a mesh outside `0..count` -> `ModelMesh::material = None`; the client would index out of bounds. Not seen in shipped data.

## `.ebs` billboards

`cabal_ebm::Billboard`: HEADERABO (38 B, sign 3, type 0, version 0x3E8/0x3E9) | texname datastr | i32 len + embedded image | f32 width | f32 height | vec3 position | vec3 rotation (degrees) | i8 style (1 cross, 2 asterisk, 3 cylinder, 4 sphere, 5 magic circle) | D3DMATERIAL9 (68 B) | i32 rows | i32 cols | i32 frames | u8 loop | f32 cycle. Geometry: unit quad x -0.5..0.5, y 0..1 in the XY plane, local TM = T(pos + (0, -0.5, 0)) * S(w, h, w) * YawPitchRoll(rot) (`SS_CENTERFLOOR` removes the -0.5); cross / asterisk add quads rotated 90 / 60 degrees about Y before the local TM; cylinder / sphere face the camera at draw time. Alpha selection is the mesh rule (`COLORKEYED` also from a `_t.` texture name).

## Other stuff kinds in map stuff tables

The client picks the class by extension; `StuffKind::from_path` mirrors it and `Ebm::load` returns `Error::Unsupported(kind)` for non-`.ebm` paths and for `.ebs`-style headers (sign 3, stuff type 0, version 0x3E8/0x3E9).

31 maps, stuff-table entries (summed over maps) / placed entity+stepable+NPC instances:

| kind | ext | entries | instances |
|---|---|---|---|
| Mesh | .ebm | 3811 | 62625 |
| Billboard | .ebs | 36 | 17207 |
| Water | .ewt | 16 | 1402 |
| Particle | .eps | 59 | 537 |
| Group | .egs | 20 | 266 |
| Fx | .efx | 455 | 3401 |
| Flock | .efk | 5 | 204 |
| Lightmap | .els | 9 | 281 |
| Glass | .gls | 6 | 442 |

Unique `.ebm` referenced: 2712 (all exist on disk). `.ech` is not referenced by any map. The `Object/Billboard/` folder holds `.ebs` sprites (130 in the tree) plus one `.ebm` (`cylinder_4.EBM`, parses as a normal mesh).

## Skeleton / skin / animation (`cabal_ebm::anim`)

Derived from the file data only; checked against the tree of a 2011-era client (3757 files, 601 with animation data, 477 with an animation that moves drawable vertices, 258 of them skinned) and an EP39 tree (9936 files, 1159 animated, 671 skinned). Map-referenced animated models: 436 (276 rigid with zero bones, 149 skinned).

- Vertices are stored in the bind pose in model space. A skin block lists per bone the vertex ids and weights (weights per vertex are normalised on use). Bone `node_tm_inverse` is the inverse of the bind world transform.
- Animation block: per clip a name and a list of node tracks (name, `i32` position keys of 16 B `time,x,y,z`, `i32` rotation keys of 20 B `time,x,y,z,w`). Tracks bind by name to a bone or a mesh node. Key times are seconds (spacing 1/15 s; clips of 2 to 25 s). Playback loops over `0..last key`.
- Pose matrix of a key = `R(conj q) * T(pos)` in the row-vector (D3DX) convention: the stored quaternion is the inverse rotation. Without the conjugate skinned characters tear apart; with it edge lengths are kept. Keys are interpolated linearly (position) and by shortest-arc slerp (rotation); a missing channel falls back to the bind transform.
- Vertex transform: `v * node_tm_inverse * world_tm(t)`; at the bind pose this is the identity. Skinned vertices blend the matrices of their bones; rigid nodes (zero bones, 276 of the map-referenced animated models) use the node's own track.
- Key space depends on the version: v0x3ED keys are relative to the parent node (2612 of 2612 bone tracks with a parent fit that, none fit world space), so `world(t) = local(t) * world(parent)(t)`, also for mesh nodes whose `parent` points at a bone or another node; v0x3EF / v0x3F1 keys are world transforms (4426 + 380 tracks fit, one does not). v0x3F0 is assumed to be world (no sample).
- Data defects that are tolerated: NaN vertices or NaN `node_tm_inverse` in a few shipped files (the node stays at its bind pose), a truncated file, and in the EP39 tree four v0x3F1 files (`lost_1_floor*` of one world) whose bone block is missing.
- `0x3EE` files carry compressed animation blobs; none with animations ships in either tree, so they are not decoded (the model draws in its bind pose).
- Not verified: the clip the original player picks (the editor uses the first clip that moves a drawable vertex) and its playback speed (taken as real time), animation of bounds (model bounds are not recomputed over the sweep).

## Effect and glass kinds

Header: the usual 38 B block (`reserved` is junk for these kinds) followed by kind specific data. `cabal_ebm::Fx` reads what the editor needs; everything else is left alone.

- `.gls` glass, 50 B: header (bounds +-500 on x / z, +-1 on y), `f32 1000`, `f32 1000`, 4 unknown bytes (`00 00 00 2a`). A plate is 1000 x 1000 units. In the maps the entity height is 0 and the plates lie on the map's reflect level (not on the terrain), in a 1000-unit grid. Maps with glass: 6 of 31.
- `.efx` (type 6, version 0x3EB, styles e.g. 0x10CC = additive): `f32`, datastr (empty in map objects), 12 B, `u16` key count, datastr main file (path relative to the data folder, normally an `.ebm` in `object\object\object_fx`), then key structs that are not decoded (the stride varies). The editor draws the main file with the header's blend bits.
- `.eps` particle / `.els` lightmap: header, datastr name, `i32` length + embedded DDS texture, parameters (not decoded). Drawn as a textured quad (crossed vertical quads for particles, a horizontal one for lightmaps).
- `.egs` group / `.efk` flock: member paths are found by scanning length-prefixed strings; the editor draws up to 6 members. `.mfx` is a header followed by a datastr `.ebm` path.
- Blend rule from the styles: RADIATING = additive, ALPHA2 = blend colour, ALPHA = alpha blend, COLORKEYED / ALPHATEST = alpha test, else opaque (`AlphaMode::from_styles`).
- Not decoded: emitter parameters, effect key structs, glass tint / refraction. Glass is a fixed translucent blue-white quad.

## Known unsupported / unverified

- `layer2` blending, env/reflection and distortion materials, lightmap stage, lighting, fog, particle simulation, 0x3EE compressed animation.
- Mip levels > 0 and cube/volume DDS; JPEG textures (none exist).
- Model bounds of animated models are not recomputed over the animation sweep.
- No writer; the crate is read-only.

## Tooling

`cargo run --release --bin ebm -- info|survey|render|export-obj` (see `crates/cabal-ebm`).
