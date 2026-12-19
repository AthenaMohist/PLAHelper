//! B3: 按模板生成的 BOM 表(用户 2026-11-15: 参照实际项目 OYM testbed BOM, 其中一些列是计算生成的)。
//!
//! - **模板** = `<exe 目录>/bom-templates/<名字>.json`, 列定义: 模型数据 / 可编辑字段(带默认值)/ 公式(引用其它列的 `{列id}`,
//!   用笔记表格的公式引擎求值, 支持 ROUNDUP / CEILING / IF …)/ 是否在合计行求和。空目录写入内置模板(= OYM 的列)。
//! - **编辑** = 每个文档一份 `<文档目录>/.pla/bom/<doc_key>/edits.json`: 按零件身份(`bom.scan` 的 key, 几何指纹)存字段覆盖,
//!   跨配置共享(同一个零件在不同配置里的料号 / 单价是同一份); 排除标记; 手动行(模型里没有的采购件 / 工具); 字段默认值覆盖(如本项目套数)。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::formula;

/// 模板里的一列。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Col {
    pub id: String,
    pub header: String,
    /// 模型数据: name / qty / material / volume / group / remark / spec(认出的标准件规格); "field" = 可编辑字段; 省略且有 formula = 公式列。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 公式, 如 `ROUNDUP({total_qty}*{redundancy}/{pcs_unit},0)`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    /// 可编辑字段的默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// 合计行里对这一列求和。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sum: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Template {
    #[serde(default)]
    pub columns: Vec<Col>,
}

pub const BUILTIN_NAME: &str = "OYM";

fn col(id: &str, header: &str, source: Option<&str>, formula: Option<&str>, default: Option<&str>, sum: bool) -> Col {
    Col { id: id.into(), header: header.into(), source: source.map(String::from), formula: formula.map(String::from), default: default.map(String::from), sum }
}

/// 内置模板: OYM testbed BOM 的列与公式(总数量 = 一套用量 × 套数; unit quantity = ⌈总数量 × 冗余系数 ÷ pcs/unit⌉; total cost = unit quantity × unit price)。
pub fn builtin() -> Template {
    Template {
        columns: vec![
            col("name", "名称", Some("name"), None, None, false),
            col("pn", "料号", Some("field"), None, None, false),
            col("flag", "Column 16", Some("field"), None, None, false),
            col("model", "型号", Some("field"), None, None, false),
            col("usage", "用途", Some("field"), None, None, false),
            col("material", "材料", Some("material"), None, None, false),
            col("origin", "来源", Some("field"), None, Some("代工"), false),
            col("per_set", "一套用量", Some("qty"), None, None, false),
            col("sets", "套数", Some("field"), None, Some("1"), false),
            col("total_qty", "总数量", None, Some("{per_set}*{sets}"), None, false),
            col("redundancy", "冗余系数", Some("field"), None, Some("1.2"), false),
            col("pcs_unit", "pcs/unit", Some("field"), None, Some("1"), false),
            col("unit", "unit", Some("field"), None, Some("pc"), false),
            col("unit_qty", "unit quantity", None, Some("ROUNDUP({total_qty}*{redundancy}/{pcs_unit},0)"), None, false),
            col("unit_price", "unit price", Some("field"), None, Some("0"), false),
            col("total_cost", "total cost", None, Some("{unit_qty}*{unit_price}"), None, true),
        ],
    }
}

// ---------------- 模板文件(同孔规格方案: 文件名 = 模板名) ----------------

pub fn dir() -> PathBuf {
    crate::prefs::data_dir().join("bom-templates")
}

pub fn path_in(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

pub fn list_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension().and_then(|x| x.to_str()) == Some("json")).then(|| p.file_stem().and_then(|s| s.to_str()).map(String::from)).flatten()
                })
                .collect()
        })
        .unwrap_or_default();
    if names.is_empty() && write_in(dir, BUILTIN_NAME, &builtin()).is_ok() {
        names.push(BUILTIN_NAME.into());
    }
    names.sort();
    names
}

