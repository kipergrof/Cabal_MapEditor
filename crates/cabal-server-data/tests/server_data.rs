use cabal_server_data::*;
use std::path::PathBuf;

const MMAP: &str = "\r\n\r\n[MMap]\tSpeciesIdx\tPosX\tPosY\tWidth\tHeight\tSpwnInterval\tSpawnDefault\tEvtProperty\tEvtMobs\tEvtInterval\tMissionGate\tPerfectDrop\tType\tMin\tMax\tAuthority\tServer_Mob\r\n\
0\t3\t79\t109\t11\t11\t12000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\
1\t80\t229\t19\t11\t11\t30000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\
2\t658\t56\t45\t1\t1\t10000\t1\t<null>\t<null>\t<null>\t0\t1\t0\t0\t0\t0\t0\r\n\
\r\n[MissionMMAP]\tQDungeonIdx\tMMapidx\tCells\r\n\
0\t218\t2\t1:2,3:4\r\n";

const NPC: &str = "\r\n[NpcPos]\tFlags\tIndex\tPosX\tPosY\tType\tIsRangeCheck\r\n\
0\t0\t1\t35\t39\t3\t1\r\n\
1\t1\t15\t19\t113\t6\t1\r\n\
2\t0\t50\t0\t0\t1\t0\r\n\
\r\n[WarpLst]\tNpcsIdx\tNSetIdx\tTargetIdx\tLV\tFee\tType\r\n\
0\t15\t0\t2\t0\t0\t1\r\n\
\r\n[ShopLst]\tNpcsIdx\tNSetIdx\tItemKind\r\n\
0\t50\t0\t3\r\n";

const WARP: &str = "\r\n[Warp]\tWorldIdx\tProcessIdx\tPosXPnt\tPosYPnt\tNation1PosXPnt\tNation1PosYPnt\tNation2PosXPnt\tNation2PosYPnt\tLV\tFee\r\n\
0\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\r\n\
1\t1\t0\t29\t28\t29\t28\t29\t28\t1\t0\r\n\
2\t2\t0\t82\t236\t82\t236\t82\t236\t1\t0\r\n";

const MOBS: &str = "\r\n@UNAGGRESVE=0\r\n\r\n[Mobs]\tMoveSpeed\tLEV\tEXP\tHP\tBoss\r\n3\t1.00\t5\t30\t52\t0\r\n658\t1.2\t60\t100\t9000\t1\r\n";

fn world() -> ServerWorld {
    ServerWorld::assemble(1, Some(ServerFile::from_bytes("world1-mmap.scp", MMAP.as_bytes())), Some(ServerFile::from_bytes("world1-npc.scp", NPC.as_bytes())), Some(ServerFile::from_bytes("Warp.scp", WARP.as_bytes())), Mobs::from_scp(&Scp::parse(MOBS.as_bytes())))
}

fn no_block(_: i64, _: i64) -> bool {
    false
}

#[test]
fn container_is_lossless_for_odd_inputs() {
    let cases: [&[u8]; 9] = [b"", b"\n", b"\r\n", b"[A]\tx", b"[A]\tx\r\n1\t2", b"a\r\nb\nc\r\n\r\n", b"\xb0\xa1\t\xff\r\n", b"lone\rcr\r\n[S]\r\n", b"\t\t\r\n\r\r\n"];
    for c in cases {
        assert_eq!(Scp::parse(c).to_bytes(), c, "{:?}", String::from_utf8_lossy(c));
    }
}

#[test]
fn sections_columns_and_rows() {
    let s = Scp::parse(MMAP.as_bytes());
    let m = s.section("MMap").unwrap();
    assert_eq!(m.rows.len(), 3);
    assert_eq!(m.col("PosX"), Some(2));
    assert_eq!(s.section("MissionMMAP").unwrap().rows.len(), 1);
    let mobs = Scp::parse(MOBS.as_bytes());
    assert_eq!(mobs.section("Mobs").unwrap().rows.len(), 2, "@define lines are not rows");
}

#[test]
fn typed_views() {
    let w = world();
    assert_eq!(w.spawns.len(), 3);
    assert_eq!((w.spawns[0].species, w.spawns[0].x, w.spawns[0].y, w.spawns[0].width, w.spawns[0].interval), (3, 79, 109, 11, 12000));
    assert_eq!(w.spawns[2].perfect_drop, 1);
    assert_eq!(w.npcs.len(), 3);
    assert_eq!(w.npc_warps.len(), 1);
    assert_eq!(w.warps.len(), 3);
    assert_eq!(w.warps[0].world, None);
    assert_eq!(w.warps[1].nation1, Some((29, 28)));
    assert_eq!(w.mobs.info(658).map(|m| (m.level, m.hp, m.boss)), Some((60, 9000, 1)));
    assert_eq!(w.arrivals(), vec![1]);
    let dest = w.npc_destinations(1);
    assert_eq!(dest.len(), 1);
    assert_eq!(dest[0].1, Some(2));
}

