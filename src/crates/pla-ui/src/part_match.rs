//! B5: 零件相似匹配 + 料号版本号(设计 `docs/DESIGN-part-match-versions.md`, 用户 2026-12-18 确认)。
//!
//! BOM 行 key 就是几何指纹的文本(垫片 `bom.scan`): `体积|面积|r1/r2/r3|面类型计数|手性`,
//! 例 `204.95|303.75|1.0441/1.0449/7.1498|Cone4.Cylinder4.Plane10.Torus2|0`。
//! r1 ≤ r2 ≤ r3 是三根主轴的回转半径(长度量纲, 与摆放无关)。这里把 key 解析回数值, 对库里的指纹打分。
//!
//! 版本号 = 字母 + 两位数字(A01, A02 … B01): 小改只加数字, 大改升字母从 01 起; 字母跳过 I / O / Q。
//! 软件只对"大改"给建议(面类型计数变了 / 尺寸分 < 90), 小改 / 大改由人定。

use std::collections::BTreeMap;

use pla_bridge::t;
use serde::{Deserialize, Serialize};

/// 与垫片 `NAMES.bom.relTol` 同值: 容差内视为同一种零件(防网格细分 / Plasticity 版本变化让 key 末位不同)。
pub const REL_TOL: f64 = 2e-3;
/// 与垫片 `NAMES.bom.volTol` 同值: 面积在 REL_TOL 内时体积的容差。
pub const VOL_TOL: f64 = 1e-2;
/// 分档(用户 2026-12-18: 先按这个, 用真模型再调)。
pub const RECOMMEND: f64 = 90.0;
pub const CANDIDATE: f64 = 75.0;
/// 每行最多列几个候选。
pub const MAX_CANDIDATES: usize = 3;

/// 解析后的几何指纹。
#[derive(Debug, Clone, PartialEq)]
pub struct Print {
    pub volume: f64,
    pub area: f64,
    /// 主轴回转半径, 从小到大。
    pub r: [f64; 3],
    /// 曲面类型原名 → 面数。
    pub faces: BTreeMap<String, u32>,
    /// 1 / -1 = 左右手; 0 = 分不清(有镜面)。
    pub chiral: i8,
}

impl Print {
    /// BOM 行 key → 指纹; 手动行 / 别的格式 → None。
    pub fn parse(key: &str) -> Option<Print> {
        let p: Vec<&str> = key.split('|').collect();
        if p.len() != 5 {
            return None;
        }
        let volume: f64 = p[0].trim().parse().ok()?;
        let area: f64 = p[1].trim().parse().ok()?;
        let rs: Vec<f64> = p[2].split('/').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
        if rs.len() != 3 {
            return None;
        }
        let mut r = [rs[0], rs[1], rs[2]];
        r.sort_by(f64::total_cmp);
        let mut faces = BTreeMap::new();
        for t in p[3].split('.').filter(|s| !s.is_empty()) {
            let cut = t.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            let (name, n) = t.split_at(cut);
            if name.is_empty() || n.is_empty() {
                return None;
            }
            *faces.entry(name.to_string()).or_insert(0) += n.parse::<u32>().ok()?;
        }
        let chiral: i8 = p[4].trim().parse().ok()?;
        Some(Print { volume, area, r, faces, chiral })
    }

    pub fn face_total(&self) -> u32 {
        self.faces.values().sum()
    }

    /// 近似外形尺寸(按长方体: 边长 = √12·r), 从小到大 = 厚 / 宽 / 长。
    pub fn approx_dims(&self) -> [f64; 3] {
        self.r.map(|x| 12f64.sqrt() * x)
    }