pub fn load_in(dir: &Path, name: &str) -> Result<Template, String> {
    let txt = std::fs::read_to_string(path_in(dir, name)).map_err(|e| e.to_string())?;
    let t: Template = serde_json::from_str(txt.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if t.columns.is_empty() {
        return Err("no columns".into());
    }
    Ok(t)
}

pub fn write_in(dir: &Path, name: &str, t: &Template) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(path_in(dir, name), serde_json::to_vec_pretty(t).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

pub fn mtime_in(dir: &Path, name: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path_in(dir, name)).and_then(|m| m.modified()).ok()
}

/// 模型数据列可用的来源(source 省略 + 有公式 = 公式列)。
pub const SOURCES: &[&str] = &["name", "qty", "material", "volume", "group", "remark", "spec", "field"];

/// 公式里引用的列 id(`{id}`)。
pub fn formula_refs(f: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = f;
    while let Some(a) = rest.find('{') {
        let after = &rest[a + 1..];
        match after.find('}') {
            Some(b) => {
                out.push(after[..b].trim().to_string());
                rest = &after[b + 1..];
            }
            None => break,
        }
    }
    out
}

/// 模板体检: 至少一列、id 非空不重复、来源合法、公式引用的列存在、公式之间不循环。
pub fn check(t: &Template) -> Result<(), String> {
    if t.columns.is_empty() {
        return Err("a template needs at least one column".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for c in &t.columns {
        if c.id.trim().is_empty() || c.id.contains(['{', '}']) {
            return Err(format!("bad column id {:?}", c.id));
        }
        if !seen.insert(c.id.as_str()) {
            return Err(format!("duplicate column id {}", c.id));
        }
        match (&c.source, &c.formula) {
            (Some(s), _) if !SOURCES.contains(&s.as_str()) => return Err(format!("column {}: unknown source {s} (have: {})", c.id, SOURCES.join(", "))),
            (Some(_), Some(_)) => return Err(format!("column {}: either source or formula, not both", c.id)),
            _ => {}
        }
    }
    for c in &t.columns {
        for r in c.formula.as_deref().map(formula_refs).unwrap_or_default() {
            if !seen.contains(r.as_str()) {
                return Err(format!("column {}: formula refers to unknown column {{{r}}}", c.id));
            }
        }
    }
    // 循环: 公式列之间的依赖做 DFS
    let deps = |id: &str| t.columns.iter().find(|c| c.id == id).and_then(|c| c.formula.as_deref()).map(formula_refs).unwrap_or_default();
    fn visit(id: &str, deps: &dyn Fn(&str) -> Vec<String>, path: &mut Vec<String>) -> Result<(), String> {
        if let Some(i) = path.iter().position(|p| p == id) {
            return Err(format!("formula loop: {} → {id}", path[i..].join(" → ")));
        }
        path.push(id.to_string());
        for d in deps(id) {
            visit(&d, deps, path)?;
        }
        path.pop();
        Ok(())
    }
    for c in t.columns.iter().filter(|c| c.formula.is_some()) {
        visit(&c.id, &deps, &mut Vec::new())?;
    }
    Ok(())
}

/// 删除模板文件(最后一个不删)。
pub fn remove_in(dir: &Path, name: &str) -> Result<(), String> {
    if list_in(dir).len() <= 1 {
        return Err("cannot remove the only BOM template".into());
    }
    std::fs::remove_file(path_in(dir, name)).map_err(|e| e.to_string())
}

/// 模板名能不能当文件名。
pub fn valid_name(n: &str) -> bool {
    !n.trim().is_empty() && !n.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
}

// ---------------- 每个文档的编辑 ----------------

/// 一条手动行(模型里没有的件)。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ManualRow {
    pub id: String,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Edits {
    /// 零件 key → 列 id → 覆盖值。
    #[serde(default)]
    pub parts: BTreeMap<String, BTreeMap<String, String>>,
    /// 排除的零件 key(不进表、不进合计)。
    #[serde(default)]
    pub excluded: Vec<String>,
    #[serde(default)]
    pub manual: Vec<ManualRow>,
    /// 本文档的字段默认值覆盖(列 id → 值, 如 sets → 5)。
    #[serde(default)]
    pub defaults: BTreeMap<String, String>,
    /// 本文档用的模板名。
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub next_manual: u64,
    /// B4: 行(零件 key / "manual:<id>")→ 零件库料号。
    #[serde(default)]
    pub links: BTreeMap<String, String>,
    /// 本文档的项目编号(新式 MLX40900 → 料号 MLX40900-P-2001; 老式三位数字 904); 空 = 零件库规则里的默认前缀。
    #[serde(default)]
    pub project: String,
    /// 项目名(如 OYM; 用户 2026-12-18: 打开文档先填项目名 + 项目编号)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_name: String,
    /// 文档类型: "jig" = 治具(自制件走 J-1xxx 塑胶 / J-2xxx 金属); 其它 = 产品。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc_kind: String,
    /// 产品文档的号段(千位): 0 通用 / 1 拇指 / 2 食指 / 3 小指。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub series: u32,
    /// 标成 PCBA 的组(组 id; 2026-12-16 早先的版本存的是组名, 照样认): 整组算一个零件(一行, key = GROUP_KEY + 组 id, 可链接料号),
    /// 组里的零件不再单列, 出图当外购。按 id 认 → 组改名后标记跟着走, 名称显示现在的组名。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pcba: Vec<String>,
    /// PCBA 组 id → 最近一次见到的组名(组不在当前范围时显示用)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pcba_names: BTreeMap<String, String>,
    /// 组件 id → 类别名(零件库 kit_kinds; 没有 = PCBA, 早先的标记都是 PCBA)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kit_kind: BTreeMap<String, String>,
    /// B5: 行 key → 待升版(人点了「新版本」或「升版」; 外发时与 ECN 一起定版)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rev_pending: BTreeMap<String, crate::part_revs::RevPending>,
    /// B5: 行 key → 不再推荐的料号(相似匹配点了「忽略」)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub match_ignore: BTreeMap<String, Vec<String>>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Edits {
    /// 自动给料号用的上下文。
    pub fn pn_ctx(&self) -> crate::parts_lib::PnCtx {
        crate::parts_lib::PnCtx { project: self.project.clone(), jig: self.doc_kind == "jig", series: self.series }
    }

    /// 组件(标记的组)的类别。
    pub fn kind_of(&self, kit: &str) -> &str {
        self.kit_kind.get(kit).map(String::as_str).filter(|k| !k.is_empty()).unwrap_or(crate::parts_lib::KIT_DEFAULT)
    }

    /// 类别改名: 本文档里用这个类别的组件跟着改。
    pub fn rename_kind(&mut self, old: &str, new: &str) {
        let olds_default = old == crate::parts_lib::KIT_DEFAULT;
        for id in &self.pcba {
            match self.kit_kind.get_mut(id) {
                Some(k) if k == old => *k = new.to_string(),
                None if olds_default => {
                    self.kit_kind.insert(id.clone(), new.to_string());
                }
                _ => {}
            }
        }
    }
}

/// 整组算一个零件的行 key 前缀(PCBA)。
pub const GROUP_KEY: &str = "@grp:";

pub fn group_key(group: &str) -> String {
    format!("{GROUP_KEY}{group}")
}

/// 一个实例的组路径: (组 id, 组名), 外 → 内。老扫描结果没有 gpath → id 用组名。
pub fn member_groups(member: &Value) -> Vec<(String, String)> {
    let ids: Vec<&str> = member["gpath"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).collect();
    member["path"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g.as_str())
        .enumerate()
        .map(|(i, n)| (ids.get(i).map(|s| s.to_string()).unwrap_or_else(|| n.to_string()), n.to_string()))
        .collect()
}

/// 标记的组件 + 内容相同的组(用户 2026-12-20: testjig 里 index1/newindex.001 与 index2/newindex 是同一个模组,
/// 不该标两次)。内容 = 组里各零件 key 及个数(含子组里的); 与某个标记的组内容完全一样、又不是它的上 / 下级的组, 算这个组件的另一份。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kits {
    marks: Vec<String>,
    /// 组 id → 它是哪个标记的另一份。
    alias: BTreeMap<String, String>,
}

impl Kits {
    pub fn resolve(scan: &Value, marks: &[String]) -> Kits {
        let mut k = Kits { marks: marks.to_vec(), alias: BTreeMap::new() };
        if marks.is_empty() {
            return k;
        }
        // 各组的内容 + 上级组
        let mut content: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        let mut ancestors: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let has_ids = scan["lines"].as_array().into_iter().flatten().flat_map(|l| l["members"].as_array().into_iter().flatten()).any(|m| m["gpath"].is_array());
        if !has_ids {
            return k; // 老扫描没有组 id: 认不出"另一份"
        }
        for line in scan["lines"].as_array().into_iter().flatten() {
            let key = line["key"].as_str().unwrap_or("");
            for m in line["members"].as_array().into_iter().flatten() {
                let gs = member_groups(m);
                for (i, (id, name)) in gs.iter().enumerate() {
                    *content.entry(id.clone()).or_default().entry(key.to_string()).or_default() += 1;
                    names.insert(id.clone(), name.clone());
                    let a = ancestors.entry(id.clone()).or_default();
                    for (up, _) in &gs[..i] {
                        if !a.contains(up) {
                            a.push(up.clone());
                        }
                    }
                }
            }
        }
        let related = |a: &str, b: &str| ancestors.get(a).is_some_and(|v| v.iter().any(|x| x == b)) || ancestors.get(b).is_some_and(|v| v.iter().any(|x| x == a));
        // 标记 → 实际的组(按 id; 老标记按组名, 可能几个)
        for mark in marks {
            let ids: Vec<&String> = names.iter().filter(|(id, n)| *id == mark || *n == mark).map(|(id, _)| id).collect();
            for mid in ids {
                let Some(c) = content.get(mid) else { continue };
                for (gid, gc) in &content {
                    if gid == mid || !same_contents(gc, c) || marks.contains(gid) || names.get(gid) == Some(mark) || k.alias.contains_key(gid) || related(gid, mid) {
                        continue;
                    }
                    // 已经在别的标记里面的组不另算(套在另一份里的同内容组 = 包装, 下面只留最里层)
                    if ancestors.get(gid).is_some_and(|v| v.iter().any(|x| marks.contains(x))) {
                        continue;
                    }
                    k.alias.insert(gid.clone(), mark.clone());
                }
            }
        }
        // 同内容的组一层套一层(外面只是包装, 如 index 2 里只有 newIndex): 留最里层, 与标记的那一份对应
        let wrappers: Vec<String> = k.alias.keys().filter(|g| k.alias.keys().any(|x| x != *g && ancestors.get(x).is_some_and(|v| v.contains(g)))).cloned().collect();
        for g in wrappers {
            k.alias.remove(&g);
        }
        k
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// 自动认出的另一份: (组 id, 对应的标记)。
    pub fn aliases(&self) -> impl Iterator<Item = (&String, &String)> {
        self.alias.iter()
    }

    /// 某个组 id(或老标记的组名)属于哪个标记。
    pub fn mark_of(&self, id: &str, name: &str) -> Option<String> {
        self.marks.iter().find(|k| *k == id || *k == name).cloned().or_else(|| self.alias.get(id).cloned())
    }
}

/// 组件内容比较的容差(见 part_match::loose_same)。
const KIT_TOL: f64 = 0.01;

/// 两个组的内容一样: 件数相同, 零件一一对上(key 相同, 或手性不管、尺寸在 1% 内的同一种)。
fn same_contents(a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>) -> bool {
    if a == b {
        return true;
    }
    if a.values().sum::<u64>() != b.values().sum::<u64>() {
        return false;
    }
    // 先扣掉 key 完全相同的, 剩下的逐个找容差内的
    let mut rest_a: Vec<(&String, u64)> = Vec::new();
    let mut rest_b: BTreeMap<&String, u64> = BTreeMap::new();
    for (k, n) in a {
        let m = b.get(k).copied().unwrap_or(0);
        if *n > m {
            rest_a.push((k, n - m));
        }
    }
    for (k, n) in b {
        let m = a.get(k).copied().unwrap_or(0);
        if *n > m {
            rest_b.insert(k, n - m);
        }
    }
    let prints: BTreeMap<&String, Option<crate::part_match::Print>> = rest_b.keys().map(|k| (*k, crate::part_match::Print::parse(k))).collect();
    for (k, mut n) in rest_a {
        let Some(pa) = crate::part_match::Print::parse(k) else { return false };
        for (kb, left) in rest_b.iter_mut() {
            if n == 0 {
                break;
            }
            if *left == 0 {
                continue;
            }
            if prints.get(kb).and_then(|p| p.as_ref()).is_some_and(|pb| crate::part_match::loose_same(&pa, pb, KIT_TOL)) {
                let take = n.min(*left);
                n -= take;
                *left -= take;
            }
        }
        if n > 0 {
            return false;
        }
    }
    rest_b.values().all(|n| *n == 0)
}

/// 一个实例(bom.scan 的 member)在哪个组件里(路径上第一个标过的组或其另一份) → (标记, 现在的组名, 在路径里第几层, 这一份的组 id)。
/// 标记 = 认出它的那一项(组 id; 老标记是组名)。
pub fn kit_of(member: &Value, kits: &Kits) -> Option<(String, String, usize)> {
    kit_copy_of(member, kits).map(|(k, n, i, _)| (k, n, i))
}

fn kit_copy_of(member: &Value, kits: &Kits) -> Option<(String, String, usize, String)> {
    if kits.is_empty() {
        return None;
    }
    member_groups(member).into_iter().enumerate().find_map(|(i, (id, name))| kits.mark_of(&id, &name).map(|k| (k, name, i, id)))
}

/// 一个组件: 标记(行 key = group_key(id))、现在的组名、套数、路径到这个组为止、各份(组 id, 组名, 路径)。
#[derive(Debug, Clone, PartialEq)]
pub struct Kit {
    pub id: String,
    pub name: String,
    pub qty: u64,
    pub path: String,
    pub copies: Vec<(String, String, String)>,
}

/// 当前扫描里出现的组件。套数 = 认出的份数(各份组 id 不同); 老扫描没有组 id 时 = 组里各零件实例数的最小值。
pub fn kit_counts(scan: &Value, marks: &[String]) -> Vec<Kit> {
    kit_counts_in(scan, &Kits::resolve(scan, marks))
}

pub fn kit_counts_in(scan: &Value, kits: &Kits) -> Vec<Kit> {
    let mut out: Vec<(Kit, BTreeMap<String, u64>)> = Vec::new();
    if kits.is_empty() {
        return Vec::new();
    }
    for line in scan["lines"].as_array().into_iter().flatten() {
        let key = line["key"].as_str().unwrap_or("");
        for m in line["members"].as_array().into_iter().flatten() {
            if let Some((id, name, depth, copy)) = kit_copy_of(m, kits) {
                let path: Vec<&str> = m["path"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).collect();
                let upto = path.get(..=depth).map(|p| p.join(" / ")).unwrap_or_else(|| name.clone());
                let i = match out.iter().position(|o| o.0.id == id) {
                    Some(i) => i,
                    None => {
                        out.push((Kit { id: id.clone(), name: name.clone(), qty: 1, path: upto.clone(), copies: Vec::new() }, BTreeMap::new()));
                        out.len() - 1
                    }
                };
                let kit = &mut out[i].0;
                if !kit.copies.iter().any(|c| c.0 == copy) {
                    kit.copies.push((copy.clone(), name.clone(), upto.clone()));
                }
                // 名称 / 路径取标记的那一份(不是自动认出的另一份)
                if copy == id {
                    kit.name = name;
                    kit.path = upto;
                }
                *out[i].1.entry(key.to_string()).or_default() += 1;
            }
        }
    }
    out.into_iter()
        .map(|(mut k, c)| {
            k.qty = if k.copies.len() > 1 { k.copies.len() as u64 } else { c.values().copied().min().unwrap_or(1).max(1) };
            k
        })
        .collect()
}

/// 这一行在组件外还有几个实例(全部在组件里 = 0)。
pub fn qty_outside_kits(line: &Value, kits: &Kits) -> u64 {
    let qty = line["qty"].as_u64().unwrap_or(0);
    if kits.is_empty() {
        return qty;
    }
    let inside = line["members"].as_array().into_iter().flatten().filter(|m| kit_of(m, kits).is_some()).count() as u64;
    qty.saturating_sub(inside)
}

fn edits_path(doc_key: &str) -> PathBuf {
    crate::bom::STORE.dir(doc_key).join("edits.json")
}

pub fn load_edits(doc_key: &str) -> Edits {
    std::fs::read_to_string(edits_path(doc_key)).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
}

/// 填写存档的修改时间(pla-ui 检测外部修改用)。
pub fn edits_mtime(doc_key: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(edits_path(doc_key)).and_then(|m| m.modified()).ok()
}

pub fn save_edits(doc_key: &str, e: &Edits) -> Result<(), String> {
    let p = edits_path(doc_key);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, serde_json::to_vec_pretty(e).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

impl Edits {
    /// 增量更新: 零件改了几何(key 变了)→ 填写 / 链接 / 排除跟到新 key。新 key 上已有的不覆盖。返回是否动了。
    pub fn rename_key(&mut self, old: &str, new: &str) -> bool {
        let mut changed = false;
        if let Some(m) = self.parts.remove(old) {
            let dst = self.parts.entry(new.into()).or_default();
            for (k, v) in m {
                dst.entry(k).or_insert(v);
            }
            changed = true;
        }
        if let Some(pn) = self.links.remove(old) {
            self.links.entry(new.into()).or_insert(pn);
            changed = true;
        }
        if let Some(p) = self.rev_pending.remove(old) {
            self.rev_pending.entry(new.into()).or_insert(p);
            changed = true;
        }
        if let Some(v) = self.match_ignore.remove(old) {
            self.match_ignore.entry(new.into()).or_insert(v);
            changed = true;
        }
        if let Some(i) = self.excluded.iter().position(|k| k == old) {
            self.excluded.remove(i);
            if !self.excluded.iter().any(|k| k == new) {
                self.excluded.push(new.into());
            }
            changed = true;
        }
        changed
    }

    /// 新手动行, 返回它的 id。
    pub fn add_manual(&mut self) -> String {
        self.next_manual += 1;
        let id = format!("m{}", self.next_manual);
        self.manual.push(ManualRow { id: id.clone(), fields: BTreeMap::new() });
        id
    }

    /// 设一个单元格(零件行 = key; 手动行 = "manual:<id>")。值等于"未覆盖时的值"就去掉覆盖。
    pub fn set_cell(&mut self, row_key: &str, col: &str, value: &str, base: &str) {
        if let Some(mid) = row_key.strip_prefix("manual:") {
            if let Some(r) = self.manual.iter_mut().find(|r| r.id == mid) {
                r.fields.insert(col.into(), value.into());
            }
            return;
        }
        let m = self.parts.entry(row_key.into()).or_default();
        if value == base {
            m.remove(col);
        } else {
            m.insert(col.into(), value.into());
        }
        if m.is_empty() {
            self.parts.remove(row_key);
        }
    }
}

// ---------------- 生成表 ----------------

/// 一行(已求值)。
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// 零件 key, 或 "manual:<id>"。
    pub key: String,
    pub cells: Vec<String>,
    /// 每格是否是人工覆盖(界面高亮)。
    pub overridden: Vec<bool>,
    /// B4: 每格是否来自零件库。
    pub from_lib: Vec<bool>,
    pub manual: bool,
    /// B4: 已链接的料号 / 没链接时零件库给的建议料号。
    pub link: Option<String>,
    pub suggest: Option<String>,
    /// 认出来的标准件规格(std_parts; 手动行 / 认不出 = None)。
    pub spec: Option<crate::std_parts::StdSpec>,
}

/// 格式化数字: 去掉多余的 0(12.0 → 12, 42.70 → 42.7)。
fn fmt_num(x: f64) -> String {
    let s = format!("{:.6}", x);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// 公式求值: `{列id}` 换成该行已有的值(数字原样, 文本加引号), 交给笔记表格的公式引擎。
fn eval_formula(src: &str, vals: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { break };
        let id = &rest[i + 1..i + j];
        let v = vals.get(id).cloned().unwrap_or_default();
        if v.trim().parse::<f64>().is_ok() {
            out.push_str(v.trim());
        } else if v.trim().is_empty() {
            out.push('0');
        } else {
            out.push('"');
            out.push_str(&v.replace('"', "\"\""));
            out.push('"');
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    match formula::eval_expr(&format!("={out}")) {
        formula::Value::Num(n) => fmt_num(n),
        formula::Value::Text(t) => t,
        formula::Value::Bool(b) => if b { "TRUE".into() } else { "FALSE".into() },
        other => format!("{other:?}"),
    }
}

/// 模型数据列的值。
fn model_value(src: &str, line: &Value, remark: &str) -> String {
    match src {
        "name" => line["name"].as_str().unwrap_or("").into(),
        "qty" => line["qty"].as_u64().unwrap_or(0).to_string(),
        "material" => line["material"].as_str().unwrap_or("").into(),
        "volume" => line["volume"].as_f64().map(fmt_num).unwrap_or_default(),
        "group" => line["path"].as_str().unwrap_or("").into(),
        "remark" => remark.into(),
        _ => String::new(),
    }
}

/// `bom.scan` 结果 + 模板 + 编辑 + 零件库 → 表行(零件行在前, 手动行在后) + 合计行(sum 列求和, 其余空)。
/// 每格取值优先级: 文档里的手工覆盖 > 零件库(该行链接了料号)> 本文档默认值 / 模型数据 > 模板默认值。
pub fn build(scan: &Value, t: &Template, e: &Edits, lib: &crate::parts_lib::Library) -> (Vec<Row>, Vec<String>) {
    let mut rows = Vec::new();
    let field_default = |c: &Col| e.defaults.get(&c.id).cloned().or_else(|| c.default.clone()).unwrap_or_default();
    let fill = |base: &dyn Fn(&Col) -> String, over: Option<&BTreeMap<String, String>>, key: String, manual: bool, name_hint: &str, spec: Option<crate::std_parts::StdSpec>| -> Row {
        // 链接写的可能是改号前的旧料号 → 认到现条目, 显示现料号
        let linked = e.links.get(&key).and_then(|pn| lib.find_any(pn));
        let link = linked.map(|en| en.key());
        let libf = linked.map(|en| en.bom_fields()).unwrap_or_default();
        let suggest = if link.is_none() { lib.suggest(name_hint, &key, spec.as_ref().map(|s| s.key.as_str())) } else { None };
        let mut vals: BTreeMap<String, String> = BTreeMap::new();
        let mut overridden = vec![false; t.columns.len()];
        let mut from_lib = vec![false; t.columns.len()];
        // 多遍: 公式可以引用后面的列(链长最多 = 公式列数; 循环由 check 挡在保存前)
        let passes = 1 + t.columns.iter().filter(|c| c.formula.is_some()).count().max(1);
        for _ in 0..passes {
            for (i, c) in t.columns.iter().enumerate() {
                let v = if let Some(f) = &c.formula {
                    eval_formula(f, &vals)
                } else {
                    match (over.and_then(|m| m.get(&c.id)), libf.get(&c.id)) {
                        (Some(o), _) => {
                            overridden[i] = !manual;
                            o.clone()
                        }
                        (None, Some(l)) => {
                            from_lib[i] = true;
                            l.clone()
                        }
                        (None, None) => base(c),
                    }
                };
                vals.insert(c.id.clone(), v);
            }
        }
        Row { key, cells: t.columns.iter().map(|c| vals.get(&c.id).cloned().unwrap_or_default()).collect(), overridden, from_lib, manual, link, suggest, spec }
    };
    // PCBA 组: 整组一行, 放在组里第一个零件原来的位置; 组里的零件只按组外剩下的数量列
    let kset = Kits::resolve(scan, &e.pcba);
    let kits = kit_counts_in(scan, &kset);
    let mut kit_done: Vec<String> = Vec::new();
    for line in scan["lines"].as_array().into_iter().flatten() {
        let key = line["key"].as_str().unwrap_or("").to_string();
        for m in line["members"].as_array().into_iter().flatten() {
            let Some((id, _, _)) = kit_of(m, &kset) else { continue };
            if kit_done.contains(&id) {
                continue;
            }
            kit_done.push(id.clone());
            let gk = group_key(&id);
            if e.excluded.contains(&gk) {
                continue;
            }
            let Some(kit) = kits.iter().find(|x| x.id == id) else { continue };
            let base = |c: &Col| match c.source.as_deref() {
                Some("name") => kit.name.clone(),
                Some("qty") => kit.qty.to_string(),
                Some("group") => kit.path.clone(),
                Some("remark") => e.kind_of(&id).to_string(),
                Some("field") | None if c.id == "origin" => "采购".into(),
                Some("field") | None => field_default(c),
                _ => String::new(),
            };
            rows.push(fill(&base, e.parts.get(&gk), gk.clone(), false, &kit.name, None));
        }
        if e.excluded.contains(&key) {
            continue;
        }
        let outside = qty_outside_kits(line, &kset);
        if outside == 0 && line["qty"].as_u64().unwrap_or(0) > 0 {
            continue;
        }
        let mut adjusted;
        let line = if outside != line["qty"].as_u64().unwrap_or(0) {
            adjusted = line.clone();
            adjusted["qty"] = serde_json::json!(outside);
            &adjusted
        } else {
            line
        };
        let remark = crate::bom::remark(line);
        let spec = crate::std_parts::classify(&line["shape"]);
        let spec_text = spec.as_ref().map(|s| s.text()).unwrap_or_default();
        let base = |c: &Col| match c.source.as_deref() {
            Some("field") | None => field_default(c),
            Some("spec") => spec_text.clone(),
            Some(src) => model_value(src, line, &remark),
        };
        rows.push(fill(&base, e.parts.get(&key), key.clone(), false, line["name"].as_str().unwrap_or(""), spec));
    }
    for m in &e.manual {
        let base = |c: &Col| match c.source.as_deref() {
            Some("qty") => "1".into(),
            Some("field") | None => field_default(c),
            _ => String::new(),
        };
        let hint = m.fields.get("name").cloned().unwrap_or_default();
        rows.push(fill(&base, Some(&m.fields), format!("manual:{}", m.id), true, &hint, None));
    }
    let totals = t
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| if c.sum { fmt_num(rows.iter().filter_map(|r| r.cells[i].trim().parse::<f64>().ok()).sum()) } else { String::new() })
        .collect();
    (rows, totals)
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 表 → CSV(带 UTF-8 BOM; 最后一行合计, 合计标签放在第一个求和列前一格)。
pub fn to_csv(t: &Template, rows: &[Row], totals: &[String]) -> String {
    let mut s = String::from("\u{feff}");
    s.push_str(&t.columns.iter().map(|c| csv_cell(&c.header)).collect::<Vec<_>>().join(","));
    s.push_str("\r\n");
    for r in rows {
        s.push_str(&r.cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        s.push_str("\r\n");
    }
    if let Some(first) = t.columns.iter().position(|c| c.sum) {
        let mut tot: Vec<String> = totals.to_vec();
        if first > 0 {
            tot[first - 1] = "total".into();
        }
        s.push_str(&tot.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        s.push_str("\r\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oym_formulas_overrides_manual_totals() {
        let t = builtin();
        let scan = json!({ "lines": [
            { "key": "k1", "name": "Base side", "names": ["Base side"], "qty": 2, "material": "电木", "path": "" },
            { "key": "k2", "name": "杯头内六角 M4x14", "names": ["杯头内六角 M4x14"], "qty": 53, "material": "", "path": "" },
            { "key": "k3", "name": "参考体", "names": ["参考体"], "qty": 1, "material": "", "path": "" },
        ]});
        let mut e = Edits::default();
        e.defaults.insert("sets".into(), "5".into());
        // OYM 行 9: 2 × 5 = 10, ⌈10 × 1.2 / 1⌉ = 12, × 230 = 2760
        e.set_cell("k1", "unit_price", "230", "0");
        // OYM 行 52: 53 × 5 = 265, ⌈265 × 1.2 / 50⌉ = 7, × 6.1 = 42.7
        e.set_cell("k2", "origin", "采购", "代工");
        e.set_cell("k2", "pcs_unit", "50", "1");
        e.set_cell("k2", "unit", "包", "pc");
        e.set_cell("k2", "unit_price", "6.1", "0");
        e.excluded.push("k3".into());
        // 手动行(工具): 1 × 套数 1(覆盖) × 1 → 1 × 1205
        let mid = e.add_manual();
        e.set_cell(&format!("manual:{mid}"), "name", "博世电钻", "");
        e.set_cell(&format!("manual:{mid}"), "sets", "1", "");
        e.set_cell(&format!("manual:{mid}"), "redundancy", "1", "");
        e.set_cell(&format!("manual:{mid}"), "unit_price", "1205", "");
        let (rows, totals) = build(&scan, &t, &e, &crate::parts_lib::Library::default());
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        assert_eq!(rows.len(), 3, "k3 排除, 手动行在后");
        let r1 = &rows[0];
        assert_eq!((r1.cells[col("total_qty")].as_str(), r1.cells[col("unit_qty")].as_str(), r1.cells[col("total_cost")].as_str()), ("10", "12", "2760"));
        assert_eq!(r1.cells[col("material")], "电木");
        assert!(r1.overridden[col("unit_price")] && !r1.overridden[col("sets")], "覆盖标记");
        let r2 = &rows[1];
        assert_eq!((r2.cells[col("total_qty")].as_str(), r2.cells[col("unit_qty")].as_str(), r2.cells[col("total_cost")].as_str()), ("265", "7", "42.7"));
        let r3 = &rows[2];
        assert!(r3.manual && r3.cells[col("name")] == "博世电钻");
        assert_eq!(r3.cells[col("total_cost")], "1205");
        assert_eq!(totals[col("total_cost")], "4007.7");
        // 覆盖值改回默认 → 覆盖去掉
        e.set_cell("k2", "unit", "pc", "pc");
        assert!(!e.parts["k2"].contains_key("unit"));
        // CSV: 表头 + 3 行 + 合计
        let csv = to_csv(&t, &rows, &totals);
        let lines: Vec<&str> = csv.trim_end().split("\r\n").collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[0].trim_start_matches('\u{feff}').starts_with("名称,料号,Column 16,型号,用途,材料,来源,一套用量,套数,总数量"));
        assert!(lines[4].ends_with("total,4007.7"));
    }

    #[test]
    fn pcba_group_is_one_row() {
        let t = builtin();
        // 组 id: Frame = 5, 两份 PCBA = 7 / 8(复制出来的组 id 不同、名字相同)
        let mk = |kit: &str| {
            let m = |id: &str, gp: &[(&str, &str)]| json!({ "id": id, "name": "x", "path": gp.iter().map(|g| g.1).collect::<Vec<_>>(), "gpath": gp.iter().map(|g| g.0).collect::<Vec<_>>() });
            let (a, b) = ([("5", "Frame"), ("7", kit)], [("5", "Frame"), ("8", kit)]);
            json!({ "lines": [
                { "key": "plate", "name": "Plate", "qty": 1, "material": "6061", "path": "", "members": [m("1", &[("5", "Frame")])] },
                { "key": "board", "name": "Board", "qty": 1, "material": "FR4", "path": "", "members": [m("2", &a)] },
                { "key": "screw", "name": "M2x4", "qty": 7, "material": "", "path": "",
                  "members": (0..7).map(|i| m(&format!("s{i}"), if i < 4 { &a[..] } else { &[("5", "Frame")][..] })).collect::<Vec<_>>() },
                { "key": "board2", "name": "Board", "qty": 1, "material": "FR4", "path": "", "members": [m("3", &b)] },
            ]})
        };
        let scan = mk("Main PCBA");
        let mut e = Edits::default();
        e.pcba.push("7".into());
        let (rows, _) = build(&scan, &t, &e, &crate::parts_lib::Library::default());
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, vec!["plate", "@grp:7", "screw", "board2"], "只标了 id 7 那一份; board 全在组里不单列, 组行在它原来的位置");
        let g = &rows[1];
        assert_eq!((g.cells[col("name")].as_str(), g.cells[col("per_set")].as_str(), g.cells[col("origin")].as_str()), ("Main PCBA", "1", "采购"));
        assert_eq!(rows[2].cells[col("per_set")], "3", "组外剩 3 个螺丝");
        // 类别: 没选过 = PCBA; 选了 = 备注列写类别; 类别改名跟着走
        if let Some(rc) = t.columns.iter().position(|c| c.source.as_deref() == Some("remark")) {
            assert_eq!(g.cells[rc], "PCBA");
            e.kit_kind.insert("7".into(), "模组".into());
            assert_eq!(build(&scan, &t, &e, &crate::parts_lib::Library::default()).0[1].cells[rc], "模组");
            e.rename_kind("模组", "电机模组");
            assert_eq!(build(&scan, &t, &e, &crate::parts_lib::Library::default()).0[1].cells[rc], "电机模组");
            e.kit_kind.clear();
            e.rename_kind("PCBA", "电路板");
            assert_eq!(e.kind_of("7"), "电路板", "老标记(默认 PCBA)也跟着改名");
            e.kit_kind.clear();
        }
        // 组改名: 标记按 id 跟着走, 名称跟着变
        let renamed = mk("Control board");
        let (rows, _) = build(&renamed, &t, &e, &crate::parts_lib::Library::default());
        assert_eq!((rows[1].key.as_str(), rows[1].cells[col("name")].as_str()), ("@grp:7", "Control board"));
        // 老标记(组名): 两份都认, 一行 ×2
        e.pcba = vec!["Main PCBA".into()];
        let (rows, _) = build(&scan, &t, &e, &crate::parts_lib::Library::default());
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["plate", "@grp:Main PCBA", "screw"]);
        assert_eq!(rows[1].cells[col("per_set")], "2", "老标记按组名认出两个组(id 7 / 8)= 2 份");
        // 取消标记 → 回到逐个零件
        e.pcba.clear();
        assert_eq!(build(&scan, &t, &e, &crate::parts_lib::Library::default()).0.len(), 4);
        // 排除组行
        e.pcba.push("7".into());
        e.excluded.push(group_key("7"));
        assert_eq!(build(&scan, &t, &e, &crate::parts_lib::Library::default()).0.len(), 3);
    }

    #[test]
    fn identical_groups_are_copies_of_one_kit() {
        // testjig: index1/newindex.001 与 index2/newindex 内容一样(名字不同)→ 只标一个, 一行 ×2
        let t = builtin();
        let m = |id: &str, gp: &[(&str, &str)]| json!({ "id": id, "name": "x", "path": gp.iter().map(|g| g.1).collect::<Vec<_>>(), "gpath": gp.iter().map(|g| g.0).collect::<Vec<_>>() });
        let a = [("1", "index1"), ("11", "newindex.001")];
        let b = [("2", "index2"), ("12", "newindex")];
        let c = [("3", "other")];
        let scan = json!({ "lines": [
            { "key": "arm", "name": "Arm", "qty": 2, "material": "", "path": "", "members": [m("a1", &a), m("a2", &b)] },
            { "key": "pin", "name": "Pin", "qty": 5, "material": "", "path": "", "members": [m("p1", &a), m("p2", &a), m("p3", &b), m("p4", &b), m("p5", &c)] },
        ]});
        let mut e = Edits::default();
        e.pcba.push("11".into());
        let k = kit_counts(&scan, &e.pcba);
        assert_eq!(k.len(), 1);
        assert_eq!((k[0].name.as_str(), k[0].qty, k[0].copies.len()), ("newindex.001", 2, 2));
        assert_eq!(k[0].copies[1].0, "12", "另一份取里层的 newindex, 不是只包着它的 index2");
        let (rows, _) = build(&scan, &t, &e, &crate::parts_lib::Library::default());
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["@grp:11", "pin"], "外层 index1 / index2 内容也一样, 但它们是另一份的上级, 不另算");
        assert_eq!(rows[0].cells[col("per_set")], "2");
        assert_eq!(rows[1].cells[col("per_set")], "1", "组件外只剩 other 里的 1 个销");
        // 内容不同(少一个销)→ 不算另一份
        let scan2 = json!({ "lines": [
            { "key": "arm", "name": "Arm", "qty": 2, "material": "", "path": "", "members": [m("a1", &a), m("a2", &b)] },
            { "key": "pin", "name": "Pin", "qty": 3, "material": "", "path": "", "members": [m("p1", &a), m("p2", &a), m("p3", &b)] },
        ]});
        assert_eq!(kit_counts(&scan2, &e.pcba)[0].qty, 1);
        // 两个都标了 → 各自一行(不互相合并)
        e.pcba.push("12".into());
        assert_eq!(kit_counts(&scan, &e.pcba).len(), 2);
    }

    #[test]
    fn kit_contents_tolerate_chirality_and_mesh_noise() {
        // testjig 实测: newIndex(59)与 newIndex.001(65)只差这两处
        let m = |pairs: &[(&str, u64)]| pairs.iter().map(|(k, n)| (k.to_string(), *n)).collect::<BTreeMap<String, u64>>();
        let common = ("plate|1|1/1/1|Plane6|0", 5);
        let a = m(&[common, ("1.7414|26.11|0.10327/0.52433/1.875|Cylinder4.Plane18|0", 1), ("1.8072|23.652|0.17534/0.52947/1.0481|Cone2.Cylinder86.Plane305|-1", 1)]);
        let b = m(&[common, ("1.7455|26.118|0.10364/0.5243/1.8719|Cylinder4.Plane18|0", 1), ("1.8072|23.652|0.17534/0.52947/1.0481|Cone2.Cylinder86.Plane305|1", 1)]);
        assert!(same_contents(&a, &b), "薄片体积差 0.23%、一个件手性判反 → 仍是同一个组件");
        // 真的多一个孔(面数不同)/ 尺寸差 5% / 件数不同 → 不是
        let c = m(&[common, ("1.7414|26.11|0.10327/0.52433/1.875|Cylinder5.Plane18|0", 1), ("1.8072|23.652|0.17534/0.52947/1.0481|Cone2.Cylinder86.Plane305|1", 1)]);
        assert!(!same_contents(&a, &c));
        let d = m(&[common, ("1.83|27.4|0.108/0.55/1.97|Cylinder4.Plane18|0", 1), ("1.8072|23.652|0.17534/0.52947/1.0481|Cone2.Cylinder86.Plane305|1", 1)]);
        assert!(!same_contents(&a, &d));
        let e = m(&[("plate|1|1/1/1|Plane6|0", 6), ("1.7414|26.11|0.10327/0.52433/1.875|Cylinder4.Plane18|0", 1)]);
        assert!(!same_contents(&a, &e));
    }

    #[test]
    fn library_layer_and_suggestions() {
        use crate::parts_lib::{Entry, Library, Supplier};
        let t = builtin();
        let scan = json!({ "lines": [
            { "key": "ks", "name": "杯内六M4x14", "names": ["杯内六M4x14"], "qty": 53, "material": "", "path": "" },
            { "key": "kb", "name": "Base side", "names": ["Base side"], "qty": 2, "material": "电木", "path": "" },
        ]});
        let mut lib = Library::default();
        let mut en = Entry { pn: "904009023".into(), name: "304不锈钢杯头内六角螺丝".into(), ..Default::default() };
        en.fields.insert("origin".into(), "采购".into());
        en.fields.insert("pcs_unit".into(), "50".into());
        en.fields.insert("unit".into(), "包".into());
        en.suppliers.push(Supplier { price: "6.1".into(), ..Default::default() });
        en.aliases.push("杯内六M4x14".into());
        lib.upsert(en);
        let mut e = Edits::default();
        e.defaults.insert("sets".into(), "5".into());
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        // 没链接: 只给建议
        let (rows, _) = build(&scan, &t, &e, &lib);
        assert_eq!((rows[0].link.as_deref(), rows[0].suggest.as_deref()), (None, Some("904009023")));
        assert_eq!(rows[1].suggest, None);
        // 链接后: 名称 / 料号 / 字段 / 单价从库里来, 公式跟着算; 手工覆盖仍然优先
        e.links.insert("ks".into(), "904009023".into());
        e.set_cell("ks", "unit", "盒", "\u{0}");
        let (rows, _) = build(&scan, &t, &e, &lib);
        let r = &rows[0];
        assert_eq!(r.link.as_deref(), Some("904009023"));
        assert_eq!((r.cells[col("name")].as_str(), r.cells[col("pn")].as_str()), ("304不锈钢杯头内六角螺丝", "904009023"));
        assert!(r.from_lib[col("pn")] && r.from_lib[col("unit_price")]);
        assert_eq!(r.cells[col("unit")], "盒");
        assert!(r.overridden[col("unit")] && !r.from_lib[col("unit")], "覆盖优先于库");
        assert_eq!((r.cells[col("unit_qty")].as_str(), r.cells[col("total_cost")].as_str()), ("7", "42.7"));
        // 库里删了这个料号 → 链接失效, 回到原值
        lib.remove("904009023");
        let (rows, _) = build(&scan, &t, &e, &lib);
        assert_eq!(rows[0].link, None);
        assert_eq!(rows[0].cells[col("name")], "杯内六M4x14");
    }

    #[test]
    fn template_check_and_forward_chain() {
        assert!(check(&builtin()).is_ok());
        assert_eq!(formula_refs("ROUNDUP({a}*{ b },0)"), vec!["a", "b"]);
        let mut t = builtin();
        t.columns.push(col("x", "X", None, Some("{nope}*2"), None, false));
        assert!(check(&t).unwrap_err().contains("nope"));
        let mut t = builtin();
        t.columns.push(col("p", "P", None, Some("{q}+1"), None, false));
        t.columns.push(col("q", "Q", None, Some("{p}+1"), None, false));
        assert!(check(&t).unwrap_err().contains("loop"));
        let mut t = builtin();
        t.columns.push(col("sets", "dup", Some("field"), None, None, false));
        assert!(check(&t).unwrap_err().contains("duplicate"));
        let mut t = builtin();
        t.columns[0].source = Some("colour".into());
        assert!(check(&t).is_err());
        // 前向引用链 a → b → c(c 在最后)也要算对
        let t = Template {
            columns: vec![
                col("a", "A", None, Some("{b}+1"), None, false),
                col("b", "B", None, Some("{c}*2"), None, false),
                col("c", "C", Some("field"), None, Some("5"), false),
            ],
        };
        assert!(check(&t).is_ok());
        let scan = json!({ "lines": [ { "key": "k1", "name": "p", "qty": 1 } ] });
        let (rows, _) = build(&scan, &t, &Edits::default(), &crate::parts_lib::Library::default());
        assert_eq!(rows[0].cells, vec!["11", "10", "5"]);
    }

    #[test]
    fn rename_key_moves_entries() {
        let mut e = Edits::default();
        e.set_cell("old", "unit_price", "6.1", "0");
        e.links.insert("old".into(), "904009023".into());
        e.excluded.push("gone".into());
        e.set_cell("new", "unit", "包", "pc");
        assert!(e.rename_key("old", "new"));
        assert_eq!((e.parts["new"]["unit_price"].as_str(), e.parts["new"]["unit"].as_str()), ("6.1", "包"));
        assert_eq!(e.links["new"], "904009023");
        assert!(!e.parts.contains_key("old") && !e.links.contains_key("old"));
        assert!(e.rename_key("gone", "gone2") && e.excluded == vec!["gone2".to_string()]);
        assert!(!e.rename_key("nothing", "x"));
    }

    #[test]
    fn templates_dir_roundtrip() {
        let d = std::env::temp_dir().join(format!("pla_bom_tpl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(list_in(&d), vec![BUILTIN_NAME.to_string()]);
        assert_eq!(load_in(&d, BUILTIN_NAME).unwrap(), builtin());
        let _ = std::fs::remove_dir_all(&d);
    }
}
