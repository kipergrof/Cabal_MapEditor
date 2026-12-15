//! Perceptual colour maths: sRGB <-> OKLab, weighted palettes (k-means in OKLab), warmth and plain colour names.
use serde::{Deserialize, Serialize};

pub type Lab = [f32; 3];

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// 256-entry sRGB byte -> linear table (the sampler converts millions of texels).
fn lin_table() -> &'static [f32; 256] {
    static T: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| to_linear(i as f32 / 255.0)))
}

pub fn linear_of(rgb: [u8; 3]) -> [f32; 3] {
    let t = lin_table();
    [t[rgb[0] as usize], t[rgb[1] as usize], t[rgb[2] as usize]]
}

/// Linear sRGB -> OKLab (Ottosson 2020).
pub fn lab_of_linear(c: [f32; 3]) -> Lab {
    let l = 0.412_221_46 * c[0] + 0.536_332_55 * c[1] + 0.051_445_995 * c[2];
    let m = 0.211_903_5 * c[0] + 0.680_699_5 * c[1] + 0.107_396_96 * c[2];
    let s = 0.088_302_46 * c[0] + 0.281_718_85 * c[1] + 0.629_978_7 * c[2];
    let (l, m, s) = (l.max(0.0).cbrt(), m.max(0.0).cbrt(), s.max(0.0).cbrt());
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

pub fn lab_of(rgb: [u8; 3]) -> Lab {
    lab_of_linear(linear_of(rgb))
}

pub fn linear_of_lab(lab: Lab) -> [f32; 3] {
    let l = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m = lab[0] - 0.105_561_346 * lab[1] - 0.063_854_17 * lab[2];
    let s = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];
    let (l, m, s) = (l * l * l, m * m * m, s * s * s);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

pub fn rgb_of_lab(lab: Lab) -> [u8; 3] {
    let c = linear_of_lab(lab);
    [0, 1, 2].map(|i| (to_srgb(c[i]) * 255.0 + 0.5) as u8)
}

pub fn chroma(lab: Lab) -> f32 {
    (lab[1] * lab[1] + lab[2] * lab[2]).sqrt()
}

/// Hue angle in degrees, 0..360.
pub fn hue(lab: Lab) -> f32 {
    let h = lab[2].atan2(lab[1]).to_degrees();
    if h < 0.0 { h + 360.0 } else { h }
}

/// Euclidean OKLab distance (about 0.02 = just noticeable, 0.1 = clearly different).
pub fn delta_e(a: Lab, b: Lab) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Warm (+1, orange) ... cold (-1, cyan-blue) along the OKLab hue axis, scaled by how saturated the colour is.
/// OKLab hue of orange is about 55 degrees; its opposite (235) is a cold cyan-blue.
pub fn warm_score(lab: Lab) -> f32 {
    let c = chroma(lab);
    if c < 1e-4 {
        return 0.0;
    }
    let cosd = (lab[1] * 55f32.to_radians().cos() + lab[2] * 55f32.to_radians().sin()) / c;
    cosd * (c / 0.12).min(1.0)
}

pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let t = s.trim().trim_start_matches('#');
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(t, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Basic colour names used by filters and answers, with a representative sRGB value.
pub const NAMED: [(&str, [u8; 3]); 15] = [
    ("white", [235, 235, 232]),
    ("grey", [128, 128, 128]),
    ("black", [28, 28, 30]),
    ("red", [190, 45, 40]),
    ("orange", [220, 130, 50]),
    ("yellow", [225, 200, 70]),
    ("brown", [120, 80, 50]),
    ("sand", [200, 175, 130]),
    ("olive", [120, 120, 60]),
    ("green", [70, 140, 60]),
    ("teal", [50, 140, 140]),
    ("blue", [60, 100, 190]),
    ("purple", [120, 70, 160]),
    ("pink", [215, 120, 160]),
    ("ice", [180, 215, 235]),
];

/// Plain name of a colour: light / dark prefix plus one of `NAMED` (or a grey level).
pub fn name_of(lab: Lab) -> String {
    let (l, c, h) = (lab[0], chroma(lab), hue(lab));
    if c < 0.025 {
        return match l {
            x if x > 0.86 => "white",
            x if x > 0.70 => "light grey",
            x if x > 0.45 => "grey",
            x if x > 0.28 => "dark grey",
            _ => "black",
        }
        .into();
    }
    let base = family(lab);
    let pre = if l > 0.80 && base != "white" && base != "ice" && base != "sand" {
        "light "
    } else if l < 0.40 && base != "brown" && base != "black" {
        "dark "
    } else {
        ""
    };
    let _ = h;
    format!("{pre}{base}")
}

/// Up to two colour families of a palette, skipping near-black swatches (shadow) unless nothing else is left.
pub fn families_of(p: &[Swatch]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for s in p.iter().filter(|s| s.lab[0] >= 0.3) {
        let f = family(s.lab);
        if !out.contains(&f) {
            out.push(f);
        }
        if out.len() == 2 {
            break;
        }
    }
    if out.is_empty() {
        if let Some(s) = p.first() {
            out.push(family(s.lab));
        }
    }
    out.join("/")
}

/// Hue family without a lightness word (`NAMED` key).
pub fn family(lab: Lab) -> &'static str {
    let (l, c, h) = (lab[0], chroma(lab), hue(lab));
    if c < 0.025 {
        return if l > 0.80 { "white" } else if l < 0.30 { "black" } else { "grey" };
    }
    // muted light warm = sand, muted dark warm = brown, pale cold = ice
    if (30.0..110.0).contains(&h) && c < 0.09 && l > 0.62 {
        return "sand";
    }
    if (20.0..100.0).contains(&h) && l < 0.62 && (c < 0.13 || l < 0.45) {
        return "brown";
    }
    if (190.0..270.0).contains(&h) && l > 0.75 && c < 0.08 {
        return "ice";
    }
    match h {
        x if !(10.0..345.0).contains(&x) => "pink",
        x if x < 40.0 => "red",
        x if x < 75.0 => "orange",
        x if x < 105.0 => {
            if l < 0.65 { "olive" } else { "yellow" }
        }
        x if x < 115.0 => "olive",
        x if x < 165.0 => "green",
        x if x < 215.0 => "teal",
        x if x < 285.0 => "blue",
        x if x < 330.0 => "purple",
        _ => "pink",
    }
}

/// One palette colour with its share of the weighted surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Swatch {
    pub rgb: [u8; 3],
    pub lab: Lab,
    pub share: f32,
}

