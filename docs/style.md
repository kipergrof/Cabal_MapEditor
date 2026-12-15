# Model style: colours, roles, themes and colour schemes

`crates/cabal-style` answers questions such as "which models fit a snowy village, and which colours go with them".
Everything is derived from the client's own files (models, textures, maps); nothing is hand-curated per model.
GUI-free; used by the CLI (`cabal-map style ...`), the MCP tools and the model browser.

## Model colours

- Surface sampling: 4096 low-discrepancy samples spread over the triangles by **area**, so a big wall counts more
  than a small detail with a large texture. UVs wrap (tiled textures); untextured parts use their material colour.
- Transparency follows the client's alpha modes: alpha-test parts count only texels that pass (alpha > 200), blended
  parts weight by alpha, additive parts by alpha x brightness (black = invisible). Texels that are never drawn are
  counted separately (`clear_share`) and do not colour the palette.
- Colours are clustered in OKLab (weighted k-means, near clusters merged, clusters under 3 % dropped): 3-6 main
  colours with surface shares, each with a family name (white, grey, black, red, orange, yellow, brown, sand, olive,
  green, teal, blue, purple, pink, ice). Tone: lightness, chroma (saturation) and warmth (orange-blue axis).
- Textures are decoded once per content hash and shrunk to at most 128 px; about half the decodes are shared on a
  10 000-model client.

## Roles

building, wall, fence, tree, plant, rock, prop, floor, road, light, effect, collision-only, each with a confidence,
a runner-up and the evidence. Evidence: shape (flat, thin slab, walled block, irregular), alpha mode (cut-out foliage,
additive = effect, fully transparent = collision-only), billboards, scrolling / environment-mapped materials, colour
(green), how maps place it (stepable vs entity) and words in the file and folder names (folder words count half).

The `coll` naming: in the checked client the word is not a reliable collision marker. Of 28 files containing it,
11 are fully transparent and placed only as stepables (real invisible walk geometry), 11 are visible floor panels,
4 use `coll` for "column" (textured columns), the rest are misspellings of column. So `coll` counts only when the
model is also invisible. Invisible geometry in general (about 100 blended models that draw nothing, plus additive
glows) is found from the texels, not the name.

## Themes

Themes are kinds of places, learned from how maps combine models:

1. Each map is cut into 32x32-cell areas. An area is described by its models (tf-idf), folder words, role mix and
   ground colour. Copies of maps (model sets with Jaccard >= 0.7) count once.
2. Areas with at least 6 placements are grouped by average-linkage clustering (similarity = 0.40 models +
   0.25 folders + 0.20 roles + 0.15 ground colour; cut at 0.30). A group needs 3 areas.
3. A group whose areas are of clearly different place types (village, forest, fields, fortress, dungeon, ...) is split
   per type when each part has at least 15 % of the areas; this separates e.g. "snow village" from "snow forest".
4. Every area joins its nearest theme; a model belongs to a theme with share x support (support grows with the number
   of placements), up to 3 themes per model.
5. Models no map uses get the themes of their most similar used models (same folder, shared textures, name words,
   colour), confidence at most 0.6, marked as inferred (`*`).

Names come from the words that are most over-represented in the theme (folder and file words, a few common
abbreviations made readable) plus the place type, ground colour family and main roles as tags. Some names keep the
client's own abbreviations.

## Colour schemes and fit

Map / area scheme: ground (tile textures combined with the colour map, sampled per cell), objects (placed models
weighted by count and size; floor and road models count as ground, effects and collision are left out), sky
(`Data\ENV` texture), fog, light and ambient colour. Each layer has a palette, a dominant colour and an accent
(a small, clearly more saturated colour). Ground / object contrast is given as lightness difference and colour
distance. Similar schemes across maps are grouped (`style themes --groups`).

`fits(model, area)` = 0.6 theme agreement + 0.4 colour closeness to the area's objects (+0.15 if the area already uses
the model), with a reason. `misfits` scores every placed model against its own area with its own placements left
out, lowest first.

## Cache and speed

Per-user cache folder (`%LOCALAPPDATA%\cabal-map-editor`, or `CABAL_MAP_CACHE`): `style-facts-<hash>.json` (per-model
facts, revalidated by size and mtime) and `style-maps-<hash>.json` (per-map usage and look). Threads: at most 8 for
models, 4 for maps. Unreadable models are skipped and counted.

| Client | Models | Maps | First scan (style part) | Cached |
|---|---|---|---|---|
| EP39 | 10 168 (22 unreadable) | 98 (81 families) | 13.4 s (+ 10.8 s model index) | 0.6 s |
| 2011 | 3 887 (10 unreadable) | 31 (30 families) | 3.4 s (+ 12.9 s model index) | 0.2 s |

## Reliability

Measured on the EP39 client (`cabal-map style eval`):

- **Roles**: 150 varied models labelled by hand from thumbnails before any tuning. First rules: 70.7 % correct;
  after general tuning (no per-model rules): 78.7 % (118/150). The tuning looked at the errors of the whole set, so
  this is optimistic. Commonest confusions: prop as building (4), rock as prop (4), wall as floor (3), floor as prop,
  road as floor, rock as building, wall as building (2 each). Roles are evidence, not truth: check `role_why`.
- **Themes**: 5-fold cross-validation over map families. Themes are rebuilt without the held-out maps; two models
  placed in the same held-out area share a theme in 52.2 % of the pairs vs 12.8 % for random model pairs
  (lift 4.1). 2011 client: 58.3 % vs 21.2 % (lift 2.8).
- Coverage: EP39 76 themes, 7 211 of 10 168 models (71 %) have a theme, 1 858 of them inferred; 2011 client 28 themes,
  2 861 of 3 887 (74 %), 554 inferred.
- Contact sheets (`cabal-map style themes --sheets <dir>`) of the snow, desert, jungle, fortress, dungeon, castle,
  ship and ruin themes were checked by eye and are coherent; small themes can mix interiors with outdoor props.
- Ground colours of baked colour maps are darker than the in-game look under bright light; compare schemes with each
  other, not with screenshots.

## Interfaces

- CLI: `cabal-map style model|find|map|themes|eval|stats` (see `cabal-map style` for flags).
- MCP: `model_describe`, `models_find_style`, `style_themes`, `map_colour_scheme`, `map_misfits` (short text by
  default, `detail: true` adds JSON).
- Model browser: theme, role and colour filters, "fits this map" sort, role / theme / colour chips in the tooltip.
- Rust: `StyleDb::describe(i) -> ModelStyle`, `Theme`, `Scheme`, `Fit` are serialisable for other tools (e.g. pattern
  generators) without a dependency in the other direction.