    /// 统一成长度量纲的五个量: ∛体积、√面积、r1、r2、r3。
    fn lengths(&self) -> [f64; 5] {
        [self.volume.max(0.0).cbrt(), self.area.max(0.0).sqrt(), self.r[0], self.r[1], self.r[2]]
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= REL_TOL * a.abs().max(b.abs()).max(1e-12)
}

/// 两个指纹在容差内相同(手性另判), 规则同垫片 `samePrint`。
pub fn same_shape(a: &Print, b: &Print) -> bool {
    // 体积放宽到 VOL_TOL(网格剖分不同时薄件体积误差大, 见垫片 samePrint)
    let close_v = (a.volume - b.volume).abs() <= VOL_TOL * a.volume.abs().max(b.volume.abs()).max(1e-12);
    (close(a.volume, b.volume) || close_v)
        && close(a.area, b.area)
        && (0..3).all(|i| close(a.r[i], b.r[i]) || (a.r[i] - b.r[i]).abs() <= REL_TOL * a.r[2])
        && a.faces == b.faces
}

/// 比较两个组件内容时的容差(用户 2026-12-20: testjig 两份 newIndex 里一个薄片体积差 0.23%, 一个件手性判反):
/// 面类型计数相同、∛体积 / √面积 / 回转半径都在 tol 内即算同一种, 手性不管。
pub fn loose_same(a: &Print, b: &Print, tol: f64) -> bool {
    let (la, lb) = (a.lengths(), b.lengths());
    let scale = la[4].max(lb[4]).max(1e-12);
    a.faces == b.faces && la.iter().zip(lb.iter()).all(|(x, y)| (x - y).abs() <= tol * x.abs().max(y.abs()).max(1e-12) || (x - y).abs() <= tol * scale)
}

/// 匹配的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// key 完全相同或容差内相同(且手性相容)。
    Exact,
    /// 形状相同、手性相反 = 镜像件, 不当版本。
    Mirror,
    /// 相似: 可能是同一料号的新 / 旧版本。
    Similar,
}

/// 一次比较的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub kind: Kind,
    /// 0–100。
    pub score: f64,
    /// 尺寸分(0–1)。
    pub size: f64,
    /// 面类型计数是否一致。
    pub same_topology: bool,
}

impl Score {
    /// 软件建议"大改"(升字母): 面类型计数变了, 或尺寸分 < 90。小改不提示(人定)。
    pub fn suggest_major(&self) -> bool {
        self.kind == Kind::Similar && (!self.same_topology || self.size * 100.0 < RECOMMEND)
    }
}

/// 尺寸分 S = exp(−3 · 平均|ln(a/b)|), 五个长度量逐个比。
fn size_score(a: &Print, b: &Print) -> f64 {
    let (la, lb) = (a.lengths(), b.lengths());
    let m: f64 = la.iter().zip(lb.iter()).map(|(x, y)| (x.max(1e-9) / y.max(1e-9)).ln().abs()).sum::<f64>() / 5.0;
    (-3.0 * m).exp()
}

/// 小零件加一个孔就多 1–3 个面: 分母加这个数, 免得 6 面的方块打一个孔就算"四分之一的面变了"
/// (model1 实测 2026-12-18: 方块 Box.002 → 加一个孔的 Box.006, 不加时只有 89 分, 掉出推荐档)。
const TOPO_SLACK: f64 = 6.0;

/// 拓扑分 T = 1 − Σ|各类面数差| / (max(总面数) + TOPO_SLACK)。
fn topo_score(a: &Print, b: &Print) -> f64 {
    let keys: std::collections::BTreeSet<&String> = a.faces.keys().chain(b.faces.keys()).collect();
    let d: u32 = keys.iter().map(|k| a.faces.get(*k).copied().unwrap_or(0).abs_diff(b.faces.get(*k).copied().unwrap_or(0))).sum();
    let n = a.face_total().max(b.face_total()) as f64 + TOPO_SLACK;
    (1.0 - d as f64 / n).max(0.0)
}

/// 模型里的 `now` 对库里的 `lib` 打分。
pub fn score(now: &Print, lib: &Print) -> Score {
    let same_topology = now.faces == lib.faces;
    if same_shape(now, lib) {
        let mirrored = now.chiral != 0 && lib.chiral != 0 && now.chiral != lib.chiral;
        return Score { kind: if mirrored { Kind::Mirror } else { Kind::Exact }, score: 100.0, size: 1.0, same_topology };
    }
    let s = size_score(now, lib);
    let t = topo_score(now, lib);
    Score { kind: Kind::Similar, score: 100.0 * s.powf(0.6) * t.powf(0.4), size: s, same_topology }
}

