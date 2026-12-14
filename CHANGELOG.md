# Changelog

## Unreleased

- Multi-select and group editing: Shift+click adds, Ctrl+click toggles, box select in the 3D and 2D views, Ctrl+A / Esc, invert, same model, select by name pattern. The group has one gizmo at its pivot (centroid or last selected): translate, rotate about the pivot (positions and each yaw, pitch/roll kept) and a numeric panel for move / rotate / scale / height above ground. Arrow-key nudge, duplicate (Ctrl+D), delete, copy / cut / paste through the system clipboard (JSON text, works between maps and editor instances, adds missing models once), snap to ground (origin or bounds bottom, optional slope alignment). Every operation, and every drag, is one undo step. Outlines for all selected entities, pivot marker, rubber band, selection count in the status bar.
- MCP: `map_transform_entities`, `map_clone_entities`, `map_delete_entities` (batch, one undo step); attached `map_select` takes a list of ids (`entities`, `add`, `clear`) and returns the current selection.
- Core: `cabal_map::group` (group maths, snap, batch `Editor::transform_entities` / `delete_entities` / `clone_entities`).
- Sky, fog and light from the map: viewport mode "Lighting: Game (sky, fog, light)" draws the sky box from `Data\ENV\<map name>.dds` (gradient from the fog colour when there is none), distance fog (game range or editor range x N) on terrain, models and water, and the map's sun direction / colours on models (terrain keeps its baked light); "Editor (flat, clear)" stays the default. Environment panel with undo, MCP `map_get_environment` / `map_set_environment`, self-test option `--lighting editor|game`. Survey of the light / fog / env-object / sky data of both clients in `docs/mcl-format.md`: ambient colour and the point-light fields are placeholders or garbage, env objects are weather effects, the sky is chosen by file name.
- Minimap generator: new `cabal-minimap` crate renders a map top-down (ground, water, placed `.ebm` models, CPU rasteriser) and writes the client's `UI\Map\<N>_Max.dds` (DXT3/DXT1/ARGB, mips, transparent margin) plus a PNG preview. File > Export minimap... (preset, format, size, preview), CLI `cabal-map minimap` (export, `--compare` against an original, `--survey` over a client), MCP tool `map_export_minimap`. Layout and look measured against the originals of both clients (orientation, scale, tone), see `docs/minimap-format.md`.
- Water: sea tiles are drawn in the 3D view as a translucent animated surface at the map's reflect level (Layers > Water), tinted in the 2D view, CLI `render --overlay water` and MCP `map_view`. Water level / colour / operation / bump / speed are editable with undo (panel, `map_set_water`); `map_info` reports the water.
- Server spawns, NPCs and warps: new `cabal-server-data` crate (lossless `.scp` reader/writer, typed spawn/NPC/warp/species views), viewport layers in 2D, minimap and 3D with picking, dragging, an inspector tab, checks and a save that writes only changed files below the workspace. New setting `server_data_dir` (`CABAL_SERVER_DATA`, `--server-data`), MCP tools `spawns_list`, `spawn_add`, `spawn_update`, `spawn_delete`, `npcs_list`, `npc_move`, `warps_list`, `server_save`, CLI `cabal-map spawns`, and the `spawns` / `server_npcs` / `server_warps` render overlays.

