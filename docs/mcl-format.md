# CABAL `.mcl` map format (as implemented by `crates/cabal-map`)

Verified on a 2011-era client (versions 0x3ED, 0x3EE, 0x3EF) and an EP39 client (98 maps, all three versions): every file round-trips byte-exactly through `Mcl::parse` / `Mcl::serialize`.

All values little-endian. String = u16 length + CP949 bytes (no NUL). Bool = u32.

## Section order

| # | Section | Layout |
|---|---|---|
| 1 | header | u32 version; u32 md5 field; i32 MapStyle; **u32 flag (version >= 0x3EE only)**; f32 ReflectLevel (water/glass plane Y); D3DLIGHT9 104 B; f32 FogStart; f32 FogEnd; u32 FogColor. 132 B (0x3ED) / 136 B (0x3EE+) |
| 2 | env objects | i32 n; n x { string model, f32 minTime, f32 maxTime, i32 frequency, u32 autoIntensity } |
| 3 | map textures | i32 n; n x { i32 size; DDS bytes (DXT1, typically 128x128, no mips); size 0 = NULL } |
| 4 | terrain | i32 count (always 1); i32 indexX; i32 indexZ; f32 height[257][257] (x-major, `[x*257+z]`); u32 attr[256][256] (`[cx*256+cz]`) |
| 5 | colour maps | 64 x { i32 size; DDS }. 256x256 DXT1, 32896 B, no mips (8 px per cell). Index j = bx*8+bz |
| 6 | terrain meshes | 64 blocks (j = bx*8+bz): vMin(3f) vMax(3f), then Mesh1 (PCT, sparse detail layer) and Mesh2 (PT, base layer covering every cell) |
| 7 | stuffs | i32 n; n x { string model path (relative to `Data\Object\`: `Object\boss\x.EBM` is the file `Data\Object\Object\boss\x.EBM`), vMin 3f, vMax 3f } - the model table with local bounds, not placements |
| 8 | NPCs | i32 n; n x { string name, pos 3f, quat 4f, scale 3f, i32 stuffIdx, u32 type, i32 tag, i32 id } |
| 9 | stepables | i32 n; n x { pos, quat, scale, i32 stuffIdx } (44 B) |
| 10 | warps | i32 n; n x { RECT 4 x i32, i32 target (low16 world, high16 index) } (20 B) |
| 11 | entities | i32 n; n x { pos, quat, scale, i32 stuffIdx [, u8 flag if version >= 0x3EF, always 0] } (44 / 45 B). Y is relative to the terrain height at (x, z) (except water/glass) |
| 12 | mobs | i32 n; n x i32 mob code (the client reads and discards them) |
| 13 | sound map | u8[256*256] |
| 14 | ambience map | u8[256*256] |
| 15 | ambience sets | i32 n; n x { i32 m; m x { string file, f32 ratio } } |
| 16 | water | u32 operation, u32 colour, f32 bump scale, f32 speed (16 B). Normally the end of the file; a tail of up to 16 bytes (reported: 1 byte, origin unknown) is kept and written back |

Mesh = u32 exists; if non-zero: i32 faces, i32 verts, verts[] (PCT 24 B = xyz, u32 diffuse, uv; PT 20 B = xyz, uv), u16 idx[3*faces], u32 faceAttr[faces], i32 texCount, i32 texIdx[texCount].
- Vertex positions are world-absolute in the file.
- faceAttr = global texture id (section 3); texIdx = the distinct set of ids used by the mesh.
- PCT diffuse carries the blend alpha (byte 0, all four bytes equal): see "Ground look". Lighting comes from the colour map.

## Ground look

What the 3D viewport and `cabal-map render --ground` draw (`crates/cabal-map/src/ground.rs`):

- Per cell, `tile1` = the Mesh1 face texture (absent in most cells) and `tile2` = the Mesh2 face texture. Texture ids index section 3.
- Each Mesh1 vertex carries an alpha byte in its diffuse. It is the weight of **tile2**: 0 = tile1 only, 255 = tile2 only; the colour is `lerp(tile1, tile2, alpha/255)` with the alpha interpolated over the cell. Evidence from the data (worlds of both clients): along the edge of a blended patch, the neighbouring tile2-only cell uses tile2's texture where the edge alpha is 255 and tile1's texture where it is 0 (e.g. 8217 vs 90 and 15568 vs 173 edges in one map, other maps alike). Cells without a Mesh1 face show tile2 only.
- Vertex UVs are used as stored (units = texture repeats): `(x, 32 - z)` in cell units of the block for CoordSize 1 and `(x/2, 32.5 - z/2)` for CoordSize 2; textures wrap. Each cell's four corner UVs are read back from its two triangles, so no scale is assumed.
- Map textures are DXT1 (128, 256 or 512 px, no mips); mip chains are generated on load.
- Colour map combine (default): `result = clamp(tile * colourmap * 2)`, i.e. D3DTOP_MODULATE2X (0x80 is neutral); `--ground-combine addsigned` gives `tile + (colourmap - 0.5)`. Both are inferences from the data, not read from the client. Measured on 39 shipped maps (ground pixels): add-signed pushes 16 % of the pixels to black (up to 20-47 % on shadowed maps, destroying the texture there), modulate-by-two 4.8 % (0-5 % on the same maps); on bright maps the two give similar means, modulate-by-two with a little more contrast. A baked light map that erases the ground texture in shadow is unlikely to be intended, hence modulate-by-two. Plain modulate (`tile * colourmap`) would make every map dark: colour maps average 0.28-0.44 luminance and at most 6 % of the cells exceed 0.75, while a sand map with a 0.51 mean tile and a 0.39 mean colour map gives 0.41 (add-signed) vs 0.20 (modulate). The averages of modulate-by-two and add-signed are similar.
- Cells whose faces use a NULL / non-DXT1 texture, or whose mesh does not map onto the cell grid, fall back to the colour map alone. In the 2011-era client 49 blocks (world 19) do; in an EP39 client 177 blocks (worlds 19, 66, 67) do.

## Texture brush

`cabal_map::paint_tex` edits the ground on the grid model of `terrain_mesh`: the touched blocks (plus the neighbours a shared corner alpha reaches) are extracted into tile1 / tile2 / corner alpha, edited and regenerated. Untouched blocks keep their bytes; a block whose faces are not plain grid-cell triangles (or disagree on a cell's texture) is skipped. Weights: a cell is painted when its centre lies inside the brush; a corner's weight is `clamp((R + 0.75 - d) / (falloff * (R + 0.75)), 0, 1)` (R = radius in cells, d = distance of the corner to the brush centre) times strength.

- Layer 1: tile1 = texture on the painted cells, corner alpha moves toward 0 (tile1 shows) by the weight. A corner with no detail cell around it counts as alpha 255 (only the base is visible there), so a soft edge fades out into the base.
- Layer 2: tile2 = texture; corner alpha of existing detail moves toward 255.
- Alpha: corner alpha of existing detail cells moves toward the target. Erase: tile1 = none.
- Face layers store texture ids in one byte, so added textures get ids <= 255 (appended, no slot is reused); an added texture is stored as DXT1 DDS with a full mip chain. The table size is part of the client-checked bytes [40,552); painting is not.

## Water

Water is not a mesh in the `.mcl`. It is made of three things:

- **Tiles (certain):** stuff-table entries with the extension `.ewt` (the files on disk are 1-byte placeholders; the size comes from the stuff bounds, always `[0,-55,0]..[1600,-45,1600]`). Every entity that references one is a 1600 x 1600 tile (times its scale) whose origin corner is the entity position; entity Y is 0. Maps place 6 to ~290 tiles, some partly outside the 256x256-cell area, a few with scales around 0.7-1.4; tiles may overlap. `cabal_map::water::Water::of` turns them into world rectangles (rotation applied to the footprint).
- **Level (high confidence, not provable without the client):** header `ReflectLevel` is the world Y of the water plane (the original editor forces water stuff to `BaseY = ReflectLevel, PosY = 0`). On the shipped maps the tiles cover terrain that lies mostly below that level, and the drawn shore line follows the shore visible in the baked colour maps.
- **Parameters (layout certain, meaning partly unknown):** the last 16 bytes: `u32 operation` (0 on maps without water, 4 or 8 on sea maps; looks like a D3DTEXTUREOP), `u32 colour` (`0xAARRGGBB` tint; many values are near white, so it is probably modulated with a water texture that is not part of the data), `f32 bump scale`, `f32 speed`. The editor uses the colour as a tint, the speed for the surface animation, and keeps operation and bump as stored.

`.gls` (glass) stuff shares the reflect plane but is not treated as water. A map without `.ewt` entities has no water even when the parameters are set.

## Environment

Survey of both clients (31 maps of a 2011-era client, 98 of an EP39 client; `crates/cabal-map/tests/environment.rs` re-checks it with `CABAL_DATA`). "Used" = what the editor's Game lighting mode reads (`cabal_map::env`).

| Field | Finding | Certainty | Used |
|---|---|---|---|
| Light type | 3 (directional) on all 129 maps | certain | yes (other value = unusable light) |
| Light direction | unit vector, y < 0 (pointing down) on all 129 maps, mostly one of ~10 presets (e.g. `0,-0.93,0.36`) | certain it is the sun direction; the handedness follows the game's left-handed world, so it is applied as stored | yes |
| Diffuse | 1.0 on 119 maps, 0.61 on 9 (stadium / arena maps), 0.5 on 1 | meaning certain, scale uncertain | yes (colour of the sun) |
| Specular | 1.0 on 120 maps, 0.69 on 9 (the same ones as the 0.61 diffuse); the alpha slot holds denormal garbage | not visibly used | no |
| Ambient | 1.0 on 126 maps, 0.97-0.99 on 3: a placeholder, not a real ambient | placeholder, certain | no: default 0.5 used, and the UI says so |
| Position, range, falloff, attenuation, theta, phi | zero or denormal garbage (uninitialised memory in a directional light) | garbage, certain | no |
| FogStart / FogEnd | both 0 on 102 of 129 maps (fog off); otherwise real ranges 1000..19000 (a few `10 .. 100000`, `100 .. 10000`) | range semantics assumed (D3D linear fog, world units) | yes when `0 <= start < end <= 1e6` |
| FogColor | RGB is meaningful (snow `C2ECFA`, desert `D69E61`, dungeon `1E1408`); the alpha byte is `FF` on most maps and `00` on 28 with an otherwise valid colour, so it is ignored; `00000000` = unset | RGB certain | yes (fog, horizon, background) |
| MapStyle | 0 / 1; 1 = indoor / dungeon-like (no sky texture on 22 of 24 such maps) | strong correlation, meaning not proven | no |
| env flag (>= 0x3EE) | 0 or 1, unknown | unknown | no |
| ReflectLevel | water plane Y, see Water | high | water only |

Env objects (section 2): `{name, minTime, maxTime, frequency, autoIntensity}`. They are **not** the sky. Of 183 entries 72 are particle/effect files (`.efx`, `.eps`: snow blowing, desert wind, rain, fog, falling leaves), 65 are models (`.ebm`, `.ebs`: a character or a prop), 4 are water tiles and 42 are empty strings (placeholders, ignored by the editor). The times and frequency look like a random spawn schedule of the effect (`0/0/1` on 122 entries, `50/50/1`, `50/50/5`, `80/100/90` with `autoIntensity` 255 are the other common ones). The editor shows and edits them but does not draw them.

### Sky

A map's sky is chosen **by file name**: `Data\ENV\<map file stem>.dds` (`world_01.mcl` -> `world_01.dds`, `world_01_vl.mcl` -> `world_01_vl.dds`; the extension case varies, `world_59.DDS` exists). No field of the `.mcl` names it. In the 2011-era client 15 maps have a sky texture and 16 have a 1x1 placeholder file; in the EP39 client 73 of 98 have one, 20 a placeholder and 5 no file. A 1x1 file or a missing file means no sky (indoor maps, `MapStyle` 1 on 22 of 24); the editor then builds a gradient from the fog colour.

Texture format: 1024 x 1024, either uncompressed (BGR 24 or BGRA 32), DXT1 or DXT3 (EP39 files have a mip chain; only the top level is read). Layout (verified by looking at the images): a half cube, unfolded as a cross: the **up face** is the centre 512 x 512 square (x 256..768, y 256..768); the four **side faces** are 512 x 256 strips above, below, left and right of it, and the strip's outer edge (image border) is the horizon. The strips are continuous with the centre square along the shared edge. Which strip is which compass side and whether the whole sky is mirrored cannot be told from the data; the editor uses the plain unfolding (certain for continuity, a guess for orientation).

EP39 only: `EnvironmentSetting.enc` (deflate + 4-byte xor, XML) has a `fog_color_setting` table (world id -> reference -> ARGB, 40 references) that looks like a per-world runtime fog colour override, next to per-world camera tables. Its colours agree in hue with the map's FogColor on the first worlds (e.g. world 1: map `C2ECFA`, table `B1C0C9`) but differ in value, and on later worlds they differ entirely, so it is not applied by the editor. Whether the game takes the fog colour from the table or from the map is unverified.

What the Game lighting mode draws (all of it a plausible reconstruction, not a verified copy of the game): the sky box around the camera (no depth write, drawn first), linear fog with the map's colour and range on terrain, models and water (the range is multiplied by a factor for the free camera: x1 = the game's range, default x4), the background in the fog colour, and `ambient + diffuse * max(N.L, 0)` on models with `ambient` = the stored value when informative else 0.5 and `diffuse` = stored diffuse scaled by `1 - ambient`. Terrain gets fog and sky only: its colour map already carries the baked ambient + diffuse * N.L, so no second light is applied. Blended and additive model parts fade out into the fog instead of tinting.

## Versions

0x3ED base. 0x3EE: +u32 after MapStyle. 0x3EF: additionally +1 byte per entity record.

## Geometry and indexing

- Cell = 100 units, block = 32x32 cells = 3200 units, 8x8 blocks = 256x256 cells = 25600 units. Block `bx = x/3200`, `bz = z/3200`. The height grid has 257 corner points; block j covers `[bx*32..bx*32+32][bz*32..bz*32+32]` inclusive (edges shared).
- Terrain mesh vertices sit on the grid points, but their Y is the visual layer, not the stored grid: see "Height layers".
- Cell attribute bits: 0x01 blocked, 0x02 no-battle, 0x04 town, 0x08 low attack, 0x10 high attack. Walkability uses the attribute grid only, not heights or object geometry.

## Height layers

A map has two height layers on the same 257x257 grid:

| Layer | Stored in | Meaning |
|---|---|---|
| visual surface ("Heightmap1") | Y of the terrain mesh vertices | the ground that is drawn; houses stand on it |
| step / collision layer ("Heightmap2") | the section 4 `height` grid | what the client adds to an entity's Y and what a character stands on; equal to the visual layer except where a stepable object (house floor, stairs, roof, bridge) raised it to the object's surface |

Measured on all maps (31 of a 2011-era client, 98 of an EP39 client), at every grid point that has a mesh vertex (2,046,452 and 6,223,227 points):

- Mesh1 and Mesh2 agree on the Y of every shared grid point (0 disagreements).
- Step layer != visual layer at 171,823 points (30 maps) and 840,767 points (96 maps); it is above the visual layer at all but 1 point in each client. The raise ranges from a few units (stairs) to hundreds (roofs, bridges, cliff objects) and follows the stepable footprints, so drawing the stored grid makes the ground rise as vertical walls around buildings.
- Entities: Y is relative to the step layer, but objects rest on the visual layer. Among the entities with a step raise of 30 or more under them, `Y + step` is within 20 units of the visual surface for 1,334 of 2,931 (2011-era client) while `|Y| < 20` holds for 429; 6,096 vs 3,390 of 17,825 on EP39.
- The lightmap calibration test (`cabal-map-bake`, `CABAL_MAP_SAMPLES`) reproduces the shipped lightmaps from the `.map` Heightmap1, i.e. the visual layer.

Rule for code (`cabal_map::surface::Surface` is the visual layer, `Mcl::height` / `place::client_height` the step layer):

| Consumer | Layer |
|---|---|
| 3D ground vertices and normals, 2D height shading, `--kind heightmap`, water-below-ground tint | visual |
| ray vs ground (picking, click-to-place, ghost), "snap to ground" (relative Y = `-step`), floating / buried checks | visual |
| height brush, flatten, smooth, `set_grid`, height read-outs | edit the visual layer; the step layer moves by the same amount, so the raise is kept |
| entity world position (`Y + height`), NPC / spawn markers, walk mode, minimap object placement, blocking raster of the auto-fill | step layer |
| lightmap bake (terrain light and shadows) | visual |
| `.map` export / import | Heightmap1 = visual, Heightmap2 = step layer (see `map-format.md`) |
| new-map generator | both layers equal |

Unchanged maps still save byte-identical: nothing rewrites either layer unless a height tool runs. Layers > "Step / collision height (3D)" outlines the cells where the step layer lies above the drawn ground.

## Terrain meshes (what the generator writes)

`cabal_map::terrain_mesh` rebuilds the meshes of a block from per-cell data: tile1 (detail), tile2 (base), a vertex alpha grid and the height grid. Rules, all measured on the shipped maps:

- Mesh2 (base, PT) has two triangles for every cell with a tile2 texture; a full block is 33x33 = 1089 vertices and 2048 faces. Mesh1 (detail, PCT) has faces only where tile1 is set; a block without any has `exists = 0` and no further data (otherwise `exists = 0xFFFFFFFF`).
- Cell (x0..x1, z0..z1) = triangles (x0,z0) (x1,z1) (x1,z0) and (x0,z0) (x0,z1) (x1,z1): always the same diagonal, as the height interpolation assumes.
- Vertex Y is the height grid value at that corner. Vertices are shared between faces of the same texture; a corner used by two textures exists once per texture (the attribute sort of the original pipeline leaves it that way). Faces are grouped by texture id, `texIdx` is the set of ids in use.
- Mesh1 diffuse = the corner's alpha (weight of tile2/base, see "Ground look") in all four bytes.
- UV (block-local cell coordinates lx, lz = 0..32): CoordSize 2 = (lx/2, 32.5 - lz/2), one texture repeat per 2x2 cells. This holds for every face of all 129 verified maps. CoordSize 1 = (lx, 32 - lz) is the original editor's alternative and never occurs in shipped data.
- Block bounds `vMin`/`vMax` = bounding box of all vertices of both meshes; all zero for a block without faces.
- Not reproduced: the vertex and face *order* of the shipped files (a vertex-cache optimiser output). The generated order is cell order. Byte-identical blocks therefore only occur when the geometry is trivial (151 of 8256 blocks).

Verification (`mesh_regeneration_matches_real_maps`, needs `CABAL_DATA`): tile layers, alpha and heights are read back from the meshes of each real map and the meshes are regenerated. Compared order-independently (vertex multiset, triangle multiset with texture, texture set, existence): **8256 of 8256 blocks equal** (31 maps of a 2011-era client, 98 of an EP39 client). Block bounds equal in all but 6 blocks of 4 maps, where the stored Y range is stale relative to the file's own vertices. The `.map -> .mcl` forward model in `cabal-mapfile` produces the same result from a converted `.map` (checked on 7 worlds).

## New maps

`Mcl::new_empty` (library), `cabal-map new`, MCP `map_new` and File > New map... build a flat map:

| Part | Value | Basis |
|---|---|---|
| size | 256x256 cells, 64 blocks, 257x257 height grid, index (0,0), terrain count 1 | fixed by the format; every shipped map is this size |
| heights / attr | one chosen height / all walkable (optional blocked outer ring = attr 1) | |
| terrain meshes | generator above, base texture on every cell, no detail layer | measured |
| textures | `[NULL]` + donor textures + image files (DXT1, full mip chain, header as in shipped textures); no source = generated grass | measured |
| colour maps | 64 identical 256x256 DXT1 images, no mips, every pixel RGB565 0x8410 | measured, see below |
| env objects | one entry: empty name, times 0, frequency 1, intensity 0 | the most common entry (22 of 129 maps) |
| light | directional, diffuse/specular/ambient white, direction (0.41, -0.91, 0); unused fields 0 | shipped lights are the same up to uninitialised struct padding |
| fog | start 0, end 0, colour 0xFFC2ECFA | all shipped maps have 0/0; colour is arbitrary |
| stuffs, NPCs, stepables, warps, entities, mob codes, ambience sets | empty | |
| sound / ambience maps | all 0 | |
| header md5 | computed on save from the file name | as for edited maps |

Neutral colour map. The colour map is the baked light and colour; the game multiplies it with the ground texture. In shipped maps the values on plainly lit ground sit between 88 and 176 (medians of whole maps: 90-160, e.g. 152/144/128, 152/176/176, 128/128/128), never near white, and three EP39 maps are 99% / 70% / 69% a single value that decodes to (131,129,131) = RGB565 `0x8410` (the DXT1 block `10 84 10 84 00 00 00 00`). That value is the unlit "no change" colour: half range, i.e. the stage works like MODULATE2X (texture x colour x 2) and 0x8410 leaves the texture as it is. Add-signed agrees on the neutral point (0x80), so a new map looks the same under both. Writing white (255) instead would double the brightness.

Fields whose value had to be guessed (no shipped map pins them; test in the game): reflect level (water plane height; set to height - 50), water block (operation 4, colour 0, bump 0.1, speed 0.04; shipped colour fields are uninitialised noise), fog colour, light direction, the single empty env object, and the whole file being accepted by the client (it also needs an `xdata.enc` entry for bytes [40, 552)). Loading a generated map in the real client has not been tested.

Server walk map: `Tmap::new_empty(attr)` needs no template. Each tile record is a context (0, tile, tx, ty, 0, 1; tile = ty*16+tx), nine neighbour lists of tile ids (3x3 neighbourhood; W, E, N, S edge strips; NW, NE, SW, SE corners; each count + ids + a trailing copy of the count in a 648-byte slot) and 256 cell dwords. Headers and lists are identical to 9 shipped tmaps byte for byte (`real_tmap_layout_matches_when_a_sample_is_given`, `CABAL_TMAP_DIR`).

## Checksums

- Header u32 at +4: written by the original editor: `m = md5(file with bytes 4..8 zeroed)`; `v = m0^m1^m2^m3 ^ n0^n1^n2^n3` where `n = md5(lowercase file name)`. The client reads and ignores it. `md5_field` reproduces the stored value on every verified file.
- The client verifies bytes [40, 552) of each map file against an entry in its `xdata.enc`. That block holds the light/fog fields, the env objects and the start of the first texture, so edits to height, attributes, meshes, stuffs or entities leave it unchanged; changing env objects, the first texture or the header size requires regenerating the checksum entry. The editor warns when the block changed.

## Server relation

The server reads the walk map `worldN-tmap.bin`, not the `.mcl`: per 16x16-cell tile one dword per cell, `(v << 24) | (0x10 * popcount(v & 7))` with v = the cell value; the blocked flag is `0x01000000`. After editing attributes, export a synced tmap from a base tmap you own (`Export server tmap...`, `export-tmap`, or `map_save` with `tmap_base`).
