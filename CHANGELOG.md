# Changelog

## Unreleased

- Water: sea tiles are drawn in the 3D view as a translucent animated surface at the map's reflect level (Layers > Water), tinted in the 2D view, CLI `render --overlay water` and MCP `map_view`. Water level / colour / operation / bump / speed are editable with undo (panel, `map_set_water`); `map_info` reports the water.
- Server spawns, NPCs and warps: new `cabal-server-data` crate (lossless `.scp` reader/writer, typed spawn/NPC/warp/species views), viewport layers in 2D, minimap and 3D with picking, dragging, an inspector tab, checks and a save that writes only changed files below the workspace. New setting `server_data_dir` (`CABAL_SERVER_DATA`, `--server-data`), MCP tools `spawns_list`, `spawn_add`, `spawn_update`, `spawn_delete`, `npcs_list`, `npc_move`, `warps_list`, `server_save`, CLI `cabal-map spawns`, and the `spawns` / `server_npcs` / `server_warps` render overlays.

## 0.2.0

3D ground and MCP additions.

- Real ground in the 3D viewport: the map's tile textures (texture array, mip-mapped, 16x anisotropic, UVs from the map meshes) blended by the vertex alpha, combined with the colour map add-signed. Viewport toggle `3D ground`: textured (default) / colour map only / flat. Live update after height, colour and face-texture edits; blocks with unusable mesh data fall back to the colour map and are counted in the status text. Works for map versions 0x3ED/0x3EE/0x3EF.
- 2D: layer "Ground textures (2D)"; `cabal-map render --ground`; `map_view` option `ground`. Default output unchanged.
- `cabal-map-editor --self-test`: `--shot` takes a `lift` field (orbit target above the ground, for eye-level views), `--shot-clean` hides the blocked overlay, `--ground` picks the ground look.
- MCP tools added since 0.1.0: `map_clear`, `map_prune_models`, `map_set_grid`, `map_add_entities`, `map_paint_image`; new in this version: `map_save` option `sync_rect` (sync the blocked bit of the server tmap only inside a rect; default is still the whole grid), `map_set_blocked` takes a bit mask in `bit` and an `all_bits` flag, `map_view` accepts a rect end of 256 (read as 255) and has the `ground` option.
- Fix: `map_add_entity` / `map_add_entities` stored a doubled prefix (`Object\object\...`) for a model that was not in the table yet. Model names are relative to `Data\Object`; the name is now stored exactly as given and the `.EBM` is found at `<Data>\Object\<name>`.
- Docs: the `.mcl` header is 132 B (0x3ED) / 136 B (0x3EE+), not 128 / 132; model paths are relative to `Data\Object`; new "Ground look" section; README lists all MCP tools.
- Workspace version 0.2.0.

## 0.1.0

First public version.

- `.mcl` maps (0x3ED/0x3EE/0x3EF): lossless load/save, validation, PNG previews, edit operations with undo/redo and diff.
- `.ebm` models (0x3ED-0x3F1) and `.ebs` billboards: parser, OBJ export, software preview.
- 3D editor (egui + wgpu) with real models, billboards, brushes (walkability, height, floor texture, colour), entity tools and gizmo, 2D map and minimap.
- Server walk map (`worldN-tmap.bin`) sync, `.mcl -> .map` export for the original map editor with an offline open check.
- Built-in MCP server (headless and attached to the GUI).
- Per-user settings (config file, environment variables, flags); synthetic test fixtures so the tests run without game files.
