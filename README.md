# CABAL Map Editor

A 3D map editor for CABAL Online. It opens the game's `.mcl` map files, shows them with the real `.ebm` models and `.ebs` billboards from your client, creates new empty maps, lets you edit terrain, walkability, colours, textures and objects with undo/redo, and exports the result as `.mcl`, as a synced server tile map, or as a source `.map` for the original map editor. A built-in MCP server lets an AI assistant look at and edit the same map you have open.

> **Legal note.** This is an unofficial fan tool. It is not affiliated with, endorsed by or connected to the publisher or developer of CABAL Online. It needs **your own game client files** (the `Data` folder); no game data, models, textures or maps are distributed with it or in this repository.

## Supported files

| Format | Versions verified | Notes |
|---|---|---|
| `.mcl` maps | 0x3ED, 0x3EE, 0x3EF | Lossless: all 31 maps of a 2011-era client and all 98 maps of an EP39 client load and save byte-identically |
| `.ebm` models | 0x3ED - 0x3F1 | Tested on a 2011-era client and an EP39 client (6288 of the 6289 models referenced by the EP39 maps parse; one is truncated on disk) |
| `.ebs` billboards | all found in both clients | Atlas frame 0 |
| server `worldN-tmap.bin` | read/write | You supply the base file |
| `.map` (original editor source) | v2/v3, import and export | See "Opening a .map" and "Export to .map" |

### Not supported

- Water reflection/bump/texture (water is a flat translucent tinted surface, see below), particle simulation and effect emitters (effects and glass are static translucent stand-ins, see below), lightmap stage, compressed (v0x3EE) animations.
- Animated models play their first animation looped on the CPU (rigid and skinned, only models on screen, nearest first within a vertex budget). View menu: **Animate models** (default on; off = exact bind pose), **Pause**, **time scale**, and **Effects and glass** (effect, particle, group, flock, lightmap and glass objects drawn as translucent additive / blended geometry after the opaque pass; they stay pickable and outlined). Format notes in `docs/ebm-format.md`.
- Shadows are not drawn in the viewport; they can be baked into the colour maps (see "Baking shadows"). The baker is verified against original lightmaps, not in the game.
- A `.map` with more than one terrain cell (none of the samples has one).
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
| `server_data_dir` | `CABAL_SERVER_DATA` | `--server-data` | Server `Data` folder (`Warp.scp`, `Mobs.scp`, `Data_World\worldN-mmap.scp` / `worldN-npc.scp`); enables the spawn, NPC and warp layers. Read only |
| `serpent_data_dir` | `CABAL_SERPENT_DATA` | `--serpent-data` | `Data` folder of the original editor's workspace; enables "Export to Serpent workspace" (hidden when unset) |
| `map_texture_dir` | `CABAL_MAP_TEXTURES` | `--textures` | Original editor texture library; lets `.map` export reuse existing texture files |
| `map_samples_dir` | `CABAL_MAP_SAMPLES` | `--samples` | Folder of original `.map` files; supplies per-texture parameters for `.map` export |
| `test_command` (table), `allow_mcp_test_run` | | | "Test in game" command and the switch for `map_playtest`; config file / Settings only, see "Test in game" |
| `autosave_minutes` | `CABAL_MAP_AUTOSAVE_MINUTES` | | Minutes between recovery copies of unsaved changes (default 2, `0` = off); also in File > Settings |
| `protected_dirs` | `CABAL_MAP_PROTECTED` (`;`-separated) | `--protect` (repeatable) | Extra folders that are never written to |

Example:

    data_dir = "D:/Games/Cabal/Data"
    workspace = "D:/CabalMaps"

`cabal-map settings` prints the effective values.

## Controls

File > New map... makes a flat map (see "New maps"). Open with File > Open, by command-line argument, or by dropping a `.mcl` or `.map` on the window (see "Opening a .map"). The opened file is never overwritten: **Save As** writes a new file.

| Tool (hotkey) | Use |
|---|---|
| Select (V) | click an entity; drag = move on the ground; R + drag = rotate; Del = delete; Ctrl+D = clone. Gizmo: X/Y/Z arrows (Ctrl = snap 50) and a yaw ring. Multi-selection: see below |
| Add entity (A) | pick a model (the map's model table plus `.EBM` files under `Data\Object`), click to place. For browsing by picture use the model browser (below) |
| Scatter (S) | model brush: drag to scatter a weighted mix of models over the ground, see "Model brush" |
| Walkable brush (B) | paint/clear attribute bits, round/square brush, rectangle drag |
| Height brush (H) | raise / lower / flatten / smooth |
| Floor texture (T) | paint the per-face texture (base / detail / both) |
| Texture brush (P) | paint layer 1 / layer 2 / blend alpha with a palette of the map's textures, see "Texture brush" |
| Colour paint (C) | colour, opacity, size, eyedropper (button or Alt+click) |
| Colour clone (K) | drag a source rectangle, click to paste its colours |
| Tools > Auto-fill blocked cells | proposes blocked cells from model geometry, see below |
| Tools > Walk mode (F8) | walk a marker over the walkable cells with a third-person camera, see "Walk mode" |

Ctrl+Z / Ctrl+Y undo/redo (16 steps), Ctrl+O open, Ctrl+S Save As, G grid, F focus selection. 3D cameras: **Free** (right-drag look, WASD/QE, Shift = x4), **Orbit** (right-drag orbit, wheel distance, middle-drag pan), game-camera preset. The 2D map tab and the minimap show the baked colour maps (the layer "Ground textures (2D)" composes the real ground instead) (wheel zoom, right/middle drag pans, Home fits). Right panel: entities, textures, changes (diff and validation), models (load status, failures), AI activity. Bottom: Problems panel (see "Map check").

Korean names need a Windows system CJK font (Malgun Gothic, Gulim, ...); none is bundled.

### Selection, group transform, copy / paste

With the Select tool, **Shift+click** adds an entity, **Ctrl+click** toggles it, and **dragging on empty space** draws a box (3D: screen rectangle, an entity is hit when its projected bounds centre or any corner is inside; 2D: cell rectangle; Shift / Ctrl add / toggle). Hidden layers are never selected. The "Selection tools" block in the left panel has the numeric entry and options.

| Key / control | Action |
|---|---|
| Ctrl+A / Esc | select all (visible layers and entity-list filter) / select none |
| Invert, Same model, Select by name (`tree*`, plain text = part of the path) | left panel and Edit menu |
| Drag a selected entity, or the gizmo | move the whole group; the gizmo sits at the pivot (centroid or last selected entity); the ring rotates positions and each entity's yaw about the pivot (Ctrl = 15 degree steps); one drag = one undo step |
| Arrow keys / PageUp, PageDown | nudge by one cell (Ctrl = half cell, Shift = 10 units) / change the height; the 3D arrows follow the camera direction; a burst of key presses is one undo step |
| Panel: move, rotate, scale, height above ground | numeric group edit about the pivot; "rotate / scale each in place" keeps the positions |
| End, "Snap to ground" | see below |
| Ctrl+D / Del | duplicate (one cell to the side, the copies become the selection) / delete the group |
| Ctrl+C / Ctrl+X / Ctrl+V | copy / cut / paste; the system clipboard holds a small JSON text (`cabal-map-editor/entities`), so it works between maps and editor instances. Paste lands on the pointer's terrain position (else the view centre); "In place" pastes at the copied position. Models missing from the target map are added to its model table once, heights above ground are kept, items outside the map are skipped |

An entity's Y is stored relative to the terrain (the game adds the terrain height under x/z). **Snap to ground** therefore sets: "origin on ground" = relative Y 0; "bounds bottom on ground" = Y such that the lowest corner of the model's rotated, scaled bounds box touches the terrain. "Align to slope" first tilts the model to the terrain normal (its yaw is kept, pitch and roll are replaced). Rotation is about the vertical axis and keeps each entity's pitch and roll; +a then -a restores the group.

### Texture brush

The ground is two texture layers per cell: **layer 1** (tile1, the sparse detail mesh) and **layer 2** (tile2, the base mesh that covers every cell); the detail layer's vertex alpha is the weight of layer 2 (see `docs/mcl-format.md`, "Ground look"). The Texture brush (P; 2D and 3D view, round or square, size, rectangle drag) has four modes:

- **Layer 1 (detail)**: paints the chosen texture over the base; its visibility at each cell corner follows strength x falloff (hard edge at falloff 0, linear to the rim at 1), so the edge fades into whatever lies below.
- **Layer 2 (base)**: sets the base texture of the cells and fades out a detail layer on top by the same weight.
- **Blend alpha**: moves the blend of existing detail cells toward a chosen value (0 = layer 1 only, 255 = layer 2 only).
- **Erase layer 1**: removes the detail layer.

The palette shows thumbnails of the map's texture table. **Add texture...** appends a PNG, BMP or DXT1 DDS to the table (converted to DXT1 with a full mip chain, identical images are reused, ids stop at 255). The file must lie in the texture folder `<Data>\MapTexture` (or the configured `map_texture_dir`); the dialog opens there and files outside it are refused. The table stores the DDS itself, not a file name. Every stroke is one undo step. Painting regenerates the 32x32-cell blocks it touches with the shared terrain mesh generator (UVs and face order of those blocks become the generator's, other blocks stay untouched); blocks whose faces are not plain grid-cell triangles are skipped instead of damaged. An added texture changes the table size, which lies in the checksummed bytes [40,552): the Changes tab warns, regenerate the client's `xdata.enc` entry. Painting alone does not touch that block. MCP: `map_paint_texture`, `map_add_texture`, `map_list_texture_files`.

