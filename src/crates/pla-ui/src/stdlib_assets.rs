//! S1 标准件库 → Plasticity 资产包(用户 2026-12-17)。tools/stdlib/fetch-cad.js 从嘉立创 FA 下的 STEP(manifest.json)
//! 在后台实例里逐个导入, 按 asset_lib 的约定定 pivot / 朝向后标成资产, 一个系列一个 pack:
//! - 螺钉: pivot = 头的支承面中心(杆端沿轴量公称长度 L), 资产 +Z = 杆 → 头; 沉头 = 头顶; 紧定 = 内六角端, +Z 朝外。
//! - 螺母: 底面(截面大的一端: 法兰 / 非尼龙端), +Z 朝上; 垫圈 / 卡簧: 一端端面; 销 / 弹簧 / 型材: 一端端面中心, +Z 沿长度。
//! - 定位珠: 大端(非球端)端面, +Z 朝外。型材配件: 包围盒底面中心, 不转。
//! - 三组合螺钉: 嘉立创模型的两个垫圈松套在杆中间 → 弹垫删掉、按 GB/T 93 压平尺寸(d1 / d2 / s)在头下重建一个环,
//!   平垫挪到弹垫下面, 三者合并成一个实体; pivot = 平垫底面(用户: 弹垫按锁紧压平后的厚度算)。
//! 几何不动(除三组合), 朝向写进 pivot 的 orientation(资产 +Z 在世界里的方向)。STEP 有供应商使用条款 → pack 写到 <PLAHelper>/stdlib/packs, 不进仓库。

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 一个系列怎么定 pivot。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Screw,
    Csk,
    Set,
    Combo,
    Nut,
    Flat,
    Long,
    Plunger,
    Accessory,
}

/// manifest 里的系列 id(jobs.json 的 item)→ 规则。
pub fn kind_of(item: &str, group: &str) -> Kind {
    match item {
        "csk_cross" | "csk_hex" => Kind::Csk,
        "set_flat" | "set_cone" => Kind::Set,
        "ball_plunger" => Kind::Plunger,
        _ => match group {
            "screw" => Kind::Screw,
            "combo" => Kind::Combo,
            "nut" => Kind::Nut,
            "washer" | "circlip" => Kind::Flat,
            "pin" | "spring" | "profile" => Kind::Long,
            _ => Kind::Accessory,
        },
    }
}

type V3 = [f64; 3];
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3, s: f64) -> V3 {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        a
    }
}
fn r4(x: f64) -> f64 {
    (x * 1e4).round() / 1e4
}
fn v3(v: &Value) -> Option<V3> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}
fn bbox(v: &Value) -> Option<(V3, V3)> {
    Some((v3(&v[0])?, v3(&v[1])?))
}

/// 资产 +Z → 世界方向 u 的四元数 [x, y, z, w](setFromUnitVectors(Z, u))。
pub fn quat_z_to(u: V3) -> [f64; 4] {
    let u = norm(u);
    let c = u[2];
    if c > 1.0 - 1e-9 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    if c < -1.0 + 1e-9 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let ax = norm(cross([0.0, 0.0, 1.0], u));
    let h = c.clamp(-1.0, 1.0).acos() / 2.0;
    [r4(ax[0] * h.sin()), r4(ax[1] * h.sin()), r4(ax[2] * h.sin()), r4(h.cos())]
}

