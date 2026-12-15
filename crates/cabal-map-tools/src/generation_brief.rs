//! `map_generation_brief`: returns a plain-language generation brief from the learned style profile.
//!
//! The AI calls this BEFORE map_new + map_generate_terrain + map_scatter so the scatter palette,
//! densities, spacing and model rules match the real ingame maps rather than a blind guess.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_patterns::merged::MergedProfile;
use serde_json::{json, Value};

pub const OWNS: [&str; 1] = ["map_generation_brief"];
pub const READ_ONLY: [&str; 1] = ["map_generation_brief"];

/// Pick terrain preset from the profile ranges.
fn recommend_preset(m: &MergedProfile, style: &str) -> &'static str {
    let style = style.to_lowercase();
    if style.contains("desert") || style.contains("canyon") {
        return "desert-canyon";
    }
    if style.contains("snow") || style.contains("ice") || style.contains("winter") {
        return "snowy-valleys";
    }
    if style.contains("arena") || style.contains("flat") || style.contains("boss") {
        return "flat-arena-rim";
    }
    // fall back to profile data: relief maps -> forest-hills, flat -> flat-arena-rim
    let flat = m.kinds.get("flat").copied().unwrap_or(0);
    let relief = m.kinds.get("relief").copied().unwrap_or(0);
    if flat > relief { "flat-arena-rim" } else { "forest-hills" }
}

/// Models filtered to those matching `folder_hint` (substring of model path).
fn models_for<'a>(m: &'a MergedProfile, folder_hint: &str) -> Vec<&'a cabal_patterns::merged::ModelRule> {
    if folder_hint.is_empty() {
        // top 20 overall
        m.model_rules.iter().take(20).collect()
    } else {
        m.model_rules.iter().filter(|r| r.model.contains(folder_hint)).take(20).collect()
    }
}

