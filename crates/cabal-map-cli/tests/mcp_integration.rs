//! Spawns `cabal-map mcp` and drives it over stdio: initialize, tools/list, open world_13, view, edit, diff, save, reload.
use cabal_map::mcl::Mcl;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    tx: ChildStdin,
    rx: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    fn spawn(workspace: &std::path::Path) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cabal-map"))
            .args(["mcp", "--headless", "--workspace"])
            .arg(workspace)
            .env("CABAL_MAP_CONFIG", workspace.with_extension("none.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let tx = child.stdin.take().unwrap();
        let rx = BufReader::new(child.stdout.take().unwrap());
        Client { child, tx, rx, id: 0 }
    }
    fn send(&mut self, v: Value) {
        writeln!(self.tx, "{}", v).unwrap();
        self.tx.flush().unwrap();
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}));
        let mut line = String::new();
        self.rx.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout is not a JSON line ({}): {}", e, line));
        assert_eq!(v["id"], self.id);
        v
    }
    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        assert!(r.get("error").is_none(), "{} -> {}", name, r);
        r["result"].clone()
    }
    fn text(&mut self, name: &str, args: Value) -> String {
        let r = self.tool(name, args);
        assert_eq!(r["isError"], false, "{} -> {}", name, r);
        r["content"][0]["text"].as_str().unwrap().to_string()
    }
}

#[test]
fn mcp_end_to_end_synthetic() {
    let tmp = std::env::temp_dir().join(format!("cabal_map_mcp_syn_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_13.mcl");
    end_to_end(&map, &tmp.join("ws"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn mcp_end_to_end_real() {
    let Some(map) = cabal_map::testdata::real_map(13) else { return cabal_map::testdata::skipped("real world 13") };
    end_to_end(&map, &std::env::temp_dir().join(format!("cabal_map_mcp_real_{}", std::process::id())));
}

fn end_to_end(map: &std::path::Path, ws: &std::path::Path) {
    let map = map.to_path_buf();
    let ws = ws.to_path_buf();
    let _ = std::fs::remove_dir_all(&ws);
    let mut c = Client::spawn(&ws);

    let init = c.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "cabal-map");
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    let old = c.request("initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(old["result"]["protocolVersion"], "2025-06-18");

    let list = c.request("tools/list", json!({}));
    let names: Vec<String> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for n in ["map_open", "map_view", "map_set_blocked", "map_move_entity", "map_diff", "map_save", "map_validate", "map_undo", "map_add_entity"] {
        assert!(names.contains(&n.to_string()), "missing tool {}", n);
    }
    assert!(list["result"]["tools"].as_array().unwrap().iter().all(|t| t["inputSchema"]["type"] == "object"));
    assert!(c.request("tools/call", json!({"name": "nope"})).get("error").is_some());
    assert!(c.request("bogus/method", json!({})).get("error").is_some());

    // no map yet: tool error, not a protocol error
    let r = c.tool("map_info", json!({}));
    assert_eq!(r["isError"], true);

    let t = c.text("map_open", json!({"path": map.to_str().unwrap()}));
    assert!(t.contains("session 'm1'"), "{}", t);

    let v = c.tool("map_view", json!({"block": 18, "overlays": "blocked,grid,entities", "size": 320}));
    assert_eq!(v["isError"], false);
    let img = v["content"].as_array().unwrap().iter().find(|x| x["type"] == "image").expect("image content");
    assert_eq!(img["mimeType"], "image/png");
    assert!(img["data"].as_str().unwrap().starts_with("iVBOR"));

    let before = Mcl::load(&map).unwrap();
    assert!(before.entities.len() > 3);
    let (cx, cz) = (70usize, 70usize);
    let was = before.aget(cx, cz) & 1;
    let want_blocked = was == 0;
    let t = c.text("map_set_blocked", json!({"rect": [70, 70, 71, 71], "blocked": want_blocked}));
    assert!(t.contains("cells"), "{}", t);
    let cells = c.text("map_get_cells", json!({"rect": [68, 68, 73, 73]}));
    assert!(cells.contains("blocked"), "{}", cells);

    let ents = c.text("map_list_entities", json!({"limit": 3}));
    assert!(ents.contains("matching entities"), "{}", ents);
    let p0 = before.entities[3].pos;
    c.text("map_move_entity", json!({"id": 3, "to": [p0[0] + 300.0, p0[1], p0[2]]}));

    let diff = c.text("map_diff", json!({}));
    assert!(diff.contains("attr: 4 cells changed") && diff.contains("entities"), "{}", diff);
    assert!(c.text("map_validate", json!({})).contains("0 error(s)"));
    let r = c.tool("map_validate", json!({}));
    assert_eq!(r["structured"]["errors"], 0);
    let findings = r["structured"]["findings"].as_array().expect("structured findings");
    assert!(findings.iter().all(|f| f["code"].is_string() && f["severity"].is_string() && f["message"].is_string()), "{}", r["structured"]);
    assert!(findings.iter().all(|f| f["code"] != "fact"));

    // quick fix through the protocol: float an entity, fix it, both steps undone afterwards
    let p4 = before.entities[4].pos;
    c.text("map_move_entity", json!({"id": 4, "to": [p4[0], 9000.0, p4[2]]}));
    let r = c.tool("map_validate", json!({}));
    assert!(r["structured"]["findings"].as_array().unwrap().iter().any(|f| f["code"] == "entity-floating" && f["location"]["id"] == 4));
    assert!(c.text("map_fix", json!({"code": "entity-floating", "ids": [3]})).contains("no 'entity-floating'"));
    assert!(c.text("map_fix", json!({"code": "entity-floating", "ids": [4]})).contains("snapped"));
    let r = c.tool("map_validate", json!({}));
    assert!(r["structured"]["findings"].as_array().unwrap().iter().all(|f| f["code"] != "entity-floating"));
    assert_eq!(c.tool("map_fix", json!({"code": "grid-size"}))["isError"], true);
    c.text("map_undo", json!({}));
    c.text("map_undo", json!({}));

    // safety: refuses the source file and protected folders
    let r = c.tool("map_save", json!({"out_path": map.to_str().unwrap()}));
    assert_eq!(r["isError"], true);
    let r = c.tool("map_save", json!({"out_path": map.parent().unwrap().join("evil.mcl").to_str().unwrap()}));
    assert_eq!(r["isError"], true);
    assert!(!map.parent().unwrap().join("evil.mcl").exists());

    let out = ws.join("edited.mcl");
    let t = c.text("map_save", json!({"out_path": "edited.mcl"}));
    assert!(t.contains("saved"), "{}", t);
    assert!(out.is_file());

    // undo works through the protocol
    c.text("map_undo", json!({}));
    assert!(c.text("map_diff", json!({})).contains("attr: 4 cells changed") == true);

    let re = Mcl::load(&out).unwrap();
    for (x, z) in [(70usize, 70usize), (71, 71)] {
        assert_eq!((re.aget(x, z) & 1) != 0, want_blocked);
    }
    assert_eq!(re.entities[3].pos[0], p0[0] + 300.0);
    assert_eq!(re.entities.len(), before.entities.len());
    assert_eq!(before.aget(cx, cz) & 1, was, "source file must stay untouched");

    drop(c.tx);
    let _ = c.child.wait();
}