/// 差异说明(模型里的 `now` 相对库里的 `lib`), 双语。例: `体积 +3.2% · 长 ≈ +4.0 · 圆柱面 +2(多孔?)`。
pub fn diff_text(now: &Print, lib: &Print) -> String {
    let mut out: Vec<String> = Vec::new();
    if lib.volume > 0.0 {
        let dv = (now.volume / lib.volume - 1.0) * 100.0;
        if dv.abs() >= 0.5 {
            out.push(t!("体积 {:+.1}%", "volume {:+.1}%", dv));
        }
    }
    let (dn, dl) = (now.approx_dims(), lib.approx_dims());
    let names = [(pla_bridge::i18n::tr("厚", "thickness")), pla_bridge::i18n::tr("宽", "width"), pla_bridge::i18n::tr("长", "length")];
    for i in (0..3).rev() {
        let d = dn[i] - dl[i];
        if d.abs() > 0.2 && d.abs() > 0.005 * dl[i] {
            out.push(t!("{} ≈ {:+.1}", "{} ≈ {:+.1}", names[i], d));
        }
    }
    let mut holes = false;
    for k in now.faces.keys().chain(lib.faces.keys().filter(|k| !now.faces.contains_key(*k))) {
        let d = now.faces.get(k).copied().unwrap_or(0) as i64 - lib.faces.get(k).copied().unwrap_or(0) as i64;
        if d != 0 {
            out.push(format!("{} {:+}", crate::sel_labels::surface_label(k), d));
            holes |= d > 0 && (k == "Cylinder" || k == "Cone");
        }
    }
    if holes {
        out.push(t!("(多了孔?)", "(added holes?)"));
    }
    if out.is_empty() {
        out.push(t!("差别很小", "minor difference"));
    }
    out.join(" · ")
}

/// 候选池里的一项: 库里某条目某一版的一个指纹。
#[derive(Debug, Clone, PartialEq)]
pub struct PoolItem {
    /// 条目 key(料号; 没料号 = sku:…)。
    pub pn: String,
    /// 版本号(没有版本记录 = 空)。
    pub rev: String,
    /// 是不是该条目的现行版。
    pub current: bool,
    pub name: String,
    pub print: Print,
}

/// 一行的一个候选。
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub pn: String,
    pub rev: String,
    pub current: bool,
    pub score: Score,
    pub diff: String,
}

/// 零件库 → 候选池: 有版本记录的按每版各自的指纹(最后一版 = 现行), 还有不属于任何一版的 `keys`(还没定版)按现行进池。
pub fn pool_of(lib: &crate::parts_lib::Library) -> Vec<PoolItem> {
    let mut out = Vec::new();
    for e in &lib.entries {
        // 标准件条目按规格匹配, 不参与版本匹配
        if !e.spec.is_empty() {
            continue;
        }
        let pn = e.key();
        if pn.is_empty() {
            continue;
        }
        let n = e.revs.len();
        for (i, r) in e.revs.iter().enumerate() {
            for k in &r.keys {
                if let Some(print) = Print::parse(k) {
                    out.push(PoolItem { pn: pn.clone(), rev: r.rev.clone(), current: i + 1 == n, name: e.name.clone(), print });
                }
            }
        }
        let cur = e.revs.last().map(|r| r.rev.clone()).unwrap_or_default();
        for k in e.keys.iter().filter(|k| !e.revs.iter().any(|r| r.keys.contains(k))) {
            if let Some(print) = Print::parse(k) {
                out.push(PoolItem { pn: pn.clone(), rev: cur.clone(), current: true, name: e.name.clone(), print });
            }
        }
    }
    out
}

/// 模型里一行(指纹 key + 名字)的候选: 每个料号取最好的那一版, 分数 ≥ CANDIDATE, 最多 MAX_CANDIDATES 个, 高分在前。
/// 名字等于库里名字 +5(封顶 99, 不会因名字变成"完全一致")。标准件行(认出规格)调用方别调。
pub fn candidates(key: &str, name: &str, pool: &[PoolItem]) -> Vec<Candidate> {
    let Some(now) = Print::parse(key) else { return Vec::new() };
    let n = name.trim().to_lowercase();
    let mut best: BTreeMap<&str, Candidate> = BTreeMap::new();
    for it in pool {
        let mut sc = score(&now, &it.print);
        if sc.kind == Kind::Similar && !n.is_empty() && it.name.trim().to_lowercase() == n {
            sc.score = (sc.score + 5.0).min(99.0);
        }
        if sc.score < CANDIDATE {
            continue;
        }
        let better = |c: &Candidate| (sc.score, it.current) > (c.score.score, c.current);
        if best.get(it.pn.as_str()).is_none_or(better) {
            let diff = if sc.kind == Kind::Similar { diff_text(&now, &it.print) } else { String::new() };
            best.insert(&it.pn, Candidate { pn: it.pn.clone(), rev: it.rev.clone(), current: it.current, score: sc, diff });
        }
    }
    let mut v: Vec<Candidate> = best.into_values().collect();
    v.sort_by(|a, b| b.score.score.total_cmp(&a.score.score).then_with(|| a.pn.cmp(&b.pn)));
    v.truncate(MAX_CANDIDATES);
    v
}