- Map check (#14): structured findings (severity, stable code, message, location) in `cabal_map::check`; `cabal-map validate --json` and a `structured` field in the `map_validate` MCP result; the text output keeps its shape (long runs of one code are cut after 5 lines).
- New checks: entities/NPCs/warps outside the map, floating or buried entities, duplicates, unused/missing/unparseable models, unreachable walkable islands, extremely steep walkable cells, tmap mismatches (grouped per 32x32 block), missing terrain textures, undecodable colour maps/textures.
- Editor: Problems panel (grouped, filterable, click to focus and mark in 3D/2D/minimap), status-bar badge, automatic check before Save As with a "Save anyway / Show problems / Cancel" dialog, undoable quick fixes (delete entities, remove unused models, snap to ground). `--problems-shot` self-test option.
- MCP `map_fix` (quick fix by finding code); with server data loaded the check adds `server-spawn-outside-map` and `server-spawn-blocked`, reusing the server crate's own checks.
- Calibration on all original maps (31 maps of a 2011-era client, 98 maps of an EP39 client): 0 errors. Findings per code, total (maps affected): `entity-outside-map` info 520 (18) / 1131 (54), `model-unused` info 562 (26) / 1769 (87), `npc-on-blocked` info 162 (23) / 356 (53), `walk-island` info 67 (11) / 197 (52), `walk-steep` info 36 (10) / 177 (42), `warp-on-blocked` info 0 / 6, `entity-duplicate` warning 24 (3) / 25 (4), `entity-floating` warning 0 / 117 (8), `entity-buried` warning 0 / 141 (11), `model-missing` warning 1 / 15, `model-broken` 0 / 1, `npc-outside-map` 1 / 4.
- Shadow baking: new `cabal-map-bake` crate (BVH ray caster, light model calibrated on 16 original lightmaps), Tools > Bake shadows... dialog with preview overlay and progress, MCP tool `map_bake_shadows`, `cabal-map bake`. Relight delta and full bake modes, scopes whole / rect / entity / changes, one undo step, only touched DXT blocks re-encoded. See `docs/lightmap-bake.md`.
- Placement math (`rotate`, `client_height`, `place_point`) moved to `cabal_map::place` so viewport and baker share it.
- 3D textured ground is no longer shaded a second time (the colour map already carries the light); `--self-test` also runs a small Bake dialog rect bake and its undo.
- Model browser: bottom panel with folder tree, search, kind/size filters, favourites and recents, and a virtualised thumbnail grid over `Data\Object`. Thumbnails are rendered off-screen with the viewport renderer and cached in the user cache folder; the model index is cached too and revalidated by size and mtime.
- Drag a thumbnail into the 3D view (ghost model on the terrain) or arm click-to-place with optional random yaw and scale jitter; one undo step per placement, model table entry created once.
- MCP: `models_search` and `model_thumbnail`.
- `cabal_ebm::index` (scan, cache, search) and `ebm index <Data>` timing command; `--browser-test` mode of the editor.
- New empty maps: `Mcl::new_empty`, `cabal-map new`, MCP tool `map_new` and File > New map... (flat 256x256 map; ground textures from PNG/BMP/DDS files and/or a donor map; optional blocked border; matching server walk map via `Tmap::new_empty` / `--tmap-out`).
- Terrain mesh generator (`cabal_map::terrain_mesh`): rebuilds block meshes from tile layers, alpha and heights; reproduces all meshes of 129 shipped maps up to vertex order. `paint_detail` creates detail faces. `cabal-mapfile` forward model uses it.
- Ground look: the colour map is now combined as MODULATE2X (`tile * map * 2`) by default in the 2D preview and the 3D viewport; add-signed stays available (`--ground-combine addsigned`). Reason: add-signed turns 16 % of the ground pixels of shipped maps black (20-47 % on shadowed ones), modulate-by-two 4.8 %; inferred from data, not read from the client.
- Self-test no longer assumes entities; a freshly created map counts as modified until it is saved.
- Generated maps are not verified in the real client.

## 0.2.0

3D ground and MCP additions.

- Real ground in the 3D viewport: the map's tile textures (texture array, mip-mapped, 16x anisotropic, UVs from the map meshes) blended by the vertex alpha, combined with the colour map add-signed (changed to modulate-by-two in the next release, see Unreleased). Viewport toggle `3D ground`: textured (default) / colour map only / flat. Live update after height, colour and face-texture edits; blocks with unusable mesh data fall back to the colour map and are counted in the status text. Works for map versions 0x3ED/0x3EE/0x3EF.
- 2D: layer "Ground textures (2D)"; `cabal-map render --ground`; `map_view` option `ground`. Default output unchanged.
- `cabal-map-editor --self-test`: `--shot` takes a `lift` field (orbit target above the ground, for eye-level views), `--shot-clean` hides the blocked overlay, `--ground` picks the ground look.
- MCP tools added since 0.1.0: `map_clear`, `map_prune_models`, `map_set_grid`, `map_add_entities`, `map_paint_image`; new in this version: `map_save` option `sync_rect` (sync the blocked bit of the server tmap only inside a rect; default is still the whole grid), `map_set_blocked` takes a bit mask in `bit` and an `all_bits` flag, `map_view` accepts a rect end of 256 (read as 255) and has the `ground` option.
- Fix: `map_add_entity` / `map_add_entities` stored a doubled prefix (`Object\object\...`) for a model that was not in the table yet. Model names are relative to `Data\Object`; the name is now stored exactly as given and the `.EBM` is found at `<Data>\Object\<name>`.
- Docs: the `.mcl` header is 132 B (0x3ED) / 136 B (0x3EE+), not 128 / 132; model paths are relative to `Data\Object`; new "Ground look" section; README lists all MCP tools.
- Workspace version 0.2.0.
- Auto-fill walkability from object footprints: proposes blocked cells from the real `.ebm` geometry of the placed models (height band above the terrain, minimum cell coverage, optional fill of enclosed pockets, include/exclude by model name). Tools > Auto-fill blocked cells (live 2D preview, one undo step), MCP tool `map_autofill_blocked`, CLI `cabal-map autofill` (also `--compare` / `--sweep` to calibrate against a map's own blocked cells). The preview is drawn on the 2D map and tinted into the 3D blocked overlay (yellow = would block, blue = would unblock); editor option `--shot-autofill` for screenshots, and a self-test step covers preview, apply and undo.
- `cabal_map::place`: the entity placement math (rotation, terrain height, model-to-world) now lives in the library and is shared by the viewport and the headless tools.

## 0.1.0

First public version.

- `.mcl` maps (0x3ED/0x3EE/0x3EF): lossless load/save, validation, PNG previews, edit operations with undo/redo and diff.
- `.ebm` models (0x3ED-0x3F1) and `.ebs` billboards: parser, OBJ export, software preview.
- 3D editor (egui + wgpu) with real models, billboards, brushes (walkability, height, floor texture, colour), entity tools and gizmo, 2D map and minimap.
- Server walk map (`worldN-tmap.bin`) sync, `.mcl -> .map` export for the original map editor with an offline open check.
- Built-in MCP server (headless and attached to the GUI).
- Per-user settings (config file, environment variables, flags); synthetic test fixtures so the tests run without game files.
