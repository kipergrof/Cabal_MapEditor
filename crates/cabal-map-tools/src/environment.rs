//! MCP tools for the map environment (light, fog, env objects): `map_get_environment`, `map_set_environment`.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::env::{Environment, EnvPatch};
use cabal_map::mcl::{decode_cp949, encode_cp949, EnvObject};
use serde_json::{json, Value};

pub const OWNS: [&str; 2] = ["map_get_environment", "map_set_environment"];
/// Does not change the open map document.
pub const READ_ONLY: [&str; 1] = ["map_get_environment"];

fn colour(a: &A, k: &str) -> Result<Option<[f32; 4]>, String> {
    match a.0.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(v)) if (v.len() == 3 || v.len() == 4) && v.iter().all(|x| x.is_number()) => {
            let f: Vec<f32> = v.iter().map(|x| x.as_f64().unwrap() as f32).collect();
            Ok(Some([f[0], f[1], f[2], f.get(3).copied().unwrap_or(1.0)]))
        }
        _ => Err(format!("'{k}' must be [r,g,b] or [r,g,b,a] (0..1 floats)")),
    }
}

fn argb(a: &A, k: &str) -> Result<Option<u32>, String> {
    match a.0.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().filter(|v| *v <= u32::MAX as u64).map(|v| Some(v as u32)).ok_or_else(|| format!("'{k}' must be a 32-bit integer or \"#AARRGGBB\"")),
        Some(Value::String(t)) => u32::from_str_radix(t.trim_start_matches('#').trim_start_matches("0x"), 16).map(Some).map_err(|_| format!("'{k}' must be hex AARRGGBB")),
        _ => Err(format!("'{k}' must be a number or \"#AARRGGBB\"")),
    }
}

fn objects(a: &A) -> Result<Option<Vec<EnvObject>>, String> {
    let Some(v) = a.0.get("env_objects").filter(|v| !v.is_null()) else { return Ok(None) };
    let list = v.as_array().ok_or("'env_objects' must be an array of {name, min_time, max_time, frequency, auto_intensity}")?;
    list.iter()
        .map(|o| {
            let name = o.get("name").and_then(|x| x.as_str()).ok_or("every env object needs a 'name' string")?;
            let f = |k: &str| o.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
            let i = |k: &str, d: i64| o.get(k).and_then(|x| x.as_i64()).unwrap_or(d);
            Ok(EnvObject { name: encode_cp949(name), min_time: f("min_time"), max_time: f("max_time"), frequency: i("frequency", 1) as i32, auto_intensity: i("auto_intensity", 0) as u32 })
        })
        .collect::<Result<Vec<_>, String>>()
        .map(Some)
}

fn text(s: &Sessions, a: &A) -> Result<String, String> {
    let id = a.str("map").map(String::from).or_else(|| s.last.clone()).ok_or("no map open: call map_open first")?;
    let sess = s.sessions.get(&id).ok_or_else(|| format!("unknown map session '{id}'"))?;
    let e = Environment::of(&sess.ed.mcl);
    let look = e.look();
    let l = &e.light;
    let data = sess.ed.data_dir.clone().or_else(|| s.cfg.data_dir.clone());
    let stem = sess.source.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let sky = match data.as_deref().map(|d| cabal_map::sky::load_sky(d, &stem)) {
        None => "unknown (no Data folder configured)".to_string(),
        Some(Ok(Some(s))) => format!("ENV\\{stem}.dds {}x{}", s.w, s.h),
        Some(Ok(None)) => "none (no file or a 1x1 placeholder): gradient from the fog colour".into(),
        Some(Err(er)) => format!("unreadable: {er}"),
    };
    Ok(serde_json::to_string_pretty(&json!({
        "stored": {
            "map_style": e.map_style,
            "env_flag": e.env_flag,
            "light": {"type": l.kind, "diffuse": l.diffuse, "specular": l.specular, "ambient": l.ambient, "direction": l.direction},
            "fog": {"start": e.fog_start, "end": e.fog_end, "color": format!("#{:08X}", e.fog_color)},
            "env_objects": e.objects.iter().map(|o| json!({"name": decode_cp949(&o.name), "min_time": o.min_time, "max_time": o.max_time, "frequency": o.frequency, "auto_intensity": o.auto_intensity})).collect::<Vec<_>>(),
        },
        "effective": {
            "to_light": look.to_light, "ambient": look.ambient, "diffuse_scaled": look.diffuse,
            "fog_color": look.fog_color, "fog_range": look.fog,
            "light_defaulted": look.light_defaulted, "ambient_defaulted": look.ambient_defaulted, "fog_color_defaulted": look.fog_color_defaulted,
            "notes": look.notes,
        },
        "sky": sky,
    }))
    .unwrap())
}