/// 分档文字(界面 / MCP 用)。
pub fn tier(c: &Candidate) -> &'static str {
    match c.score.kind {
        Kind::Exact => pla_bridge::i18n::tr("一致", "exact"),
        Kind::Mirror => pla_bridge::i18n::tr("镜像件", "mirror"),
        Kind::Similar if c.score.score >= RECOMMEND => pla_bridge::i18n::tr("可能是新 / 旧版本", "likely another revision"),
        Kind::Similar => pla_bridge::i18n::tr("相似", "similar"),
    }
}

// ---------------------------------------------------------------- 版本号

/// 料号的一个版本(用户 2026-12-18: 只在外发时与 ECN 一起定版; 图纸跟着 Plasticity 主文件走, 只存路径)。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Rev {
    /// "A01", "A02", "B01" …
    pub rev: String,
    #[serde(default)]
    pub date: String,
    /// 变更说明(外发定版时默认 = ECN 条目描述 + 原因)。
    #[serde(default)]
    pub note: String,
    /// 这一版的几何指纹(可多个: 建模误差 / 不同文档)。
    #[serde(default)]
    pub keys: Vec<String>,
    /// 这一版图纸的路径(外发包 / 出图目录里的文件, 不复制进库)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub drawing: String,
    /// 来源: "<文档> R3 ECN-002"; 首次外发定 A01 时只有 "<文档> R1"。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ecn: String,
    /// 机器用: 定版的那次外发 `<文档 key>#<R 版本>`(同一批补发认它, 改这一版而不是再升一版)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub src: String,
}

const REV_LETTERS: &str = "ABCDEFGHJKLMNPRSTUVWXYZ";

/// 第一版。
pub const FIRST_REV: &str = "A01";

/// "B03" → ('B', 3)。
pub fn parse_rev(s: &str) -> Option<(char, u32)> {
    let mut cs = s.trim().chars();
    let c = cs.next()?.to_ascii_uppercase();
    let num: String = cs.collect();
    if !REV_LETTERS.contains(c) || num.len() != 2 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((c, num.parse().ok()?))
}

/// 下一版: 小改 A01 → A02(到 99 再改就进下一个字母); 大改 A03 → B01。认不出的旧版本号 → A01。
pub fn next_rev(cur: &str, major: bool) -> String {
    let Some((c, n)) = parse_rev(cur) else { return FIRST_REV.to_string() };
    if !major && n < 99 {
        return format!("{c}{:02}", n + 1);
    }
    let i = REV_LETTERS.find(c).unwrap_or(0);
    match REV_LETTERS[i + 1..].chars().next() {
        Some(nc) => format!("{nc}01"),
        None => format!("{c}{:02}", n.min(98) + 1),
    }
}

