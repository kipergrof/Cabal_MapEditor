//! MCP server over stdio (JSON-RPC 2.0, newline-delimited). stdout carries protocol messages only; logs go to stderr.
//! Headless: maps live in this process (shared tool code from `cabal-map-tools`). Attached: every tool call is forwarded
//! to the running GUI editor so the AI edits the document the user is looking at.
use cabal_map_tools::endpoint::{self, Endpoint};
use cabal_map_tools::{call_tool, result_json, tool_defs, Config, Sessions};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::time::Duration;

const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Auto,
    Attach,
    Headless,
}

struct Server {
    sessions: Sessions,
    attached: bool,
    /// Attach was explicitly requested: keep trying to reach the GUI on every call.
    forced: bool,
}

pub fn serve(cfg: Config, mode: Mode) {
    let ep = endpoint::read_endpoint().filter(endpoint::reachable);
    let attached = match mode {
        Mode::Headless => false,
        Mode::Attach => true,
        Mode::Auto => ep.is_some(),
    };
    let mut s = Server { sessions: Sessions::new(cfg), attached, forced: mode == Mode::Attach };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    eprintln!("cabal-map mcp: {} (workspace {})", if attached { "attached to the GUI editor" } else { "headless" }, s.sessions.cfg.workspace.display());
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => Some(err_resp(Value::Null, -32700, &format!("parse error: {}", e))),
            Ok(Value::Array(batch)) => {
                let r: Vec<Value> = batch.iter().filter_map(|m| s.handle(m)).collect();
                if r.is_empty() { None } else { Some(Value::Array(r)) }
            }
            Ok(m) => s.handle(&m),
        };
        if let Some(r) = reply {
            let mut o = stdout.lock();
            let _ = writeln!(o, "{}", r);
            let _ = o.flush();
        }
    }
}

fn err_resp(id: Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

impl Server {
    fn forward(&self, name: &str, args: &Value) -> Value {
        let Some(ep): Option<Endpoint> = endpoint::read_endpoint() else {
            return result_json(Err("the GUI editor is not running (no endpoint file); start cabal-map-editor.exe or use --headless".into()));
        };
        match endpoint::request(&ep, name, args, Duration::from_secs(120)) {
            Ok(v) => v,
            Err(e) => result_json(Err(format!("{} (is cabal-map-editor.exe running?)", e))),
        }
    }

    fn handle(&mut self, m: &Value) -> Option<Value> {
        let method = m.get("method").and_then(|v| v.as_str());
        let id = m.get("id").cloned();
        let Some(method) = method else {
            // a response from the client or garbage: nothing to answer
            return id.map(|id| err_resp(id, -32600, "invalid request"));
        };
        let Some(id) = id else { return None }; // notification
        let params = m.get("params").cloned().unwrap_or(Value::Null);
        let res = match method {
            "initialize" => {
                let want = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
                let ver = if SUPPORTED.contains(&want) { want } else { SUPPORTED[0] };
                let hint = if self.attached { " Attached to the user's GUI editor: edits show up live in their window (map_focus / map_select move their view; map_camera + map_view screenshot=true shows the map in 3D as a player sees it: use it to review points of interest)." } else { "" };
                Ok(json!({
                    "protocolVersion": ver,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "cabal-map", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": format!("Edit CABAL .mcl maps. Start with map_open, look with map_view, edit, check with map_diff/map_validate, write with map_save (never overwrites the source). Cells are 0..255 (100 world units each); rect = [x0,z0,x1,z1] inclusive. To generate or design a NEW map or a large area, call map_generation_brief first and follow it: real maps are built from a layout (closed border, flat regions split by thin ridges, one connected walkable area, objects clustered at points of interest, only solid models block), never from noise or an even scatter over the whole map. Place groups of objects with map_place_group (an anchor plus relations), not with typed coordinates, and check with map_critique.{}", hint)
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_defs(self.attached)})),
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !tool_defs(self.attached).iter().any(|t| t["name"] == name.as_str()) {
                    return Some(err_resp(id, -32602, &format!("unknown tool '{}'", name)));
                }
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let t0 = std::time::Instant::now();
                let r = if self.attached || self.forced { self.forward(&name, &args) } else { result_json(call_tool(&name, &args, &mut self.sessions)) };
                eprintln!("tool {} {} ms", name, t0.elapsed().as_millis());
                Ok(r)
            }
            _ => Err((-32601, format!("method not found: {}", method))),
        };
        Some(match res {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((c, msg)) => err_resp(id, c, &msg),
        })
    }
}
