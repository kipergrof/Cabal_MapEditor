# Placement patterns learned from maps (`cabal-patterns`)

`cabal-patterns` measures how the shipped maps are built: terrain, walkable structure, the playable border, the ground textures and object placement. Every map gets a compact JSON profile; a set of maps gets a merged profile of usual ranges, area templates and placement rules. On top of that: a search for similar places, a style score with plain-language findings and a copy guard. There is no generator; the profile is meant as the target and the check for one.

Entry points: `cabal-map patterns scan|profile|similar|score|validate` and the MCP tools `patterns_style`, `patterns_similar`, `patterns_score`. The crate has no GUI dependency.

## Units

1 cell = 100 world units, 256x256 cells per map, rects `[x0,z0,x1,z1]` inclusive. Heights in world units, slopes in degrees, shares 0..1, densities in models per 100 cells. Ranges are `p10..p90` with the median, over the learned maps (or over windows for templates).

## What is measured

### Terrain

The visual ground (terrain mesh surface, not the step layer) is sampled per cell. Each cell gets one landform:

| Landform | Rule |
|---|---|
| cliff | slope >= 40 deg |
| ridge / valley / hill | slope 8..40 deg: ridge if the cell is >= 60 units above the 13x13-cell mean, valley if >= 60 below, else hill |
| basin | flat (< 8 deg) and the ground rises by > 150 units within 20 cells in at least 7 of 8 directions |
| valley (flat floor) | flat and rising on two opposite sides within 12 cells but not on the cross sides |
| plateau | flat and dropping by > 150 units in at least 6 of 8 directions |
| plain | other flat cells |
| rim mountains | blocked, sloped, > 150 units above the walkable median, connected to the map edge and within 32 cells of it |

Per landform: share, walkable share, patch size, number of patches, height relative to the walkable median and slope range; plus which landforms touch each other. Map kind is `relief` (relief > 300 units and > 5 % steep cells) or `flat`.

### Walkable structure

From the blocked bit (attribute 0x01):

- Clearance: exact Euclidean distance transform to the nearest blocked cell.
- Open areas: cells within 4 cells of a cell with clearance >= 4 (a disk opening), split into rooms by a watershed on the clearance (basins merge unless the saddle is below 0.7 of the lower peak); rooms need >= 40 cells. Everything else that is walkable is corridor.
- Links: each corridor component joins the rooms it touches as a minimum spanning tree (by centroid distance); rooms that touch directly link through their saddle. Link width = narrowest corridor width on the way (`2*clearance - 1` cells).
- Loops = links - rooms + connected parts. Dead ends = skeleton end points (Zhang-Suen thinning) inside corridors, branch length >= 4. Chokepoints = links narrower than 4 cells. Winding = walking distance / straight distance between linked rooms.
- Border of the walkable area, classified per edge cell in this order: map edge, void (no ground), water, rising terrain, drop, objects (model footprint), unmarked (blocked flat ground with nothing on it).

### Ground

Textures are keyed by the md5 of their embedded bytes, so the same texture is recognised across maps. Per texture: share, walkable share, slope, relative height and landform. How much slope, height and landform explain the texture (eta squared), blend widths, hard edges (texture change without a blend), brightness by slope class, mean colour of walkable and blocked ground.

### Objects

- Stacked duplicates (same model, same position within 1 unit, same yaw) are counted and removed before anything else.
- Density per area band: path centre, path edge, wall foot, wall (2..6 cells out), deep inside blocked areas; per landform; spacing; evenness (Clark-Evans on 16x16-cell tiles); empty tiles.
- Same-model neighbour: share of models whose nearest neighbour is the same model, against the same positions with shuffled models.
- Kits: pair relations (model A, model B, offset quantised to 25 units and 10 deg, up to 1200 units apart) that repeat at least 3 times and at least 6x more often than chance + 2; kits are connected groups of 2..40 pieces. Share of models in kits.
- Landmarks: rare (<= 3 per map) and tall (>= p95 height and >= 600 units) models visible from walkable cells.
- Together / apart: model pairs within 500 units more or less often than chance (lift), only with support.
- What stands around NPCs and warps; monster spawns relative to open areas, corridors and clearance (server data, optional).
- Model theme, role and colour are not here (separate crate); profiles carry an optional `style` field for them.

### Area templates

32x32-cell windows (stride 16) with at least half ground are described by 26 rotation- and mirror-invariant features (walkable, open-area and corridor share, clearance, slope classes, relief, landform shares, border length, pieces, density, kit share, water, centre vs ring walkability, void, relative height). Features are scaled by their spread and clustered with k-means++; k from {6, 8, 10, 12, 14} by silhouette. Group names come from rules on the centre (structure, amount of walkable ground, setting, object density, kits); groups with the same name get the feature where they differ most added.

### Merged profile

Usual ranges of about 60 metrics over the learned maps, template groups with examples, model rules (e.g. a model that is never on walkable cells), pairs that occur together and common pairs that never occur together.

## Learning set

Custom or generated maps must not be learned. A map is left out when:

- its name matches a line of `%APPDATA%\cabal-map-editor\patterns-exclude.txt` (one name or `*` pattern per line), `CABAL_PATTERNS_EXCLUDE` (`;` separated) or `--exclude` / `exclude`;
- it has no walkable cells, or is walkable everywhere with fewer than 20 models (empty or test map);
- it is near-identical to an earlier map: >= 90 % of the walkable cells shared (intersection / union) and mean height difference < 30 units (event copies of a field map, for example).

`--only` limits the set, e.g. to the field maps of one style.

## Score