/// Build the generation brief text.
fn brief_text(m: &MergedProfile, style: &str, donor: Option<&str>) -> String {
    let preset = recommend_preset(m, style);
    let folder_hint = style_to_folder(style);
    let rules = models_for(m, folder_hint);

    // object density from profile
    let density_p50 = m.ranges.get("objects.per_100_cells").map(|r| r.p50).unwrap_or(2.5);
    let density_p90 = m.ranges.get("objects.per_100_cells").map(|r| r.p90).unwrap_or(5.6);
    let spacing_p50 = m.ranges.get("objects.spacing.1").map(|r| r.p50).unwrap_or(106.0);
    let wall_density = m.ranges.get("objects.density_by_band.wall_foot").map(|r| r.p50).unwrap_or(12.5);
    let path_density = m.ranges.get("objects.density_by_band.path_edge").map(|r| r.p50).unwrap_or(2.7);
    let in_kits = m.ranges.get("objects.in_kits").map(|r| r.p50).unwrap_or(0.23);

    // walkable structure
    let walk_share_p50 = m.ranges.get("walk.walkable_share").map(|r| r.p50).unwrap_or(0.25);
    let clearance_p50  = m.ranges.get("walk.clearance.1").map(|r| r.p50).unwrap_or(2.8);

    let learned_maps = m.maps.len();
    let mut s = String::new();
    s += &format!("# Generation brief – style: {}\n", if style.is_empty() { "all" } else { style });
    s += &format!("Learned from {} maps: {}\n\n", learned_maps, m.maps.join(", "));

    // --- Terrain ---
    s += "## Terrain (what the ground looks like in this style)\n";
    s += &format!("- Terrain preset to use: `{preset}`\n");
    if let Some(hr) = m.ranges.get("terrain.height.2-terrain.height.0") {
        s += &format!("- Height range p10..p90: {:.0}..{:.0} units (median {:.0})\n", hr.p10, hr.p90, hr.p50);
    }
    if let Some(ws) = m.ranges.get("walk.walkable_share") {
        s += &format!("- Walkable cells: {:.0}..{:.0}% of map (target ~{:.0}%)\n", ws.p10*100.0, ws.p90*100.0, ws.p50*100.0);
    }
    if let Some(sl) = m.ranges.get("terrain.walk_slope_deg.2") {
        s += &format!("- Walkable slope p90: {:.0}°; keep walk.max_rise ≤ {:.0} in terrain settings\n", sl.p50, sl.p90 * 1.5);
    }
    s += &format!("- Typical wall clearance: {:.1} cells from obstacle\n", clearance_p50);
    if let Some(er) = m.ranges.get("terrain.edge_rise") {
        s += &format!("- Map edge (rim): {:.0}..{:.0} units above walkable ground\n", er.p10, er.p90);
    }

    // --- Template groups ---
    if !m.groups.is_empty() {
        s += "\n## Area templates (what 32x32-cell windows look like)\n";
        for g in m.groups.iter().take(6) {
            s += &format!("- **{}** ({:.0}% of map): {}\n",
                g.name, g.share * 100.0,
                g.traits.iter().filter(|(_, v)| **v >= 0.05)
                    .map(|(k, v)| format!("{k}={v:.2}"))
                    .collect::<Vec<_>>().join(", ")
            );
        }
    }

    // --- Scatter palette ---
    s += "\n## Scatter palette (use map_scatter for each group)\n";
    s += &format!("Target overall density: **{:.1} objects per 100 cells** (p50); walls need ~{:.0}x more than paths.\n", density_p50, wall_density / path_density.max(0.1));
    s += &format!("Minimum spacing: **{:.0} world units** (~{:.0} cells) between object origins.\n", spacing_p50, spacing_p50 / 100.0);
    s += &format!("{:.0}% of objects form kit arrangements (repeating offset+rotation pairs).\n\n", in_kits * 100.0);

    if rules.is_empty() {
        s += &format!("No models found for style '{style}'. Use models_find_style to discover matching models.\n");
    } else {
        s += "### Walkable ground (skip_blocked=true)\n";
        let walk_models: Vec<_> = rules.iter().filter(|r| r.on_walkable >= 0.15).collect();
        for r in walk_models.iter().take(8) {
            let scale_note = if (r.scale[2] - r.scale[0]).abs() > 0.05 {
                format!(" scale=[{:.2},{:.2}]", r.scale[0], r.scale[2])
            } else { String::new() };
            let rule = r.rule.as_deref().map(|x| format!(" ⚠ {x}")).unwrap_or_default();
            s += &format!("  - `{}` — {}x in {} maps, {:.0}% walkable, {}{}  weight≈{}\n",
                r.model, r.count, r.maps, r.on_walkable * 100.0, r.landform.name(), scale_note + &rule,
                weight_hint(r.count, &walk_models));
        }
        s += "\n### Blocked/rim ground (skip_walkable=true, higher density)\n";
        let blocked_models: Vec<_> = rules.iter().filter(|r| r.on_walkable < 0.3).collect();
        for r in blocked_models.iter().take(6) {
            s += &format!("  - `{}` — {}x in {} maps, {:.0}% walkable, slope p90={:.0}°\n",
                r.model, r.count, r.maps, r.on_walkable * 100.0, r.slope_p90);
        }
    }

    // suggested scatter calls
    s += &format!("\n### Suggested scatter calls\n");
    s += &format!("```\n# 1. Walkable ground vegetation (density {:.1})\n", density_p50 * 0.6);
    s += &format!("map_scatter region=whole, density={:.1}, masks={{skip_blocked:true}},\n", density_p50 * 0.6);
    if let Some(r) = rules.iter().filter(|r| r.on_walkable >= 0.2).next() {
        s += &format!("  palette=[{{model:\"{}\", weight:4}}, ...]\n", r.model);
    }
    s += &format!("\n# 2. Rocks and structures walkable (density {:.1})\n", density_p50 * 0.3);
    s += &format!("map_scatter region=whole, density={:.1}, masks={{skip_blocked:true}}, spacing≥200\n", density_p50 * 0.3);
    s += &format!("\n# 3. Rim/walls blocked (density {:.1})\n", density_p90);
    s += &format!("map_scatter region=whole, density={:.1}, masks={{skip_walkable:true}}\n", density_p90);
    s += "```\n";

    // --- Kit pairs ---
    if !m.together.is_empty() {
        s += "\n## Model pairs to place together (lift = times more than chance)\n";
        let relevant: Vec<_> = m.together.iter()
            .filter(|(a, b, _, _)| folder_hint.is_empty() || a.contains(folder_hint) || b.contains(folder_hint))
            .take(6).collect();
        if relevant.is_empty() {
            for (a, b, n, l) in m.together.iter().take(4) {
                s += &format!("  - `{}` + `{}`: {} maps, lift {:.1}x\n", a, b, n, l);
            }
        } else {
            for (a, b, n, l) in &relevant {
                s += &format!("  - `{}` + `{}`: {} maps, lift {:.1}x\n", a, b, n, l);
            }
        }
    }

    // --- Never together ---
    if !m.never_together.is_empty() {
        s += "\n## Model pairs to keep apart (never placed together in learned maps)\n";
        let relevant: Vec<_> = m.never_together.iter()
            .filter(|(a, b, _)| folder_hint.is_empty() || a.contains(folder_hint) || b.contains(folder_hint))
            .take(4).collect();
        for (a, b, x) in &relevant {
            s += &format!("  - `{}` / `{}`: 0 seen, {:.0} expected by chance\n", a, b, x);
        }
    }

    // --- Donor map ---
    if let Some(d) = donor {
        s += &format!("\n## Donor map\nUse `{}` as donor for map_new to inherit its texture table.\n", d);
    }

    s += "\n## Workflow\n";
    s += "1. `map_new` with the donor\n";
    s += &format!("2. `map_generate_terrain` preset=`{preset}`, texture_stats_from=donor\n");
    s += "3. `map_scatter` ×3 (walkable vegetation, walkable rocks, blocked rim) — densities above\n";
    s += "4. `map_autofill_blocked` to block solid model footprints\n";
    s += "5. `map_bake_shadows`\n";
    s += "6. `patterns_score` — aim for overall ≥ 60; rerun scatter if objects < 40\n";
    s += "7. `map_save`\n";
    s
}

