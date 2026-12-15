//! "Test in game": writes the current map (not a save) into `<workspace>/playtest` and runs the command the user
//! configured, in the background, with bounded live output. The command comes only from the settings: nothing in
//! this module reads it from a tool call, and it is started as program + argument list, never through a shell.
use crate::settings::TestCommand;
use crate::{call_tool, server, Sessions};
use cabal_map::walk::{self, Cell};
use serde_json::json;
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Output lines kept (older ones are dropped) and the longest kept line, in bytes.
pub const MAX_LINES: usize = 500;
pub const MAX_LINE_BYTES: usize = 2000;

// ---- placeholders -----------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Values {
    pub map: Option<PathBuf>,
    pub tmap: Option<PathBuf>,
    pub server_dir: Option<PathBuf>,
    pub world: Option<u32>,
    pub cell: Option<Cell>,
    pub workspace: Option<PathBuf>,
}

fn path_text(p: &Path) -> Result<String, String> {
    p.to_str().map(String::from).ok_or_else(|| format!("path is not valid Unicode: {}", p.display()))
}

impl Values {
    fn get(&self, name: &str) -> Result<String, String> {
        let miss = |why: &str| Err(format!("{{{name}}} has no value: {why}"));
        match name {
            "map" => self.map.as_deref().map_or_else(|| miss("no map file was written"), path_text),
            "tmap" => self.tmap.as_deref().map_or_else(|| miss("no base tmap found (set the server Data folder and put worldN-tmap.bin in its Data_World folder)"), path_text),
            "server_dir" => self.server_dir.as_deref().map_or_else(|| miss("no server folder"), path_text),
            "world" => self.world.map_or_else(|| miss("the map is not named world_NN.mcl"), |w| Ok(w.to_string())),
            "cell_x" => self.cell.map_or_else(|| miss("no walkable start cell"), |c| Ok(c.0.to_string())),
            "cell_z" => self.cell.map_or_else(|| miss("no walkable start cell"), |c| Ok(c.1.to_string())),
            "workspace" => self.workspace.as_deref().map_or_else(|| miss("no workspace"), path_text),
            _ => Err(format!("unknown placeholder {{{name}}} (known: {})", NAMES.join(", "))),
        }
    }
}

pub const NAMES: [&str; 7] = ["map", "tmap", "server_dir", "world", "cell_x", "cell_z", "workspace"];

/// Replaces `{name}` inside one argument. `{{` and `}}` are literal braces; a `{` that does not start `{name}` stays.
/// The result is one argument whatever the values contain (spaces, quotes, any script).
pub fn expand(arg: &str, v: &Values) -> Result<String, String> {
    let mut out = String::with_capacity(arg.len());
    let mut rest = arg;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
        } else if tail.starts_with('{') {
            let end = tail.find('}');
            let name = end.map(|e| &tail[1..e]).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
            match (name, end) {
                (Some(n), Some(e)) => {
                    out.push_str(&v.get(n)?);
                    rest = &tail[e + 1..];
                }
                _ => {
                    out.push('{');
                    rest = &tail[1..];
                }
            }
        } else {
            out.push('}');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub program: String,
    pub args: Vec<String>,
    pub work_dir: PathBuf,
    pub timeout: Option<Duration>,
}

/// All placeholders are resolved before anything runs; the first problem is reported.
pub fn resolve(c: &TestCommand, v: &Values, default_dir: &Path) -> Result<Resolved, String> {
    if !c.is_set() {
        return Err("no test command is configured (File > Settings > Test command)".into());
    }
    let args = c.args.iter().filter(|a| !a.is_empty()).map(|a| expand(a, v)).collect::<Result<Vec<_>, _>>()?;
    let work_dir = if c.work_dir.trim().is_empty() { default_dir.to_path_buf() } else { PathBuf::from(expand(c.work_dir.trim(), v)?) };
    Ok(Resolved { program: c.program.trim().to_string(), args, work_dir, timeout: (c.timeout_secs > 0).then(|| Duration::from_secs(c.timeout_secs as u64)) })
}

