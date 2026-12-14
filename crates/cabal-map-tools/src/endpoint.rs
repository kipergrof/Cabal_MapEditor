//! Client side of the GUI control endpoint (newline-delimited JSON over 127.0.0.1) and the endpoint-file location.
//! Request: `{"token": "...", "tool": "map_view", "args": {...}}`; response: an MCP tool-result object.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 47631;

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
}

pub fn endpoint_file() -> PathBuf {
    if let Some(p) = std::env::var_os("CABAL_MAP_ENDPOINT_FILE") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("cabal-map-editor").join("endpoint.json")
}

pub fn read_endpoint() -> Option<Endpoint> {
    let v: Value = serde_json::from_slice(&std::fs::read(endpoint_file()).ok()?).ok()?;
    Some(Endpoint { port: v.get("port")?.as_u64()? as u16, token: v.get("token")?.as_str()?.to_string() })
}

/// Sends one request and returns the raw result object. `timeout` covers connect and the full reply.
pub fn request(ep: &Endpoint, tool: &str, args: &Value, timeout: Duration) -> Result<Value, String> {
    let addr: SocketAddr = ([127, 0, 0, 1], ep.port).into();
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| format!("editor not reachable: {}", e))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let line = json!({"token": ep.token, "tool": tool, "args": args}).to_string();
    writeln!(s, "{}", line).map_err(|e| e.to_string())?;
    s.flush().ok();
    let mut r = BufReader::new(s);
    let mut resp = String::new();
    r.read_line(&mut resp).map_err(|e| format!("no reply from the editor: {}", e))?;
    serde_json::from_str(&resp).map_err(|e| format!("bad reply from the editor: {}", e))
}

/// True when the GUI answers a ping with the stored token.
pub fn reachable(ep: &Endpoint) -> bool {
    request(ep, "ping", &json!({}), Duration::from_secs(3)).map_or(false, |v| v.get("isError") == Some(&Value::Bool(false)))
}
