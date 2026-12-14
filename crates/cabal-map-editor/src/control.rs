//! Local control endpoint: newline-delimited JSON on 127.0.0.1 only, token-protected. Jobs run on the UI thread.
use eframe::egui;
use serde_json::{json, Value};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

pub struct Job {
    pub tool: String,
    pub args: Value,
    pub reply: Sender<Value>,
}

pub struct Control {
    pub rx: Receiver<Job>,
    pub port: u16,
    pub token: String,
    file: PathBuf,
}

fn random_token() -> String {
    let mut s = String::new();
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i ^ std::process::id() as u64);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        s += &format!("{:016x}", h.finish());
    }
    s
}

fn text_result(t: &str, err: bool) -> Value {
    json!({"content": [{"type": "text", "text": t}], "isError": err})
}

pub fn start(ctx: egui::Context, port: u16) -> Result<Control, String> {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(_) if port != 0 => TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?,
        Err(e) => return Err(e.to_string()),
    };
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = random_token();
    let file = cabal_map_tools::endpoint::endpoint_file();
    if let Some(p) = file.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    std::fs::write(&file, json!({"port": port, "token": token, "pid": std::process::id()}).to_string()).map_err(|e| format!("{}: {}", file.display(), e))?;
    let (tx, rx) = channel::<Job>();
    let tok = token.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (tx, tok, ctx) = (tx.clone(), tok.clone(), ctx.clone());
            std::thread::spawn(move || serve_conn(conn, tx, &tok, &ctx));
        }
    });
    Ok(Control { rx, port, token, file })
}

impl Drop for Control {
    fn drop(&mut self) {
        // only remove our own file (another editor instance may have replaced it)
        if cabal_map_tools::endpoint::read_endpoint().map_or(false, |e| e.token == self.token) {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

fn serve_conn(conn: TcpStream, tx: Sender<Job>, token: &str, ctx: &egui::Context) {
    let Ok(mut out) = conn.try_clone() else { return };
    let mut rd = BufReader::new(conn);
    let mut line = String::new();
    loop {
        line.clear();
        if rd.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => text_result(&format!("bad request: {}", e), true),
            Ok(v) if v.get("token").and_then(|t| t.as_str()) != Some(token) => text_result("bad token", true),
            Ok(v) => {
                let tool = v.get("tool").and_then(|t| t.as_str()).unwrap_or("").to_string();
                if tool == "ping" {
                    text_result("pong", false)
                } else {
                    let (rtx, rrx) = channel();
                    let job = Job { tool, args: v.get("args").cloned().unwrap_or_else(|| json!({})), reply: rtx };
                    if tx.send(job).is_err() {
                        text_result("editor is shutting down", true)
                    } else {
                        ctx.request_repaint();
                        // repaint may be starved while the window is minimised: re-poke until answered
                        let mut res = None;
                        for _ in 0..600 {
                            match rrx.recv_timeout(Duration::from_millis(200)) {
                                Ok(r) => {
                                    res = Some(r);
                                    break;
                                }
                                Err(_) => ctx.request_repaint(),
                            }
                        }
                        res.unwrap_or_else(|| text_result("timeout waiting for the editor UI thread", true))
                    }
                }
            }
        };
        if writeln!(out, "{}", reply).is_err() || out.flush().is_err() {
            return;
        }
    }
}
