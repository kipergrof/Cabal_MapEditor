# Auto-fill walkability: algorithm and calibration

## Algorithm

1. For every entity the `.ebm` static meshes (header scale applied) are placed with `cabal_map::place::place_point`, the same transform the viewport uses (`p * S * R(q) + T`, terrain height under the entity added to Y).
2. Each triangle is sampled on a barycentric lattice (spacing 5 units) so that a surface leaves a sample in every 12.5-unit bin it crosses. Sampling the surface rather than its ground projection keeps thin vertical walls, whose projection is a line, from vanishing.
3. A sample counts when its height above the terrain **at that sample** lies in the band `[band_lo, band_hi]`. Overhead arches and roofs (above the band) and flat decals (below it) are ignored.
4. Every 100-unit cell is divided into 8x8 bins; the cell's coverage is the share of bins with at least one counted sample (union over all entities). A cell is proposed when coverage `>= min_cover`.
5. Optional pocket fill: uncovered 4-connected regions that do not touch the map border and have at most `fill_max` cells are proposed too (inside of buildings and of rock masses whose surface is above the band).
6. Models that are not solid meshes (billboards, particles, water, fx, glass, ...) and models that fail to load are skipped and reported. Name patterns (`include` / `exclude`) and the blend class of a model (`skip_blend`, `skip_additive`, `skip_alpha_test`) filter further.

Apply sets or clears only attribute bit 0x01, inside one undo stroke. A rect scope still uses entities up to 24 cells outside the rect so that walls next to it count; an entity scope uses the cells the entities' geometry touches as the region.

## Calibration

The blocked cells of the shipped maps were made by hand, so they are the reference. `cabal-map autofill <mcl> --compare` scores a proposal against them, `--sweep` scores band x coverage x fill combinations, `--per-model` lists disagreements per model, `--render` writes a picture. Terrain cliffs and map borders are blocked for other reasons, so only cells near entities are judged:

- **flat** (headline): within 2 cells of any in-band geometry of any solid model and with a corner height range of at most 60 units.
- **band**: the same without the flatness condition.
- **touch**: within 2 cells of any geometry of any solid model, at any height (the loosest region).

The judged region always uses every solid model, whatever the filters, so excluding a model shows up as lost recall. Several maps are byte-identical in both clients (world 01, 03, 08, 10, 20, 30); the sweep below includes them from both sides, the per-map tables use maps that differ or are unique.

### Parameter sweep

Mean F1 over 12 maps (2011-era world 01-06, EP39 world 01, 03, 05, 08, 20, 30), region flat, all models kept:

| band | min coverage | fill | F1 |
|---|---|---|---|
| 20 .. 1000 | 0.10 | 30 | 0.769 (best) |
| 20 .. 600 | 0.10 | 100 | 0.768 |
| 20 .. 400 | 0.10 | 30 | 0.756 (default) |
| 20 .. 400 | 0.25 | 30 | 0.736 |
| 20 .. 250 | 0.25 | 30 | 0.696 |
| 20 .. 250 | 0.25 | 0 | 0.680 |

Higher bands keep winning because trees and rocks are blocked as a whole. The default stops at 400 units, roughly 2.5 player heights, so overhead structures stay open; a band up to 1000 gains 0.013 F1 but would block passages under arches.

Model classes (same maps, defaults otherwise): keeping blended models (trees and rocks are often flagged alpha-blended for their foliage cards while having solid trunks) raises F1 from 0.62 to 0.78 compared with skipping them; keeping additive models (many are solid scenery) from 0.75 to 0.78; skipping alpha-tested models drops F1 to 0.68. Excluding grass meshes (`grass`, Korean `pul`) adds precision (+0.02) for -0.01 recall (F1 +0.006), hence the default exclude list.

### Defaults on 12 maps

band 20 .. 400, min coverage 0.10, fill 30, nothing skipped but grass. Precision / recall (/ F1) per map and region:

| map | entities used | flat | band | touch |
|---|---|---|---|---|
| 2011 world 02 | 2436 | 0.70 / 0.77 / 0.73 | 0.74 / 0.55 | 0.74 / 0.52 |
| 2011 world 04 | 2389 | 0.65 / 0.65 / 0.65 | 0.74 / 0.51 | 0.74 / 0.47 |
| 2011 world 05 | 2232 | 0.87 / 0.76 / 0.81 | 0.90 / 0.63 | 0.90 / 0.60 |
| 2011 world 06 | 2083 | 0.78 / 0.66 / 0.72 | 0.84 / 0.55 | 0.84 / 0.53 |
| 2011 world 07 | 4034 | 0.71 / 0.81 / 0.76 | 0.79 / 0.65 | 0.79 / 0.62 |
| 2011 world 09 | 2796 | 0.94 / 0.74 / 0.83 | 0.96 / 0.67 | 0.96 / 0.64 |
| EP39 world 05 | 2234 | 0.87 / 0.77 / 0.81 | 0.90 / 0.63 | 0.90 / 0.60 |
| EP39 world 40 | 60 | 0.98 / 0.46 / 0.62 | 0.98 / 0.46 | 0.98 / 0.42 |
| EP39 world 50 | 7479 | 0.83 / 0.89 / 0.86 | 0.91 / 0.70 | 0.91 / 0.67 |
| EP39 world 60 | 7253 | 0.85 / 0.83 / 0.84 | 0.91 / 0.70 | 0.91 / 0.67 |
| EP39 world 70 | 849 | 0.93 / 0.89 / 0.91 | 0.93 / 0.90 | 0.93 / 0.85 |
| EP39 world 80 | 3595 | 0.83 / 0.82 / 0.83 | 0.88 / 0.60 | 0.88 / 0.56 |

Means: flat P 0.83, R 0.76, F1 0.78 (2011-era 0.78 / 0.73 / 0.75, EP39 0.88 / 0.78 / 0.81); band P 0.87, R 0.63; touch P 0.87, R 0.60. World 40 is a model-poor map, so its blocked cells are mostly not model-driven.

Reading the numbers honestly: when the models say "blocked", the designers agree 83-87% of the time. They block 60-76% of what is near a model; the remainder is mostly margin the designers added around forests and rocks, terrain-driven blocking, and invisible blockers that have no geometry at all. The proposal is a good starting point, not a replacement for painting.

### Where it disagrees (per model kind)

- **Trees** are the main false-positive source (`n_tree*`, `n_darktree*`, `3d_tree*`, `f_snowtree*`): the crown lies inside the 20 .. 400 band and covers more cells than the cells the designers blocked around the trunk. Excluding them, or a lower `band_hi`, trades recall for precision per map.
- **Pumpkins, lotus, small decor** (`pumpkin*`, `f_lotus*`, `s_pum_namu`) are walkable in the reference but solid geometry here.
- **Missed**: stones and ice rocks (`n_stone*`, `f_icestone*`, `lake_stone*`), rails, small field buildings and gate pieces (`f_snowplan*`, `f_deco*`, `f_fieldhouse*`): the designers blocked a wider footprint than the mesh covers. Nothing at all is predicted for pure blockers (`dark_box`: a model with no geometry in the band).
- Arcs of walls drawn diagonally leave 1-cell steps in the reference that the proposal fills slightly differently.

Not verified: server behaviour with proposed cells (the server tmap export is the existing `Export server tmap` path) and the GUI dialog against real maps beyond the headless pictures.
