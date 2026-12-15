//! Per-user settings: config file, environment variables, defaults. Precedence (low to high): defaults, config file,
//! environment, command-line flags (applied by the binaries on top of `Settings::resolved`).
//!
//! Config file: `%APPDATA%/cabal-map-editor/config.toml` (or `$CABAL_MAP_CONFIG`). Keys are all optional:
//! `data_dir`, `workspace`, `serpent_data_dir`, `map_texture_dir`, `map_samples_dir`, `protected_dirs`, `server_data_dir`, `autosave_minutes`, `allow_mcp_test_run` and the `[test_command]` table.
use crate::Config;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// "Test in game" command: a program started directly (never through a shell) with an argument list.
/// Only File > Settings or the config file set it; no tool and no environment variable can.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestCommand {
    pub program: String,
    /// One entry per argument; placeholders like `{map}` are replaced inside an entry.
    pub args: Vec<String>,
    /// Empty = the playtest folder.
    pub work_dir: String,
    /// Seconds after which the run is stopped; `0` = no limit.
    pub timeout_secs: u32,
}

impl TestCommand {
    pub fn is_set(&self) -> bool {
        !self.program.trim().is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Game client `Data` folder (holds `Map`, `Object`, ...). Auto-detected from an opened `.../Data/Map/x.mcl`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<PathBuf>,
    /// Default output folder; falls back to `<Documents>/CabalMapEditor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    /// Workspace `Data` folder of the original map editor ("Export to Serpent workspace" shortcut; hidden when unset).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serpent_data_dir: Option<PathBuf>,
    /// Original editor texture library (`MapTexture`) used to reuse texture files on `.map` export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_texture_dir: Option<PathBuf>,
    /// Folder of original `.map` files supplying per-texture parameters on `.map` export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_samples_dir: Option<PathBuf>,
    /// Folders that are never written to (in addition to the Data folder and the folder of the opened file).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protected_dirs: Vec<PathBuf>,
    /// Server `Data` folder (`Warp.scp`, `Mobs.scp`, `Data_World/worldN-*.scp`); enables the spawn/NPC/warp layers. Read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_data_dir: Option<PathBuf>,
    /// Minutes between recovery copies of unsaved changes; `0` switches autosave off (default 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autosave_minutes: Option<u32>,
    /// Lets the MCP tool `map_playtest` start the configured test command (off by default).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_mcp_test_run: bool,
    /// Command of "Tools > Test in game"; the table must stay last for the TOML writer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_command: Option<TestCommand>,
}

pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("CABAL_MAP_CONFIG") {
        return PathBuf::from(p);
    }
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("cabal-map-editor").join("config.toml")
}

pub fn default_workspace() -> PathBuf {
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("CabalMapEditor")
}

/// `<Data>/Map/x.mcl` -> `<Data>` when the folder looks like a client Data folder (has `Object`, or `Map` named so).
pub fn detect_data_dir(file: &Path) -> Option<PathBuf> {
    let abs = std::path::absolute(file).ok()?;
    let map_dir = abs.parent()?;
    if !map_dir.file_name()?.to_string_lossy().eq_ignore_ascii_case("map") {
        return None;
    }
    let data = map_dir.parent()?;
    let has_objects = std::fs::read_dir(data).ok()?.filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("object") && e.path().is_dir());
    has_objects.then(|| data.to_path_buf())
}

impl Settings {
    pub fn is_first_run() -> bool {
        !config_path().is_file()
    }

    /// Config file only; a missing file gives the defaults, a broken one an error text.
    pub fn load_file(path: &Path) -> Result<Settings, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml::from_str(&t).map_err(|e| format!("{}: {}", path.display(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("{}: {}", path.display(), e)),
        }
    }

