# Changelog

## 0.1.0

First public version.

- `.mcl` maps (0x3ED/0x3EE/0x3EF): lossless load/save, validation, PNG previews, edit operations with undo/redo and diff.
- `.ebm` models (0x3ED-0x3F1) and `.ebs` billboards: parser, OBJ export, software preview.
- 3D editor (egui + wgpu) with real models, billboards, brushes (walkability, height, floor texture, colour), entity tools and gizmo, 2D map and minimap.
- Server walk map (`worldN-tmap.bin`) sync, `.mcl -> .map` export for the original map editor with an offline open check.
- Built-in MCP server (headless and attached to the GUI).
- Per-user settings (config file, environment variables, flags); synthetic test fixtures so the tests run without game files.