impl Swatch {
    pub fn name(&self) -> String {
        name_of(self.lab)
    }
}

/// Weighted OKLab samples, binned so that millions of texels cost a few thousand cluster points.
#[derive(Clone, Debug, Default)]
pub struct Accum {
    bins: std::collections::HashMap<(i16, i16, i16), ([f64; 3], f64)>,
    pub total: f64,
}

/// Bin edge in OKLab units: well under the 0.04 merge distance of the palette.
const BIN: f32 = 0.012;

impl Accum {
    pub fn add(&mut self, lab: Lab, w: f32) {
        if !(w > 0.0) || !lab.iter().all(|v| v.is_finite()) {
            return;
        }
        let k = ((lab[0] / BIN).round() as i16, (lab[1] / BIN).round() as i16, (lab[2] / BIN).round() as i16);
        let e = self.bins.entry(k).or_insert(([0.0; 3], 0.0));
        let w = w as f64;
        for i in 0..3 {
            e.0[i] += lab[i] as f64 * w;
        }
        e.1 += w;
        self.total += w;
    }

    pub fn merge(&mut self, o: &Accum, scale: f32) {
        for (k, (s, w)) in &o.bins {
            let e = self.bins.entry(*k).or_insert(([0.0; 3], 0.0));
            for i in 0..3 {
                e.0[i] += s[i] * scale as f64;
            }
            e.1 += w * scale as f64;
        }
        self.total += o.total * scale as f64;
    }

    pub fn is_empty(&self) -> bool {
        self.total <= 0.0
    }

    /// Weighted mean colour.
    pub fn mean(&self) -> Option<Lab> {
        if self.total <= 0.0 {
            return None;
        }
        let mut s = [0f64; 3];
        for (v, _) in self.bins.values() {
            for i in 0..3 {
                s[i] += v[i];
            }
        }
        Some(s.map(|x| (x / self.total) as f32))
    }

