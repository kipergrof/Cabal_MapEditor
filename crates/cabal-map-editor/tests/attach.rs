//! Starts the GUI in --test-mode (off-screen window, random port, own endpoint file) and drives it through
//! `cabal-map mcp --attach`: open -> view -> edit -> diff -> screenshot -> save, then `shutdown`.
//! Uses a synthetic map; the sibling `cabal-map` binary must be built (`cargo build --release`).
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Guard(Vec<Child>);
impl Drop for Guard {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct Mcp {
    tx: ChildStdin,
    rx: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(self.tx, "{}", json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).unwrap();
        self.tx.flush().unwrap();
        let mut line = String::new();
        self.rx.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({}): {}", e, line));
        assert_eq!(v["id"], self.id);
        v
    }
    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.call("tools/call", json!({"name": name, "arguments": args}));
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
fn attach_end_to_end() {
    let tmp = std::env::temp_dir().join(format!("cabal_map_attach_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_13.mcl");
    let cfg_file = tmp.join("no-config.toml");
    let editor = PathBuf::from(env!("CARGO_BIN_EXE_cabal-map-editor"));
    // the exe may live in a build-dir layout: look next to it, then in the workspace target dirs
    let ws_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cands = [editor.with_file_name("cabal-map.exe"), ws_root.join("target/release/cabal-map.exe"), ws_root.join("target/debug/cabal-map.exe")];
    let cli = cands.iter().filter(|c| c.is_file()).max_by_key(|c| std::fs::metadata(c).and_then(|m| m.modified()).ok()).cloned().unwrap_or_else(|| panic!("cabal-map.exe not built (run cargo build --release first): {:?}", cands));
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ep_file = tmp.join("endpoint.json");
    let mut guard = Guard(Vec::new());
    let gui = Command::new(&editor)
        .args(["--test-mode", "--port", "0", "--workspace"])
        .arg(&ws)
        .env("CABAL_MAP_ENDPOINT_FILE", &ep_file)
        .env("CABAL_MAP_CONFIG", &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    guard.0.push(gui);
    let ep = {
        let t0 = Instant::now();
        loop {
            if let Ok(b) = std::fs::read(&ep_file) {
                if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                    break cabal_map_tools::endpoint::Endpoint { port: v["port"].as_u64().unwrap() as u16, token: v["token"].as_str().unwrap().to_string() };
                }
            }
            assert!(t0.elapsed() < Duration::from_secs(40), "GUI did not publish its endpoint");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    std::env::set_var("CABAL_MAP_ENDPOINT_FILE", &ep_file);
    assert!(cabal_map_tools::endpoint::reachable(&ep), "GUI does not answer ping");

    let mut child = Command::new(&cli).args(["mcp", "--attach"]).env("CABAL_MAP_ENDPOINT_FILE", &ep_file).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut m = Mcp { tx: child.stdin.take().unwrap(), rx: BufReader::new(child.stdout.take().unwrap()), id: 0 };
    guard.0.push(child);
    m.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    let tools = m.call("tools/list", json!({}))["result"]["tools"].clone();
    let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"map_focus") && names.contains(&"map_select") && names.contains(&"map_save"), "{:?}", names);

    // open, look
    let t = m.text("map_open", json!({"path": map.to_string_lossy()}));
    assert!(t.contains("world_13"), "{}", t);
    let v = m.tool("map_view", json!({"block": 18, "overlays": "blocked,entities"}));
    assert!(v["content"].as_array().unwrap().iter().any(|c| c["type"] == "image"));
    // edit: block a walkable cell range, move entity 0, check diff
    let ents = m.text("map_list_entities", json!({"limit": 3}));
    assert!(ents.contains("matching entities"), "{}", ents);
    let before = Command::new(&cli).args(["info"]).arg(&map).output().unwrap();
    assert!(before.status.success());
    let r = m.text("map_set_blocked", json!({"rect": [20, 20, 25, 25], "blocked": true}));
    assert!(r.contains("cells"), "{}", r);
    let r = m.text("map_move_entity", json!({"id": 0, "delta": [100.0, 0.0, 0.0]}));
    assert!(r.contains("moved"), "{}", r);
    let d = m.text("map_diff", json!({}));
    assert!(!d.contains("unmodified") && d.to_lowercase().contains("entit"), "{}", d);
    // the GUI's own viewport and focus tools
    let s = m.tool("map_view", json!({"screenshot": true}));
    assert_eq!(s["isError"], false, "{}", s);
    assert!(s["content"].as_array().unwrap().iter().any(|c| c["type"] == "image"), "{}", s);
    let f = m.text("map_focus", json!({"rect": [10, 10, 40, 40]}));
    assert!(f.contains("focused"), "{}", f);
    // review loop: point the 3D camera at a cell, then look through it
    let c = m.text("map_camera", json!({"cell": [120, 120], "dist": 12, "pitch": -25, "yaw": 30}));
    assert!(c.contains("3D camera on cell [120,120]"), "{}", c);
    let s3 = m.tool("map_view", json!({"screenshot": true}));
    assert_eq!(s3["isError"], false, "{}", s3);
    assert!(s3["content"].as_array().unwrap().iter().any(|c| c["type"] == "image"), "{}", s3);
    let bad = m.tool("map_camera", json!({"cell": [300, 1]}));
    assert_eq!(bad["isError"], true, "{}", bad);
    let sel = m.text("map_select", json!({"entity": 0}));
    assert!(sel.contains("selected"), "{}", sel);
    // unsaved changes block switching documents
    let r = m.tool("map_open", json!({"path": map.to_string_lossy()}));
    assert_eq!(r["isError"], true, "{}", r);
    // save under the GUI workspace; the source stays untouched
    let out = ws.join("attached.mcl");
    let sv = m.text("map_save", json!({"out_path": out.to_string_lossy()}));
    assert!(sv.contains("saved"), "{}", sv);
    let edited = cabal_map::mcl::Mcl::load(&out).unwrap();
    let orig = cabal_map::mcl::Mcl::load(&map).unwrap();
    assert_ne!(edited.attr, orig.attr);
    assert_ne!(edited.entities[0].pos, orig.entities[0].pos);
    let refused = m.tool("map_save", json!({"out_path": map.to_string_lossy()}));
    assert_eq!(refused["isError"], true);
    let _ = std::fs::remove_dir_all(&tmp.join("ws"));

    // export the current (edited, unsaved-state) document to .map through the GUI worker thread
    let exp = tmp.join("export");
    let t = m.text("map_export_map", json!({"out_dir": exp.to_string_lossy()}));
    assert!(t.contains("open check: 0 error(s)"), "{}", t);
    assert!(exp.join("world_13.map").is_file() && exp.join("conversion-report.txt").is_file());

    // shutdown (test mode only)
    let r = cabal_map_tools::endpoint::request(&ep, "shutdown", &json!({}), Duration::from_secs(10)).unwrap();
    assert_eq!(r["isError"], false);
    let t0 = Instant::now();
    while guard.0[0].try_wait().unwrap().is_none() {
        assert!(t0.elapsed() < Duration::from_secs(15), "GUI did not exit after shutdown");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
