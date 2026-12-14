# CABAL Map Editor

A 3D map editor for CABAL Online. It opens the game's `.mcl` map files, shows them with the real `.ebm` models and `.ebs` billboards from your client, lets you edit terrain, walkability, colours, textures and objects with undo/redo, and exports the result as `.mcl`, as a synced server tile map, or as a source `.map` for the original map editor. A built-in MCP server lets an AI assistant look at and edit the same map you have open.

> **Legal note.** This is an unofficial fan tool. It is not affiliated with, endorsed by or connected to the publisher or developer of CABAL Online. It needs **your own game client files** (the `Data` folder); no game data, models, textures or maps are distributed with it or in this repository.

## Supported files

| Format | Versions verified | Notes |
|---|---|---|
| `.mcl` maps | 0x3ED, 0x3EE, 0x3EF | Lossless: all 31 maps of a 2011-era client and all 98 maps of an EP39 client load and save byte-identically |
| `.ebm` models | 0x3ED - 0x3F1 | Tested on a 2011-era client and an EP39 client (6288 of the 6289 models referenced by the EP39 maps parse; one is truncated on disk) |
| `.ebs` billboards | all found in both clients | Atlas frame 0 |
| server `worldN-tmap.bin` | read/write | You supply the base file |
| `.map` (original editor source) | v2/v3, export only | See "Export to .map" |

### Not supported

- Animation and skinning (models are drawn in bind pose), water, particles/effects, glass, flocks, lightmap stage, fog and shadows. Such objects are hidden or drawn as plain boxes (a layer toggle).
- Lightmap baking (colour maps are edited directly).
- Importing `.map` files (export only).
- Anything that is not Windows x64 has not been built or tested.

## Install

**From a release zip:** unzip `CabalMapEditor-<version>-win64.zip` anywhere and run `cabal-map-editor.exe`. The executables are statically linked; no Rust or Visual C++ runtime installation is needed. A GPU with Vulkan or DirectX 12 support is required (wgpu).

**From source:** install Rust (stable, MSVC toolchain), then

    cargo build --release --jobs 8

The binaries are `target\release\cabal-map-editor.exe` (GUI) and `target\release\cabal-map.exe` (CLI + MCP server).

## First run

On first start a Settings dialog asks for your **game Data folder** (the folder that contains `Map` and `Object`) and a workspace folder (default `Documents\CabalMapEditor`). Everything else is optional. You can reopen it under **File > Settings**. A single `.mcl` also opens without any Data folder (objects are shown as boxes; the Models tab explains how to add the Data folder). When you open a map from `...\Data\Map\x.mcl` the Data folder is detected automatically.

### Configuration

Precedence (highest first): command-line flags, environment variables, config file, defaults. Config file: `%APPDATA%\cabal-map-editor\config.toml` (or the path in `CABAL_MAP_CONFIG`); every key is optional:

| Key | Env var | Flag | Meaning |
|---|---|---|---|
| `data_dir` | `CABAL_DATA` | `--data-dir` | Game client `Data` folder (models are read from `Data\Object`) |
| `workspace` | `CABAL_MAP_WORKSPACE` | `--workspace` | Default output folder for Save As / exports (default `Documents\CabalMapEditor`) |
| `serpent_data_dir` | `CABAL_SERPENT_DATA` | `--serpent-data` | `Data` folder of the original editor's workspace; enables "Export to Serpent workspace" (hidden when unset) |
| `map_texture_dir` | `CABAL_MAP_TEXTURES` | `--textures` | Original editor texture library; lets `.map` export reuse existing texture files |
| `map_samples_dir` | `CABAL_MAP_SAMPLES` | `--samples` | Folder of original `.map` files; supplies per-texture parameters for `.map` export |
| `protected_dirs` | `CABAL_MAP_PROTECTED` (`;`-separated) | `--protect` (repeatable) | Extra folders that are never written to |

Example:

    data_dir = "D:/Games/Cabal/Data"
    workspace = "D:/CabalMaps"

`cabal-map settings` prints the effective values.

## Controls

Open with File > Open, by command-line argument, or by dropping a `.mcl` on the window. The opened file is never overwritten: **Save As** writes a new file.