    pub fn save_file(&self, path: &Path) -> Result<(), String> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("{}: {}", p.display(), e))?;
        }
        let t = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, t).map_err(|e| format!("{}: {}", path.display(), e))
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_file(&config_path())
    }

    /// Environment overrides: `CABAL_DATA`, `CABAL_MAP_WORKSPACE`, `CABAL_SERPENT_DATA`, `CABAL_MAP_TEXTURES`,
    /// `CABAL_MAP_SAMPLES`, `CABAL_MAP_PROTECTED` (`;`-separated on Windows, `:` elsewhere is not split: use `;`).
    pub fn apply_env_with(&mut self, get: &dyn Fn(&str) -> Option<String>) {
        let p = |k: &str| get(k).filter(|s| !s.trim().is_empty()).map(PathBuf::from);
        if let Some(v) = p("CABAL_DATA") {
            self.data_dir = Some(v);
        }
        if let Some(v) = p("CABAL_MAP_WORKSPACE") {
            self.workspace = Some(v);
        }
        if let Some(v) = p("CABAL_SERPENT_DATA") {
            self.serpent_data_dir = Some(v);
        }
        if let Some(v) = p("CABAL_MAP_TEXTURES") {
            self.map_texture_dir = Some(v);
        }
        if let Some(v) = p("CABAL_MAP_SAMPLES") {
            self.map_samples_dir = Some(v);
        }
        if let Some(v) = p("CABAL_SERVER_DATA") {
            self.server_data_dir = Some(v);
        }
        if let Some(v) = get("CABAL_MAP_AUTOSAVE_MINUTES").and_then(|v| v.trim().parse().ok()) {
            self.autosave_minutes = Some(v);
        }
        if let Some(v) = get("CABAL_MAP_PROTECTED") {
            self.protected_dirs.extend(v.split(';').filter(|s| !s.trim().is_empty()).map(PathBuf::from));
        }
    }

    /// Config file + environment. A broken config file is reported on stderr and ignored.
    pub fn resolved() -> Settings {
        let mut s = Settings::load_file(&config_path()).unwrap_or_else(|e| {
            eprintln!("config ignored: {e}");
            Settings::default()
        });
        s.apply_env_with(&|k| std::env::var(k).ok());
        s
    }

    pub fn autosave_minutes_or_default(&self) -> u32 {
        self.autosave_minutes.unwrap_or(2)
    }

    pub fn workspace_or_default(&self) -> PathBuf {
        self.workspace.clone().unwrap_or_else(default_workspace)
    }

    pub fn to_config(&self, allow_overwrite: bool) -> Config {
        Config {
            workspace: self.workspace_or_default(),
            allow_overwrite,
            data_dir: self.data_dir.clone(),
            serpent_data_dir: self.serpent_data_dir.clone(),
            map_texture_dir: self.map_texture_dir.clone(),
            map_samples_dir: self.map_samples_dir.clone(),
            protected_dirs: self.protected_dirs.clone(),
            server_data_dir: self.server_data_dir.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_file_and_roundtrips() {
        let mut s = Settings { data_dir: Some("a".into()), ..Default::default() };
        let env = |k: &str| match k {
            "CABAL_DATA" => Some("b".to_string()),
            "CABAL_MAP_PROTECTED" => Some("x;y".to_string()),
            _ => None,
        };
        s.apply_env_with(&env);
        assert_eq!(s.data_dir, Some(PathBuf::from("b")));
        assert_eq!(s.protected_dirs.len(), 2);
        let t = toml::to_string_pretty(&s).unwrap();
        assert_eq!(toml::from_str::<Settings>(&t).unwrap(), s);
        assert_eq!(toml::from_str::<Settings>("").unwrap(), Settings::default());
    }

    #[test]
    fn data_dir_detection() {
        let d = std::env::temp_dir().join(format!("cme_detect_{}", std::process::id()));
        std::fs::create_dir_all(d.join("Data/Map")).unwrap();
        std::fs::create_dir_all(d.join("Data/Object")).unwrap();
        assert_eq!(detect_data_dir(&d.join("Data/Map/world_01.mcl")).map(|p| p.ends_with("Data")), Some(true));
        assert!(detect_data_dir(&d.join("Data/Object/x.mcl")).is_none());
        std::fs::remove_dir_all(&d).ok();
    }
}
