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
| 16 | water | u32 operation, u32 colour, f32 bump scale, f32 speed (16 B). End of file, no trailing bytes |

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
- Colour map combine: `result = clamp(tile + (colourmap - 0.5))`, i.e. D3DTOP_ADDSIGNED (0x80 is neutral). Plain modulate (`tile * colourmap`) would make every map dark: colour maps average 0.28-0.44 luminance and at most 6 % of the cells exceed 0.75, while a sand map with a 0.51 mean tile and a 0.39 mean colour map gives 0.41 (add-signed) vs 0.20 (modulate). Modulate-by-two gives about the same averages as add-signed, so the data alone cannot rule it out.
- Cells whose faces use a NULL / non-DXT1 texture, or whose mesh does not map onto the cell grid, fall back to the colour map alone. In the 2011-era client 49 blocks (world 19) do; in an EP39 client 177 blocks (worlds 19, 66, 67) do.

## Water

Water is not a mesh in the `.mcl`. It is made of three things:

- **Tiles (certain):** stuff-table entries with the extension `.ewt` (the files on disk are 1-byte placeholders; the size comes from the stuff bounds, always `[0,-55,0]..[1600,-45,1600]`). Every entity that references one is a 1600 x 1600 tile (times its scale) whose origin corner is the entity position; entity Y is 0. Maps place 6 to ~290 tiles, some partly outside the 256x256-cell area, a few with scales around 0.7-1.4; tiles may overlap. `cabal_map::water::Water::of` turns them into world rectangles (rotation applied to the footprint).
- **Level (high confidence, not provable without the client):** header `ReflectLevel` is the world Y of the water plane (the original editor forces water stuff to `BaseY = ReflectLevel, PosY = 0`). On the shipped maps the tiles cover terrain that lies mostly below that level, and the drawn shore line follows the shore visible in the baked colour maps.
- **Parameters (layout certain, meaning partly unknown):** the last 16 bytes: `u32 operation` (0 on maps without water, 4 or 8 on sea maps; looks like a D3DTEXTUREOP), `u32 colour` (`0xAARRGGBB` tint; many values are near white, so it is probably modulated with a water texture that is not part of the data), `f32 bump scale`, `f32 speed`. The editor uses the colour as a tint, the speed for the surface animation, and keeps operation and bump as stored.

`.gls` (glass) stuff shares the reflect plane but is not treated as water. A map without `.ewt` entities has no water even when the parameters are set.

## Versions

0x3ED base. 0x3EE: +u32 after MapStyle. 0x3EF: additionally +1 byte per entity record.

## Geometry and indexing

- Cell = 100 units, block = 32x32 cells = 3200 units, 8x8 blocks = 256x256 cells = 25600 units. Block `bx = x/3200`, `bz = z/3200`. The height grid has 257 corner points; block j covers `[bx*32..bx*32+32][bz*32..bz*32+32]` inclusive (edges shared).
- Terrain mesh vertices are the height-grid samples; the mesh is derived from the height field plus the per-face texture.
- Cell attribute bits: 0x01 blocked, 0x02 no-battle, 0x04 town, 0x08 low attack, 0x10 high attack. Walkability uses the attribute grid only, not heights or object geometry.

## Checksums

- Header u32 at +4: written by the original editor: `m = md5(file with bytes 4..8 zeroed)`; `v = m0^m1^m2^m3 ^ n0^n1^n2^n3` where `n = md5(lowercase file name)`. The client reads and ignores it. `md5_field` reproduces the stored value on every verified file.
- The client verifies bytes [40, 552) of each map file against an entry in its `xdata.enc`. That block holds the light/fog fields, the env objects and the start of the first texture, so edits to height, attributes, meshes, stuffs or entities leave it unchanged; changing env objects, the first texture or the header size requires regenerating the checksum entry. The editor warns when the block changed.

## Server relation

The server reads the walk map `worldN-tmap.bin`, not the `.mcl`: per 16x16-cell tile one dword per cell, `(v << 24) | (0x10 * popcount(v & 7))` with v = the cell value; the blocked flag is `0x01000000`. After editing attributes, export a synced tmap from a base tmap you own (`Export server tmap...`, `export-tmap`, or `map_save` with `tmap_base`).