// ---- files --------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Files {
    pub dir: PathBuf,
    pub map: PathBuf,
    pub tmap: Option<PathBuf>,
    pub server_dir: PathBuf,
    pub server_files: usize,
    pub world: Option<u32>,
}

impl Files {
    pub fn summary(&self) -> String {
        format!("wrote {}{}, {} server file(s)", self.map.display(), if self.tmap.is_some() { " + tmap" } else { "" }, self.server_files)
    }
}

pub fn playtest_dir(workspace: &Path) -> PathBuf {
    workspace.join("playtest")
}

/// Base tmap of a world: `<server Data>/Data_World/worldN-tmap.bin`.
pub fn base_tmap(cfg: &crate::Config, world: u32) -> Option<PathBuf> {
    let p = cfg.server_data_dir.as_ref()?.join("Data_World").join(format!("world{world}-tmap.bin"));
    p.is_file().then_some(p)
}

/// Writes the current map (and the synced tmap, and the pending server edits) below `<workspace>/playtest`.
/// Not a save: the session keeps its edits, server edits stay pending.
pub fn prepare_files(s: &mut Sessions) -> Result<Files, String> {
    let id = s.last.clone().ok_or("no map open")?;
    let source = s.sessions.get(&id).ok_or("no map open")?.source.clone();
    let world = crate::export::world_of_path(&source);
    let dir = playtest_dir(&s.cfg.workspace);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let map = dir.join(match world {
        Some(w) => format!("world_{w:02}.mcl"),
        None => source.file_name().map_or_else(|| "map.mcl".into(), |n| n.to_string_lossy().into_owned()),
    });
    let mut args = json!({"out_path": map.to_string_lossy()});
    let mut tmap = None;
    if let Some(base) = world.and_then(|w| base_tmap(&s.cfg, w)) {
        let out = dir.join(base.file_name().unwrap_or_default());
        args["tmap_base"] = json!(base.to_string_lossy());
        args["tmap_out"] = json!(out.to_string_lossy());
        tmap = Some(out);
    }
    call_tool("map_save", &args, s)?;
    let server_dir = dir.join("server_data");
    if server_dir.exists() {
        std::fs::remove_dir_all(&server_dir).map_err(|e| format!("{}: {}", server_dir.display(), e))?;
    }
    std::fs::create_dir_all(&server_dir).map_err(|e| format!("{}: {}", server_dir.display(), e))?;
    let pending = s.sessions.get(&id).and_then(|x| x.server.as_ref()).map_or(false, |w| w.is_dirty());
    let server_files = if pending {
        server::save_pending(s, &server_dir)?;
        s.sessions.get(&id).and_then(|x| x.server.as_ref()).map_or(0, |w| w.dirty_files().len())
    } else {
        0
    };
    Ok(Files { dir, map, tmap, server_dir, server_files, world })
}

/// Start cell: the given candidate when it is walkable, else the nearest walkable cell (square rings outwards).
pub fn nearest_walkable(attr: &[u32], from: Cell) -> Option<Cell> {
    let from = (from.0.clamp(0, 255), from.1.clamp(0, 255));
    for r in 0..256i32 {
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs().max(dz.abs()) == r && walk::walkable(attr, (from.0 + dx, from.1 + dz)) {
                    return Some((from.0 + dx, from.1 + dz));
                }
            }
        }
    }
    None
}

// ---- bounded output -----------------------------------------------------------------------------------------------

#[derive(Default, Debug)]
pub struct Output {
    pub lines: VecDeque<String>,
    /// Lines pushed out of the window.
    pub dropped: u64,
}

impl Output {
    pub fn push(&mut self, line: String) {
        if self.lines.len() >= MAX_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
    }
}

/// Splits a byte stream into lines of at most `MAX_LINE_BYTES` (the rest of a longer line is cut off).
#[derive(Default)]
struct Splitter {
    cur: Vec<u8>,
    cut: bool,
}