/// 一个实体的几何摘要: 包围盒 + 它的面。
struct Body<'a> {
    id: Value,
    lo: V3,
    hi: V3,
    faces: Vec<&'a Value>,
}
impl Body<'_> {
    fn center(&self) -> V3 {
        [(self.lo[0] + self.hi[0]) / 2.0, (self.lo[1] + self.hi[1]) / 2.0, (self.lo[2] + self.hi[2]) / 2.0]
    }
    fn ext(&self) -> V3 {
        sub(self.hi, self.lo)
    }
    /// 8 个角沿 u(过中心)的投影范围。
    fn span(&self, u: V3) -> (f64, f64) {
        let c = self.center();
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        for i in 0..8 {
            let p = [if i & 1 == 0 { self.lo[0] } else { self.hi[0] }, if i & 2 == 0 { self.lo[1] } else { self.hi[1] }, if i & 4 == 0 { self.lo[2] } else { self.hi[2] }];
            let t = dot(sub(p, c), u);
            lo = lo.min(t);
            hi = hi.max(t);
        }
        (lo, hi)
    }
    /// 贴着 t = end(沿 u, 过中心)的面离轴最远多远(截面大小; 端部是头 / 法兰 / 球就看得出)。
    fn end_radius(&self, u: V3, end: f64) -> f64 {
        let c = self.center();
        let tol = 0.05_f64.max(self.ext().iter().cloned().fold(0.0, f64::max) * 0.002);
        let mut r: f64 = 0.0;
        for f in &self.faces {
            let Some((lo, hi)) = bbox(&f["bbox"]) else { continue };
            let (mut a, mut b) = (f64::MAX, f64::MIN);
            let mut rr: f64 = 0.0;
            for i in 0..8 {
                let p = [if i & 1 == 0 { lo[0] } else { hi[0] }, if i & 2 == 0 { lo[1] } else { hi[1] }, if i & 4 == 0 { lo[2] } else { hi[2] }];
                let d = sub(p, c);
                let t = dot(d, u);
                a = a.min(t);
                b = b.max(t);
                let perp = sub(d, [u[0] * t, u[1] * t, u[2] * t]);
                rr = rr.max(dot(perp, perp).sqrt());
            }
            if (a - end).abs() <= tol || (b - end).abs() <= tol {
                r = r.max(rr);
            }
        }
        r
    }
}