/// Map names to use as learning set for a given style (matches the ingame style families).
fn style_to_maps(style: &str) -> &'static [&'static str] {
    let s = style.to_lowercase();
    if s.contains("desert") || s.contains("canyon") {
        return &["world_02", "world_08"];
    }
    if s.contains("snow") || s.contains("ice") || s.contains("winter") {
        return &["world_01", "world_07"];
    }
    if s.contains("jungle") || s.contains("forest") {
        return &["world_03", "world_09", "world_28", "world_34", "world_35"];
    }
    if s.contains("city") || s.contains("town") || s.contains("port") {
        return &["world_10", "world_14", "world_36", "world_38"];
    }
    if s.contains("dungeon") || s.contains("temple") || s.contains("losetemple") {
        return &["world_13", "world_19", "world_32"];
    }
    if s.contains("lake") || s.contains("grass") || s.contains("field") {
        return &["world_04", "world_05", "world_06", "world_15", "world_20"];
    }
    &[]
}

fn style_to_folder(style: &str) -> &'static str {
    let s = style.to_lowercase();
    if s.contains("desert") { return "desert"; }
    if s.contains("snow") || s.contains("ice") { return "snow"; }
    if s.contains("jungle") { return "jungle"; }
    if s.contains("city") || s.contains("town") { return "city"; }
    if s.contains("dungeon") || s.contains("temple") { return "losetemple"; }
    if s.contains("lake") || s.contains("grass") { return "lake"; }
    ""
}