For each metric: `off` = how far the value lies outside the usual `p10..p90` range, in range widths (0 inside). Aspect score = `100 * exp(-0.35 * sum(off^2))` over the metrics of the aspect; overall = mean of the five aspects (terrain, walkable structure, border, ground, objects). Findings list the metrics with the largest `off` as text: "more loops than usual: 16 (usual 0..11)". An area (`rect`) is scored by its distance to the nearest template groups.

## Copy guard

Learned maps are indexed by 8x8-cell walk patterns (patterns with 8..56 walkable cells, at most 24 occurrences per pattern). A checked map's patterns vote, under all 8 rotations / mirrors, for (map, transform, offset); a candidate with enough votes is verified cell by cell: its box is trimmed while an edge row agrees on less than 90 %, and it is a hit when >= 95 % of the cells agree on an area of at least 16x16 cells. The hit reports both rects, the transform and the mean height difference. It only looks at walkability; a copied object layout on new walk cells is not found.

## Similar places

The area's feature vector is compared with all learned windows (similarity = `100 * exp(-distance)`); the best candidates are refined with an 8x8 pooled walk / height layout under the 8 transforms. Score = 0.6 features + 0.4 layout, at most 2 places per map, the query area itself skipped.

## Cache and speed

Profiles and walk / height grids are cached in `%LOCALAPPDATA%\cabal-map-editor\patterns` (`CABAL_PATTERNS_CACHE` overrides), keyed by path, file size and modification time; `--force` / `refresh` recomputes. Scans run on a bounded thread pool (default 4, `--threads`). Measured on a 98-map client: 7..9 s with 6..8 threads from cold (40..66 s of work, slowest map 2.5..3.6 s), 0.0..0.4 s from the cache; merging with template clustering takes a few seconds more. A 31-map client: 3.6 s with 6 threads.

## Validation

`cabal-map patterns validate [--styles file] [--noise N]` runs leave-one-out: each learned map is scored against the profile of the others, together with two damaged versions of itself and synthetic noise maps:

- blocks shuffled: 32x32-cell blocks moved and turned at random (terrain, walk and objects move together, so the local look stays, the large structure breaks);
- objects shuffled: models moved to random positions of the same map;
- noise: fractal height noise with a threshold walk mask and random models.

`--styles` takes `map=style` lines; each map is then also scored against the profile of its own style and of the other styles.

Results (EP39-era client, 82 learned maps, styles field / city / dungeon, 5 noise maps):

| | real | blocks shuffled | objects shuffled | noise |
|---|---|---|---|---|
| mean overall score | 84.8 | 75.4 | 78.7 | 48.1 |
| AUC real > damaged | | 0.71 | 0.63 | 1.00 |
| real beats its own damaged version | | 64/82 | 64/82 | |

Per aspect, mean score (real / blocks shuffled / objects shuffled) and how often the real map wins: terrain 86 / 77 / 86 (31/82 against blocks), walkable structure 76 / 39 / 76 (61/82), border 84 / 83 / 80 (36/82, 33/82), ground 96 / 97 / 96 (2/82), objects 83 / 82 / 56 (66/82 against objects shuffled). Style test: scored against its own style a map is higher than against the other styles for 71 of 77 maps (mean +15.7 points; dungeons 55/61, fields 16/16). Lowest real scores are dungeons with unusual layouts (51..61).

Field maps only (16 maps):

| | real | blocks shuffled | objects shuffled | noise |
|---|---|---|---|---|
| mean overall score | 85.2 | 56.1 | 72.8 | 23.0 |
| AUC real > damaged | | 0.96 | 0.78 | 1.00 |
| real beats its own damaged version | | 16/16 | 16/16 | |

Per aspect: walkable structure 74 / 0.4 / 74 (16/16), terrain 85 / 48 (15/16), border 92 / 57 / 77 (15/16, 12/16), objects 84 / 85 / 37 (16/16 against objects shuffled), ground 91 / 91 (5/16).

2011-era client (31 maps):

| | real | blocks shuffled | objects shuffled | noise |
|---|---|---|---|---|
| mean overall score | 84.5 | 73.7 | 73.2 | 47.1 |
| AUC real > damaged | | 0.76 | 0.74 | 1.00 |
| real beats its own damaged version | | 25/31 | 29/31 | |

Style test: own style higher for 23 of 28 maps (mean +23.5).

### What works and what does not

- Walkable structure and objects separate real maps from damaged ones; the ground aspect does not (shuffling keeps every texture statistic). It is part of the score for missing or wrong textures, not for layout.
- On a mixed learning set (fields, cities and dungeons together) the ranges are wide and the score is lenient: about 1 in 5 block-shuffled maps (18/82) still score as high as the original (AUC 0.71). Learn per style (`--only`) for a sharp score: on field maps alone every original beats its shuffled versions.
- The border aspect is weak on mixed sets.
- Landform labels were checked by eye on overlays of a snow town, desert, forest, city, dungeon and two later-era field maps and corrected (flat valley floors, water, basin vs channel, interior mountains taken for rim). Known artefact: the rim band stops at 32 cells from the edge, which shows as a straight line on maps whose outer mountains are wider.
- Not done: model-on-texture rules, object themes (separate crate), a copy guard for object layouts.

## Overlays

`cabal-map patterns profile <map> --overlays <dir>` writes `<map>_landforms.png` (landform colours, water hatched, walk edge), `<map>_regions.png` (rooms in colours, corridors beige, skeleton, border classes, links, chokepoints as red dots) and `<map>_templates.png` (template group per window), 2 px per cell, image x = X, image y = Z.

## Tests

`crates/cabal-patterns/tests/synthetic.rs` builds terrain with known landforms, four rooms with a loop and a dead end, a known kit among random trees, a turned copy for the copy guard, noise maps against a room map and rotated areas; `crates/cabal-map-tools/tests/patterns_tool.rs` runs the MCP tools on synthetic room maps.
