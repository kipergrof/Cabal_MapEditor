//! What a model is: rule scores from shape, transparency, name / folder words, style flags and how maps use it.
//! Every rule adds evidence to one or more roles; the role with the most evidence wins, the confidence is its share.
use crate::color::family;
use crate::model::ModelFacts;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Building,
    Wall,
    Fence,
    Tree,
    Plant,
    Rock,
    Prop,
    Floor,
    Road,
    Light,
    Effect,
    CollisionOnly,
}

impl Role {
    pub const ALL: [Role; 12] = [Role::Building, Role::Wall, Role::Fence, Role::Tree, Role::Plant, Role::Rock, Role::Prop, Role::Floor, Role::Road, Role::Light, Role::Effect, Role::CollisionOnly];
    pub fn name(self) -> &'static str {
        match self {
            Role::Building => "building",
            Role::Wall => "wall",
            Role::Fence => "fence",
            Role::Tree => "tree",
            Role::Plant => "plant",
            Role::Rock => "rock",
            Role::Prop => "prop",
            Role::Floor => "floor",
            Role::Road => "road",
            Role::Light => "light",
            Role::Effect => "effect",
            Role::CollisionOnly => "collision-only",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        let t = s.trim().to_ascii_lowercase().replace('_', "-");
        Role::ALL.into_iter().find(|r| r.name() == t || (t == "collision" && *r == Role::CollisionOnly))
    }
    fn i(self) -> usize {
        self as usize
    }
}

/// How the maps use a model (all maps of the Data folder).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UseStats {
    pub instances: u32,
    pub stepable: u32,
    pub maps: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoleGuess {
    pub role: Role,
    /// Share of the evidence for the winning role, 0..1.
    pub confidence: f32,
    /// Runner-up with its share (when there is any evidence for it).
    pub second: Option<(Role, f32)>,
    /// The strongest pieces of evidence, short phrases.
    pub why: Vec<String>,
}

/// Lower-case words of a model path: split at separators, digits and camel case.
pub fn tokens(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in path.chars() {
        let alpha = ch.is_ascii_alphabetic();
        if !alpha || (ch.is_ascii_uppercase() && prev_lower) {
            if cur.len() > 1 {
                out.push(cur.to_ascii_lowercase());
            }
            cur.clear();
        }
        if alpha {
            cur.push(ch);
        }
        prev_lower = ch.is_ascii_lowercase();
    }
    if cur.len() > 1 {
        out.push(cur.to_ascii_lowercase());
    }
    out
}

