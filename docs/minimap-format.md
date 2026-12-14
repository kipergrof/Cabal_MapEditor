# World map images (`UI\Map\<N>_Max.dds`)

Facts measured on a 2011-era client and an EP39 client; the tool that produces them is `cabal-map minimap` / File > Export minimap / MCP `map_export_minimap`.

## Files

`<Data>\UI\Map\` holds, per world number `N`:

| File | Content |
|---|---|
| `N_Max.dds` (also spelled `N_max`, `N_MAX`) | the world map shown in the map window; the file this tool writes |
| `N_GPS.dds` | a different, unrelated 512x512 ARGB image (a vignetted scene picture, not a top-down map) used by the GPS window; not generated |

Other files in the folder (`Map_*.dds`, `mapmask.dds`, `warp*.dds`, ...) are icons and masks for markers.

`N_Max.dds` exists for worlds 1-10 and 15 in the 2011 client, and for 1-12, 15, 22, 91, 108, 110 and 159 in EP39 (the client picks the file by world number, so a new world only needs `<N>_Max.dds`).

## Format

DDS, square, no cube/volume data. Three variants occur; all have a 128-byte header:

| Variant | Header | Size (512 px) | Used by |
|---|---|---|---|
| DXT3 + 10 mips | flags `0xA1007`, linear size 0x40000, mip count 10, caps `0x401008` | 349 680 bytes | most worlds |
| A8R8G8B8, no mips | flags `0x81007`, linear size 0x100000, masks A `FF000000` R `FF0000` G `FF00` B `FF`, caps `0x1000` | 1 048 704 bytes | worlds 2-5, 8, 11, 12 |
| DXT1 + 10 mips (EP39 only) | flags `0xA1007`, linear size 0x20000, caps `0x401008` | 174 904 bytes | 22, 108 |

Edge length is 512 everywhere except a 1024 px DXT3 file (EP39 world 159) and one 512 px ARGB file with a full mip chain (91). The tool writes DXT3 + mips by default and can write the other two (`--format dxt1|argb`, `--size`, `--no-mips`).

Pixels outside the map are fully transparent black.

## Orientation and scale

Measured by correlating the luminance of each original with a top-down render of the same world's `.mcl` (ground textures + colour map), over all 8 flips/rotations and a scale/offset search (`cabal-map minimap --survey <Data> --search`):

- **North up, east right**: image x = cell X, image y = 256 - cell Z (the mirror of the 2D map in this editor, whose row 0 is Z = 0). The orientation "mirror v only" wins in every world with a usable correlation; the best other orientation reaches 0.18-0.42 where the winner reaches 0.47-0.79 (worlds 1-9, 11).
- **The whole 256x256-cell map is shown**, not a crop: it is a square of **440 px** (about 1.72 px per cell) at offset **36, 36** of the 512 px image, centred, with a transparent margin of 36 px. The per-world fits give 435-444 px and offsets 34-38 px (mean 439.7 / 35.7). Larger files scale the same way (440/512 of the edge).
- The originals add a ragged rock-like rim of about 13 px around that square; the "match originals" preset draws a procedural one.

Fitted edge / best-orientation correlation (unambiguous winners):

| World | Edge px | Best orientation | Next best |
|---|---|---|---|
| 1 | 435.3 | 0.560 | 0.280 |
| 2 | 442.4 | 0.723 | 0.372 |
| 3 | 442.7 | 0.751 | 0.305 |
| 4 | 442.8 | 0.637 | 0.376 |
| 5 | 435.8 | 0.662 | 0.416 |
| 6 | 440.3 | 0.552 | 0.259 |
| 7 | 440.9 | 0.790 | 0.335 |
| 8 | 440.0 | 0.634 | 0.242 |
| 9 | 441.7 | 0.471 | 0.182 |
| 11 (EP39) | 440.8 | 0.543 | 0.264 |

Exceptions: worlds 15, 91, 108 and 110 are painted parchment schematics of maze/dungeon maps, not renders (no usable correlation); world 10 is a dense city whose glow effects (`.efx`) are not renderable here (weak but consistent: 0.21 vs 0.19); EP39's `12_Max.dds` shows a different map than that client's `world_12.mcl` (every orientation correlates about 0.48, i.e. nothing).

## Look

A top-down render, not a flat colour map: the tile textures blended as in the 3D view, the baked colour/light map (its shadows are visible), objects, water. Compared with a plain render of the same data the originals are brighter (mean luminance about 140-150 against about 90-100) at the same contrast, slightly desaturated in snow worlds, and show foliage subtly. The "match originals" preset is the grid-search fit of brightness x1.2, +50 on every channel and saturation x1.6 to the luminance mean, spread and saturation of ten originals (`--survey --fit-tone`), foliage drawn 60 % opaque (brighter objects lose correlation with the originals) and a procedural 13 px rim; "plain" is the untouched render. The fit is a compromise: the originals' brightness depends on the art (mean luminance 44 to 150), so dark maps come out lighter and flatter than their originals and bright ones slightly darker; `--tune brightness=..,offset=..,saturation=..` adjusts. Not rendered: effects (`.efx`/`.eps`), billboards, water animation, shadows.