| Tool (hotkey) | Use |
|---|---|
| Select (V) | click an entity; drag = move on the ground; R + drag = rotate; Del = delete; Ctrl+D = clone. Gizmo: X/Y/Z arrows (Ctrl = snap 50) and a yaw ring |
| Add entity (A) | pick a model (the map's model table plus `.EBM` files under `Data\Object`), click to place |
| Walkable brush (B) | paint/clear attribute bits, round/square brush, rectangle drag |
| Height brush (H) | raise / lower / flatten / smooth |
| Floor texture (T) | paint the per-face texture (base / detail / both) |
| Colour paint (C) | colour, opacity, size, eyedropper (button or Alt+click) |
| Colour clone (K) | drag a source rectangle, click to paste its colours |

Ctrl+Z / Ctrl+Y undo/redo (16 steps), Ctrl+O open, Ctrl+S Save As, G grid, F focus selection. 3D cameras: **Free** (right-drag look, WASD/QE, Shift = x4), **Orbit** (right-drag orbit, wheel distance, middle-drag pan), game-camera preset. The 2D map tab and the minimap show the baked colour maps (wheel zoom, right/middle drag pans, Home fits). Right panel: entities, textures, changes (diff and validation), models (load status, failures), AI activity.

Korean names need a Windows system CJK font (Malgun Gothic, Gulim, ...); none is bundled.

## Saving and exporting

- **Save As...** writes a new `.mcl`.
- **Export server tmap...** reads a base `worldN-tmap.bin` that you choose (read only) and writes a copy whose blocked flags match the edited map.
- **Export .map (original editor source)...** converts the current document (including unsaved edits) to `world_NN.map/.m/.ms/.msr` plus new textures (`w<NN>_*.bmp`) and a conversion report, then runs an offline check of the result. Without a texture library every texture is written out of the `.mcl`; with `map_texture_dir` / `map_samples_dir` configured, existing texture files and per-texture parameters are reused.

### `.map` export caveats

The original editor regenerates lightmaps when it opens a map, so a converted map that keeps the baked light shows double shadows. Mob rectangles cannot be recovered from an `.mcl`. The runtime-only shop NPC (id 50) is dropped unless `--keep-shop`. Texture names are content matches against the library. Terrain tile layers are reconstructed from the meshes (the pre-optimisation state is lost). The result is verified by an internal round trip and the open check, not by loading it in the original editor.

## Safety model

- The opened file is never overwritten, in the GUI and through MCP.
- Nothing is written inside the Data folder (configured or detected from the opened map), inside `protected_dirs`, or over an existing file next to the opened one, unless the headless server runs with `--allow-overwrite` (the GUI never allows it).
- An existing file with different content is never replaced by an export unless `overwrite` is set (all files are checked before anything is written).
- Edits that change bytes [40, 552) of the map need a regenerated `xdata.enc` entry for the client to accept it; the Changes tab and `map_save` warn.

## MCP server (AI assistants)

`cabal-map.exe mcp` speaks MCP over stdio (JSON-RPC 2.0).

Claude Code:

    claude mcp add cabal-map -- C:\Tools\CabalMapEditor\cabal-map.exe mcp --data-dir "D:\Games\Cabal\Data" --workspace "D:\CabalMaps"

Any other MCP client: configure a stdio server with the command `C:\Tools\CabalMapEditor\cabal-map.exe` and arguments `mcp`, `--data-dir`, `D:\Games\Cabal\Data`, `--workspace`, `D:\CabalMaps`.

Modes:
- **Headless** (`--headless`, or no GUI running): maps live in the `cabal-map` process; `map_save` writes new files under the workspace.
- **Attached** (`--attach`; the default when the GUI is running): every tool call is forwarded to the GUI and runs on the document you are looking at, in the same undo history. Extra tools `map_focus` / `map_select` move your view; `map_view {"screenshot": true}` returns the real 3D viewport. The "Allow AI edits" switch in the status bar (or `--no-ai-edits`) makes edit tools fail while read tools keep working.

Typical flow: `map_open`, `map_view`, edits, `map_diff`, `map_validate`, `map_save` (with `tmap_base` to also write the synced server tmap), `map_export_map`.

The GUI's control endpoint is newline-delimited JSON on `127.0.0.1` only (default port 47631, falls back to a random one), protected by a random token stored in `%LOCALAPPDATA%\cabal-map-editor\endpoint.json`.

## CLI

    cabal-map info <mcl>
    cabal-map roundtrip <mcl...> | --all <dir>
    cabal-map validate <mcl> [--tmap <worldN-tmap.bin>]
    cabal-map render <mcl> [--rect x0,z0,x1,z1 | --block N] [--overlay blocked,grid,entities,npcs,warps] [--size N] [--kind view|heightmap|attr] -o out.png
    cabal-map export-tmap <mcl> --base <tmap> -o <out>
    cabal-map to-map <mcl> [--out <dir>] [--data <original-editor Data dir>] [--keep-shop] [--overwrite]
    cabal-map mcp [--attach | --headless] [--allow-overwrite]
    cabal-map settings

The shared flags from the configuration table work on every command that needs them.

## Rendering and performance

Terrain: one 33x33 mesh per 32x32-cell block, textured with the baked colour maps, frustum culled. Models: real `.ebm` meshes (mip-mapped, anisotropic) with the client's alpha modes (opaque, alpha test, blend, additive), loaded on background threads with an LRU GPU budget (default 768 MB); failed models stay as grey boxes and are listed with the reason in the Models tab. Placement follows the client's transform (S * R(quaternion) * T, terrain height added to Y). On an NVIDIA RTX 5070, the heaviest EP39 map (21.7k entities) renders the default whole-map view in about 1.3 ms of render + GPU time.

## Self-test

    cabal-map-editor --self-test <mcl> --out <dir> [--shot name,cellX,cellZ[,dist[,pitch[,yaw]]]] [--bench]

Opens a real window, drives the tool code paths, the control endpoint, saving and reloading, writes screenshots to `<dir>`, prints `SELFTEST PASS/FAIL` and exits. `--align-report <mcl>` prints a statistic of how well the model placement agrees with the blocked cells.

## Troubleshooting

- **Objects are boxes / "no Data folder"**: set the Data folder in File > Settings (or open the map from `...\Data\Map`).
- **Some models are grey boxes**: check the Models tab; the reason is listed (missing file, truncated file, unsupported kind).
- **Save As refused**: the target is the opened file, inside the Data folder, in a protected folder, or would overwrite an existing file next to the opened one. Pick a folder under your workspace.
- **The game rejects an edited map**: see the `xdata.enc` note above; edits to env objects or the first texture change the verified block.
- **No window / GPU error**: update your graphics driver; the editor needs Vulkan or DirectX 12.
- **MCP client cannot connect**: run `cabal-map.exe mcp --headless` from a terminal; stdout carries protocol messages only, logs go to stderr.

## Tests and documentation

    cargo test --release --jobs 8                       # synthetic fixtures, no game files needed
    scripts\test-with-data.ps1 -Data <client Data> [-Samples <original .map folder>] [-Textures <texture library>]

Format notes: `docs/mcl-format.md`, `docs/ebm-format.md`, `docs/map-format.md`. See `CONTRIBUTING.md` and `CHANGELOG.md`.

## License

MIT, see `LICENSE`.