fn weight_hint(count: u32, all: &[&&cabal_patterns::merged::ModelRule]) -> u32 {
    let max = all.iter().map(|r| r.count).max().unwrap_or(1);
    ((count as f32 / max as f32 * 5.0).round() as u32).max(1)
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    use super::patterns_tool;
    let style = a.str("style").unwrap_or("").to_string();

    // If style given and no explicit 'only', inject the matching map names automatically.
    let auto_only = style_to_maps(&style);
    let lib = if !auto_only.is_empty() && a.0.get("only").is_none() {
        // Build a temporary JSON args with the auto only list injected.
        let mut args2 = a.0.clone();
        if let Some(obj) = args2.as_object_mut() {
            obj.insert("only".into(), serde_json::Value::Array(
                auto_only.iter().map(|n| serde_json::Value::String(n.to_string())).collect()
            ));
        }
        patterns_tool::library_pub(s, &super::A(&args2))?
    } else {
        patterns_tool::library_pub(s, a)?
    };

    let donor = a.str("donor_map").map(String::from);
    let text = brief_text(&lib.merged, &style, donor.as_deref());
    let mut out = vec![Out::Text(text)];
    if a.bool("json", false) {
        // structured: preset, palette entries, density numbers
        let folder_hint = style_to_folder(&style);
        let rules: Vec<Value> = lib.merged.model_rules.iter()
            .filter(|r| folder_hint.is_empty() || r.model.contains(folder_hint))
            .take(15)
            .map(|r| json!({
                "model": r.model,
                "count": r.count,
                "on_walkable": r.on_walkable,
                "slope_p90": r.slope_p90,
                "scale": r.scale,
                "landform": r.landform.name(),
                "rule": r.rule,
            }))
            .collect();
        let preset = recommend_preset(&lib.merged, &style);
        let density_p50 = lib.merged.ranges.get("objects.per_100_cells").map(|r| r.p50).unwrap_or(2.5);
        let spacing_p50 = lib.merged.ranges.get("objects.spacing.1").map(|r| r.p50).unwrap_or(106.0);
        out.push(Out::Structured(json!({
            "preset": preset,
            "density_p50": density_p50,
            "spacing_p50": spacing_p50,
            "model_rules": rules,
            "together": lib.merged.together.iter().take(8).map(|(a,b,n,l)| json!({"a":a,"b":b,"maps":n,"lift":l})).collect::<Vec<_>>(),
            "never_together": lib.merged.never_together.iter().take(8).map(|(a,b,x)| json!({"a":a,"b":b,"expected":x})).collect::<Vec<_>>(),
        })));
    }
    Ok(out)
}

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_generation_brief",
        "Returns a generation brief from the learned style profile: recommended terrain preset, \
         scatter palette with real densities and spacing from model_rules, kit pairs to co-place, \
         pairs to keep apart, and a step-by-step workflow. Call this BEFORE map_generate_terrain \
         and map_scatter so the result matches the ingame style. style = e.g. 'desert', 'snow', \
         'jungle', 'city', 'dungeon'; leave empty for all maps. json=true also returns structured data.",
        json!({
            "maps_dir": {"type": "string", "description": "learning set folder (default: configured Data folder)"},
            "only": {"type": "array", "items": {"type": "string"}, "description": "limit to these map names"},
            "exclude": {"type": "array", "items": {"type": "string"}, "description": "exclude these map names"},
            "refresh": {"type": "boolean"},
            "style": {"type": "string", "description": "style hint: desert, snow, jungle, city, dungeon, lake (default: all maps)"},
            "donor_map": {"type": "string", "description": ".mcl path to suggest as donor for map_new"},
            "json": {"type": "boolean", "description": "also return structured JSON (preset, model_rules, densities)"}
        }),
        &[],
        false,
    )]
}