/// (keyword, role, weight). Keywords of 4+ letters also match inside a word (`pkleaftree`), shorter ones only whole.
/// Korean romanised words seen in the data: badak = floor, gidung = pillar, ston = stone, namu = tree.
const WORDS: &[(&str, Role, f32)] = &[
    ("tree", Role::Tree, 2.5),
    ("namu", Role::Tree, 2.5),
    ("pine", Role::Tree, 2.0),
    ("palm", Role::Tree, 2.0),
    ("grass", Role::Plant, 2.5),
    ("bush", Role::Plant, 2.5),
    ("flower", Role::Plant, 2.5),
    ("plant", Role::Plant, 2.5),
    ("weed", Role::Plant, 2.0),
    ("leaf", Role::Plant, 1.5),
    ("vine", Role::Plant, 2.0),
    ("reed", Role::Plant, 2.0),
    ("ivy", Role::Plant, 2.0),
    ("fern", Role::Plant, 2.0),
    ("mushroom", Role::Plant, 2.0),
    ("nature", Role::Plant, 1.5),
    ("rock", Role::Rock, 2.5),
    ("stone", Role::Rock, 2.0),
    ("ston", Role::Rock, 2.0),
    ("cliff", Role::Rock, 2.0),
    ("crystal", Role::Rock, 1.5),
    ("quartz", Role::Rock, 2.0),
    ("boulder", Role::Rock, 2.5),
    ("cave", Role::Rock, 2.0),
    ("fragment", Role::Rock, 1.5),
    ("debris", Role::Rock, 1.5),
    ("ice", Role::Rock, 1.0),
    ("wall", Role::Wall, 2.5),
    ("barrier", Role::Wall, 1.5),
    ("fence", Role::Fence, 3.0),
    ("rail", Role::Fence, 2.0),
    ("guard", Role::Fence, 1.0),
    ("barricade", Role::Fence, 2.5),
    ("building", Role::Building, 3.0),
    ("bulid", Role::Building, 3.0),
    ("house", Role::Building, 3.0),
    ("tower", Role::Building, 2.0),
    ("castle", Role::Building, 2.5),
    ("gate", Role::Building, 1.5),
    ("shop", Role::Building, 2.0),
    ("temple", Role::Building, 1.0),
    ("tent", Role::Building, 2.0),
    ("hut", Role::Building, 2.5),
    ("warehouse", Role::Building, 3.0),
    ("column", Role::Building, 2.0),
    ("collumn", Role::Building, 2.0),
    ("gidung", Role::Building, 2.0),
    ("pillar", Role::Building, 2.0),
    ("floor", Role::Floor, 3.0),
    ("badak", Role::Floor, 3.0),
    ("ground", Role::Floor, 1.5),
    ("tile", Role::Floor, 2.0),
    ("stair", Role::Floor, 2.5),
    ("bottom", Role::Floor, 2.0),
    ("platform", Role::Floor, 2.0),
    ("block", Role::Floor, 1.0),
    ("road", Role::Road, 3.5),
    ("path", Role::Road, 2.0),
    ("street", Role::Road, 3.0),
    ("bridge", Role::Road, 2.0),
    ("light", Role::Light, 2.5),
    ("lamp", Role::Light, 3.0),
    ("lantern", Role::Light, 3.0),
    ("torch", Role::Light, 3.0),
    ("candle", Role::Light, 3.0),
    ("chandelier", Role::Light, 3.0),
    ("fx", Role::Effect, 2.5),
    ("effect", Role::Effect, 3.0),
    ("glow", Role::Effect, 2.5),
    ("aura", Role::Effect, 2.5),
    ("portal", Role::Effect, 1.5),
    ("beam", Role::Effect, 2.0),
    ("smoke", Role::Effect, 2.5),
    ("sky", Role::Effect, 2.0),
    ("cloud", Role::Effect, 2.0),
    ("magic", Role::Effect, 1.0),
    ("waterfall", Role::Effect, 2.5),
    ("alpha", Role::CollisionOnly, 1.0),
    ("coll", Role::CollisionOnly, 0.5),
    ("box", Role::Prop, 1.0),
    ("barrel", Role::Prop, 2.0),
    ("statue", Role::Prop, 2.0),
    ("flag", Role::Prop, 2.0),
    ("deco", Role::Prop, 1.0),
    ("machine", Role::Prop, 2.0),
    ("pot", Role::Prop, 2.0),
    ("vase", Role::Prop, 2.0),
    ("chain", Role::Prop, 1.5),
    ("fountain", Role::Prop, 2.0),
    ("bag", Role::Prop, 2.0),
    ("sign", Role::Prop, 1.5),
];

fn word_hits(path: &str) -> Vec<(&'static str, Role, f32, bool)> {
    let file_start = path.rfind('\\').map_or(0, |i| i + 1);
    let mut out = Vec::new();
    let (folder, file) = path.split_at(file_start);
    for (part, in_file) in [(file, true), (folder, false)] {
        let toks = tokens(part);
        for &(k, r, w) in WORDS {
            let hit = toks.iter().any(|t| if k.len() >= 4 { t.contains(k) && !(k == "tree" && t.contains("street")) } else { t == k });
            if hit && !out.iter().any(|o: &(&str, Role, f32, bool)| o.0 == k) {
                out.push((k, r, w, in_file));
            }
        }
    }
    out
}