    pub fn points(&self) -> Vec<(Lab, f32)> {
        let mut p: Vec<(Lab, f32)> = self.bins.values().filter(|(_, w)| *w > 0.0).map(|(s, w)| (s.map(|x| (x / w) as f32), *w as f32)).collect();
        // deterministic order whatever the hash map did
        p.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0[0].total_cmp(&b.0[0])).then(a.0[1].total_cmp(&b.0[1])).then(a.0[2].total_cmp(&b.0[2])));
        p
    }

    /// Up to `k` main colours (shares sum to 1): weighted k-means in OKLab, close clusters merged, tiny ones dropped.
    pub fn palette(&self, k: usize) -> Vec<Swatch> {
        palette(&self.points(), k)
    }
}

/// Weighted k-means++ (deterministic farthest-weighted seeding), then merging of clusters closer than 0.045 and
/// dropping of clusters under 3 % (their weight goes to the nearest kept one).
pub fn palette(pts: &[(Lab, f32)], k: usize) -> Vec<Swatch> {
    let total: f32 = pts.iter().map(|p| p.1).sum();
    if pts.is_empty() || total <= 0.0 || k == 0 {
        return Vec::new();
    }
    let mut cent: Vec<Lab> = vec![pts[0].0];
    while cent.len() < k.min(pts.len()) {
        let best = pts.iter().map(|(p, w)| (p, w * cent.iter().map(|c| delta_e(*p, *c).powi(2)).fold(f32::MAX, f32::min))).max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((p, s)) if s > 1e-7 => cent.push(*p),
            _ => break,
        }
    }
    let mut assign = vec![0usize; pts.len()];
    for _ in 0..24 {
        for (i, (p, _)) in pts.iter().enumerate() {
            assign[i] = nearest(&cent, *p);
        }
        let mut sum = vec![([0f32; 3], 0f32); cent.len()];
        for (i, (p, w)) in pts.iter().enumerate() {
            let s = &mut sum[assign[i]];
            for j in 0..3 {
                s.0[j] += p[j] * w;
            }
            s.1 += w;
        }
        let mut moved = 0f32;
        for (c, (s, w)) in cent.iter_mut().zip(sum) {
            if w > 0.0 {
                let n = s.map(|x| x / w);
                moved = moved.max(delta_e(*c, n));
                *c = n;
            }
        }
        if moved < 1e-4 {
            break;
        }
    }
    let mut cl: Vec<(Lab, f32)> = cent.iter().map(|c| (*c, 0.0)).collect();
    for (i, (_, w)) in pts.iter().enumerate() {
        cl[assign[i]].1 += w;
    }
    cl.retain(|c| c.1 > 0.0);
    loop {
        let mut best: Option<(usize, usize, f32)> = None;
        for i in 0..cl.len() {
            for j in i + 1..cl.len() {
                let d = delta_e(cl[i].0, cl[j].0);
                if d < 0.045 && best.is_none_or(|b| d < b.2) {
                    best = Some((i, j, d));
                }
            }
        }
        let Some((i, j, _)) = best else { break };
        let (a, b) = (cl[i], cl[j]);
        let w = a.1 + b.1;
        cl[i] = ([0, 1, 2].map(|t| (a.0[t] * a.1 + b.0[t] * b.1) / w), w);
        cl.remove(j);
    }
    cl.sort_by(|a, b| b.1.total_cmp(&a.1));
    while cl.len() > 1 && cl.last().is_some_and(|c| c.1 / total < 0.03) {
        let small = cl.pop().unwrap();
        let n = nearest(&cl.iter().map(|c| c.0).collect::<Vec<_>>(), small.0);
        cl[n].1 += small.1;
    }
    cl.sort_by(|a, b| b.1.total_cmp(&a.1));
    cl.into_iter().map(|(lab, w)| Swatch { rgb: rgb_of_lab(lab), lab, share: w / total }).collect()
}

pub fn nearest(cent: &[Lab], p: Lab) -> usize {
    let mut best = (0, f32::MAX);
    for (i, c) in cent.iter().enumerate() {
        let d = delta_e(*c, p);
        if d < best.1 {
            best = (i, d);
        }
    }
    best.0
}

