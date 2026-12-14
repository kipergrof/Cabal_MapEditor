# Shadow baking (`crates/cabal-map-bake`)

The 256 x 256 colour map of each terrain block of an `.mcl` stores **colour x light, merged** (8 px per cell, DXT1). Moving a tree or reshaping terrain therefore leaves the old lighting in the picture. The baker computes the light for a map state and re-applies it.

## What the original lightmaps look like

Calibration data: 16 original `.map` sources (worlds 1-8, 13, 14, 19, 25, 26, 28-30). They store the unlit colour map and the lightmap separately (`map-format.md`), so the lightmap can be studied alone.

- The light is **`L = ambient + diffuse * max(0, N . -sun)`, minus shadows**, grey (no tint; 0 % non-grey texels in 15 of 16 worlds). `ambient` / `diffuse` are the `.map` material values (ambient 0.13-0.36, diffuse 0.70-0.81, the light's own colour is 1.0). They are **not stored in the `.mcl`**, so the baker takes them as parameters (defaults 0.16 / 0.80). A flat lit texel is `ambient + diffuse * cos(elevation-angle)`, e.g. 227 for world 1 (0.135 + 0.81 * 0.9326 = 0.890).
- `N` is the vertex normal of the height grid (central differences), interpolated across the two triangles of a cell (diagonal `(x,z)-(x+1,z+1)`, as the client's height lookup). A bilinear blend or area-weighted face normals fit measurably worse; per-cell face normals worst.
- **Terrain shadows** exist: texels hidden from the sun by higher ground fall to exactly the ambient level (`darkness = 1`), with hard edges (a softness of 0-1 px fits best; the sun disk radius is irrelevant at this resolution).
- **There are no object shadows.** Baking with the models of the map as occluders makes every world fit worse (e.g. world 28: mean abs diff 0.7 without objects, 7.9 with the models that carry the cast-shadow style bit, 34 with all). Models are lit by the client at run time. The same holds for the shipped `.mcl` files of the 2011 client and the EP39 client: texels that would be in object shadow are only 1-12 % darker than their neighbourhood (a baked shadow would be 50-70 % darker; `examples/probe.rs`).
- The sun direction in the `.map` light block is the direction in the `.mcl` header (`D3DLIGHT9.direction`). Elevations are 46-70 degrees; the light travels towards +Z (worlds 1, 4, 6, 7, 8, 13, 19, 25, 26, 28, 29), +X (2, 3, 30) or +X/+Z (5, 14).
- World 13 has an all-white lightmap (never generated), world 19 is almost white.

### Fit of the baker to the originals

Terrain-only bake (`object_shadows = false`) with the `.map`'s own light and material, whole map, against the stored lightmap. Mean absolute difference in grey levels (0-255) and correlation over all 4.2 M texels:

| world | mean abs diff | correlation | | world | mean abs diff | correlation |
|---|---|---|---|---|---|---|
| 1 | 2.00 | 0.980 | | 14 | 1.06 | 0.956 |
| 2 | 1.83 | 0.972 | | 19 | 0.50 | (flat map) |
| 3 | 1.77 | 0.979 | | 25 | 0.81 | 0.987 |
| 4 | 1.39 | 0.986 | | 26 | 1.12 | 0.969 |
| 5 | 1.21 | 0.978 | | 28 | 0.69 | 0.973 |
| 6 | 1.73 | 0.986 | | 29 | 1.08 | 0.977 |
| 7 | 1.90 | 0.977 | | 30 | 2.09 | 0.958 |
| 8 | 6.71 | 0.988 | | 13 | (white) | |

World 8 differs by a near-constant offset (its flat level is 225 where the material predicts 218). Residuals are slope-edge pixels and the sharpness of shadow edges. The `calibrate` example reproduces the table (`cargo run --release -p cabal-map-bake --example calibrate -- <world.map> <Data> <out prefix> objects=0 softness=0 samples=1 radius=0`; writes `[original | baked | difference]`).

## The baker

- Occluders: all placed meshes (entities, stepables, NPC models) transformed with the viewport's placement math (`cabal_map::place`), plus the terrain triangles of the area. Billboards, water, effects and blended / additive materials do not cast. Alpha-tested materials (leaves) cast through their texture alpha (>= 200) scaled by `foliage_opacity`. Everything goes into one BVH; one any-hit ray per sample from the texel to the sun.
- Per texel: `lit` = mean transmittance over `samples` rays jittered inside the sun disk (`sun_radius_deg`, deterministic per texel), box-blurred by `softness` texels; `L = ambient + diffuse * N.L * (1 - darkness * (1 - lit))`.
- Multi-threaded (std threads, rows pulled from an atomic counter); the result does not depend on the thread count. Cancellable, with progress.
- Whole-map speed (16 threads): 3-4 s for a 2011 map (0.9 M triangles), 3.5-4.4 s for the heavy EP39 maps (up to 3.8 M triangles, 4880 models).

## Modes

**Relight delta** (default): `colour' = colour * new_light / old_light` per texel, where `new_light` is the current map and `old_light` the light the colour map carries: the map as loaded (`Editor::original`), terrain only for original maps (`before_has_object_shadows = false`), or, after a bake in the same session, the state of that bake (a per-document history that is rolled back with undo). Texels whose light changes by less than 1 grey level are untouched. Guards: the gain is capped (`max_gain` 8) and texels whose brightest channel is below `dark_guard` (8) are not brightened (the colour is gone in the old shadow); both are reported in the statistics. This is the mode for "I moved a tree". It also repairs terrain edits: raising a hill changes slope shading and terrain shadows.

**Full bake**: `colour' = floor(unlit * light / 255)`; needs the unlit colour as a 2048 x 2048 RGB PNG or an original-editor `.map` (`unlit_map` / `unlit_png`, `--unlit-map` / `--unlit-png`, or the dialog). `.mcl` files do not contain it.

Scope: whole map, a cell rectangle, around selected entities (their footprint swept along the shadow direction), or **changes** (models present in only one of before/after, and edited height points, each with its shadow length and the blur margin). One undo step per bake.

## Limits (honest)

- The unlit colour is not in an `.mcl`. Relight is a ratio: it cannot recover detail that the old shadow crushed to black (kept dark / clamped counts in the statistics) and amplifies DXT1 noise by the gain.
- DXT1 is lossy. Only the 4 x 4 blocks that contain a changed texel are re-encoded (byte-identical elsewhere), but re-encoding a block costs one more generation of quantisation error each time it is baked. Prefer one bake of a larger edit over many small ones.
- Ambient and diffuse are not stored in the `.mcl`; a wrong guess changes the overall brightness of the baked area but not its relative result in relight mode (old and new light use the same values, the ratio cancels outside shadows).
- Because original maps have no object shadows, the first bake of an area adds the shadows of all models in scope. That is a deliberate lighting change, not a repair. Use `object_shadows = false` for a terrain-only relight that matches the originals.
- Only meshes with a readable `.ebm` under the Data folder cast; without a Data folder the baker falls back to terrain shadows and says so.
- Not verified in the game: nobody can run the client here. The light model is verified against the original lightmaps, not against how the client lights baked terrain.

## Interfaces

- GUI: Tools > Bake shadows... (mode, scope, sun from map or override, ambient/diffuse/darkness/softness/samples, overlay of the light or the change on the 2D map, Preview / Apply preview / Bake now, progress with cancel).
- MCP: `map_bake_shadows` (same parameters; `dry_run` returns statistics, `preview` adds a PNG).
- CLI: `cabal-map bake <mcl> -o <out.mcl> [--before <old.mcl>] ...` (`cabal-map bake --help`); `--before` is the state the colour maps were lit for, without it the input itself is the baseline (use `--scope whole|rect`).