impl Splitter {
    fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(String)) {
        for &b in bytes {
            if b == b'\n' {
                self.flush(&mut emit);
            } else if self.cur.len() < MAX_LINE_BYTES {
                self.cur.push(b);
            } else {
                self.cut = true;
            }
        }
    }
    fn flush(&mut self, emit: &mut impl FnMut(String)) {
        if self.cur.last() == Some(&b'\r') {
            self.cur.pop();
        }
        let mut t = String::from_utf8_lossy(&self.cur).into_owned();
        if self.cut {
            t.push_str(" ...");
        }
        emit(t);
        self.cur.clear();
        self.cut = false;
    }
    fn finish(&mut self, mut emit: impl FnMut(String)) {
        if !self.cur.is_empty() {
            self.flush(&mut emit);
        }
    }
}

// ---- process tree -------------------------------------------------------------------------------------------------

/// Windows job object holding the started process and everything it starts; `kill` ends exactly that tree.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    fn new(child: &Child) -> Option<Job> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let job = Job(h);
            (AssignProcessToJobObject(h, child.as_raw_handle() as _) != 0).then_some(job)
        }
    }
    fn kill(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct Job;
#[cfg(not(windows))]
impl Job {
    fn new(_: &Child) -> Option<Job> {
        None
    }
    fn kill(&self) {}
}

// ---- run ----------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Running,
    Exited(i32),
    Stopped,
    TimedOut,
}

struct Shared {
    out: Output,
    status: Status,
    ended: Option<Duration>,
}

pub struct Run {
    pub command: String,
    t0: Instant,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
}

fn lock(m: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn pump(mut r: impl Read + Send + 'static, shared: Arc<Mutex<Shared>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (mut sp, mut buf) = (Splitter::default(), [0u8; 8192]);
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            sp.feed(&buf[..n], |l| lock(&shared).out.push(l));
        }
        sp.finish(|l| lock(&shared).out.push(l));
    })
}

