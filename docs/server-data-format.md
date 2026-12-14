# Server world data (`.scp`) notes

Facts observed on a 2011-era server data set (59 worlds). Everything here is derived from the files themselves (header rows and value statistics) and checked against the matching `.mcl` maps; columns whose meaning could not be established stay raw in the editor and are never rewritten.

## Container

Plain text, usually CP949 (only the ASCII parts matter for the files below), tab separated, `\r\n` line endings (a reader must not assume it).

- A **section** starts with a header row `[Name]<TAB>Col1<TAB>Col2...`. The header's first cell is the section name; the first data cell of every row is a **row id** and has no column name.
- Data rows follow until the next header. Blank lines separate sections and are not rows.
- `Mobs.scp` starts with `@NAME=value` definition lines (symbolic constants used by the data cells, e.g. `@AGGRESSIVE=1`); such lines, `#`, `;` and `//` lines are not rows.
- `<null>` is the literal for an empty value.
- The editor stores every line verbatim and only re-joins the cells of a line it edits, so load then save without edits is byte-identical (verified on all 218 `.scp` files of the sample set, including `.kor.scp` variants).

## Files

| File | Sections |
|---|---|
| `Data_World/worldN-mmap.scp` | `[MMap]` monster spawns, `[MissionMMAP]` |
| `Data_World/worldN-npc.scp` | `[NpcPos]`, `[WarpLst]`, `[SkillLst]`, `[ShopLst]` |
| `Warp.scp` (global) | `[Warp]` |
| `Mobs.scp` (global) | `[Mobs]` |

`worldN-terrain.scp` (drop tables) is not interpreted by the editor.

## Coordinates

All positions are **map cells**: `PosX` = cell X (image x), `PosY` = cell Z (image y), range 0..255; one cell is 100 world units. Check: 91.5 % of the 2156 spawn reference cells of the sample set lie on walkable cells of the matching maps, against 51.9 % when X and Z are swapped. Server NPC cells equal `floor(marker position / 100)` of the NPC markers stored in the `.mcl`.

## `[MMap]` (spawn rows)

| Column | Meaning | Notes |
|---|---|---|
| id | row id | 0..n-1 in file order in every sample; `[MissionMMAP].MMapidx` refers to it |
| `SpeciesIdx` | species = row id in `Mobs.scp` | |
| `PosX`, `PosY` | **centre** cell of the spawn rectangle | centred reads 76 % walkable over the whole rectangle, top-left anchored 67 % |
| `Width`, `Height` | rectangle size in cells | 1..15 in the samples (1x1 for single/boss spawns) |
| `SpwnInterval` | respawn interval, milliseconds | 2000 .. 36 000 000 |
| `SpawnDefault` | always 1 in the samples | kept raw-editable |
| `EvtProperty`, `EvtMobs`, `EvtInterval` | event spawn data, `<null>` in the samples | raw |
| `MissionGate`, `PerfectDrop`, `Type`, `Min`, `Max`, `Authority`, `Server_Mob` | integers, almost always 0; `PerfectDrop` is 0/1 | meaning not established, kept as is |

An even rectangle size extends one cell further towards +x/+z than the centre (`x0 = PosX - Width/2`).

## `[MissionMMAP]`

`QDungeonIdx`, `MMapidx` (spawn row id of the same file) and `Cells` (comma list of `x:z` cells, `255:255` = none). Present in dungeon worlds; empty elsewhere.

## `[NpcPos]` (placed NPCs)

| Column | Meaning |
|---|---|
| id | row id (0..n-1) |
| `Flags` | small integer 0..30, raw |
| `Index` | NPC definition index; the other NPC sections refer to this value (`NpcsIdx`), not to the row id |
| `PosX`, `PosY` | cell; `0,0` marks NPCs that are placed at run time (e.g. the shop NPC) |
| `Type` | 1..12, raw |
| `IsRangeCheck` | 0/1 |

## `[WarpLst]` (gate NPC destinations)

`NpcsIdx` (= `NpcPos.Index`), `NSetIdx`, `TargetIdx` = row id in `Warp.scp`, `LV` (minimum level), `Fee`, `Type` (0..2, raw).

`[SkillLst]` and `[ShopLst]` are NPC skill/shop tables; the editor keeps them untouched.

## `[Warp]` (`Warp.scp`)

`WorldIdx` (destination world), `ProcessIdx`, `PosXPnt`/`PosYPnt` (destination cell), `Nation1Pos*`/`Nation2Pos*` (the same cell per nation; equal to the base cell in the samples), `LV`, `Fee`. Row 0 is a placeholder with all `<null>`. A row is an *arrival* in world N when `WorldIdx == N`.

## `[Mobs]` (`Mobs.scp`)

Row id = species index. Named columns used by the editor: `LEV` (level), `HP`, `EXP`, `Boss`. The file contains no species names. The remaining columns (speeds, AI, attack data) are not interpreted.

## Editing rules the editor applies

- Only the cells of edited columns change; a cell that already holds the new number keeps its original spelling.
- New spawn rows get neutral values (`SpawnDefault` 1, event columns `<null>`, everything else 0) and the next free id, appended after the last row.
- Deleting a spawn shifts the later row ids (and `[MissionMMAP].MMapidx`) down by one so ids stay 0..n-1; a spawn referenced by a `[MissionMMAP]` row cannot be deleted.
- Output files are written below a separate folder (`Data_World/<name>`, `Warp.scp`), never into the folder they were read from; `Warp.scp` is shared by all worlds.
- Not verified: how the server treats ids that are not contiguous, and whether the server clamps spawn rectangles that reach outside the map.