pub fn call(s: &mut Sessions, name: &str, args: &Value) -> ToolResult {
    let a = A(args);
    if name == "map_get_environment" {
        return Ok(vec![Out::Text(text(s, &a)?)]);
    }
    let patch = EnvPatch {
        map_style: a.0.get("map_style").and_then(|v| v.as_i64()).map(|v| v as i32),
        env_flag: a.u("env_flag")?.map(|v| v as u32),
        light_kind: a.u("light_type")?.map(|v| v as u32),
        direction: a.vec3("light_direction")?,
        diffuse: colour(&a, "light_diffuse")?,
        specular: colour(&a, "light_specular")?,
        ambient: colour(&a, "light_ambient")?,
        fog_start: a.f("fog_start")?,
        fog_end: a.f("fog_end")?,
        fog_color: argb(&a, "fog_color")?,
        objects: objects(&a)?,
    };
    let id = a.str("map").map(String::from).or_else(|| s.last.clone()).ok_or("no map open: call map_open first")?;
    let sess = s.sessions.get_mut(&id).ok_or_else(|| format!("unknown map session '{id}'"))?;
    let r = sess.ed.set_environment(&patch).map_err(|e| e.0)?;
    let (u, re) = sess.ed.undo_depth();
    Ok(vec![Out::Text(format!("{}\n(undo steps: {}, redo: {})", r.summary, u, re))])
}

pub fn tool_defs() -> Vec<Value> {
    let col = |d: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 4, "description": d});
    vec![
        tool(
            "map_get_environment",
            "The map's environment: stored header values (light type/diffuse/specular/ambient/direction, fog start/end/colour, map style, env flag, env objects), the effective look the 'Game' viewport mode uses (stored value or fallback, with notes on every field found unusable), and the sky texture (Data\\ENV\\<map name>.dds) status.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "map_set_environment",
            "Edit the environment (one undo step). Fog: fog_start/fog_end in world units (end <= start = fog off), fog_color \"#AARRGGBB\" (alpha ignored by the editor). Light: light_direction [x,y,z] = the direction the light travels (normalised; y < 0 = from above), light_diffuse/light_specular/light_ambient [r,g,b(,a)] floats, light_type (3 = directional). env_objects replaces the whole list of {name, min_time, max_time, frequency, auto_intensity}. Changing these bytes needs a regenerated xdata.enc checksum entry for the game client.",
            json!({
                "fog_start": {"type": "number"}, "fog_end": {"type": "number"}, "fog_color": {"description": "\"#AARRGGBB\" or integer"},
                "light_direction": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "light_diffuse": col("floats 0..1"), "light_specular": col("floats 0..1"), "light_ambient": col("floats 0..1 (stored 1.0 on almost every shipped map = placeholder)"),
                "light_type": {"type": "integer"}, "map_style": {"type": "integer"}, "env_flag": {"type": "integer", "description": "maps of version >= 0x3EE only"},
                "env_objects": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "min_time": {"type": "number"}, "max_time": {"type": "number"}, "frequency": {"type": "integer"}, "auto_intensity": {"type": "integer"}}, "required": ["name"]}}
            }),
            &[],
            true,
        ),
    ]
}