/// 一个指纹落在哪一版(容差内也算); 没有 → None。
pub fn rev_of<'a>(revs: &'a [Rev], key: &str) -> Option<&'a Rev> {
    if let Some(r) = revs.iter().rev().find(|r| r.keys.iter().any(|k| k == key)) {
        return Some(r);
    }
    let p = Print::parse(key)?;
    revs.iter().rev().find(|r| r.keys.iter().filter_map(|k| Print::parse(k)).any(|q| same_shape(&p, &q) && !(p.chiral != 0 && q.chiral != 0 && p.chiral != q.chiral)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerances_match_shim_and_mesh_noise() {
        let shim = include_str!("../../pla-bridge/js/pla-shim.js");
        assert!(shim.contains(&format!("relTol: {}", "2e-3")) && (REL_TOL - 2e-3).abs() < 1e-12, "REL_TOL 与垫片 NAMES.bom.relTol 同值");
        assert!(shim.contains("volTol: 1e-2") && (VOL_TOL - 1e-2).abs() < 1e-12, "VOL_TOL 与垫片 NAMES.bom.volTol 同值");
        // testjig: 同一薄片两份网格 76 / 104 个三角形 → 体积差 0.23%, 面积 0.03%: 同一种
        let a = Print::parse("1.7414|26.11|0.10327/0.52433/1.875|Cylinder4.Plane18|0").unwrap();
        let b = Print::parse("1.7455|26.118|0.10364/0.5243/1.8719|Cylinder4.Plane18|0").unwrap();
        assert!(same_shape(&a, &b));
        // 面积也差 1% → 不是
        let c = Print::parse("1.7455|26.37|0.10364/0.5243/1.8719|Cylinder4.Plane18|0").unwrap();
        assert!(!same_shape(&a, &c));
    }

    fn key(v: f64, a: f64, r: [f64; 3], faces: &str, ch: i8) -> String {
        format!("{v}|{a}|{}/{}/{}|{faces}|{ch}", r[0], r[1], r[2])
    }

    /// 100 × 60 × 10 的板: r = 边长 / √12。
    fn plate(l: f64, faces: &str) -> String {
        let s = 12f64.sqrt();
        key(l * 60.0 * 10.0, 2.0 * (l * 60.0 + l * 10.0 + 600.0), [10.0 / s, 60.0 / s, l / s], faces, 0)
    }

    #[test]
    fn parse_real_key() {
        let p = Print::parse("204.95|303.75|1.0441/1.0449/7.1498|Cone4.Cylinder4.Plane10.Torus2|0").unwrap();
        assert_eq!(p.volume, 204.95);
        assert_eq!(p.r, [1.0441, 1.0449, 7.1498]);
        assert_eq!(p.faces["Cylinder"], 4);
        assert_eq!(p.face_total(), 20);
        assert_eq!(p.chiral, 0);
        assert!(Print::parse("manual-3").is_none());
        assert!(Print::parse("1|2|3/4|Plane6|0").is_none());
    }

    #[test]
    fn exact_within_tolerance_and_mirror() {
        let a = Print::parse(&key(1000.0, 600.0, [2.0, 3.0, 9.0], "Plane6", 1)).unwrap();
        // 末位抖动(网格细分变了)仍算一致
        let b = Print::parse(&key(1000.9, 600.4, [2.001, 3.0, 9.003], "Plane6", 1)).unwrap();
        assert_eq!(score(&b, &a).kind, Kind::Exact);
        let m = Print::parse(&key(1000.0, 600.0, [2.0, 3.0, 9.0], "Plane6", -1)).unwrap();
        assert_eq!(score(&m, &a).kind, Kind::Mirror);
        // 一方分不清手性 → 不算镜像
        let n = Print::parse(&key(1000.0, 600.0, [2.0, 3.0, 9.0], "Plane6", 0)).unwrap();
        assert_eq!(score(&n, &a).kind, Kind::Exact);
    }

    #[test]
    fn longer_plate_is_recommended_minor() {
        let a = Print::parse(&plate(100.0, "Plane6")).unwrap();
        let b = Print::parse(&plate(104.0, "Plane6")).unwrap();
        let s = score(&b, &a);
        assert_eq!(s.kind, Kind::Similar);
        assert!(s.score >= RECOMMEND, "{s:?}");
        assert!(!s.suggest_major(), "只是变长: 不建议大改 {s:?}");
        let d = diff_text(&b, &a);
        assert!(d.contains("+4.0"), "{d}");
    }

    #[test]
    fn extra_hole_suggests_major() {
        let a = Print::parse(&plate(100.0, "Plane6")).unwrap();
        // 多一个 ⌀6 通孔: 体积略小、面积略大、多 1 个圆柱面
        let b = Print::parse(&key(60000.0 - 283.0, 2.0 * (6000.0 + 1000.0 + 600.0) + 188.0 - 56.5, a.r, "Cylinder1.Plane6", 0)).unwrap();
        let s = score(&b, &a);
        assert!(s.score >= CANDIDATE, "{s:?}");
        assert!(s.suggest_major());
        assert!(diff_text(&b, &a).contains("+1"));
    }

    #[test]
    fn real_model1_box_plus_hole_is_recommended() {
        // model1 实测(2026-12-18): Box.002 方块 → Box.006 同尺寸多一个孔
        let old = Print::parse("447040|35087|21.755/21.755/22.723|Plane6|0").unwrap();
        let new = Print::parse("446960|35190|21.757/21.757/22.72|Cylinder1.Plane7|0").unwrap();
        let s = score(&new, &old);
        assert!(s.score >= RECOMMEND, "{s:?}");
        assert!(s.suggest_major(), "多了孔 = 拓扑变了 → 建议大改");
        // 同文档里厚度差 15 mm 的另一块板(Box.001): 只是候选, 不推荐
        let other = Print::parse("355920|30353|17.321/21.755/22.723|Plane6|-1").unwrap();
        let s = score(&other, &old);
        assert!(s.score >= CANDIDATE && s.score < RECOMMEND, "{s:?}");
    }

    #[test]
    fn unrelated_parts_are_not_candidates() {
        let a = Print::parse(&plate(100.0, "Plane6")).unwrap();
        let shaft = Print::parse(&key(3141.6, 1413.7, [1.77, 1.77, 14.43], "Cylinder1.Plane2", 0)).unwrap();
        assert!(score(&shaft, &a).score < CANDIDATE);
        let big = Print::parse(&plate(200.0, "Plane6")).unwrap();
        assert!(score(&big, &a).score < RECOMMEND);
    }

    #[test]
    fn candidates_best_rev_per_pn() {
        let mk = |pn: &str, rev: &str, cur: bool, k: &str| PoolItem { pn: pn.into(), rev: rev.into(), current: cur, name: "底板".into(), print: Print::parse(k).unwrap() };
        let pool = vec![
            mk("P1", "A01", false, &plate(100.0, "Plane6")),
            mk("P1", "A02", true, &plate(103.0, "Plane6")),
            mk("P2", "", true, &plate(150.0, "Plane6")),
            mk("P3", "", true, &key(3141.6, 1413.7, [1.77, 1.77, 14.43], "Cylinder1.Plane2", 0)),
        ];
        let c = candidates(&plate(104.0, "Plane6"), "底板", &pool);
        assert_eq!(c[0].pn, "P1");
        assert_eq!(c[0].rev, "A02", "取最像的那一版");
        assert!(c.iter().all(|x| x.pn != "P3"));
        assert!(candidates("manual-1", "底板", &pool).is_empty());
        // 命中旧版本
        let c = candidates(&plate(100.0, "Plane6"), "", &pool);
        assert_eq!((c[0].rev.as_str(), c[0].current, c[0].score.kind), ("A01", false, Kind::Exact));
    }

    #[test]
    fn revision_labels() {
        assert_eq!(next_rev("A01", false), "A02");
        assert_eq!(next_rev("A03", true), "B01");
        assert_eq!(next_rev("H05", true), "J01", "跳过 I");
        assert_eq!(next_rev("N01", true), "P01", "跳过 O");
        assert_eq!(next_rev("P02", true), "R01", "跳过 Q");
        assert_eq!(next_rev("A99", false), "B01");
        assert_eq!(next_rev("", false), "A01");
        assert_eq!(next_rev("Z09", true), "Z10", "字母用完只加数字");
        assert!(parse_rev("I01").is_none() && parse_rev("A1").is_none());
    }

    #[test]
    fn rev_of_finds_by_key_or_tolerance() {
        let revs = vec![
            Rev { rev: "A01".into(), keys: vec![key(1000.0, 600.0, [2.0, 3.0, 9.0], "Plane6", 0)], ..Default::default() },
            Rev { rev: "A02".into(), keys: vec![key(1100.0, 640.0, [2.0, 3.0, 9.9], "Plane6", 0)], ..Default::default() },
        ];
        assert_eq!(rev_of(&revs, &key(1100.0, 640.0, [2.0, 3.0, 9.9], "Plane6", 0)).unwrap().rev, "A02");
        assert_eq!(rev_of(&revs, &key(1000.5, 600.0, [2.0, 3.0, 9.0], "Plane6", 0)).unwrap().rev, "A01");
        assert!(rev_of(&revs, &key(1200.0, 700.0, [2.0, 3.0, 10.9], "Plane6", 0)).is_none());
    }
}