/// Summary numbers of a weighted colour set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tone {
    /// Mean OKLab lightness, 0..1.
    pub lightness: f32,
    /// Mean OKLab chroma (0 = grey, 0.1 = clearly coloured, 0.25+ = vivid).
    pub chroma: f32,
    /// -1 cold .. +1 warm.
    pub warmth: f32,
}

impl Tone {
    pub fn of(pts: &[(Lab, f32)]) -> Tone {
        let tw: f32 = pts.iter().map(|p| p.1).sum();
        if tw <= 0.0 {
            return Tone::default();
        }
        let mut t = Tone::default();
        for (p, w) in pts {
            t.lightness += p[0] * w;
            t.chroma += chroma(*p) * w;
            t.warmth += warm_score(*p) * w;
        }
        Tone { lightness: t.lightness / tw, chroma: t.chroma / tw, warmth: t.warmth / tw }
    }
    pub fn warm_word(&self) -> &'static str {
        if self.chroma < 0.02 {
            "neutral"
        } else if self.warmth > 0.15 {
            "warm"
        } else if self.warmth < -0.15 {
            "cold"
        } else {
            "neutral"
        }
    }
    pub fn light_word(&self) -> &'static str {
        // OKLab L: the game's textures sit mostly between 0.25 and 0.75
        match self.lightness {
            x if x >= 0.65 => "bright",
            x if x >= 0.42 => "mid",
            _ => "dark",
        }
    }
    pub fn sat_word(&self) -> &'static str {
        match self.chroma {
            x if x > 0.12 => "vivid",
            x if x > 0.05 => "muted",
            _ => "greyish",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_round_trip_and_reference_values() {
        let w = lab_of([255, 255, 255]);
        assert!((w[0] - 1.0).abs() < 1e-3 && w[1].abs() < 1e-3 && w[2].abs() < 1e-3, "{w:?}");
        let k = lab_of([0, 0, 0]);
        assert!(k[0].abs() < 1e-6);
        // reference: sRGB red = OKLab (0.6280, 0.2249, 0.1258)
        let r = lab_of([255, 0, 0]);
        assert!((r[0] - 0.628).abs() < 2e-3 && (r[1] - 0.2249).abs() < 2e-3 && (r[2] - 0.1258).abs() < 2e-3, "{r:?}");
        for c in [[10u8, 200, 30], [120, 80, 50], [250, 250, 1], [3, 4, 5]] {
            assert_eq!(rgb_of_lab(lab_of(c)), c);
        }
    }

    #[test]
    fn names_and_warmth() {
        assert_eq!(name_of(lab_of([250, 250, 250])), "white");
        assert_eq!(family(lab_of([200, 30, 30])), "red");
        assert_eq!(family(lab_of([40, 90, 200])), "blue");
        assert_eq!(family(lab_of([60, 150, 50])), "green");
        assert_eq!(family(lab_of([110, 75, 45])), "brown");
        assert_eq!(family(lab_of([210, 190, 150])), "sand");
        assert!(warm_score(lab_of([230, 120, 40])) > 0.8);
        assert!(warm_score(lab_of([40, 140, 220])) < -0.6);
        assert!(warm_score(lab_of([128, 128, 128])).abs() < 0.05);
        assert_eq!(parse_hex("#FF8000"), Some([255, 128, 0]));
        assert_eq!(hex([255, 128, 0]), "#ff8000");
    }

    #[test]
    fn palette_finds_weighted_clusters_and_drops_noise() {
        let mut a = Accum::default();
        for i in 0..50 {
            let j = i as f32 * 0.0004;
            a.add([0.5 + j, 0.1, 0.05], 3.0);
            a.add([0.9, -0.05 - j, -0.08], 1.0);
        }
        a.add([0.2, 0.0, 0.2], 0.5); // 0.25 % of the weight
        let p = a.palette(6);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!((p[0].share - 0.75).abs() < 0.01 && (p[1].share - 0.25).abs() < 0.01, "{p:?}");
        assert!(delta_e(p[0].lab, [0.51, 0.1, 0.05]) < 0.02);
        assert!((p.iter().map(|s| s.share).sum::<f32>() - 1.0).abs() < 1e-4);
    }
}