fn bodies<'a>(faces: &'a Value, solids: &[Value]) -> Vec<Body<'a>> {
    let list = faces["faces"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let sol = faces["solids"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    solids
        .iter()
        .filter_map(|id| {
            let s = sol.iter().find(|s| s["id"] == *id)?;
            let (lo, hi) = bbox(&s["bbox"])?;
            Some(Body { id: id.clone(), lo, hi, faces: list.iter().filter(|f| f["solid"] == *id).collect() })
        })
        .collect()
}

/// 轴向: 有接近 d/2 的圆柱面 → 取它的轴(杆 / 销); 否则按包围盒: short = 最薄方向, long = 最长方向。
fn axis_of(b: &Body, d: f64, prefer: &str) -> V3 {
    if d > 0.0 {
        let best = b
            .faces
            .iter()
            .filter(|f| f["surface"] == "Cylinder")
            .filter_map(|f| {
                let r = f["radius"].as_f64()?;
                let ax = v3(&f["axis"])?;
                let (lo, hi) = bbox(&f["bbox"])?;
                let len = dot(sub(hi, lo), [ax[0].abs(), ax[1].abs(), ax[2].abs()]);
                ((r - d / 2.0).abs() <= 0.2 * d / 2.0 + 0.05).then_some((len, ax))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, ax)) = best {
            return norm(ax);
        }
    }
    let e = b.ext();
    let i = match prefer {
        "short" => (0..3).min_by(|&x, &y| e[x].total_cmp(&e[y])).unwrap_or(2),
        _ => (0..3).max_by(|&x, &y| e[x].total_cmp(&e[y])).unwrap_or(2),
    };
    let mut u = [0.0; 3];
    u[i] = 1.0;
    u
}

/// 螺钉类: (轴向 u 指向头, 杆端 t, 头端 t)。头端 = 截面大的那端。
fn screw_frame(b: &Body, d: f64) -> (V3, f64, f64) {
    let u = axis_of(b, d, "long");
    let (lo, hi) = b.span(u);
    if b.end_radius(u, hi) >= b.end_radius(u, lo) {
        (u, lo, hi)
    } else {
        ([-u[0], -u[1], -u[2]], -hi, -lo)
    }
}

/// 一件的规划(给 pla_bridge::cdp::ImportPlan)。item: { kind, d, l, name }; imported: file.import 的结果; faces: geo.query faces。
pub fn plan(item: &Value, imported: &Value, faces: &Value) -> Result<Value, String> {
    let kind = kind_of(item["item"].as_str().unwrap_or(""), item["group"].as_str().unwrap_or(""));
    let d = item["d"].as_f64().unwrap_or(0.0);
    let l = item["l"].as_f64().unwrap_or(0.0);
    let ids: Vec<Value> = imported["items"].as_array().into_iter().flatten().filter(|x| x["id"].is_number()).map(|x| x["id"].clone()).collect();
    let bs = bodies(faces, &ids);
    if bs.is_empty() {
        return Err("no geometry for the imported solids".into());
    }
    if kind == Kind::Combo && bs.len() == 1 {
        return plan_combo_fused(&bs[0], d, l);
    }
    if kind == Kind::Combo {
        return plan_combo(&bs, d, l);
    }
    // 其它: 多个实体时取面最多的那个当主体(配件偶尔带辅助体就只标主体 —— 下面报出来)
    if bs.len() > 1 && kind != Kind::Accessory {
        return Err(format!("{} solids imported, expected one", bs.len()));
    }
    let b = bs.iter().max_by_key(|b| b.faces.len()).unwrap();
    let c = b.center();
    let at = |u: V3, t: f64| -> Vec<f64> { add(c, u, t).iter().map(|x| r4(*x)).collect() };
    let one = |u: V3, t: f64| json!({ "solid": b.id, "pivot": at(u, t), "orientation": quat_z_to(u) });
    Ok(match kind {
        Kind::Screw => {
            let (u, tip, head) = screw_frame(b, d);
            let bearing = if l > 0.0 && l < head - tip { tip + l } else { head };
            one(u, bearing)
        }
        Kind::Csk => {
            let (u, _, head) = screw_frame(b, d);
            one(u, head)
        }
        Kind::Set => {
            // 内六角端 = 平行于轴的平面(六角孔侧壁)聚在的那一端; 没找到就取截面大的一端
            let u = axis_of(b, d, "long");
            let (lo, hi) = b.span(u);
            let walls: Vec<f64> = b
                .faces
                .iter()
                .filter(|f| f["surface"] == "Plane" && v3(&f["normal"]).is_some_and(|n| dot(n, u).abs() < 0.1))
                .filter_map(|f| {
                    let (a, z) = bbox(&f["bbox"])?;
                    Some(dot(sub([(a[0] + z[0]) / 2.0, (a[1] + z[1]) / 2.0, (a[2] + z[2]) / 2.0], c), u))
                })
                .collect();
            let hi_end = if walls.is_empty() { b.end_radius(u, hi) >= b.end_radius(u, lo) } else { walls.iter().sum::<f64>() / walls.len() as f64 >= (lo + hi) / 2.0 };
            if hi_end {
                one(u, hi)
            } else {
                one([-u[0], -u[1], -u[2]], -lo)
            }
        }
        Kind::Nut => {
            let u = axis_of(b, 0.0, "short");
            let (lo, hi) = b.span(u);
            // 底面 = 截面大的一端(法兰 / 非尼龙端); 一样大取 lo
            if b.end_radius(u, hi) > b.end_radius(u, lo) + 0.05 {
                one([-u[0], -u[1], -u[2]], -hi)
            } else {
                one(u, lo)
            }
        }
        Kind::Flat => {
            let u = axis_of(b, 0.0, "short");
            let (lo, _) = b.span(u);
            one(u, lo)
        }
        Kind::Long => {
            let u = axis_of(b, d, "long");
            let (lo, _) = b.span(u);
            one(u, lo)
        }
        Kind::Plunger => {
            let u = axis_of(b, d, "long");
            let (lo, hi) = b.span(u);
            // 大端 = 非球端(螺纹顶面), +Z 朝外
            if b.end_radius(u, hi) >= b.end_radius(u, lo) {
                one(u, hi)
            } else {
                one([-u[0], -u[1], -u[2]], -lo)
            }
        }
        Kind::Accessory | Kind::Combo => json!({ "solid": b.id, "pivot": [r4(c[0]), r4(c[1]), r4(b.lo[2])], "orientation": [0, 0, 0, 1] }),
    })
}

/// 三组合, 嘉立创已合成一个实体(EABA-W 内六角三组合): 垫圈已在头下, 不改几何; pivot = 平垫(最大的圆柱面)朝杆端那面。
fn plan_combo_fused(b: &Body, d: f64, l: f64) -> Result<Value, String> {
    let (u, tip, head) = screw_frame(b, d);
    let bearing = if l > 0.0 && l < head - tip { tip + l } else { head };
    let c = b.center();
    let washer = b
        .faces
        .iter()
        .filter(|f| f["surface"] == "Cylinder")
        .filter_map(|f| {
            let (lo, hi) = bbox(&f["bbox"])?;
            let (mut a, mut z) = (f64::MAX, f64::MIN);
            for p in [lo, hi] {
                let t = dot(sub(p, c), u);
                a = a.min(t);
                z = z.max(t);
            }
            Some((f["radius"].as_f64()?, a, z))
        })
        .max_by(|x, y| x.0.total_cmp(&y.0))
        .ok_or("combination screw: no cylindrical faces")?;
    let (r, a, z) = washer;
    // 平垫上表面离头的支承面(杆端 + L)不超过一个 d(中间是弹垫)
    if r <= d * 0.8 || (bearing - z).abs() > d {
        return Err(format!("combination screw: largest cylinder r {r} at {a}..{z} (bearing face {bearing}) is not a washer under the head"));
    }
    let p: Vec<f64> = add(c, u, a).iter().map(|x| r4(*x)).collect();
    Ok(json!({ "solid": b.id, "pivot": p, "orientation": quat_z_to(u) }))
}

/// 三组合: 螺钉 + 弹垫 + 平垫(嘉立创: 垫圈松套在杆中间)→ 弹垫按 GB/T 93 压平尺寸在头下重建, 平垫挪到它下面, 合成一个实体。
fn plan_combo(bs: &[Body], d: f64, l: f64) -> Result<Value, String> {
    if bs.len() != 3 {
        return Err(format!("combination screw: {} solids imported, expected 3 (screw + spring washer + flat washer)", bs.len()));
    }
    let screw = bs.iter().max_by_key(|b| b.faces.len()).unwrap();
    let mut washers: Vec<&Body> = bs.iter().filter(|b| b.id != screw.id).collect();
    let (u, tip, head) = screw_frame(screw, d);
    let c = screw.center();
    // 平垫 = 外径大的那个
    let outer = |b: &Body| {
        let e = b.ext();
        let ax = [u[0].abs(), u[1].abs(), u[2].abs()];
        (dot(e, e) - dot(e, ax).powi(2)).max(0.0).sqrt()
    };
    washers.sort_by(|a, b| outer(a).total_cmp(&outer(b)));
    let (spring, flat) = (washers[0], washers[1]);
    let row = crate::fasteners::washer_std("gb93").and_then(|w| w.row(d)).ok_or_else(|| format!("GB/T 93 has no M{d}"))?;
    let (_, d1, d2, s) = row;
    let bearing_t = if l > 0.0 && l < head - tip { tip + l } else { head };
    let bearing = add(c, u, bearing_t);
    let down = [-u[0], -u[1], -u[2]];
    // 平垫: 现在的上表面(朝头那面)→ 挪到 bearing - s
    let (_, flat_top) = flat.span(u);
    let flat_top_abs = dot(sub(flat.center(), c), u) + flat_top;
    let delta = bearing_t - s - flat_top_abs;
    let (f_lo, f_hi) = flat.span(u);
    let h = f_hi - f_lo;
    let r = |v: V3| -> Vec<f64> { v.iter().map(|x| r4(*x)).collect() };
    let ops = json!([
        { "op": "delete", "solids": [spring.id] },
        { "op": "move", "id": "fw", "solids": [flat.id], "move": r([u[0] * delta, u[1] * delta, u[2] * delta]) },
        // 环 = 外圆柱 − 内圆柱(不用旋转草图: 同一文档里前一件留下的辅助曲线会把轮廓切开 —— 实测 2026-12-17)
        { "op": "cylinder", "id": "ring0", "center": r(bearing), "axis": r(down), "radius": r4(d2 / 2.0), "height": r4(s) },
        { "op": "cylinder", "id": "ring", "center": r(add(bearing, u, 0.1)), "axis": r(down), "radius": r4(d1 / 2.0), "height": r4(s + 0.2), "bool": "subtract", "targets": ["$ring0"] },
        { "op": "boolean", "id": "part", "targets": [screw.id], "tools": ["$ring", "$fw"], "operation": "union" }
    ]);
    let pivot = add(bearing, down, s + h);
    Ok(json!({ "ops": ops, "pivot": r(pivot), "orientation": quat_z_to(u), "springWasher": { "d1": d1, "d2": d2, "s": s }, "flatWasherT": r4(h) }))
}

/// 标准件库根目录(<PLAHelper>/stdlib; 同 fetch-cad.js: STDLIB_DIR 或 仓库上一级)。
pub fn root() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("STDLIB_DIR") {
        return Some(PathBuf::from(d));
    }
    // 程序在 <repo>/src/target/release → 往上找有 stdlib/manifest.json 的目录
    let mut d = std::env::current_exe().ok()?.parent()?.to_path_buf();
    for _ in 0..7 {
        let c = d.join("stdlib");
        if c.join("manifest.json").is_file() {
            return Some(c);
        }
        d = d.parent()?.to_path_buf();
    }
    None
}