### Model brush (Scatter)

Select **Scatter** (S; 3D and 2D view). Fill the palette from the model browser (right-click a model > *Add to scatter brush*, or the browser's *Add to brush* button for the highlighted model), from the current selection (*+ selection*) or from the favourites (*+ favourites*); each entry shows its thumbnail and a weight slider (the percentage is its share of the mix), and under *options* its scale range, yaw (random / fixed / range), spacing, lift, snap (origin or lowest point of the model on the ground) and the largest tilt toward the slope (0 = upright). Drag over the ground: the brush ring shows the radius and a live count (`+N`, with the reasons when fewer than asked fit) and small ticks where the objects would appear. **Shift** (or Erase mode) removes the objects under the brush instead: only the palette's models, or every object with "erase every object". One drag = one undo step.

- **Density** is objects per 10 x 10 cells. The objects of the palette's models already under the brush count toward it, so painting the same spot again fills up to the density and then adds nothing. Objects are placed on the **visual ground** (entity Y is relative to the step layer, see `docs/mcl-format.md`), never closer than the item's *spacing* to any other object origin, those already on the map included.
- **Masks** (all optional): skip walkable or blocked cells, slope range, ground height range, under water / not under water, only on / never on chosen ground textures (the heavier of detail and base texture of the cell), distance from walkable cells, away from NPCs and warps, and by default not under floors and stairs (the visual ground is hidden there). *Clumping* groups the objects around hashed clump centres instead of an even spread; the clump seed keeps the clumps in place from stroke to stroke.
- **Seed**: a stroke is reproducible from the seed shown in the panel; *new* picks the next layout. *Mark blocked under solid models* (off by default) runs the walkability auto-fill on the new objects at the end of the stroke, inside the same undo step.
- **Presets** are named palettes with all settings, stored in `scatter_presets.json` in the editor's config folder.

MCP: `map_scatter` (region circle / stroke / rect / polygon / cells, palette, density, masks, cluster, seed, `dry_run` with counts, rejection reasons and the planned objects, `mark_blocked`) and `map_scatter_erase`. Library: `cabal_map::scatter` (`plan`, `Editor::scatter`, `erase_ids`) is GUI-free and deterministic per seed; other tools (pattern-based placement, terrain generators) call it with their own palettes and densities.

### Water

Sea tiles (`.ewt` objects) are drawn as one translucent surface at the map's `ReflectLevel`, tinted with the map's water colour and gently animated (Layers > Water, default on; the 2D map tints the cells below the surface). The left panel edits level, colour, operation, bump and speed with undo; MCP: `map_set_water`, water line in `map_info`, `overlays: "water"` in `map_view`, `cabal-map render --overlay water`. Format details: `docs/mcl-format.md`.

### Lighting: sky, fog and light from the map

The left panel's **Lighting** switch selects the viewport look: **Editor (flat, clear)** is the default (fixed dark background, flat light, no fog); **Game (sky, fog, light)** uses the map's own environment: the sky texture `Data\ENV\<map name>.dds` as a sky box (a gradient from the fog colour when the map has none), distance fog with the map's colour and range on terrain, models and water, and the map's sun direction and colours on models (terrain keeps its baked light). The game's fog range is short for a free camera, so "Fog range: Editor" multiplies it (default x4; "Game" = x1). Values the map stores as garbage (the ambient colour is a placeholder on almost every map, some lights are unset) are replaced by defaults and listed in the panel. **Environment (map data)** edits fog colour / range, sun azimuth and elevation, diffuse / ambient colour and the env object names with undo; MCP: `map_get_environment`, `map_set_environment`. The look is a reconstruction from the data, not a verified copy of the game's renderer; `docs/mcl-format.md` ("Environment") lists what is certain. Self-test screenshots take `--lighting editor|game`.

## Walk mode

**Tools > Walk mode** (toolbar "Walk mode", hotkey **F8**) puts a marker on the map and walks it through a third-person camera, to check paths, chokepoints and sight lines without starting the game. The marker is a wire cylinder (default 170 units tall, collision half-width 25 units) and walks only on walkable cells (attribute bit 0x01 clear; the map edge is a wall) and follows the terrain height.

| Input | Action |
|---|---|
| Left click on a walkable cell | first click places the marker; later clicks plan an A* route (8 directions, a diagonal step never cuts a blocked corner) and walk it; the route is drawn as a yellow line. An unreachable or blocked target is reported in the status bar |
| Shift+click | place the marker somewhere else |
| W A S D / arrow keys | walk relative to the camera heading (cancels a click route); the marker slides along walls and never enters a blocked cell |
| Right-drag / wheel | turn and tilt the camera / zoom, both clamped to the limits below |
| Esc or F8 | leave walk mode; the editor camera is restored |

Editing tools are off while walking (the tool buttons are disabled and the brushes ignore the mouse), so a stray click cannot change the map. If an edit (for example by an AI) blocks the marker's cell, the marker is taken off and the camera is given back.

**Camera and speed** (menu button in the walk row, one `WalkSettings` struct in `cabal_map::walk_cam`): zoom distance 400..3500 units, camera elevation 8..80 degrees, look-at height 120 units above the feet, walking speed 450 units/s. These are editor defaults for a typical third-person MMO view. **They were not measured from the game client** and may differ from it; adjust them in the panel. Movement is distance based (speed times frame time, cut into short collision substeps), so the walking speed does not depend on the frame rate.

MCP `map_path` (`from`, `to` cells, optional `max_cells`) runs the same search headless: `reachable`, `steps`, `length` in world units, the cell list (capped, `truncated` flag) or the reason it failed (`start_blocked`, `target_blocked`, `out_of_map`, `no_route` with the number of cells reachable from the start). Library: `cabal_map::walk` (`find_path`, `step`, `follow`), `cabal_map::walk_cam`.

## Test in game

**Tools > Test in game** (toolbar "Test", hotkey **F5**) writes the current map and runs a command you configured, so a script can put the map into a game or server of your own. It is a run, not a save: the document stays unsaved and its autosave copies stay.

Configure it under **File > Settings > Test command** (or the `[test_command]` table of the config file). It is empty by default and the button is disabled with a hint until a program is set.

    [test_command]
    program = "C:/Tools/run_playtest.bat"
    args = ["{map}", "--world", "{world}", "--cell={cell_x},{cell_z}", "{server_dir}"]
    work_dir = ""        # empty = <workspace>/playtest
    timeout_secs = 0     # 0 = no limit

What happens on a click:

1. The map check runs. Errors stop the run with **Run anyway / Show problems / Cancel**; warnings do not.
2. `<workspace>/playtest/world_NN.mcl` is written, the synced server walk map `worldN-tmap.bin` next to it when the server Data folder has `Data_World/worldN-tmap.bin` as its base, and the pending server spawn/NPC/warp edits (the changed files only, `Data_World/...` layout, like `server_save`) into `playtest/server_data`. The server edits stay pending and the loaded data is never written.
3. The program is started directly with the argument list (no shell, so spaces and special characters in a path cannot change the command). Output (stdout and stderr) appears live in the **Test in game** panel: the last 500 lines are kept, each cut at 2000 bytes, with elapsed time and the exit code. **Stop** ends only that program and everything it started (a Windows job object). One run at a time; a new run replaces the old output.

Placeholders are replaced inside a single argument (and the working folder): `{map}`, `{tmap}`, `{server_dir}`, `{world}`, `{cell_x}`, `{cell_z}`, `{workspace}`; `{{` and `}}` are literal braces. A placeholder with no value (no base tmap, map not named `world_NN.mcl`, no walkable cell) is an error shown before anything starts. The start cell is the walk-mode marker, else the selected entity or server item, else the 3D camera target, moved to the nearest walkable cell. `{server_dir}` always exists; it holds only the changed server files (empty without edits).

`.bat`/`.cmd` scripts run through `cmd.exe`, which re-reads the command line: an argument containing one of `& | < > ^ % ! "` (for example a map folder with `&` in its name) is refused with a message instead of being started with a changed command. Spaces are fine. Use an `.exe`, PowerShell or Python script when paths may contain those characters. A run requested in the middle of a brush stroke or drag waits until it ends.

Safety: only you can set the command (Settings or the config file). There is no MCP tool and no environment variable that sets or changes it. The MCP tool `map_playtest` (`action`: `start`, `status`, `stop`) exists only when you tick **Let the MCP link start the test command** (`allow_mcp_test_run = true`, off by default); it runs the command you configured, refuses a map with errors and cannot change anything else. Example script (name is yours): `run_playtest.bat` copying `%1` into your test setup and launching it.

## Server spawns, NPCs and warps

With a server Data folder configured (`server_data_dir`), the editor loads the text files of the opened map's world (`worldN-mmap.scp`, `worldN-npc.scp`, `Warp.scp`, `Mobs.scp`) and adds three layers to the 2D map, the minimap and the 3D view:

- **Server spawns**: green rectangles (the cells a species spawns in) labelled `species Llevel xN` (N = rectangles of that species in the world). Orange = the reference cell is blocked or the rectangle leaves the map, red = every cell is blocked.
- **Server NPCs**: magenta markers with the NPC index; gate NPCs show their destination (`-> w2 (82,236)`).
- **Server warps**: cyan diamonds at the arrival cells that land in this world (rows of `Warp.scp`).

The world number comes from the map file name (`world_NN.mcl`); the Server tab (right panel) can override it. With the Select tool, click a marker or rectangle (model objects keep click priority over the large spawn rectangles) and drag it to another cell; the Server tab edits species, rectangle, respawn interval and the other fields, adds (button, then click the map), duplicates and deletes spawns, lists the checks (blocked cells, outside the map, unknown species) and saves. Server edits have their own undo stack: Ctrl+Z / Ctrl+Y act on it while the Server tab is shown. **Save to workspace** writes only the changed files, formatting preserved byte for byte, to `<workspace>\server_data\` (`Data_World\...`, `Warp.scp`), never into the server Data folder. `Warp.scp` is shared by all worlds. Format notes: `docs/server-data-format.md`.

## Baking shadows

The colour maps store colour x light merged, so moving objects or editing terrain leaves the old lighting behind. **Tools > Bake shadows...** (also MCP `map_bake_shadows` and `cabal-map bake`) recomputes the light (sun from the map, slope shading, terrain and model shadows) and applies it as one undo step:

- **Relight delta**: current colour x new light / old light, for "I moved a tree"; scope *Changes* finds the affected area itself. The old light is the map as loaded or as last baked.
- **Full bake**: unlit colour x light, when you have the unlit colour (an original `.map` or a 2048 x 2048 PNG).

Limits: the original maps contain slope shading and terrain shadows but no object shadows, so a first bake *adds* model shadows; the unlit colour is not in an `.mcl`, so relight cannot restore detail crushed by an old shadow; DXT1 re-encoding is lossy (only touched 4x4 blocks are re-encoded); the material ambient/diffuse are not stored (defaults 0.16 / 0.80). Details, calibration against 16 original lightmaps and performance (a heavy map bakes in about 5 s): `docs/lightmap-bake.md`.

## Saving and exporting

- **Save As...** writes a new `.mcl` (also for a document opened from a `.map`; the `.map` itself is never changed).
- **Export server tmap...** reads a base `worldN-tmap.bin` that you choose (read only) and writes a copy whose blocked flags match the edited map.
- **Export minimap...** renders the open map top-down (ground, water, placed models) and writes the client's world map `<output>\UI\Map\<world>_Max.dds` (512x512 DXT3 with mips, transparent margin, north up) plus a PNG preview; presets "match originals" (calibrated on the client's own images) and "plain", optional formats (DXT1, ARGB), sizes and a live preview. See "Minimap" below.
- **Export .map (original editor source)...** converts the current document (including unsaved edits) to `world_NN.map/.m/.ms/.msr` plus new textures (`w<NN>_*.bmp`) and a conversion report, then runs an offline check of the result. Without a texture library every texture is written out of the `.mcl`; with `map_texture_dir` / `map_samples_dir` configured, existing texture files and per-texture parameters are reused.

### Opening a `.map`

File > Open, drag and drop, the command line, the MCP tool `map_open` and `cabal-map from-map <world.map> -o <out.mcl>` read the original editor's source format. The `.map` becomes an editable document named like the `.mcl` it would be saved as; it stays unsaved until **Save As** and is never overwritten. What is built:

- Terrain meshes (all 64 blocks) are regenerated from the tile layers, vertex alpha and heights by the same generator as new maps.
- The colour map is merged with the lightmap (colour x light), 256x256 DXT1 per block, so the shading the editor baked is kept and not applied twice.
- Ground textures are read from the image files named in the `.map` (BMP, JPG, PNG, TGA) and converted to DXT1 with mips. They are searched in `--textures` / `map_texture_dir`, `<serpent_data_dir>\MapTexture`, `MapTexture` next to the map and `..\MapTexture` (the usual `Data\Map` + `Data\MapTexture` layout). A texture that is not found stays an empty entry and is listed as a warning.
- Entities, stepables, NPCs and warps come from the object list and type entries; model bounding boxes are read from the `.ebm` files when a client Data folder is known (detected from `...\Data\Map\`, or `data_dir`), otherwise they are zero and warp rectangles collapse to the object position. Walk attributes, `.m` override, `.ms` ambience and `.msr` mob codes are read when the companion files lie beside the `.map`.
- Defaults for what a `.map` does not contain: `.mcl` version 0x3ED (`--version` / `version` to change), env flag 0, entity flag 0, Heightmap2 = editor heights, one empty env object when the list is empty. Mob spawn rectangles stay in the `.msr`; the server side is not touched.

Heights below -200 are clamped by the `.map` format's loader and stay clamped. Verified: synthetic maps round-trip `.mcl` -> `.map` -> import with equal heights, tiles, alpha, attributes, objects, ambience and mobs and a colour error within DXT1 noise (mean abs error <= 1.5 on the test data; 0.62 on the 31 maps of a 2011-era client). Not verified: opening an imported or exported file in the original editor, or in the game client.

### `.map` export caveats

The original editor regenerates lightmaps when it opens a map, so a converted map that keeps the baked light shows double shadows. Mob rectangles cannot be recovered from an `.mcl`. The runtime-only shop NPC (id 50) is dropped unless `--keep-shop`. Texture names are content matches against the library. Terrain tile layers are reconstructed from the meshes (the pre-optimisation state is lost). The result is verified by an internal round trip and the open check, not by loading it in the original editor.

## Map check (Problems panel)

The editor checks the open map in the background after every edit and shows the result in the **Problems** panel (status-bar badge or View > Problems panel). Findings are grouped by severity and code with counts; the filter box matches codes and text. Clicking a finding focuses the 3D/2D view on it, selects the entity and draws a red marker (rectangle on the terrain, beam above an entity, ring on the minimap). **Re-check** forces a run; **Compare with server tmap...** adds the blocked-bit comparison against a `worldN-tmap.bin` (read only). Model files are checked when the Data folder is known.

**Save As** runs the check first. With errors a dialog lists them (**Save anyway** / **Show problems** / **Cancel**); warnings never block. Quick fixes (one undo step each) sit on the group header: delete entities (outside the map, duplicates), remove unused models, snap entities to the ground.

| Code | Severity | Meaning | Quick fix |
|---|---|---|---|
| `grid-size` | error | a grid or table has the wrong number of entries | |
| `terrain-count` | warning | terrain count is not 1 | |
| `height-nonfinite` | error | NaN / infinite heights | |
| `mesh-inconsistent`, `mesh-index-range` | error | terrain mesh counts or indices are broken | |
| `texture-ref-missing` | error | terrain faces use a texture that does not exist | |
| `texture-list-gap` | warning | faces use textures missing from the block's texture list | |
| `stuff-ref-invalid` | error | entity / stepable / NPC points outside the model table | |
| `position-nonfinite` | error | NaN / infinite position | |
| `entity-outside-map` | info | entity outside the 256x256-cell map (original maps have some) | delete |
| `entity-floating` / `entity-buried` | warning | model box more than 5000 units above / 3000 units completely below the terrain | snap to ground |
| `entity-duplicate` | warning | same model, position, rotation and scale as an earlier entity | delete |
| `model-unused` | info | model table entry that nothing uses | remove |
| `model-missing` / `model-broken` | warning | model file not found / fails to parse (needs the Data folder) | |
| `npc-outside-map` | warning | NPC outside the map | |
| `npc-on-blocked` | info | the 5x5 cells around an NPC are all blocked | |
| `warp-outside-map` | warning | warp rectangle (world units) inverted or outside the map | |
| `warp-on-blocked` | info | every cell of a warp rectangle is blocked | |
| `walk-island` | info | walkable area of 16-400 cells (8-connected) that is cut off from the largest walkable area | |
| `walk-steep` | info | walkable cells with 400+ units of height difference inside one cell | |
| `server-spawn-outside-map` / `server-spawn-blocked` | warning | server spawn rectangle reaches outside the map / its reference cell is blocked (only when the server data of the world is loaded) | |
| `tmap-mismatch` | warning | blocked bit differs from the given tmap (one finding per 32x32 block, with count and rectangle) | |
| `colormap-size` / `colormap-decode` / `texture-decode` | warning | colour map or terrain texture payload is malformed | |
| `client-block-changed` | warning | bytes [40,552) changed: the client's `xdata.enc` checksum must be regenerated | |

Thresholds were calibrated on all original maps of a 2011-era client and an EP39 client: no errors, and few warnings (see the CHANGELOG entry for the counts). They are constants at the top of `crates/cabal-map/src/check.rs`.

The MCP tool `map_fix {code, ids?}` applies the quick fix of a code (undoable, refused while AI edits are off).

Headless: `cabal-map validate <mcl> [--tmap <file>] [--json] [--no-models]` (exit code 1 with errors; the JSON is `{"errors", "warnings", "infos", "findings": [{"severity", "code", "message", "location"}]}`), and the MCP tool `map_validate` returns the same object in the result field `structured` next to the text. Library: `cabal_map::check::check`.
## New maps

File > New map..., `cabal-map new` and the MCP tool `map_new` create a flat 256x256-cell `.mcl` (all walkable or with a blocked border) with ground textures from your own image files (PNG, BMP, DXT1 DDS) and/or a **texture donor**: any existing `.mcl` whose texture table (and light, fog, water) is copied. With neither, a generated grass texture is used. The result is a normal open document: height, flatten, smooth, colour, face texture and entity tools work, **Save As** writes it, `validate` is clean and the `.map` export works. A matching server walk map needs no template (`Export server tmap...` from a base file still works, or `cabal-map new --tmap-out`).

The colour map of a new map is the neutral colour the game leaves the texture unchanged with (RGB 131,129,131; half range), so the editor's 2D and 3D views show it grey; `cabal-map render --kind textured` shows the ground textures. Generated maps are **not verified in the real client** and need an `xdata.enc` entry like any map with a changed header; details and the list of guessed fields: `docs/mcl-format.md`.

## Terrain generator

`cabal-map terrain-gen` and the MCP tool `map_generate_terrain` shape the ground of a map: hills, valleys, plateaus, cliffs, rim mountains and ravines, with ground textures picked from the map's own table and the colour map re-lit. A plan (JSON) names open areas, paths, points that must stay connected and areas to leave untouched; the result is the same for the same seed. There is no panel for it in the editor.

    cabal-map terrain-gen <in.mcl> -o <out.mcl> --preset forest-hills --seed 7 --preview out.png
    cabal-map terrain-gen --new --donor <map.mcl> -o <out.mcl> --plan plan.json
    cabal-map terrain-gen --print-settings --preset snowy-valleys     # edit and pass with --settings

Presets: `snowy-valleys`, `desert-canyon`, `forest-hills`, `flat-arena-rim`. All options: `cabal-map terrain-gen --help`.

## Auto-fill walkability

Blocked cells under walls, rocks and pillars can be proposed from the models themselves: **Tools > Auto-fill blocked cells** (needs the Data folder). Every `.ebm` mesh is placed exactly as the viewport draws it and sampled densely; each 100-unit cell is divided into 8x8 bins and a bin counts when a surface point lies inside the **height band** above the terrain at that point. A cell is proposed when the share of occupied bins reaches **min coverage**. Overhead arches and roofs above the band and flat decals below it do not block; thin vertical walls count because the surface is sampled, not its ground projection.

| Parameter | Default | Meaning |
|---|---|---|
| band | 20 .. 400 units | height range above the terrain in which geometry blocks |
| min coverage | 0.10 | occupied fraction of a cell |
| fill pockets | 30 cells | uncovered pockets this small and fully enclosed by covered cells are blocked too (inside of buildings / rock masses); 0 = off |
| skip blended / additive / alpha-tested | off | calibration found that skipping any of these loses agreement (trees and rocks are often flagged blended) |
| include / exclude | exclude `grass`, `n_pul` | model path patterns, substring or `*` wildcard |

Scope: whole map, a cell rect, or the selected entity (the cells its geometry touches). Mode **Add only** (default) never unblocks; **Replace within scope** also clears blocked cells that have no geometry. The dialog shows a live preview on the 2D map tab and in the 3D view (needs the blocked overlay on) (yellow = would block, blue = would unblock); Apply is one undo step. Only attribute bit 0x01 is touched. Models that are not solid meshes (billboards, particles, water, ...) and models that fail to load are skipped and listed.

MCP: `map_autofill_blocked` (`rect` / `block` / `entities`, `band`, `min_cover`, `fill_max`, `mode` add or replace, `dry_run`, `include`, `exclude`, `skip_blend`, `skip_additive`, `skip_alpha_test`). CLI: `cabal-map autofill <mcl> [--rect | --block | --entities] [--mode add|replace] [--band lo,hi] [--min-cover F] [--fill N] [-o out.mcl] [--render prefix]`; without `-o` it only previews. `--compare` and `--sweep` score the proposal against the blocked cells already in the map.

**How well it agrees.** The blocked cells of the shipped maps are hand-made, so they are the reference. Judged on flat ground within two cells of any model geometry (terrain cliffs are blocked for other reasons), the defaults reach a mean precision of 0.83 and recall of 0.76 over 12 maps of two clients (precision 0.87 / recall 0.63 over all cells near any model; per map numbers and the parameter sweep in `docs/autofill.md`). Trees are the main source of false proposals (crowns are wider than the blocked area around the trunk) and designer margins around rocks and forests are missed: treat the result as a proposal, preview it, and use "Add only".
## Minimap

`File > Export minimap...`, `cabal-map minimap` and the MCP tool `map_export_minimap` write the world-map image the client shows for a world: `<out>\UI\Map\<N>_Max.dds` and `<N>_Max.preview.png`. `N` comes from `world_NN.mcl` (override in the dialog, `--world`, `world`). The render is a CPU rasteriser (no GPU needed, so the CLI and the headless MCP server produce the same image as the GUI): ground tiles with the baked colour map, water tint, and the placed models read from the Data folder (`data_dir`; without it only the ground is drawn). Files are written only below the output folder (default `<workspace>\minimap`); copy them to the client's `Data\UI\Map` yourself. Layout, formats and the measurements behind them: `docs/minimap-format.md`.

    cabal-map minimap world_22.mcl --data-dir "D:\Games\Cabal\Data" --out D:\CabalMaps\out --preset match-originals
    cabal-map minimap world_02.mcl --compare "D:\Games\Cabal\Data\UI\Map\2_Max.dds" --side-by-side cmp.png
    cabal-map minimap --survey "D:\Games\Cabal\Data" [--worlds 1,2] [--search] [--fit-tone]

High-resolution render (cargo example, not part of `cabal-map`): top-down, north up, tiled, for zoomable big maps:

    cargo build --release -p cabal-minimap --examples
    target\release\examples\hires.exe <world_NN.mcl> <client Data dir> <out dir> <name> [--ppc 64] [--tone match|none] [--world N] [--combine add|mod2x] [--no-objects] [--no-water] [--crop x0,z0,w,h] [--no-pyramid]

Writes `<name>_16k.png`, `_8k.png`, `_4k.png` (for `--ppc 64`) and `<name>/<level>/<x>_<y>.png` (1024-px tiles, levels 1k..16k). `--tone match` fits a monotone per-channel curve to the game's `<Data>\UI\Map\<N>_Max.dds`; `--crop` (cells) writes one `<name>.png` for inspection.

Not drawn: effects (`.efx`, `.eps`), billboards, water animation and shadows; the original images of a few dungeon worlds are painted schematics that no render reproduces.

## Autosave and crash recovery

While the open map (or its pending server edits) has changes that are not saved, the editor writes a recovery copy every 2 minutes (File > Settings, or `autosave_minutes`; 0 = off), only when something changed since the last copy and never in the middle of a brush stroke or drag. The UI thread only clones the map (about 4 ms on a 10 MB map); serialising and the disk write run on a worker thread.

- **Where**: `%LOCALAPPDATA%\cabal-map-editor\autosave\`, never beside the opened file and never over it. Each copy is written to a temp file, flushed and renamed; a small `.json` (original path, name, world number, time, whether server edits exist, sizes, checksums) is written last and marks the copy complete. The last 5 copies per document are kept.
- **Server edits**: spawns, NPCs and warps are held in memory until `server_save`; the changed `.scp` files are stored in the copy (`.srv`) and applied again when the server data of the restored map loads (as one undoable step). If no server data folder is configured the status bar says they were not applied; they stay in the copy until the map is saved.
- **Sessions**: every editor holds a locked marker file for as long as it runs, so a crashed or killed editor is told apart from one that is still running. Several editors can run at once; an editor only offers copies of dead sessions and never touches a live one's.
- **On start**, copies of a dead session open a dialog (map, time, size, kind): **Restore** opens the copy as an unsaved map with its original name (diff and Changes compare against the original file when it still exists), **Delete** (asks twice) removes it, **Later** keeps it. Truncated or damaged copies are skipped with a message; an older intact copy of the same map is offered instead. Undo history is not recovered. Save As never defaults to the original file name in its folder.
- **After a save** the document's copies are removed. When you close or replace a document with unsaved changes and choose "Discard", the last state is kept for 7 days and listed under **File > Recover...**.
- The status bar shows the time of the last copy, or the error (disk full, no access) in red; `map_info` reports the autosave state.

## Placement patterns

`cabal-map patterns` learns how the shipped maps are built and checks a map against it (crate `cabal-patterns`, no generator). It measures landforms (plain, hill, valley, plateau, cliff, ridge, rim mountains, basin), the walkable structure (open areas, corridors, chokepoints, loops, dead ends), how the playable border is made, ground textures by slope / height / landform and object placement (spacing, kits of repeated arrangements, density from path to wall, landmarks, what stands around NPCs and warps). Each map gets a JSON profile, a set of maps a merged profile with usual ranges and 32x32-cell area templates.

    cabal-map patterns scan [--maps <Data dir>] [--only world_0*] [--exclude name,..] [--threads N] [--out merged.json] [--detail]
    cabal-map patterns profile <map.mcl> [--out profile.json] [--overlays <dir>]
    cabal-map patterns similar <map.mcl> --rect x0,z0,x1,z1 [--top N]
    cabal-map patterns score <map.mcl> [--rect x0,z0,x1,z1] [--json]
    cabal-map patterns validate [--styles file] [--noise N]

`score` gives 0-100 per aspect with findings in plain words and a copy guard that reports areas copied from a learned map (also turned or mirrored). Custom or generated maps must stay out of the learning set: list them in `%APPDATA%\cabal-map-editor\patterns-exclude.txt` (one name or `*` pattern per line) or pass `--exclude`; empty maps and near-identical copies are left out automatically. Results are cached in `%LOCALAPPDATA%\cabal-map-editor\patterns` by file size and time. Method, reliability and validation numbers: `docs/patterns.md`.

## Safety model

- The opened file is never overwritten, in the GUI and through MCP.
- Nothing is written inside the Data folder (configured or detected from the opened map), inside `protected_dirs`, or over an existing file next to the opened one, unless the headless server runs with `--allow-overwrite` (the GUI never allows it).
- An existing file with different content is never replaced by an export unless `overwrite` is set (all files are checked before anything is written).
- Edits that change bytes [40, 552) of the map need a regenerated `xdata.enc` entry for the client to accept it; the Changes tab and `map_save` warn.

## Model browser

Toolbar **Models** (or `M`) opens a panel over the whole window width: a folder tree (plus *All*, *Favourites*, *Recently used*, *In this map*), a search box (all words must occur in the path), kind (mesh / billboard) and size filters, and a virtualised grid of thumbnails that stays smooth with thousands of models. Hover shows a larger preview with path, triangle count, bounds size and file size; the star (or the context menu) marks a favourite.

- **Drag** a thumbnail into the 3D view: a ghost of the model follows the cursor on the terrain, release to place it.
- **Click** a thumbnail to arm click-to-place: every click in the 3D view places another copy. Optional random yaw, scale jitter (percent) and base scale/yaw apply to each placement; the ghost shows the exact values the next click will use. `Esc` stops.
- Each placement is one undo step. A model that is not in the map's model table yet gets its table entry once (path relative to `Data\Object`, like existing entries).

Thumbnails are rendered off-screen with the viewport's own renderer (same materials and alpha modes, neutral background, 3/4 view framed by the model's vertices), 128 px shown / 256 px stored, lazily for the rows in view on a bounded worker queue. Models that cannot be drawn (truncated files, no geometry) show a placeholder; the hover text gives the reason.

Caches live in the per-user cache folder (`%LOCALAPPDATA%\cabal-map-editor`, override with `CABAL_MAP_CACHE`), never in the Data folder or this repository:

| File | Content |
|---|---|
| `index-<hash>.tsv` | model index of one Data folder (path, kind, triangles, bounds, size, mtime); revalidated by size and mtime on every start, only changed files are re-parsed |
| `thumbs\<hash>.png` | 256 px thumbnails, keyed by Data folder, path, file size and mtime; they are renders of your own game files, so do not share or commit them |

**Style filters**: theme, role and colour filters and a "fits this map" sort (themes of the open map's areas and colours of its objects); the tooltip shows role, theme and colour chips; **Add results to brush** puts the first 12 results (current order) into the Scatter palette. The style data is built in the background on first use (see [Model style](#model-style-colours-roles-themes)).

Favourites, recents and the jitter options are saved to `browser.json` next to `config.toml`. The first scan of a large client (EP39: about 10 000 models, 5.5 GB) takes some seconds in the background; later starts show the cached index at once.

## Model style: colours, roles, themes

`cabal-style` derives, from the client's own models, textures and maps: the 3-6 main colours of each model (surface-weighted, transparent texels ignored, OKLab), a role (building, wall, fence, tree, plant, rock, prop, floor, road, light, effect, collision-only) with confidence, themes (kinds of places learned from how maps combine models, e.g. "snow village", "desert fields"; unused models are assigned by similarity), and the colour scheme of a map or area (ground, objects, sky, fog, light; dominant and accent colours, contrast). It answers "which models fit a snowy village, and which colours go with them":

    cabal-map style themes --query snow
    cabal-map style find --theme "snow village" --role building --colour white
    cabal-map style map world_01 --block 5 --misfits
    cabal-map style themes --sheets <dir>        # one contact sheet PNG per theme

MCP: `model_describe`, `models_find_style`, `style_themes`, `map_colour_scheme`, `map_misfits`. Results are cached in the per-user cache folder (`style-facts-<hash>.json`, `style-maps-<hash>.json`); the first run on a 10 000-model client takes about 15 s, later runs under a second. Method and measured reliability (role accuracy about 79 % on hand labels, held-out theme agreement 4x chance): `docs/style.md`.

## MCP server (AI assistants)

`cabal-map.exe mcp` speaks MCP over stdio (JSON-RPC 2.0).

Claude Code:

    claude mcp add cabal-map -- C:\Tools\CabalMapEditor\cabal-map.exe mcp --data-dir "D:\Games\Cabal\Data" --workspace "D:\CabalMaps"

Any other MCP client: configure a stdio server with the command `C:\Tools\CabalMapEditor\cabal-map.exe` and arguments `mcp`, `--data-dir`, `D:\Games\Cabal\Data`, `--workspace`, `D:\CabalMaps`.

Modes:
- **Headless** (`--headless`, or no GUI running): maps live in the `cabal-map` process; `map_save` writes new files under the workspace.
- **Attached** (`--attach`; the default when the GUI is running): every tool call is forwarded to the GUI and runs on the document you are looking at, in the same undo history. Extra tools `map_focus` / `map_select` / `map_camera` move your view; `map_view {"screenshot": true}` returns the real 3D viewport. The "Allow AI edits" switch in the status bar (or `--no-ai-edits`) makes edit tools fail while read tools keep working.

`map_new` arguments (all optional): `version`, `height`, `border`, `textures` (file paths), `texture_size`, `donor` (+ `donor_textures`, `donor_environment`), `base_texture`; it opens the new map as the current document (in attached mode: in the editor, like `map_open`).

Model tools (work without an open map, headless or attached):

| Tool | Use |
|---|---|
| `models_search` | `query` (all words), `folder`, `kind` (mesh / billboard), `size` (small ... huge), `in_map`, `limit`, `offset`: paths relative to `Data\Object` (the form `map_add_entity` takes) with kind, triangles and bounds size. Without arguments it lists the top-level folders |
| `model_thumbnail` | `path` (+ `size`): PNG of one model so the assistant can look at it. Attached: rendered by the editor's GPU renderer (billboards included); headless: software rasteriser, meshes only |

Typical flow: `map_open` (or `map_new`), `map_view`, edits, `map_diff`, `map_validate`, `map_save` (with `tmap_base` to also write the synced server tmap), `map_export_map`.

Building a whole map or a large area: `map_generation_brief`, `map_new`, `map_design_plan`, `map_generate_terrain`, then per region `map_examples`, `map_place_group` / `map_place_path` / `map_scatter`, and review with `map_view` (`plan`, `facing`), `map_camera` and `map_critique`.

### MCP tools

All tools take an optional `map` (session id from `map_open`, default: the last opened map). Rects are `[x0,z0,x1,z1]` cells, inclusive, 0..255 (1 cell = 100 world units).

| Tool | Purpose |
|---|---|
| `map_open` | Open a `.mcl` or a `.map` (+ `.m/.ms/.msr`; options `textures_dir`, `version`) in memory (never modified); returns a session id |
| `map_new` | Create a flat 256x256-cell map (ground textures from files and/or a donor `.mcl`, optional blocked border) and open it as a session; unsaved until `map_save` |
| `map_info` | Header, counts, height range, blocked cells, undo depth |
| `map_view` | Top-down PNG of a rect/block: `overlays` (blocked, grid, entities, npcs, warps, water; `plan` = numbered design-plan regions, `facing` = the front of each object), `kind` (view, heightmap, attr), `ground: true` for the composed ground look (default: colour map only); a rect end of 256 is read as 255. Attached: `screenshot: true` returns the real 3D viewport |
| `map_get_cells` | Text grid of walkable/blocked cells (max 4096 cells) with a height summary |
| `map_list_entities`, `map_list_npcs`, `map_list_warps`, `map_list_models`, `map_list_textures` | Listings (model names are relative to `Data\Object`) |
| `map_add_entity` | Place a model; a model that is not in the table yet gets an entry from its `.EBM` header, stored exactly as given |
| `map_add_entities` | Place many models in one undo step, all-or-nothing |
| `map_move_entity`, `map_rotate_entity`, `map_scale_entity`, `map_clone_entity`, `map_delete_entity` | Edit one placed model |
| `map_transform_entities` | Many models in one undo step: select by `ids` or `rect` / `block` / `name` filters; `scale`, `yaw`, `translate` about `pivot` (default: centroid; `pivot_entity`), `individual`, `snap_ground` (`origin` / `bottom`), `align_slope` |
| `map_clone_entities`, `map_delete_entities` | Batch duplicate (with `offset`, returns the new ids) / delete, one undo step each |
| `map_clear` | Empty whole sections: entities, npcs, stepables, warps, mobs, sounds |
| `map_prune_models` | Drop model table entries nothing uses (references renumbered) |
| `map_autofill_blocked` | Propose/apply blocked cells from model geometry: `rect`/`block`/`entities`, `band`, `min_cover`, `fill_max`, `mode` add or replace, `dry_run`, `include`, `exclude`, `skip_blend`, `skip_additive`, `skip_alpha_test` (one undo step) |
| `map_set_blocked` | Set/clear attribute bits on a rect: `bit` is a mask (several bits per call), `all_bits` covers all five defined bits |
| `map_set_height`, `map_flatten`, `map_smooth` | Terrain height edits (mesh vertices follow) |
| `map_set_water` | Water: `level` (ReflectLevel), `color` (`#AARRGGBB`), `operation`, `bump`, `speed` |
| `map_get_environment`, `map_set_environment` | Light, fog, env objects: stored values, the effective look (with fallbacks and notes) and the sky texture status; edit fog start/end/colour, light direction/diffuse/specular/ambient, env objects |
| `map_set_grid` | Bulk write of heights and/or full attribute dwords for a rect |
| `map_set_face_texture` | Per-face terrain texture (base / detail / both layer) |
| `map_paint_texture` | Texture brush: `mode` layer1 / layer2 / alpha / erase, `rect`/`block` or `center` + `radius` (`round`), `texture`, `alpha`, `strength`, `falloff`; one undo step |
| `map_add_texture`, `map_list_texture_files` | Add a PNG/BMP/DXT1 DDS from the texture folder to the map's table (returns the id; `size` for converted images); list the files that can be added |
| `map_paint_colormap`, `map_copy_colormap` | Colour map painting and copying (8 px per cell) |
| `map_paint_image` | Blend an RGBA image into the colour map (base64, per-pixel alpha) |
| `map_scatter` | Model brush: scatter a weighted palette over a `region` (circle, stroke, rect, polygon, cells) on the visual ground; `density`, `seed`, `cluster`, `masks`, per-model `scale`, `yaw`, `spacing`, `snap`, `max_tilt`; `dry_run` reports counts and why spots were rejected; `mark_blocked`; one undo step. Repeating a call over the same region adds nothing once the density is reached |
| `map_scatter_erase` | Remove objects in a `region`: only `models`, or `all`; `dry_run` counts |
| `map_place_group` | Place an `anchor` model and `items` by relation (near, around, along, against, front, behind, left, right); positions come from the model bounds. `grid`, `avoid`, `clear`, `dry_run`, `preview`; one undo step |
| `map_place_path` | Repeat a `model` along a polyline of `points` (fences, walls, roads): `spacing`, `align`, `corner_model`; `width` + `blocked` also set or clear the cells along it; `preview`; one undo step |
| `prefab_save`, `prefab_list`, `prefab_place`, `prefab_delete` | Save the objects of a `rect` as a named prefab in `<workspace>/prefabs/` (model references only, no model data), list them, place one at a cell (`rotate` 0/90/180/270, `scale`, `preview`; one undo step), delete the file |
| `map_generate_terrain` | Generate terrain from a `preset`, `settings` and a `plan` (open areas, paths, points that must stay connected, areas to keep); `dry_run` returns a report and a preview; one undo step. See Terrain generator |
| `map_generation_brief` | First call when designing a map: layout plan, terrain settings, model palettes and scatter passes measured from real maps of a `style` (desert, snow, jungle, city, dungeon, lake); `regions`, `seed`, `json`. Read-only |
| `map_design_plan` | `action` set / get / clear: the concept, named regions (theme, shape, landmark) and passages of the open map; checks overlaps, sizes and walkable routes, and reports what is built per region |
| `map_examples` | Real areas of the learned maps that match `keywords` (and `style`), each with its anchor, the models around it and a ready `map_place_group` item. Read-only |
| `map_critique` | Compare the open map's objects with the placement habits of real maps (chains, 90-degree grid, scale, usual neighbours) and judge the regions of the design plan; findings with example cells. Read-only |
| `map_heatmap` | PNG + statistics: `kind` spawn_density, walkable, walk_distance (from the warps), empty_ground or height. Read-only |
| `map_compare`, `map_restore` | Differences to another `.mcl` (`other`, `rect`, `preview`); copy `what` (height, attr, textures, entities) from it into the open map, one undo step. `entities` replaces the full entity / NPC / warp lists, not only those in `rect` |
| `map_zones_info`, `map_zones_view` | Sound and ambience zones: ids with cell counts and sound files; colour-coded PNG of a `layer` |
| `map_paint_zone`, `map_set_ambience_zone` | Set a zone id on a `rect` of the sound or ambience `layer`; set the sound files and mix ratios of an ambience zone. One undo step each |
| `map_path` | Is there a walkable route between two cells? `from`, `to`, `max_cells`; reachable, steps, length, cell list or the reason (read-only) |
| `map_undo`, `map_redo`, `map_diff`, `map_validate` | History, change summary, structural checks |
| `map_save` | Write a new `.mcl`; with `tmap_base` also the synced server tmap: the blocked bit is synced over the whole 256x256 grid by default, `sync_rect` restricts it to the edited area and keeps the base elsewhere |
| `map_export_map` | Export to the original editor's `.map` source |
| `map_focus`, `map_select` | Attached only: move the user's view / get and set the selection (`entities` list, `entity`, `add`, `clear`; returns the selected ids) |
| `map_camera` | Attached only: point the 3D view at a `cell` (`dist`, `pitch`, `yaw`, `blocked` layer), then `map_view {"screenshot": true}` |
| `map_export_minimap` | Render the map top-down and write `<out_dir>/UI/Map/<world>_Max.dds` (+ PNG preview); returns the paths and a small preview image. Options: `world`, `preset` (`match-originals`, `plain`), `format` (`dxt3`, `dxt1`, `argb`), `size`, `mips`, `objects`, `water`, `data_dir`, `overwrite` |
| `patterns_style`, `patterns_similar`, `patterns_score` | Learned style of a map folder (`maps_dir`, default the Data folder; `only`, `exclude`, `refresh`): short profile or `detail`, `open_map` adds the open map; similar places to a `rect` of the open map; style score of the open map (unsaved edits included) per aspect with findings and copy guard, or of a `rect`. Read-only |
| `model_describe`, `models_find_style`, `style_themes`, `map_colour_scheme`, `map_misfits` | Model style: role, themes and colours of a model; find models by theme / role / colour / fit; list themes; colour scheme of a map or area (open map or `map_name`, `rect` / `block`); placed models that do not fit their area. See `docs/style.md` |
| `map_playtest` | Attached only, and only when the user enabled `allow_mcp_test_run`: start / status / stop of the configured test command. It cannot set the command |
| `spawns_list` | Server spawn rectangles of the map's world (species level/HP from `Mobs.scp`) plus blocked-cell / outside-map issues; needs `server_data_dir`, world from the map file name or `world` |
| `spawn_add`, `spawn_update`, `spawn_delete` | Add, change or delete a server spawn (index from `spawns_list`); in memory until `server_save` |
| `spawn_brush` | Fill the walkable cells of a `rect` with spawn rectangles of a `species` (`density`, `size`, `spacing`, `interval`), or `erase` those that overlap it; `preview` returns a PNG. In memory until `server_save` |
| `npcs_list`, `npc_move` | Server NPC rows with gate destinations (not the `.mcl` markers of `map_list_npcs`); move one to a cell |
| `warps_list` | Warp arrival cells in this world and the gate NPCs that offer warps |
| `server_save` | Write the changed server files below `<workspace>/server_data` (never into the server Data folder). `map_view` also takes the overlays `spawns`, `server_npcs`, `server_warps` |

The GUI's control endpoint is newline-delimited JSON on `127.0.0.1` only (default port 47631, falls back to a random one), protected by a random token stored in `%LOCALAPPDATA%\cabal-map-editor\endpoint.json`.

## CLI

    cabal-map new --out <file.mcl> [--version 0x3EF] [--height H] [--texture <png|bmp|dds>]... [--texture-size N] [--donor <map.mcl> [--donor-textures 1,2] [--no-donor-env]] [--base N] [--border] [--tmap-out <file>] [--overwrite]
    cabal-map info <mcl>
    cabal-map roundtrip <mcl...> | --all <dir>
    cabal-map validate <mcl> [--tmap <worldN-tmap.bin>] [--json] [--no-models]
    cabal-map render <mcl> [--rect x0,z0,x1,z1 | --block N] [--overlay blocked,grid,entities,npcs,warps,spawns,server_npcs,server_warps] [--world N] [--ground] [--size N] [--kind view|heightmap|attr] -o out.png
    cabal-map spawns --world N [--map <mcl>] [--species S] [--rect x0,z0,x1,z1] [--limit N]
    cabal-map minimap <mcl> [--out <dir>] [--world N] [--preset match-originals|plain] [--format dxt3|dxt1|argb] [--size N] [--no-objects] [--no-water] [--no-mips] [--tune k=v,...] [--overwrite]
    cabal-map minimap <mcl> --compare <original.dds> [--search] [--side-by-side out.png]
    cabal-map minimap --survey <Data dir> [--worlds 1,2] [--search] [--fit-tone]
    cabal-map export-tmap <mcl> --base <tmap> -o <out>
    cabal-map to-map <mcl> [--out <dir>] [--data <original-editor Data dir>] [--keep-shop] [--overwrite]
    cabal-map from-map <world.map> -o <out.mcl> [--version 0x3ED] [--textures <MapTexture dir>] [--overwrite]
    cabal-map bake <mcl> -o <out.mcl> [--before <old.mcl>] [--mode relight|full] [--scope changes|whole|rect|entities] [--dry-run] [--preview out.png] ...   (cabal-map bake --help)
    cabal-map autofill <mcl> [--rect x0,z0,x1,z1 | --block N | --entities id,..] [--mode add|replace] [--band lo,hi] [--min-cover F] [--fill N] [--no-default-exclude] [-o out.mcl] [--compare | --sweep]
    cabal-map patterns <scan|profile|similar|score|validate> ...   (see Placement patterns)
    cabal-map style <model|find|map|themes|eval|stats> ...   (see Model style)
    cabal-map terrain-gen <in.mcl> -o <out.mcl> [--preset NAME] [--seed N] [--plan plan.json] [--settings settings.json] [--region x0,z0,x1,z1] [--preview out.png] [--dry-run] ...   (see Terrain generator)
    cabal-map mcp [--attach | --headless] [--allow-overwrite]
    cabal-map settings

The shared flags from the configuration table work on every command that needs them. `render --ground` composes the real ground (tile textures blended by the vertex alpha, then the colour map) instead of the bare colour map; the rect is inclusive (cells 0..255).

## Rendering and performance

Terrain: one mesh per 32x32-cell block (four vertices per cell), frustum culled. The ground is drawn from the map data: tile1/tile2 textures from the map (texture array, mip-mapped, 16x anisotropic, UVs from the map's own meshes) blended by the per-vertex alpha, then the baked colour map combined with modulate-by-two (`tile * colourmap * 2`; add-signed is an option in the 2D/CLI preview). The viewport toggle `3D ground` switches between textured, colour map only and flat; face-texture, height and colour edits update only the affected blocks. Cells with unusable mesh data fall back to the colour map; the status text counts such blocks. See `docs/mcl-format.md`, "Ground look". Models: real `.ebm` meshes (mip-mapped, anisotropic) with the client's alpha modes (opaque, alpha test, blend, additive), loaded on background threads with an LRU GPU budget (default 768 MB); failed models stay as grey boxes and are listed with the reason in the Models tab. Placement follows the client's transform (S * R(quaternion) * T, terrain height added to Y). On an NVIDIA RTX 5070, the heaviest EP39 map (21.7k entities) renders the default whole-map view in about 1.3 ms of render + GPU time (textured ground included).

## Self-test

    cabal-map-editor --self-test <mcl> --out <dir> [--shot name,cellX,cellZ[,dist[,pitch[,yaw[,lift]]]]]... [--shot-clean] [--ground textured|colour|flat] [--lighting editor|game] [--bench]

Opens a real window, drives the tool code paths, the control endpoint, saving and reloading, walk mode (`selftest_walk.png`), writes screenshots to `<dir>` (`area_<name>.png` for every `--shot`; `lift` raises the orbit target above the ground, in world units, for eye-level views; `--shot-clean` hides the blocked overlay), prints `SELFTEST PASS/FAIL` and exits. `cabal-map-editor --test-mode --browser-test <Data> --out <dir> [--map <mcl>] [--bt-cols 8 --bt-rows 6 --bt-bench N --bt-tag name]` exercises the model browser: index time, a contact sheet of real thumbnails (`sheet_<tag>.png`), cold and cached thumbnail throughput, and with `--map` the ghost, placement, undo and window screenshots. `--align-report <mcl>` prints a statistic of how well the model placement agrees with the blocked cells.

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

Format notes: `docs/mcl-format.md`, `docs/minimap-format.md`, `docs/ebm-format.md`, `docs/map-format.md`, `docs/server-data-format.md`, `docs/lightmap-bake.md`; auto-fill calibration: `docs/autofill.md`; model style method: `docs/style.md`; placement patterns: `docs/patterns.md`. The server-data tests that read real files need `CABAL_SERVER_DATA` (and `CABAL_DATA` for the map alignment check); without them they print `skipped` and pass. See `CONTRIBUTING.md` and `CHANGELOG.md`.

## License

MIT, see `LICENSE`.