/// Role of one analysed model; `uses` = how the maps of the folder place it.
pub fn classify(f: &ModelFacts, uses: UseStats) -> RoleGuess {
    let mut s = [0f32; 12];
    let mut why: Vec<(f32, String)> = Vec::new();
    let mut add = |r: Role, w: f32, reason: String, s: &mut [f32; 12]| {
        s[r.i()] += w;
        why.push((w, format!("{reason} -> {}", r.name())));
    };
    s[Role::Prop.i()] += 1.0;
    let x = f.extent();
    let (horiz, minh) = (x[0].max(x[2]), x[0].min(x[2]).max(1.0));
    let tall = x[1];
    let green = f.palette.iter().filter(|p| matches!(family(p.lab), "green" | "olive")).map(|p| p.share).sum::<f32>();
    let invisible = f.clear_share >= 0.97;
    match f.alpha.as_str() {
        "additive" => add(Role::Effect, if invisible { 3.0 } else { 2.5 }, "additive blending".into(), &mut s),
        "blend" | "blend-colour" | "cutout" if invisible => add(Role::CollisionOnly, 4.0, format!("{:.0} % of the surface is not drawn", f.clear_share * 100.0), &mut s),
        _ => {}
    }
    if f.scrolling || f.env_map {
        add(Role::Effect, 1.0, "scrolling or env-mapped material".into(), &mut s);
    }
    if f.billboard && f.alpha != "additive" {
        add(Role::Plant, 2.5, "billboard".into(), &mut s);
    }
    // flat: thin in Y and mostly up-facing faces
    if tall < 0.1 * horiz && f.flat_share > 0.6 {
        add(Role::Floor, 2.0, "flat, faces up".into(), &mut s);
        if horiz > 4.0 * minh {
            add(Role::Road, 1.0, "long flat strip".into(), &mut s);
        }
    }
    // level geometry: huge and walkable pieces
    if horiz > 3000.0 {
        add(Role::Floor, 1.0, "very large".into(), &mut s);
        add(Role::Wall, 0.5, "very large".into(), &mut s);
    }
    // thin vertical slab
    if minh < 0.2 * horiz && tall > 0.25 * horiz && f.wall_share > 0.5 && horiz > 150.0 {
        if tall < 250.0 {
            add(Role::Fence, 1.0, "low thin slab".into(), &mut s);
        } else {
            add(Role::Wall, 1.5, "thin vertical slab".into(), &mut s);
        }
    }
    if f.alpha == "cutout" && f.clear_share > 0.15 {
        if tall > 300.0 {
            add(Role::Tree, 1.5, "tall cut-out foliage".into(), &mut s);
        } else {
            add(Role::Plant, 1.5, "small cut-out foliage".into(), &mut s);
        }
    }
    if green > 0.35 {
        let r = if tall > 300.0 { Role::Tree } else { Role::Plant };
        add(r, 1.0, format!("{:.0} % green", green * 100.0), &mut s);
    }
    // faces neither flat nor vertical: natural, irregular shapes
    let slope = (1.0 - f.flat_share - f.wall_share).max(0.0);
    // box-like, walled and big enough to enter; architecture has few sloped faces
    if horiz >= 600.0 && tall >= 300.0 && tall < 2500.0 && f.wall_share > 0.45 && minh > 0.4 * horiz && slope < 0.25 {
        add(Role::Building, 1.0, "walled block".into(), &mut s);
    }
    if slope >= 0.35 && green < 0.35 && !f.billboard && matches!(f.alpha.as_str(), "opaque" | "cutout") && f.clear_share < 0.15 {
        add(Role::Rock, 0.9, format!("irregular ({:.0} % sloped faces)", slope * 100.0), &mut s);
    }
    let walkable = uses.instances > 0 && uses.stepable * 2 >= uses.instances;
    let road_named = word_hits(&f.rel).iter().any(|h| h.1 == Role::Road);
    if walkable {
        if invisible {
            add(Role::CollisionOnly, 2.0, "placed as invisible walkable (stepable) geometry".into(), &mut s);
        } else {
            add(Role::Floor, 1.5, "placed as walkable (stepable) geometry".into(), &mut s);
            if road_named {
                add(Role::Road, 1.5, "walkable and named like a road".into(), &mut s);
            }
        }
    }
    for (k, r, w, in_file) in word_hits(&f.rel) {
        // the name "coll" alone is weak: only invisible models are collision geometry
        if r == Role::CollisionOnly && !invisible {
            continue;
        }
        let w = if in_file { w } else { w * 0.5 };
        add(r, w, format!("name '{k}'{}", if in_file { "" } else { " in folder" }), &mut s);
    }
    let total: f32 = s.iter().sum();
    let mut order: Vec<usize> = (0..12).collect();
    order.sort_by(|a, b| s[*b].total_cmp(&s[*a]).then(a.cmp(b)));
    let role = Role::ALL[order[0]];
    let second = (s[order[1]] > 0.0).then(|| (Role::ALL[order[1]], s[order[1]] / total));
    why.sort_by(|a, b| b.0.total_cmp(&a.0));
    let why = why.into_iter().filter(|w| w.1.ends_with(role.name())).take(3).map(|w| w.1).collect();
    RoleGuess { role, confidence: s[order[0]] / total, second, why }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_split_words_digits_and_camel_case() {
        assert_eq!(tokens("Object\\world_79\\Holia_pkleaftreeB_1.EBM"), vec!["object", "world", "holia", "pkleaftree", "ebm"]);
        assert_eq!(tokens("FortruinaExtension_portal"), vec!["fortruina", "extension", "portal"]);
    }

    fn facts(rel: &str, ext: [f32; 3], alpha: &str, clear: f32) -> ModelFacts {
        ModelFacts { rel: rel.into(), hi: ext, alpha: alpha.into(), clear_share: clear, wall_share: 0.8, flat_share: 0.1, tris: 100, ..Default::default() }
    }

    #[test]
    fn coll_in_a_name_is_not_enough_for_collision() {
        let col = classify(&facts("Object\\g\\garden_up_coll_1.EBM", [300.0, 400.0, 300.0], "opaque", 0.0), UseStats::default());
        assert_ne!(col.role, Role::CollisionOnly, "{col:?}");
        let inv = classify(&facts("Object\\m\\ship_coll.EBM", [3000.0, 150.0, 3000.0], "blend", 1.0), UseStats { instances: 1, stepable: 1, maps: 1 });
        assert_eq!(inv.role, Role::CollisionOnly, "{inv:?}");
        assert!(inv.confidence > 0.5);
        let plain = classify(&facts("Object\\m\\thing.EBM", [300.0, 150.0, 300.0], "blend", 1.0), UseStats::default());
        assert_eq!(plain.role, Role::CollisionOnly, "an invisible model is collision geometry whatever its name");
    }

    #[test]
    fn names_shapes_and_use_decide() {
        let mut f = facts("Object\\x\\big_slab.EBM", [2000.0, 20.0, 2000.0], "opaque", 0.0);
        f.flat_share = 0.9;
        assert_eq!(classify(&f, UseStats::default()).role, Role::Floor);
        let w = classify(&facts("Object\\x\\castle_wall_01.EBM", [2000.0, 600.0, 100.0], "opaque", 0.0), UseStats::default());
        assert_eq!(w.role, Role::Wall, "{w:?}");
        assert!(w.why.iter().any(|y| y.contains("'wall'")), "{w:?}");
        let g = classify(&ModelFacts { billboard: true, alpha: "cutout".into(), clear_share: 0.5, hi: [60.0; 3], ..Default::default() }, UseStats::default());
        assert_eq!(g.role, Role::Plant);
        let e = classify(&facts("Object\\x\\ring.EBM", [200.0, 200.0, 200.0], "additive", 0.3), UseStats::default());
        assert_eq!(e.role, Role::Effect);
        assert_eq!(Role::parse("Collision"), Some(Role::CollisionOnly));
        assert_eq!(Role::parse("tree"), Some(Role::Tree));
    }
}