/// pack 写到哪(不进仓库: 供应商模型有使用条款)。
pub fn pack_dir(root: &Path) -> PathBuf {
    root.join("packs")
}

fn pack_name(name: &str) -> String {
    let base: String = name.chars().map(|c| if "/\\:*?\"<>|".contains(c) { '-' } else { c }).collect();
    format!("PLAhelper JLC {}.plasticitypack", base.trim())
}

/// 资产显示名: 规格在前("M4 六角螺母 GB/T 6170")。Plasticity 的 Assets 面板只显示名字开头一小段、也没有悬浮全名,
/// 规格放后面就分不出大小(用户 2026-12-25)。型材: 截面 / 类型 / 壁厚在前, "欧标40" 挪到最后(系列看 pack 名)。
pub fn display_name(group: &str, name: &str, label: &str) -> String {
    if group == "profile" {
        return match name.split_once(' ') {
            Some((std, rest)) => format!("{rest} {std}"),
            None => name.to_string(),
        };
    }
    match name.strip_suffix(label) {
        Some(series) if !label.is_empty() && !series.trim().is_empty() => format!("{label} {}", series.trim()),
        _ => name.to_string(),
    }
}

fn num_after(s: &str, key: char) -> Option<f64> {
    let i = s.rfind(key)?;
    let t: String = s[i + 1..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    t.parse().ok()
}

/// manifest → 每个系列一个 pack 的件清单: [(系列 id, pack 文件名, items)]。only = 只要这些系列(空 = 全部)。
pub fn packs_from_manifest(root: &Path, only: &[String]) -> Result<Vec<(String, String, Vec<Value>)>, String> {
    let m: Value = serde_json::from_str(&std::fs::read_to_string(root.join("manifest.json")).map_err(|e| format!("manifest: {e}"))?).map_err(|e| format!("manifest: {e}"))?;
    let mut by: Vec<(String, String, Vec<Value>)> = Vec::new();
    let mut parts: Vec<&Value> = m["parts"].as_object().map(|o| o.values().collect()).unwrap_or_default();
    parts.retain(|p| p["status"] == "ok" && p["file"].is_string());
    parts.sort_by(|a, b| {
        let k = |p: &Value| (p["item"].as_str().unwrap_or("").to_string(), p["size"].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0));
        let (x, y) = (k(a), k(b));
        x.0.cmp(&y.0).then(x.1.total_cmp(&y.1))
    });
    for p in parts {
        let item = p["item"].as_str().unwrap_or("").to_string();
        if !only.is_empty() && !only.contains(&item) {
            continue;
        }
        let label = p["label"].as_str().unwrap_or("");
        let d = p["size"].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let l = num_after(label, 'x').or_else(|| num_after(label, 'L')).unwrap_or(0.0);
        let name = p["name"].as_str().unwrap_or(label).to_string();
        let series = name.trim_end_matches(label).trim().to_string();
        let file = root.join(p["file"].as_str().unwrap());
        // 导入要等多少个实体 = 文件里的实体数(三组合有的分三件, 有的已合成一件)
        let expect = std::fs::read_to_string(&file).map(|t| t.matches("MANIFOLD_SOLID_BREP").count().max(1)).unwrap_or(1);
        let it = json!({ "import": file.display().to_string(), "name": display_name(p["group"].as_str().unwrap_or(""), &name, label), "item": item, "group": p["group"], "d": d, "l": l, "sku": p["sku"], "expect": expect });
        match by.iter_mut().find(|x| x.0 == item) {
            Some(x) => x.2.push(it),
            None => by.push((item.clone(), pack_name(if series.is_empty() { &item } else { &series }), vec![it])),
        }
    }
    Ok(by)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(solid: i64, surface: &str, lo: V3, hi: V3, extra: Value) -> Value {
        let mut f = json!({ "solid": solid, "surface": surface, "bbox": [lo, hi] });
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                f[k] = v.clone();
            }
        }
        f
    }

    /// 嘉立创 EDLA-S1-M4-L10 导入后的样子(实测): 杆 x -10..0(r 2), 头 x -14..-10(r 3.5)。
    fn m4_screw(id: i64) -> (Value, Vec<Value>) {
        let faces = json!({
            "solids": [{ "id": id, "bbox": [[-14, -3.5, -3.5], [0, 3.5, 3.5]] }],
            "faces": [
                face(id, "Cylinder", [-10.0, -2.0, -2.0], [-0.4, 2.0, 2.0], json!({ "radius": 2, "axis": [-1, 0, 0] })),
                face(id, "Cylinder", [-13.79, -3.5, -3.5], [-10.0, 3.5, 3.5], json!({ "radius": 3.5, "axis": [-1, 0, 0] })),
                face(id, "Plane", [-14.0, -3.3, -3.3], [-14.0, 3.3, 3.3], json!({ "normal": [-1, 0, 0] })),
                face(id, "Plane", [0.0, -1.6, -1.6], [0.0, 1.6, 1.6], json!({ "normal": [1, 0, 0] })),
            ]
        });
        (faces, vec![json!(id)])
    }

    #[test]
    fn quaternion_maps_z() {
        assert_eq!(quat_z_to([0.0, 0.0, 1.0]), [0.0, 0.0, 0.0, 1.0]);
        let q = quat_z_to([-1.0, 0.0, 0.0]);
        // 绕 -Y 转 90°: (0, -sin45, 0, cos45)
        assert!((q[1] + 0.7071).abs() < 1e-3 && (q[3] - 0.7071).abs() < 1e-3, "{q:?}");
    }

    #[test]
    fn screw_pivot_is_the_bearing_face() {
        let (faces, ids) = m4_screw(2);
        let item = json!({ "item": "shcs", "group": "screw", "d": 4, "l": 10 });
        let p = plan(&item, &json!({ "items": [{ "id": ids[0] }] }), &faces).unwrap();
        assert_eq!(p["pivot"], json!([-10.0, 0.0, 0.0]), "杆端 x=0 往头量 10");
        let q: Vec<f64> = p["orientation"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        assert!((q[1] + 0.7071).abs() < 1e-3, "+Z → -X(朝头): {q:?}");
        // 沉头: 头顶
        let item = json!({ "item": "csk_hex", "group": "screw", "d": 4, "l": 10 });
        assert_eq!(plan(&item, &json!({ "items": [{ "id": 2 }] }), &faces).unwrap()["pivot"], json!([-14.0, 0.0, 0.0]));
    }

    #[test]
    fn nut_and_washer_use_the_thin_axis() {
        let faces = json!({
            "solids": [{ "id": 7, "bbox": [[-3, -3.2, 0], [3, 3.2, 2.4]] }],
            "faces": [ face(7, "Plane", [-3.0, -3.2, 0.0], [3.0, 3.2, 0.0], json!({ "normal": [0, 0, -1] })), face(7, "Plane", [-3.0, -3.2, 2.4], [3.0, 3.2, 2.4], json!({ "normal": [0, 0, 1] })) ]
        });
        let p = plan(&json!({ "item": "hex_nut", "group": "nut", "d": 3 }), &json!({ "items": [{ "id": 7 }] }), &faces).unwrap();
        assert_eq!(p["pivot"], json!([0.0, 0.0, 0.0]));
        assert_eq!(p["orientation"], json!([0.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn combo_rebuilds_the_flattened_spring_washer() {
        // 实测 EABB-S1W-M4-L10: 螺钉 x 0.05..13.1(杆端 x≈0), 弹垫 x 3.3..4.5(OD 6.2), 平垫 x 4.7..5.5(OD 9)
        let faces = json!({
            "solids": [
                { "id": 3, "bbox": [[4.7, -4.5, -4.5], [5.5, 4.5, 4.5]] },
                { "id": 4, "bbox": [[3.3, -3.1, -3.1], [4.5, 3.1, 3.1]] },
                { "id": 5, "bbox": [[0.0, -4, -4], [13.1, 4, 4]] }
            ],
            "faces": [
                face(5, "Cylinder", [0.4, -2.0, -2.0], [10.0, 2.0, 2.0], json!({ "radius": 2, "axis": [1, 0, 0] })),
                face(5, "Plane", [0.0, -1.6, -1.6], [0.0, 1.6, 1.6], json!({ "normal": [-1, 0, 0] })),
                face(5, "Sphere", [11.0, -4.0, -4.0], [13.1, 4.0, 4.0], json!({})),
                face(5, "Plane", [10.0, -4.0, -4.0], [10.0, 4.0, 4.0], json!({ "normal": [-1, 0, 0] })),
                face(5, "Cylinder", [10.0, -4.0, -4.0], [11.0, 4.0, 4.0], json!({ "radius": 4, "axis": [1, 0, 0] })),
                face(4, "Plane", [3.3, -3.1, -3.1], [3.3, 3.1, 3.1], json!({})),
                face(3, "Plane", [4.7, -4.5, -4.5], [4.7, 4.5, 4.5], json!({}))
            ]
        });
        let item = json!({ "item": "combo_pan", "group": "combo", "d": 4, "l": 10 });
        let p = plan(&item, &json!({ "items": [{ "id": 3 }, { "id": 4 }, { "id": 5 }] }), &faces).unwrap();
        let ops = p["ops"].as_array().unwrap();
        assert_eq!(ops[0]["op"], "delete");
        assert_eq!(ops[0]["solids"], json!([4]), "弹垫(外径小)删掉重建");
        // GB/T 93 M4: s 1.1 → 平垫上表面挪到 x = 10 - 1.1 = 8.9(原 5.5 → +3.4)
        assert_eq!(ops[1]["move"], json!([3.4, 0.0, 0.0]));
        assert_eq!(ops[2]["center"], json!([10.0, 0.0, 0.0]));
        assert_eq!(ops[2]["radius"], json!(3.15), "GB/T 93 M4 d2 6.3");
        assert_eq!(ops[3]["radius"], json!(2.05));
        assert_eq!(ops[4]["targets"], json!([5]));
        assert_eq!(ops[4]["tools"], json!(["$ring", "$fw"]));
        // pivot = 平垫底面 = 10 - 1.1 - 0.8
        assert_eq!(p["pivot"], json!([8.1, 0.0, 0.0]));
    }

    #[test]
    fn fused_combo_pivots_under_the_flat_washer() {
        // EABA-W M4: 一个实体, 杆 x 0..10(r 2), 平垫 r 4.5 在 x 8.1..8.9, 头 r 3.5 在 x 10..14
        let faces = json!({
            "solids": [{ "id": 9, "bbox": [[0, -4.5, -4.5], [14, 4.5, 4.5]] }],
            "faces": [
                face(9, "Cylinder", [0.4, -2.0, -2.0], [8.1, 2.0, 2.0], json!({ "radius": 2, "axis": [1, 0, 0] })),
                face(9, "Cylinder", [8.1, -4.5, -4.5], [8.9, 4.5, 4.5], json!({ "radius": 4.5, "axis": [1, 0, 0] })),
                face(9, "Cylinder", [10.0, -3.5, -3.5], [14.0, 3.5, 3.5], json!({ "radius": 3.5, "axis": [1, 0, 0] })),
                face(9, "Plane", [14.0, -3.5, -3.5], [14.0, 3.5, 3.5], json!({}))
            ]
        });
        let p = plan(&json!({ "item": "combo_shcs", "group": "combo", "d": 4, "l": 10 }), &json!({ "items": [{ "id": 9 }] }), &faces).unwrap();
        assert!(p["ops"].is_null());
        assert_eq!(p["pivot"], json!([8.1, 0.0, 0.0]));
    }

    #[test]
    fn manifest_groups_by_series() {
        let dir = std::env::temp_dir().join(format!("pla-stdlib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"parts":{
              "shcs|4":{"item":"shcs","group":"screw","size":"4","label":"M4x10","name":"内六角圆柱头螺钉 GB/T 70.1 M4x10","sku":"EDLA-S1-M4-L10","file":"screw\\shcs\\a.step","status":"ok"},
              "shcs|3":{"item":"shcs","group":"screw","size":"3","label":"M3x10","name":"内六角圆柱头螺钉 GB/T 70.1 M3x10","sku":"EDLA-S1-M3-L10","file":"screw\\shcs\\b.step","status":"ok"},
              "eu4040|":{"item":"eu4040","group":"profile","size":"","label":"L100","name":"欧标40 4040 标准 壁厚2.4 L100","sku":"X","file":"profile\\c.step","status":"ok"},
              "x|1":{"item":"x","group":"nut","size":"1","label":"M1","name":"x","status":"missing"}}}"#,
        )
        .unwrap();
        let p = packs_from_manifest(&dir, &[]).unwrap();
        assert_eq!(p.len(), 2);
        let shcs = p.iter().find(|x| x.0 == "shcs").unwrap();
        assert_eq!(shcs.1, "PLAhelper JLC 内六角圆柱头螺钉 GB-T 70.1.plasticitypack");
        assert_eq!(shcs.2[0]["name"], "M3x10 内六角圆柱头螺钉 GB/T 70.1", "规格在前");
        assert_eq!(p.iter().find(|x| x.0 == "eu4040").unwrap().2[0]["name"], "4040 标准 壁厚2.4 L100 欧标40");
        assert_eq!(shcs.2[0]["d"], json!(3.0), "按规格排序");
        assert_eq!(shcs.2[1]["l"], json!(10.0));
        assert_eq!(p.iter().find(|x| x.0 == "eu4040").unwrap().2[0]["l"], json!(100.0));
        assert_eq!(packs_from_manifest(&dir, &["eu4040".into()]).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