impl Run {
    /// Starts the program directly (no shell). Failing to start is reported here; later events go to `status`.
    pub fn start(r: &Resolved) -> Result<Run, String> {
        check_batch_args(r)?;
        let mut cmd = Command::new(&r.program);
        cmd.args(&r.args).current_dir(&r.work_dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW: no console flash
        let mut child = cmd.spawn().map_err(|e| format!("cannot start '{}': {}", r.program, e))?;
        let job = Job::new(&child);
        let shared = Arc::new(Mutex::new(Shared { out: Output::default(), status: Status::Running, ended: None }));
        let readers = [child.stdout.take().map(|o| pump(o, shared.clone())), child.stderr.take().map(|e| pump(e, shared.clone()))];
        let (stop, t0, timeout) = (Arc::new(AtomicBool::new(false)), Instant::now(), r.timeout);
        let run = Run { command: std::iter::once(r.program.as_str()).chain(r.args.iter().map(|a| a.as_str())).collect::<Vec<_>>().join(" "), t0, stop: stop.clone(), shared: shared.clone() };
        std::thread::spawn(move || supervise(child, job, readers, stop, timeout, t0, shared));
        Ok(run)
    }

    pub fn status(&self) -> Status {
        lock(&self.shared).status.clone()
    }

    pub fn running(&self) -> bool {
        self.status() == Status::Running
    }

    pub fn elapsed(&self) -> Duration {
        lock(&self.shared).ended.unwrap_or_else(|| self.t0.elapsed())
    }

    /// (lines kept, lines dropped before them)
    pub fn output(&self) -> (Vec<String>, u64) {
        let s = lock(&self.shared);
        (s.out.lines.iter().cloned().collect(), s.out.dropped)
    }

    /// Ends the started process and its children; no other process is touched.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn wait(&self, max: Duration) -> Status {
        let t = Instant::now();
        while self.running() && t.elapsed() < max {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.status()
    }
}

/// `.bat`/`.cmd` files run through cmd.exe, which re-parses the command line: `&`, `|`, `%` and friends inside an
/// argument could start another command. Such a run is refused instead of started with a changed command line.
fn check_batch_args(r: &Resolved) -> Result<(), String> {
    let ext = Path::new(&r.program).extension().map(|e| e.to_string_lossy().to_lowercase());
    if !matches!(ext.as_deref(), Some("bat") | Some("cmd")) {
        return Ok(());
    }
    const BAD: [char; 8] = ['&', '|', '<', '>', '^', '%', '!', '"'];
    for a in &r.args {
        if let Some(c) = a.chars().find(|c| BAD.contains(c) || c.is_control()) {
            return Err(format!("refused to start the batch file '{}': the argument '{}' contains '{}', which cmd.exe would read as part of the command line. Use a .exe, PowerShell or Python script, or rename the map folder", r.program, a, c.escape_default()));
        }
    }
    Ok(())
}

fn supervise(mut child: Child, job: Option<Job>, readers: [Option<std::thread::JoinHandle<()>>; 2], stop: Arc<AtomicBool>, timeout: Option<Duration>, t0: Instant, shared: Arc<Mutex<Shared>>) {
    let mut killed: Option<Status> = None;
    let mut code = None;
    // phase 1: the started process; phase 2: whatever it left running with the pipes open (a launcher script that
    // starts the game and exits keeps the run alive until the game ends, and Stop still reaches it through the job)
    loop {
        if code.is_none() {
            match child.try_wait() {
                Ok(Some(s)) => code = Some(s.code().unwrap_or(-1)),
                Ok(None) => {}
                Err(_) => code = Some(-1),
            }
        }
        let pipes_open = readers.iter().flatten().any(|r| !r.is_finished());
        if code.is_some() && !pipes_open {
            break;
        }
        if killed.is_none() {
            let why = if stop.load(Ordering::SeqCst) { Some(Status::Stopped) } else if timeout.map_or(false, |t| t0.elapsed() >= t) { Some(Status::TimedOut) } else { None };
            if let Some(w) = why {
                match &job {
                    Some(j) => j.kill(),
                    None => {
                        let _ = child.kill();
                    }
                }
                killed = Some(w);
                if job.is_none() {
                    // without a job a grandchild may keep the pipes open: do not wait for them
                    let _ = child.wait();
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let status = killed.unwrap_or_else(|| Status::Exited(code.unwrap_or(-1)));
    let mut s = lock(&shared);
    s.status = status;
    s.ended = Some(t0.elapsed());
}

pub fn fmt_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals() -> Values {
        Values {
            map: Some(PathBuf::from(r#"C:\Térkép mappa\a 'b' "c"\világ_01.mcl"#)),
            tmap: Some(PathBuf::from("/tmp/한글 폴더/world1-tmap.bin")),
            server_dir: Some(PathBuf::from("srv & dir")),
            world: Some(1),
            cell: Some((12, 200)),
            workspace: Some(PathBuf::from("ws")),
        }
    }

    #[test]
    fn expands_inside_one_argument_without_splitting() {
        let v = vals();
        let a = expand("--map={map};w={world};c={cell_x},{cell_z} {{lit}} \"{tmap}\" 'x'", &v).unwrap();
        assert_eq!(a, "--map=C:\\Térkép mappa\\a 'b' \"c\"\\világ_01.mcl;w=1;c=12,200 {lit} \"/tmp/한글 폴더/world1-tmap.bin\" 'x'");
        assert_eq!(expand("{server_dir}", &v).unwrap(), "srv & dir");
        assert_eq!(expand("no placeholders { and } and {Not} {1}", &v).unwrap(), "no placeholders { and } and {Not} {1}");
    }

    #[test]
    fn missing_and_unknown_placeholders_are_errors() {
        let mut v = vals();
        v.tmap = None;
        v.cell = None;
        assert!(expand("{tmap}", &v).unwrap_err().contains("{tmap} has no value"));
        assert!(expand("a {cell_x}", &v).unwrap_err().contains("{cell_x} has no value"));
        assert!(expand("{nope}", &v).unwrap_err().contains("unknown placeholder {nope}"));
        let c = TestCommand { program: "p".into(), args: vec!["ok".into(), "{tmap}".into()], ..Default::default() };
        assert!(resolve(&c, &v, Path::new(".")).is_err());
        let c = TestCommand::default();
        assert!(resolve(&c, &v, Path::new(".")).unwrap_err().contains("no test command"));
    }

    #[test]
    fn resolve_keeps_args_as_given_and_applies_defaults() {
        let c = TestCommand { program: " run.bat ".into(), args: vec!["{map}".into(), String::new(), "x y".into()], work_dir: String::new(), timeout_secs: 30 };
        let r = resolve(&c, &vals(), Path::new("d")).unwrap();
        assert_eq!(r.program, "run.bat");
        assert_eq!(r.args.len(), 2);
        assert_eq!(r.args[1], "x y");
        assert_eq!(r.work_dir, PathBuf::from("d"));
        assert_eq!(r.timeout, Some(Duration::from_secs(30)));
    }

    #[test]
    fn output_is_bounded() {
        let mut o = Output::default();
        for i in 0..(MAX_LINES as u64 * 3) {
            o.push(format!("line {i}"));
        }
        assert_eq!(o.lines.len(), MAX_LINES);
        assert_eq!(o.dropped, MAX_LINES as u64 * 2);
        assert_eq!(o.lines.back().unwrap(), &format!("line {}", MAX_LINES * 3 - 1));
        let mut sp = Splitter::default();
        let mut got = Vec::new();
        let long = "x".repeat(MAX_LINE_BYTES * 5);
        sp.feed(format!("{long}\r\nshort\nrest").as_bytes(), |l| got.push(l));
        sp.finish(|l| got.push(l));
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].len(), MAX_LINE_BYTES + 4);
        assert_eq!((got[1].as_str(), got[2].as_str()), ("short", "rest"));
    }

    #[test]
    fn nearest_walkable_skips_blocked_cells() {
        let mut attr = vec![1u32; 256 * 256];
        attr[100 * 256 + 103] = 0;
        assert_eq!(nearest_walkable(&attr, (100, 100)), Some((100, 103)));
        assert_eq!(nearest_walkable(&vec![1u32; 256 * 256], (5, 5)), None);
    }

    #[test]
    fn settings_roundtrip_with_command_table() {
        let s = crate::settings::Settings {
            workspace: Some("w".into()),
            test_command: Some(TestCommand { program: "C:/x y/run.exe".into(), args: vec!["--map".into(), "{map}".into()], work_dir: "C:/x".into(), timeout_secs: 5 }),
            ..Default::default()
        };
        let t = toml::to_string_pretty(&s).unwrap();
        assert_eq!(toml::from_str::<crate::settings::Settings>(&t).unwrap(), s);
        assert!(!crate::settings::Settings::default().allow_mcp_test_run);
    }

    // ---- processes ----
    // a process started by another test thread can inherit this test's pipe handles and keep them open: run these one at a time
    static PROC: Mutex<()> = Mutex::new(());

    #[cfg(windows)]
    fn shell(script: &str) -> Resolved {
        Resolved { program: "cmd.exe".into(), args: vec!["/c".into(), script.into()], work_dir: std::env::temp_dir(), timeout: None }
    }
    #[cfg(not(windows))]
    fn shell(script: &str) -> Resolved {
        Resolved { program: "sh".into(), args: vec!["-c".into(), script.into()], work_dir: std::env::temp_dir(), timeout: None }
    }

    #[test]
    fn exit_codes_and_output_are_reported() {
        let _g = PROC.lock().unwrap_or_else(|e| e.into_inner());
        let script = if cfg!(windows) { "echo hello & echo oops 1>&2 & exit 3" } else { "echo hello; echo oops 1>&2; exit 3" };
        let r = Run::start(&shell(script)).unwrap();
        assert_eq!(r.wait(Duration::from_secs(20)), Status::Exited(3));
        let (l, _) = r.output();
        assert!(l.iter().any(|x| x.trim() == "hello"), "{l:?}");
        assert!(l.iter().any(|x| x.trim() == "oops"), "{l:?}");
        let r = Run::start(&shell("exit 0")).unwrap();
        assert_eq!(r.wait(Duration::from_secs(20)), Status::Exited(0));
        assert!(Run::start(&Resolved { program: "definitely-not-a-program-27".into(), args: vec![], work_dir: std::env::temp_dir(), timeout: None }).err().unwrap().contains("cannot start"));
    }

    #[cfg(windows)]
    #[test]
    fn many_lines_keep_only_the_last_ones() {
        let _g = PROC.lock().unwrap_or_else(|e| e.into_inner());
        let r = Run::start(&shell("for /L %i in (1,1,3000) do @echo line %i")).unwrap();
        assert_eq!(r.wait(Duration::from_secs(60)), Status::Exited(0));
        let (l, dropped) = r.output();
        assert_eq!(l.len(), MAX_LINES);
        assert_eq!(dropped, 3000 - MAX_LINES as u64);
        assert_eq!(l.last().unwrap().trim(), "line 3000");
    }

    #[cfg(windows)]
    fn alive(pid: u32) -> bool {
        let o = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).contains(&pid.to_string())
    }

    #[cfg(windows)]
    #[test]
    fn stop_ends_the_child_processes_too() {
        let _g = PROC.lock().unwrap_or_else(|e| e.into_inner());
        // powershell starts a long-running grandchild (ping) and reports its pid
        let script = "$p = Start-Process ping -ArgumentList '-n','120','127.0.0.1' -PassThru -WindowStyle Hidden; Write-Output \"CHILD:$($p.Id)\"; Start-Sleep 120";
        let r = Run::start(&Resolved { program: "powershell.exe".into(), args: vec!["-NoProfile".into(), "-Command".into(), script.into()], work_dir: std::env::temp_dir(), timeout: None }).unwrap();
        let t = Instant::now();
        let pid = loop {
            if let Some(p) = r.output().0.iter().find_map(|l| l.trim().strip_prefix("CHILD:").and_then(|n| n.parse::<u32>().ok())) {
                break p;
            }
            assert!(t.elapsed() < Duration::from_secs(60), "no child pid: {:?}", r.output());
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(alive(pid));
        r.stop();
        assert_eq!(r.wait(Duration::from_secs(20)), Status::Stopped);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!alive(pid), "grandchild {pid} survived Stop");
    }

    #[cfg(windows)]
    #[test]
    fn timeout_ends_the_run() {
        let _g = PROC.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = shell("ping -n 60 127.0.0.1 > nul");
        c.timeout = Some(Duration::from_millis(500));
        let r = Run::start(&c).unwrap();
        assert_eq!(r.wait(Duration::from_secs(20)), Status::TimedOut);
        assert!(r.elapsed() < Duration::from_secs(15));
    }

    #[cfg(windows)]
    #[test]
    fn bat_file_in_a_path_with_spaces_and_ampersand() {
        let _g = PROC.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("cme pt & bat {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bat = dir.join("run test.bat");
        std::fs::write(&bat, "@echo off\r\necho A1=[%~1]\r\necho A2=[%~2]\r\nexit /b 5\r\n").unwrap();
        let map = dir.join("world_01 & copy.mcl");
        let c = TestCommand { program: bat.to_string_lossy().into_owned(), args: vec!["--map={map}".into(), "plain value".into()], ..Default::default() };
        let v = Values { map: Some(map.clone()), ..Default::default() };
        let r = resolve(&c, &v, &dir).unwrap();
        // either it arrives unchanged, or it is refused with a message that says why: never a changed command
        match Run::start(&r) {
            Ok(run) => {
                assert_eq!(run.wait(Duration::from_secs(20)), Status::Exited(5));
                let out = run.output().0.join("\n");
                assert!(out.contains(&format!("A1=[--map={}]", map.display())), "{out}");
                assert!(out.contains("A2=[plain value]"), "{out}");
            }
            Err(e) => assert!(e.contains("refused to start the batch file") && e.contains("'&'"), "{e}"),
        }
        // the dangerous character is what gets refused; spaces alone arrive unchanged
        let mut ok = r.clone();
        ok.args = vec!["--map=C:\\a b\\x.mcl".into(), "plain value".into()];
        let run = Run::start(&ok).unwrap();
        assert_eq!(run.wait(Duration::from_secs(20)), Status::Exited(5));
        assert!(run.output().0.join("\n").contains("A1=[--map=C:\\a b\\x.mcl]"));
        assert!(Run::start(&r).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