#[test]
fn unedited_world_saves_nothing_and_edits_keep_unknown_columns() {
    let mut w = world();
    assert!(w.dirty_files().is_empty());
    w.spawn_update(0, &SpawnPatch { x: Some(80), interval: Some(15000), ..Default::default() }).unwrap();
    let bytes = w.mmap.as_ref().unwrap().scp.to_bytes();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("\r\n0\t3\t80\t109\t11\t11\t15000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n"), "{}", text);
    assert_eq!(w.dirty_files().len(), 1);
    // identical value rewrite is a no-op (no undo entry, file not dirty relative to the previous edit)
    let before = w.undo_depth();
    w.spawn_update(0, &SpawnPatch { x: Some(80), ..Default::default() }).unwrap();
    assert_eq!(w.undo_depth(), before);
}

#[test]
fn add_duplicate_delete_and_undo() {
    let mut w = world();
    let orig = w.mmap.as_ref().unwrap().scp.to_bytes();
    let i = w.spawn_add(5, 10, 20, 3, 3, 9000).unwrap();
    assert_eq!(w.spawns[i].id, 3);
    assert_eq!((w.spawns[i].x, w.spawns[i].y, w.spawns[i].spawn_default), (10, 20, 1));
    let d = w.spawn_duplicate(0, 2, -1).unwrap();
    assert_eq!((w.spawns[d].id, w.spawns[d].x, w.spawns[d].y, w.spawns[d].species), (4, 81, 108, 3));
    // spawn 2 is referenced by the mission table
    assert!(w.spawn_delete(2).unwrap_err().contains("MissionMMAP"));
    // deleting spawn 1 renumbers the later ids and the mission reference follows spawn 2 -> 1
    w.spawn_delete(1).unwrap();
    assert_eq!(w.spawns.iter().map(|s| s.id).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    let t = String::from_utf8(w.mmap.as_ref().unwrap().scp.to_bytes()).unwrap();
    assert!(t.contains("0\t218\t1\t1:2,3:4"), "{}", t);
    for _ in 0..3 {
        assert!(w.undo());
    }
    assert!(!w.undo());
    assert_eq!(w.mmap.as_ref().unwrap().scp.to_bytes(), orig);
    assert!(!w.is_dirty());
    assert!(w.redo());
    assert_eq!(w.spawns.len(), 4);
}

#[test]
fn bad_edits_are_rejected() {
    let mut w = world();
    assert!(w.spawn_add(1, 300, 0, 1, 1, 1000).is_err());
    assert!(w.spawn_add(1, 5, 5, 0, 1, 1000).is_err());
    assert!(w.spawn_update(9, &SpawnPatch::default()).is_err());
    assert!(w.npc_move(0, -1, 5).is_err());
    assert_eq!(w.undo_depth(), (0, 0));
}

#[test]
fn npc_and_warp_edits() {
    let mut w = world();
    w.npc_move(1, 20, 114).unwrap();
    assert_eq!((w.npcs[1].x, w.npcs[1].y), (20, 114));
    w.warp_update(1, &WarpPatch { x: Some(30), y: Some(29), ..Default::default() }).unwrap();
    assert_eq!(w.warps[1].nation1, Some((30, 29)), "nation cells follow when they equalled the base cell");
    assert_eq!(w.warps[1].x, Some(30));
    let files: Vec<_> = w.dirty_files().iter().map(|f| f.name.clone()).collect();
    assert_eq!(files, vec!["world1-npc.scp", "Warp.scp"]);
}

#[test]
fn issues_blocked_and_outside() {
    let mut w = world();
    let blocked = |x: i64, y: i64| x == 56 && y == 45 || (x == 20 && y == 114);
    let i = w.issues(&blocked);
    assert!(i.iter().any(|i| i.item == Item::Spawn(2) && i.severity == Severity::Error), "1x1 spawn on a blocked cell: {:?}", i);
    assert!(!i.iter().any(|i| matches!(i.item, Item::Npc(2))), "(0,0) npc is runtime-placed");
    w.npc_move(1, 20, 114).unwrap();
    assert!(w.issues(&blocked).iter().any(|i| i.item == Item::Npc(1) && i.severity == Severity::Note));
    w.spawn_add(1, 2, 2, 11, 11, 1000).unwrap();
    assert!(w.issues(&no_block).iter().any(|i| i.text.contains("outside the map")));
}

#[test]
fn save_goes_to_the_output_folder_and_reloads() {
    let dir = std::env::temp_dir().join(format!("csd_save_{}", std::process::id()));
    let src = dir.join("src");
    std::fs::create_dir_all(src.join("Data_World")).unwrap();
    std::fs::write(src.join("Data_World/world1-mmap.scp"), MMAP).unwrap();
    std::fs::write(src.join("Data_World/world1-npc.scp"), NPC).unwrap();
    std::fs::write(src.join("Warp.scp"), WARP).unwrap();
    let mut w = ServerWorld::load(&src, 1).unwrap();
    assert!(w.save_changed(&dir.join("out")).unwrap().is_empty(), "nothing changed: nothing written");
    w.spawn_add(7, 40, 41, 5, 5, 20000).unwrap();
    assert!(w.save_changed(&src).is_err(), "never into the source folder");
    let out = dir.join("out");
    let written = w.save_changed(&out).unwrap();
    assert!(!w.is_dirty(), "saved data counts as clean");
    assert!(w.undo() && w.is_dirty(), "undo after a save is a change again");
    assert!(w.redo());
    assert_eq!(written, vec![out.join("Data_World").join("world1-mmap.scp")]);
    let back = ServerWorld::load(&out, 1);
    assert!(back.is_ok());
    let back = back.unwrap();
    assert_eq!(back.spawns, w.spawns.iter().map(|s| s.clone()).collect::<Vec<_>>());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn world_numbers_from_map_names() {
    assert_eq!(world_from_map_name("world_01.mcl"), Some(1));
    assert_eq!(world_from_map_name(r"C:\x\Map\World_22.MCL"), Some(22));
    assert_eq!(world_from_map_name("other.mcl"), None);
}

fn server_dir() -> Option<PathBuf> {
    std::env::var_os("CABAL_SERVER_DATA").map(PathBuf::from).filter(|p| p.is_dir())
}

#[test]
fn sample_files_roundtrip_byte_exact() {
    let Some(dir) = server_dir() else {
        eprintln!("skipped: set CABAL_SERVER_DATA");
        return;
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for d in [dir.clone(), dir.join("Data_World")] {
        if let Ok(rd) = std::fs::read_dir(d) {
            files.extend(rd.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x.eq_ignore_ascii_case("scp"))));
        }
    }
    assert!(!files.is_empty());
    for f in &files {
        let b = std::fs::read(f).unwrap();
        assert_eq!(Scp::parse(&b).to_bytes(), b, "{}", f.display());
    }
    eprintln!("byte-exact round trip: {} .scp files", files.len());
}

#[test]
fn sample_worlds_load_and_unedited_save_nothing() {
    let Some(dir) = server_dir() else {
        eprintln!("skipped: set CABAL_SERVER_DATA");
        return;
    };
    let mut n = 0;
    for world in 0..100 {
        let Ok(w) = ServerWorld::load(&dir, world) else { continue };
        n += 1;
        assert!(!w.is_dirty());
        if let Some(f) = &w.mmap {
            let rows = f.scp.section("MMap").map_or(0, |s| s.rows.len());
            assert_eq!(w.spawns.len(), rows, "world {} spawn rows that failed to parse", world);
        }
        if let Some(f) = &w.npc {
            assert_eq!(w.npcs.len(), f.scp.section("NpcPos").map_or(0, |s| s.rows.len()), "world {}", world);
            assert_eq!(w.npc_warps.len(), f.scp.section("WarpLst").map_or(0, |s| s.rows.len()), "world {}", world);
        }
    }
    assert!(n > 10);
    eprintln!("{} worlds loaded", n);
}

#[test]
fn sample_edit_save_reload_equality() {
    let Some(dir) = server_dir() else {
        eprintln!("skipped: set CABAL_SERVER_DATA");
        return;
    };
    let Ok(mut w) = ServerWorld::load(&dir, 1) else { return };
    let n = w.spawns.len();
    w.spawn_update(0, &SpawnPatch { x: Some(100), y: Some(101), ..Default::default() }).unwrap();
    w.spawn_add(1, 50, 50, 3, 3, 10000).unwrap();
    w.spawn_duplicate(1, 1, 1).unwrap();
    w.npc_move(0, 36, 40).unwrap();
    let out = std::env::temp_dir().join(format!("csd_sample_{}", std::process::id()));
    let written = w.save_changed(&out).unwrap();
    assert_eq!(written.len(), 2);
    let back = ServerWorld::load(&out, 1).unwrap();
    assert_eq!(back.spawns.len(), n + 2);
    assert_eq!(back.spawns, w.spawns);
    assert_eq!(back.npcs, w.npcs);
    // everything not touched is byte-identical: only the edited lines differ
    let a = w.mmap.as_ref().unwrap().scp.to_bytes();
    let orig = std::fs::read(dir.join("Data_World/world1-mmap.scp")).unwrap();
    let diff = String::from_utf8_lossy(&a).lines().filter(|l| !String::from_utf8_lossy(&orig).lines().any(|o| o == *l)).count();
    assert_eq!(diff, 3, "edited + added + duplicated row");
    std::fs::remove_dir_all(&out).ok();
}
