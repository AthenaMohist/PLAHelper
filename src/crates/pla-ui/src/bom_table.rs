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
    /// 候选值(非空 = 单选下拉, 只能从这里选; 要加新值改模板)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// 这一列的值放在哪(用户 2026-12-21): "" = 本文档; "part" = 零件自身属性, 和零件库同步(如来源);
    /// "type" = 零件库的类型(分类), 候选 = 零件库的分类表; "process" = 加工方式, 每个 BOM 配置各选各的, 单价按它取零件库的报价。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
}

pub const ROLE_PART: &str = "part";
pub const ROLE_TYPE: &str = "type";
pub const ROLE_PROCESS: &str = "process";
/// 供应商: 每个 BOM 配置各自选(同加工方式), 单价取这家的报价; 没选 = 单价取的那条报价的供应商。
pub const ROLE_SUPPLIER: &str = "supplier";
/// 采购链接(用户 2026-12-22): 每个 BOM 配置各自填 / 选, 不和供应商绑定(互不影响); 没填 = 单价取的那条报价的链接。零件库报价汇总全部。
pub const ROLE_LINK: &str = "link";
/// 模板编辑器里可选的列角色。
pub const ROLES: [&str; 6] = ["", ROLE_PART, ROLE_TYPE, ROLE_PROCESS, ROLE_SUPPLIER, ROLE_LINK];

/// 一列在零件库 choices 里的键: 供应商列 = 供应商名单, 其它 = 列 id。
pub fn choice_key(c: &Col) -> &str {
    if c.role == ROLE_SUPPLIER {
        crate::parts_lib::SUPPLIER_CHOICES
    } else {
        &c.id
    }
}

impl Col {
    /// 每个 BOM 配置各自选的列(加工方式 / 供应商 / 采购链接): 三者一起决定用零件库的哪条报价。
    pub fn per_config(&self) -> bool {
        matches!(self.role.as_str(), ROLE_PROCESS | ROLE_SUPPLIER | ROLE_LINK)
    }
    /// 零件自身属性(来源 / 类型): 已链接的行改它 = 改零件库。
    pub fn is_part_prop(&self) -> bool {
        self.role == ROLE_PART || self.role == ROLE_TYPE
    }
}

impl Template {
    /// 某个角色的列(第一列)。
    pub fn role_col(&self, role: &str) -> Option<(usize, &Col)> {
        self.columns.iter().enumerate().find(|(_, c)| c.role == role)
    }
}

/// 模板里有候选、零件库还没有这一列的候选 → 收进零件库(第一次; 之后以零件库为准)。收了返回 true(调用方存零件库)。
pub fn import_template_choices(t: &Template, lib: &mut crate::parts_lib::Library) -> bool {
    let mut changed = false;
    for c in t.columns.iter().filter(|c| c.role != ROLE_TYPE && c.formula.is_none() && !c.options.is_empty()) {
        if !lib.choices.contains_key(choice_key(c)) {
            lib.choices.insert(choice_key(c).to_string(), c.options.clone());
            changed = true;
        }
    }
    changed
}

/// 单选列的候选都以零件库为准(用户 2026-12-21): 类型列 = 分类表(按码排序), 其它 = 零件库 choices 里这一列的。
/// 默认值跟着改名走。改了返回 true(调用方把模板写回文件, 两边保持一模一样)。
pub fn sync_lib_options(t: &mut Template, lib: &crate::parts_lib::Library) -> bool {
    let names: Vec<String> = lib.pn_rule.categories.values().cloned().collect();
    let mut changed = false;
    for c in t.columns.iter_mut().filter(|c| c.role != ROLE_TYPE) {
        let key = choice_key(c).to_string();
        let Some(list) = lib.choices.get(&key) else { continue };
        if &c.options != list {
            c.options = list.clone();
            changed = true;
        }
        if let Some(d) = c.default.clone() {
            let n = lib.choice_value(&key, &d);
            if n != d {
                c.default = Some(n);
                changed = true;
            }
        }
    }
    for c in t.columns.iter_mut().filter(|c| c.role == ROLE_TYPE) {
        if c.options != names {
            c.options = names.clone();
            changed = true;
        }
        // 默认值跟着改名走(旧名 → 现在的分类名)
        if let Some(d) = c.default.clone() {
            let n = type_name(lib, &d);
            if n != d {
                c.default = Some(n);
                changed = true;
            }
        }
    }
    changed
}

/// OYM 模板早先自己的类型名 → 零件库分类码(用户 2026-12-21 合并: 塑料 / 五金 / 软胶 / 耗材 用库的, 标品 → 其他标品)。
const TYPE_ALIASES: [(&str, &str); 8] = [("塑料件", "001"), ("五金件", "002"), ("软胶件", "003"), ("耗材", "008"), ("PCBA", "010"), ("标品", "011"), ("半成品", "012"), ("成品", "013")];

/// 类型列的一个值 → 零件库分类码(码 / 分类名 / 早先的 OYM 类型名都认)。
pub fn type_code(lib: &crate::parts_lib::Library, v: &str) -> Option<String> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    let cats = &lib.pn_rule.categories;
    if cats.contains_key(v) {
        return Some(v.to_string());
    }
    if let Some((k, _)) = cats.iter().find(|(_, n)| n.as_str() == v) {
        return Some(k.clone());
    }
    // 改过名的分类(旧名) → 早先的 OYM 类型名
    lib.pn_rule.renamed.get(v).cloned().filter(|c| cats.contains_key(c)).or_else(|| TYPE_ALIASES.iter().find(|(a, _)| *a == v).map(|(_, c)| c.to_string()).filter(|c| cats.contains_key(c)))
}

/// 类型列显示的值: 认得的 → 零件库分类名; 认不得的原样(界面标红, 让人重选)。
pub fn type_name(lib: &crate::parts_lib::Library, v: &str) -> String {
    type_code(lib, v).and_then(|c| lib.pn_rule.categories.get(&c).cloned()).unwrap_or_else(|| v.to_string())
}

/// 来源列的默认候选(老模板没写 options 时补上并写回文件, 用户 2026-12-20: 来源是单选)。
pub const ORIGIN_OPTIONS: [&str; 3] = ["自制", "代工", "采购"];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Template {
    #[serde(default)]
    pub columns: Vec<Col>,
}

pub const BUILTIN_NAME: &str = "OYM";

fn col(id: &str, header: &str, source: Option<&str>, formula: Option<&str>, default: Option<&str>, sum: bool) -> Col {
    let options = if id == "origin" { ORIGIN_OPTIONS.iter().map(|s| s.to_string()).collect() } else { Vec::new() };
    let role = if id == "origin" { ROLE_PART.to_string() } else { String::new() };
    Col { id: id.into(), header: header.into(), source: source.map(String::from), formula: formula.map(String::from), default: default.map(String::from), sum, options, role }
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
    let mut t: Template = serde_json::from_str(txt.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if t.columns.is_empty() {
        return Err("no columns".into());
    }
    // 老模板: 来源列补上候选并写回(之后在模板里改候选)
    let mut dirty = false;
    if let Some(c) = t.columns.iter_mut().find(|c| c.id == "origin" && c.options.is_empty()) {
        c.options = ORIGIN_OPTIONS.iter().map(|s| s.to_string()).collect();
        dirty = true;
    }
    dirty |= assign_roles(&mut t);
    if dirty {
        let _ = write_in(dir, name, &t);
    }
    Ok(t)
}

/// 老模板还没写列角色: 来源 → part, 类型 → type, 加工方式 → process(各认第一列; 已经有这个角色的列就不动)。改了返回 true。
pub fn assign_roles(t: &mut Template) -> bool {
    let mut changed = false;
    let rules: [(&str, fn(&Col) -> bool); 5] = [
        (ROLE_PART, |c| c.id == "origin" || c.header == "来源"),
        (ROLE_TYPE, |c| c.id == "type" || c.header == "类型"),
        // 不认 id "process": 外发的"归哪家"已经用了这个字段 id(release::PROCESS_COL)
        (ROLE_PROCESS, |c| c.id == "ManufactureMethod" || c.header == "加工方式"),
        (ROLE_SUPPLIER, |c| c.id == "supplier" || c.header == "供应商"),
        (ROLE_LINK, |c| c.id == "buy_link" || c.header == "采购链接"),
    ];
    for (role, hit) in rules {
        if t.columns.iter().any(|c| c.role == role) {
            continue;
        }
        if let Some(c) = t.columns.iter_mut().find(|c| c.role.is_empty() && c.formula.is_none() && hit(c)) {
            c.role = role.to_string();
            changed = true;
        }
    }
    changed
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
    /// 组件树(docs/DESIGN-kit-tree-bom-configs.md): 模型视图里组件 id → 是否作为底层(没有 = 按类别默认)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub leaf: BTreeMap<String, bool>,
    /// BOM 配置(层级 / 视图; 只在 BOM 里生效, 不动模型树)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub configs: Vec<BomConfig>,
    /// 当前配置名(空 = 模型视图)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_config: String,
    /// 虚拟组件编号计数(id = @vk:<n>)。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub next_vk: u32,
}

/// 一个 BOM 配置: 底层设置 + 组件改挂的上级 + 虚拟组件 + 零件移动。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BomConfig {
    pub name: String,
    /// 组件 id → 是否作为底层(没有 = 按类别默认; 外购组件总是底层)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub leaf: BTreeMap<String, bool>,
    /// 组件 id(含虚拟组件)→ 上级组件 id("" = 根)。没有 = 模型里的上级(路径上最近的组件)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parent: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub virtual_kits: Vec<VirtualKit>,
    /// 按顺序应用: 把 qty 个(一套里的总数)零件从一个上级挪到另一个。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<PartMove>,
    /// 它属于哪个模型配置(可见性前提, 用户 2026-12-20): BOM 由可见零件决定, 层级只在这个可见集合下有意义。
    /// 空 = 老数据, 第一次在某个模型配置下编辑时认领。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_config: String,
    /// 这个配置自己的格(行 key → 列 id → 值): 加工方式等"每一版不一样"的列(用户 2026-12-21)。没有 = 用本文档的值。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cells: BTreeMap<String, BTreeMap<String, String>>,
}

/// 配置里新建的组件(模型里没有这个组)。类别存在 Edits.kit_kind, 行填写存在 Edits.parts[id]。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct VirtualKit {
    /// "@vk:<n>"
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PartMove {
    pub key: String,
    /// 原上级组件 id("" = 根)。
    pub from: String,
    pub to: String,
    pub qty: u64,
}

impl BomConfig {
    /// 组件改挂到 to("" = 根)。to 就是模型里的上级时也记下(简单、可预期)。
    pub fn reparent(&mut self, kit: &str, to: &str) {
        self.parent.insert(kit.to_string(), to.to_string());
    }

    /// 恢复组件在模型里的上级。
    pub fn restore_kit(&mut self, kit: &str) {
        self.parent.remove(kit);
    }

    /// 挪 qty 个零件(一套里的总数)从 from 到 to; 紧接着的同向移动合并。
    pub fn move_part(&mut self, key: &str, from: &str, to: &str, qty: u64) {
        if qty == 0 || from == to {
            return;
        }
        if let Some(m) = self.moves.last_mut().filter(|m| m.key == key && m.from == from && m.to == to) {
            m.qty += qty;
            return;
        }
        self.moves.push(PartMove { key: key.into(), from: from.into(), to: to.into(), qty });
    }

    /// 撤掉挪到 at 下的这个零件(放回原处)。
    pub fn restore_part(&mut self, key: &str, at: &str) {
        self.moves.retain(|m| !(m.key == key && m.to == at));
    }

    pub fn add_virtual(&mut self, id: &str, name: &str, parent: &str) {
        self.virtual_kits.push(VirtualKit { id: id.into(), name: name.into() });
        self.parent.insert(id.into(), parent.into());
    }

    /// 删掉虚拟组件: 挪进它的零件放回原处, 挂在它下面的组件回到模型里的上级(虚拟组件挂回它的上级)。
    pub fn remove_virtual(&mut self, id: &str) {
        let up = self.parent.get(id).cloned().unwrap_or_default();
        self.virtual_kits.retain(|v| v.id != id);
        self.parent.remove(id);
        self.moves.retain(|m| m.to != id && m.from != id);
        let vks: Vec<String> = self.virtual_kits.iter().map(|v| v.id.clone()).collect();
        self.parent.retain(|_, p| p != id);
        for v in vks {
            self.parent.entry(v).or_insert_with(|| up.clone());
        }
        self.leaf.remove(id);
    }
}

impl Edits {
    /// 新建配置(名字「配置 N」), from = 复制这个配置(None = 从模型视图: 带上模型视图的底层设置)。切到新配置, 返回名字。
    pub fn add_config(&mut self, from: Option<&str>) -> String {
        let mut n = self.configs.len() + 1;
        let mut name = format!("配置 {n}");
        while self.configs.iter().any(|c| c.name == name) {
            n += 1;
            name = format!("配置 {n}");
        }
        let mut c = from.and_then(|f| self.config_named(f)).cloned().unwrap_or_else(|| BomConfig { leaf: self.leaf.clone(), ..Default::default() });
        c.name = name.clone();
        self.configs.push(c);
        self.active_config = name.clone();
        name
    }

    pub fn rename_config(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = new.trim();
        if new.is_empty() {
            return Err("名字不能空 / Name is empty".into());
        }
        if new != old && self.configs.iter().any(|c| c.name == new) {
            return Err(format!("已有配置「{new}」 / A configuration named {new} exists"));
        }
        let Some(c) = self.configs.iter_mut().find(|c| c.name == old) else { return Err(format!("没有配置「{old}」 / No configuration {old}")) };
        c.name = new.to_string();
        if self.active_config == old {
            self.active_config = new.to_string();
        }
        Ok(())
    }

    pub fn remove_config(&mut self, name: &str) {
        self.configs.retain(|c| c.name != name);
        if self.active_config == name {
            self.active_config.clear();
        }
    }

    /// 当前配置的可写引用; 在模型视图时新建一个配置并切过去(第二项 = 新建的名字)。
    pub fn config_for_edit(&mut self) -> (&mut BomConfig, Option<String>) {
        let created = if self.config().is_none() { Some(self.add_config(None)) } else { None };
        let name = self.active_config.clone();
        let c = self.configs.iter_mut().find(|c| c.name == name).expect("active config exists");
        (c, created)
    }
}

/// 虚拟组件 id 前缀(也是它的行 key)。
pub const VKIT_PREFIX: &str = "@vk:";

/// 行 key → 组件 id(kit_row_key 的反向; 零件行 / 手动行 = None)。
pub fn row_kit_id(key: &str) -> Option<&str> {
    key.strip_prefix(GROUP_KEY).or_else(|| key.starts_with(VKIT_PREFIX).then_some(key))
}

/// 组件 id → 行 key(标记的组 = @grp:<id>, 虚拟组件 = 自己)。
pub fn kit_row_key(id: &str) -> String {
    if id.starts_with(VKIT_PREFIX) { id.to_string() } else { group_key(id) }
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

    /// 组件行的「来源」: 本文档填过的 > 链接的零件库条目 > 类别默认(PCBA / 组件 采购, 模组 自制)。
    pub fn kit_origin(&self, lib: &crate::parts_lib::Library, id: &str) -> String {
        let key = kit_row_key(id);
        if let Some(o) = self.parts.get(&key).and_then(|m| m.get("origin")) {
            return o.clone();
        }
        if let Some(o) = self.links.get(&key).and_then(|pn| lib.find_any(pn)).and_then(|en| en.bom_fields().get("origin").cloned()) {
            return o;
        }
        lib.kit_kind(self.kind_of(id)).map(|k| k.origin_default()).unwrap_or_else(|| "采购".into())
    }

    /// 外购组件(来源含 采购 / 外购): 一定是底层, 出图当外购(组里零件不出零件图)。
    pub fn kit_bought(&self, lib: &crate::parts_lib::Library, id: &str) -> bool {
        crate::parts_lib::origin_is_bought(&self.kit_origin(lib, id))
    }

    /// 标记里的外购组件(出图 / 外发 / 生产清单按这些合成一行)。
    pub fn bought_marks(&self, lib: &crate::parts_lib::Library) -> Vec<String> {
        self.pcba.iter().filter(|id| self.kit_bought(lib, id)).cloned().collect()
    }

    /// 当前配置(空名 / 找不到 = 模型视图)。
    pub fn config(&self) -> Option<&BomConfig> {
        self.config_named(&self.active_config)
    }

    pub fn config_named(&self, name: &str) -> Option<&BomConfig> {
        if name.is_empty() { None } else { self.configs.iter().find(|c| c.name == name) }
    }

    /// 组件在某个配置(None = 模型视图)里是否作为底层: 外购总是; 否则 配置里的设置 > 类别默认。
    pub fn kit_leaf(&self, lib: &crate::parts_lib::Library, cfg: Option<&BomConfig>, id: &str) -> (bool, bool) {
        let forced = self.kit_bought(lib, id);
        let map = cfg.map(|c| &c.leaf).unwrap_or(&self.leaf);
        let dflt = lib.kit_kind(self.kind_of(id)).map(|k| k.leaf_default()).unwrap_or(true);
        (forced || map.get(id).copied().unwrap_or(dflt), forced)
    }

    /// 类别改名: 本文档里用这个类别的组件跟着改。
    pub fn rename_kind(&mut self, old: &str, new: &str) {
        let olds_default = old == crate::parts_lib::KIT_DEFAULT;
        for id in &self.pcba {
            if olds_default && !self.kit_kind.contains_key(id) {
                self.kit_kind.insert(id.clone(), new.to_string());
            }
        }
        // 标记的组 + 虚拟组件
        for k in self.kit_kind.values_mut() {
            if k == old {
                *k = new.to_string();
            }
        }
    }

    /// 新的虚拟组件 id。
    pub fn new_vkit_id(&mut self) -> String {
        self.next_vk += 1;
        format!("{VKIT_PREFIX}{}", self.next_vk)
    }
}

// ---------------- 组件树 ----------------

/// 树的一个节点: 根(id "")、组件(标记的组 id / 虚拟组件 id)或零件(行 key)。
#[derive(Debug, Clone, PartialEq)]
pub struct TNode {
    pub id: String,
    pub kit: bool,
    /// 组件: 组名 / 虚拟组件名; 零件: 模型里的名字。
    pub name: String,
    /// 组件: 路径到这个组为止(标记的那一份)。
    pub path: String,
    pub parent: Option<usize>,
    /// 一套里的总数(组件 = 份数; 零件 = 挂在这个上级下的实例数)。
    pub total: u64,
    pub children: Vec<usize>,
    /// 组件: 作为底层(不能展开); forced = 外购组件。
    pub leaf: bool,
    pub forced_leaf: bool,
    /// 组件的各份(组 id, 组名, 路径)。
    pub copies: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitTree {
    /// nodes[0] = 根。
    pub nodes: Vec<TNode>,
}

impl KitTree {
    pub fn kit(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.kit && n.id == id)
    }

    /// 每个上级里几个(一套总数 ÷ 上级的一套总数)。
    pub fn per_parent(&self, i: usize) -> f64 {
        let n = &self.nodes[i];
        let up = n.parent.map(|p| self.nodes[p].total).unwrap_or(1).max(1);
        n.total as f64 / up as f64
    }

    pub fn depth(&self, mut i: usize) -> usize {
        let mut d = 0;
        while let Some(p) = self.nodes[i].parent {
            if p == 0 {
                break;
            }
            d += 1;
            i = p;
        }
        d
    }

    /// a 是 b 本身或 b 的上级。
    pub fn is_ancestor(&self, a: usize, mut b: usize) -> bool {
        loop {
            if a == b {
                return true;
            }
            match self.nodes[b].parent {
                Some(p) => b = p,
                None => return false,
            }
        }
    }

    /// 根下的节点(装配绑定: 必须恰好一个组件、没有零件)。
    pub fn roots(&self) -> &[usize] {
        &self.nodes[0].children
    }
}

/// 组件树(cfg = None: 模型视图)。组件的上级 = 路径上最近的另一个组件(没标的组跳过); 零件挂在路径上最里层的组件下;
/// 再按配置改挂上级、加虚拟组件、挪零件。排除的零件 / 组件(连同下级)不进树。
pub fn kit_tree(scan: &Value, e: &Edits, lib: &crate::parts_lib::Library, cfg: Option<&BomConfig>) -> KitTree {
    struct K {
        id: String,
        name: String,
        path: String,
        parent: String,
        copies: Vec<(String, String, String)>,
    }
    let kset = Kits::resolve(scan, &e.pcba);
    let mut kits: Vec<K> = Vec::new();
    let mut parts: Vec<((String, String), u64, String)> = Vec::new(); // ((组件, key), 个数, 名字)
    for line in scan["lines"].as_array().into_iter().flatten() {
        let key = line["key"].as_str().unwrap_or("").to_string();
        let lname = line["name"].as_str().unwrap_or("").to_string();
        for m in line["members"].as_array().into_iter().flatten() {
            let gs = member_groups(m);
            let path: Vec<&str> = m["path"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).collect();
            let mut up = String::new();
            for (i, (gid, gname)) in gs.iter().enumerate() {
                let Some(mk) = kset.mark_of(gid, gname) else { continue };
                if mk == up {
                    continue; // 同一个组件的包装层
                }
                let upto = path.get(..=i).map(|p| p.join(" / ")).unwrap_or_else(|| gname.clone());
                let ki = match kits.iter().position(|k| k.id == mk) {
                    Some(ki) => ki,
                    None => {
                        kits.push(K { id: mk.clone(), name: gname.clone(), path: upto.clone(), parent: up.clone(), copies: Vec::new() });
                        kits.len() - 1
                    }
                };
                let k = &mut kits[ki];
                if !k.copies.iter().any(|c| c.0 == *gid) {
                    k.copies.push((gid.clone(), gname.clone(), upto.clone()));
                }
                if *gid == mk {
                    k.name = gname.clone();
                    k.path = upto;
                }
                up = mk;
            }
            match parts.iter_mut().find(|p| p.0 .0 == up && p.0 .1 == key) {
                Some(p) => p.1 += 1,
                None => parts.push(((up, key.clone()), 1, lname.clone())),
            }
        }
    }
    // 虚拟组件
    if let Some(c) = cfg {
        for v in &c.virtual_kits {
            if !kits.iter().any(|k| k.id == v.id) {
                kits.push(K { id: v.id.clone(), name: v.name.clone(), path: String::new(), parent: String::new(), copies: Vec::new() });
            }
        }
    }
    // 配置改挂上级(目标不存在 / 成环 → 不改)
    if let Some(c) = cfg {
        for (id, to) in &c.parent {
            let Some(ki) = kits.iter().position(|k| k.id == *id) else { continue };
            if !to.is_empty() && !kits.iter().any(|k| k.id == *to) {
                continue;
            }
            // 从目标往上走, 碰到自己 = 成环
            let mut cur = to.clone();
            let mut cyc = false;
            let mut guard = 0;
            while !cur.is_empty() && guard < 1000 {
                if cur == *id {
                    cyc = true;
                    break;
                }
                cur = kits.iter().find(|k| k.id == cur).map(|k| k.parent.clone()).unwrap_or_default();
                guard += 1;
            }
            if !cyc {
                kits[ki].parent = to.clone();
            }
        }
    }
    // 排除的组件(连同下级)
    let excluded_kit = |id: &str| e.excluded.contains(&kit_row_key(id));
    let mut nodes = vec![TNode { id: String::new(), kit: true, name: String::new(), path: String::new(), parent: None, total: 1, children: Vec::new(), leaf: false, forced_leaf: false, copies: Vec::new() }];
    // 组件按上级先后建节点(上级先建)
    let mut placed: BTreeMap<String, usize> = BTreeMap::new();
    placed.insert(String::new(), 0);
    let mut pending: Vec<&K> = kits.iter().collect();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|k| {
            let Some(&pi) = placed.get(&k.parent) else { return true };
            if excluded_kit(&k.id) {
                return false;
            }
            let (leaf, forced) = e.kit_leaf(lib, cfg, &k.id);
            let total = if k.copies.is_empty() { nodes[pi].total } else { k.copies.len() as u64 };
            nodes.push(TNode { id: k.id.clone(), kit: true, name: k.name.clone(), path: k.path.clone(), parent: Some(pi), total, children: Vec::new(), leaf, forced_leaf: forced, copies: k.copies.clone() });
            let i = nodes.len() - 1;
            nodes[pi].children.push(i);
            placed.insert(k.id.clone(), i);
            false
        });
        if pending.len() == before {
            break; // 上级被排除了: 下级也不进
        }
    }
    // 零件 + 配置里的移动
    let mut part_nodes: Vec<((String, String), u64, String)> = parts.into_iter().filter(|p| !e.excluded.contains(&p.0 .1)).collect();
    if let Some(c) = cfg {
        for mv in &c.moves {
            if !placed.contains_key(&mv.to) {
                continue;
            }
            let Some(src) = part_nodes.iter().position(|p| p.0 .0 == mv.from && p.0 .1 == mv.key) else { continue };
            let q = mv.qty.min(part_nodes[src].1);
            if q == 0 {
                continue;
            }
            part_nodes[src].1 -= q;
            let name = part_nodes[src].2.clone();
            match part_nodes.iter_mut().find(|p| p.0 .0 == mv.to && p.0 .1 == mv.key) {
                Some(p) => p.1 += q,
                None => part_nodes.push(((mv.to.clone(), mv.key.clone()), q, name)),
            }
        }
    }
    for ((kit, key), n, name) in part_nodes {
        if n == 0 {
            continue;
        }
        let Some(&pi) = placed.get(&kit) else { continue };
        nodes.push(TNode { id: key, kit: false, name, path: String::new(), parent: Some(pi), total: n, children: Vec::new(), leaf: true, forced_leaf: false, copies: Vec::new() });
        let i = nodes.len() - 1;
        nodes[pi].children.push(i);
    }
    KitTree { nodes }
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

/// 一行在模型里对应的实体(当前版本 id, 在视口里选中用; 用户 2026-12-20):
/// 零件行 = 这个零件的全部实例; 组件 / 整组行(@grp:) = 这个组件(含内容相同的另一份)里的全部实体; 手动行 / 虚拟组件 = 空。
pub fn row_solids(scan: &Value, marks: &[String], row_key: &str) -> Vec<String> {
    let sid = |m: &Value| match &m["solid"] {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let members = || scan["lines"].as_array().into_iter().flatten().flat_map(|l| l["members"].as_array().into_iter().flatten());
    let mut out: Vec<String> = Vec::new();
    if let Some(mark) = row_key.strip_prefix(GROUP_KEY) {
        let kset = Kits::resolve(scan, marks);
        for m in members() {
            let hit = member_groups(m).iter().any(|(id, name)| id == mark || kset.mark_of(id, name).as_deref() == Some(mark));
            if hit {
                out.extend(sid(m));
            }
        }
    } else {
        for l in scan["lines"].as_array().into_iter().flatten().filter(|l| l["key"].as_str() == Some(row_key)) {
            out.extend(l["members"].as_array().into_iter().flatten().filter_map(sid));
        }
    }
    out.dedup();
    out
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
                    // 在别的标记里面的同内容组照样算另一份(组件可嵌套: 成品里的两份模组); 一层套一层的包装下面只留最里层
                    k.alias.insert(gid.clone(), mark.clone());
                }
            }
        }
        // 同内容的组一层套一层(外面只是包装, 如 index 2 里只有 newIndex): 留最里层, 与标记的那一份对应
        // (只比同一个标记的几份; 套着别的组件的另一份的组不是包装, 是嵌套)
        let wrappers: Vec<String> = k.alias.iter().filter(|(g, mk)| k.alias.iter().any(|(x, xm)| x != *g && xm == *mk && ancestors.get(x).is_some_and(|v| v.contains(g)))).map(|(g, _)| g.clone()).collect();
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
    /// 上级组件名(组件树里; 根下 = 空)。
    pub parent: String,
}

/// 组件面板列表: 模型视图组件树里的全部标记组件(排除了的也列), 按树的顺序; qty = 一套里的份数。
pub fn all_kits(scan: &Value, e: &Edits, lib: &crate::parts_lib::Library) -> Vec<Kit> {
    let mut e2 = e.clone();
    e2.excluded.clear();
    let tree = kit_tree(scan, &e2, lib, None);
    let mut out = Vec::new();
    fn walk(tree: &KitTree, i: usize, out: &mut Vec<Kit>) {
        for &c in &tree.nodes[i].children {
            let n = &tree.nodes[c];
            if !n.kit {
                continue;
            }
            let parent = if i == 0 { String::new() } else { tree.nodes[i].name.clone() };
            out.push(Kit { id: n.id.clone(), name: n.name.clone(), qty: n.total, path: n.path.clone(), copies: n.copies.clone(), parent });
            walk(tree, c, out);
        }
    }
    walk(&tree, 0, &mut out);
    out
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
                        out.push((Kit { id: id.clone(), name: name.clone(), qty: 1, path: upto.clone(), copies: Vec::new(), parent: String::new() }, BTreeMap::new()));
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

    /// 设一个"每个 BOM 配置各自"的格(加工方式 / 供应商 / 采购链接): 有激活的配置 → 记在配置里; 模型视图 → 记在本文档(各配置没选时的默认)。空 = 去掉。
    pub fn set_config_cell(&mut self, row_key: &str, col: &str, value: &str) {
        let active = self.active_config.clone();
        if let Some(c) = self.configs.iter_mut().find(|c| !active.is_empty() && c.name == active) {
            let m = c.cells.entry(row_key.into()).or_default();
            if value.is_empty() {
                m.remove(col);
            } else {
                m.insert(col.into(), value.into());
            }
            if m.is_empty() {
                c.cells.remove(row_key);
            }
            return;
        }
        self.set_cell(row_key, col, value, if value.is_empty() { "" } else { "\u{0}" });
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
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// 树形 BOM(build_tree): 层级(0 = 根下)、节点路径(唯一; 展开状态按它记)、上级节点路径、每上级几个(显示用, 根下 = "")。
    pub depth: usize,
    pub node: String,
    pub up: String,
    pub per_parent: String,
    /// 上级组件 id("" = 根; 配置里拖拽 / 移动用)。
    pub parent_kit: String,
    /// 一套里的总数(树形: 挂在这个上级下的)。
    pub total: u64,
    /// 进合计(零件行 + 底层组件行; 可展开的组件行不计, 它的下级已经算了)。build() 的行都计。
    pub counted: bool,
    /// 组件行: 组件 id; 可展开(不是底层); 外购(强制底层)。
    pub kit_id: Option<String>,
    pub expandable: bool,
    pub forced_leaf: bool,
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

/// 求一行的各格: 文档里的手工覆盖 > 零件库(该行链接了料号)> base(本文档默认值 / 模型数据 / 模板默认值)。
#[allow(clippy::too_many_arguments)]
fn fill_row(t: &Template, e: &Edits, lib: &crate::parts_lib::Library, base: &dyn Fn(&Col) -> String, over: Option<&BTreeMap<String, String>>, key: String, manual: bool, name_hint: &str, spec: Option<crate::std_parts::StdSpec>) -> Row {
    // 链接写的可能是改号前的旧料号 → 认到现条目, 显示现料号
    let linked = e.links.get(&key).and_then(|pn| lib.find_any(pn));
    let link = linked.map(|en| en.key());
    // 加工方式(每个 BOM 配置各自): 配置里选的 > 本文档的 > 默认
    let cfg_cells = e.config().and_then(|c| c.cells.get(&key));
    let over_of = |c: &Col| -> Option<&String> {
        if c.per_config() {
            if let Some(v) = cfg_cells.and_then(|m| m.get(&c.id)) {
                return Some(v);
            }
        }
        over.and_then(|m| m.get(&c.id))
    };
    let process = t.role_col(ROLE_PROCESS).map(|(_, c)| over_of(c).cloned().unwrap_or_else(|| base(c))).unwrap_or_default();
    // BOM 里选的供应商 / 采购链接(没选 = 空, 跟着报价走)
    let picked = |role: &str| t.role_col(role).and_then(|(_, c)| over_of(c).map(|v| lib.choice_value(choice_key(c), v))).unwrap_or_default();
    let libf = linked.map(|en| lib_values(lib, t, en, &process, &picked(ROLE_SUPPLIER), &picked(ROLE_LINK))).unwrap_or_default();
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
                match (over_of(c), libf.get(&c.id)) {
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
            // 类型列: 统一显示成零件库的分类名(码 / 早先的 OYM 类型名都换过来)
            let v = if c.role == ROLE_TYPE && c.formula.is_none() {
                type_name(lib, &v)
            } else if c.formula.is_none() && lib.choices.contains_key(choice_key(c)) {
                // 单选列: 改过名的旧值显示成新值
                lib.choice_value(choice_key(c), &v)
            } else {
                v
            };
            vals.insert(c.id.clone(), v);
        }
    }
    Row {
        node: key.clone(),
        counted: true,
        key,
        cells: t.columns.iter().map(|c| vals.get(&c.id).cloned().unwrap_or_default()).collect(),
        overridden,
        from_lib,
        manual,
        link,
        suggest,
        spec,
        ..Default::default()
    }
}

/// 表格里列的显示顺序(下标; 不改模板): order = 用户排过的列 id; 没排过的(模板新加的)跟在模板里它前一列的后面。
pub fn col_order(cols: &[Col], order: &[String]) -> Vec<usize> {
    let mut v: Vec<usize> = Vec::with_capacity(cols.len());
    for id in order {
        if let Some(i) = cols.iter().position(|c| c.id == *id).filter(|i| !v.contains(i)) {
            v.push(i);
        }
    }
    for i in 0..cols.len() {
        if !v.contains(&i) {
            let at = i.checked_sub(1).and_then(|p| v.iter().position(|&x| x == p)).map_or(0, |p| p + 1);
            v.insert(at, i);
        }
    }
    v
}

/// 名称列不能隐藏(树形的展开 / 拖动都在上面)。
pub fn col_hideable(c: &Col) -> bool {
    c.source.as_deref() != Some("name")
}

/// 显示出来的列: col_order 去掉隐藏的。
pub fn col_view(cols: &[Col], order: &[String], hidden: &std::collections::BTreeSet<String>) -> Vec<usize> {
    col_order(cols, order).into_iter().filter(|&i| !(hidden.contains(&cols[i].id) && col_hideable(&cols[i]))).collect()
}

/// 把一列挪到另一列的前 / 后 → 新的完整顺序(列 id, 含隐藏的)。
pub fn col_move(cols: &[Col], order: &[String], id: &str, target: &str, after: bool) -> Vec<String> {
    let mut v: Vec<String> = col_order(cols, order).into_iter().map(|i| cols[i].id.clone()).collect();
    if id == target || !v.iter().any(|x| x == id) {
        return v;
    }
    let before = v.clone();
    v.retain(|x| x != id);
    match v.iter().position(|x| x == target) {
        Some(p) => v.insert(p + after as usize, id.to_string()),
        None => return before,
    }
    v
}

/// 已链接的零件库条目给 BOM 的值(列 id → 值): 条目字段 + 料号 + 名称 + 类型列(分类名)+ 单价(按加工方式取报价)。
pub fn lib_values(lib: &crate::parts_lib::Library, t: &Template, en: &crate::parts_lib::Entry, process: &str, supplier: &str, link: &str) -> BTreeMap<String, String> {
    let mut f = en.bom_fields();
    if let Some((_, c)) = t.role_col(ROLE_TYPE) {
        if let Some(n) = lib.pn_rule.categories.get(&en.category) {
            f.insert(c.id.clone(), n.clone());
        }
    }
    // 加工方式不是零件库的字段(每个 BOM 配置各自选)
    if let Some((_, c)) = t.role_col(ROLE_PROCESS) {
        f.remove(&c.id);
    }
    let priced = en.pick_quote(process, supplier, link, true);
    match priced {
        Some(i) => f.insert("unit_price".into(), en.suppliers[i].price.trim().to_string()),
        None => f.remove("unit_price"),
    };
    // 供应商 / 采购链接(BOM 里没选时显示的)= 单价取的那条报价的; 都还没价 → 对得上的那条
    let q = priced.or_else(|| en.pick_quote(process, supplier, link, false)).map(|i| &en.suppliers[i]);
    for (role, v) in [(ROLE_SUPPLIER, q.map(|s| s.name.trim())), (ROLE_LINK, q.map(|s| s.url.trim()))] {
        if let Some((_, c)) = t.role_col(role) {
            match v.filter(|v| !v.is_empty()) {
                Some(v) => f.insert(c.id.clone(), v.to_string()),
                None => f.remove(&c.id),
            };
        }
    }
    f
}

fn field_default(e: &Edits, c: &Col) -> String {
    e.defaults.get(&c.id).cloned().or_else(|| c.default.clone()).unwrap_or_default()
}

/// 组件行(qty = 一套里的份数)。
fn kit_row(t: &Template, e: &Edits, lib: &crate::parts_lib::Library, id: &str, name: &str, path: &str, qty: u64) -> Row {
    let key = kit_row_key(id);
    let origin = lib.kit_kind(e.kind_of(id)).map(|k| k.origin_default()).unwrap_or_else(|| "采购".into());
    // 组件行的类型默认 = 它的类别对应的分类(同 kit_pn 给料号用的)
    let cat = lib.kit_kind(e.kind_of(id)).map(|k| k.category.trim().to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| lib.pn_rule.pcba_code());
    let base = |c: &Col| match c.source.as_deref() {
        Some("name") => name.to_string(),
        Some("qty") => qty.to_string(),
        Some("group") => path.to_string(),
        Some("remark") => e.kind_of(id).to_string(),
        Some("field") | None if c.role == ROLE_TYPE && !e.defaults.contains_key(&c.id) => cat.clone(),
        Some("field") | None if c.id == "origin" => origin.clone(),
        Some("field") | None => field_default(e, c),
        _ => String::new(),
    };
    let mut r = fill_row(t, e, lib, &base, e.parts.get(&key), key.clone(), false, name, None);
    r.kit_id = Some(id.to_string());
    r
}

/// 零件行(qty 换成给定的数)。
fn part_row(t: &Template, e: &Edits, lib: &crate::parts_lib::Library, line: &Value, qty: u64) -> Row {
    let key = line["key"].as_str().unwrap_or("").to_string();
    let adjusted;
    let line = if qty != line["qty"].as_u64().unwrap_or(0) {
        let mut a = line.clone();
        a["qty"] = serde_json::json!(qty);
        adjusted = a;
        &adjusted
    } else {
        line
    };
    let remark = crate::bom::remark(line);
    let spec = crate::std_parts::classify(&line["shape"]);
    let spec_text = spec.as_ref().map(|s| s.text()).unwrap_or_default();
    let base = |c: &Col| match c.source.as_deref() {
        Some("field") | None => field_default(e, c),
        Some("spec") => spec_text.clone(),
        Some(src) => model_value(src, line, &remark),
    };
    fill_row(t, e, lib, &base, e.parts.get(&key), key.clone(), false, line["name"].as_str().unwrap_or(""), spec)
}

fn manual_rows(t: &Template, e: &Edits, lib: &crate::parts_lib::Library, rows: &mut Vec<Row>) {
    for m in &e.manual {
        let base = |c: &Col| match c.source.as_deref() {
            Some("qty") => "1".into(),
            Some("field") | None => field_default(e, c),
            _ => String::new(),
        };
        let hint = m.fields.get("name").cloned().unwrap_or_default();
        rows.push(fill_row(t, e, lib, &base, Some(&m.fields), format!("manual:{}", m.id), true, &hint, None));
    }
}

/// 合计行: sum 列对计数行求和, 其余空。
fn totals_of(t: &Template, rows: &[Row]) -> Vec<String> {
    t.columns
        .iter()
        .enumerate()
        .map(|(i, c)| if c.sum { fmt_num(rows.iter().filter(|r| r.counted).filter_map(|r| r.cells[i].trim().parse::<f64>().ok()).sum()) } else { String::new() })
        .collect()
}

/// **生产清单**(出图 / 外发 / 零件库 / 采购): `bom.scan` 结果 + 模板 + 编辑 + 零件库 → 表行(零件行在前, 手动行在后) + 合计行。
/// 外购组件(来源含 采购 / 外购)整组一行, 放在组里第一个零件原来的位置, 组里的零件只按组外剩下的数量列;
/// 非外购组件(代工 / 自制)不成行, 它们的零件照常按 key 列(要出零件图)。每个 key 一行。
pub fn build(scan: &Value, t: &Template, e: &Edits, lib: &crate::parts_lib::Library) -> (Vec<Row>, Vec<String>) {
    let mut rows = Vec::new();
    let kset = Kits::resolve(scan, &e.bought_marks(lib));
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
            if e.excluded.contains(&group_key(&id)) {
                continue;
            }
            let Some(kit) = kits.iter().find(|x| x.id == id) else { continue };
            rows.push(kit_row(t, e, lib, &id, &kit.name, &kit.path, kit.qty));
        }
        if e.excluded.contains(&key) {
            continue;
        }
        let outside = qty_outside_kits(line, &kset);
        if outside == 0 && line["qty"].as_u64().unwrap_or(0) > 0 {
            continue;
        }
        rows.push(part_row(t, e, lib, line, outside));
    }
    manual_rows(t, e, lib, &mut rows);
    let totals = totals_of(t, &rows);
    (rows, totals)
}

/// 每上级几个的显示: 整数 "×2", 不整除 "×1.5"; 1 个 = ""。
fn per_parent_text(x: f64) -> String {
    if (x - 1.0).abs() < 1e-9 {
        String::new()
    } else if (x - x.round()).abs() < 1e-9 {
        format!("×{}", x.round() as i64)
    } else {
        format!("×{:.2}", x).trim_end_matches('0').to_string()
    }
}

/// **树形 BOM**(BOM 面板 / 导出 / MCP 带配置): 配置(None = 模型视图)的组件树按深度优先展开成行。
/// 组件在前、零件在后; 底层组件的下级不出; 一套用量 = 一套里的总数; 合计只加计数行。手动行放最后(根下)。
pub fn build_tree(scan: &Value, t: &Template, e: &Edits, lib: &crate::parts_lib::Library, cfg: Option<&BomConfig>) -> (Vec<Row>, Vec<String>) {
    // 各行的"每个配置各自"的格(加工方式)按 cfg 取: cfg 不是激活的那个(如按配置导出)→ 临时换成它
    let want = cfg.map(|c| c.name.as_str()).unwrap_or("");
    let swapped;
    let e = if e.active_config != want {
        let mut x = e.clone();
        x.active_config = want.to_string();
        swapped = x;
        &swapped
    } else {
        e
    };
    let tree = kit_tree(scan, e, lib, cfg);
    let lines: BTreeMap<&str, &Value> = scan["lines"].as_array().into_iter().flatten().map(|l| (l["key"].as_str().unwrap_or(""), l)).collect();
    let mut rows = Vec::new();
    fn walk(tree: &KitTree, i: usize, up: &str, depth: usize, out: &mut Vec<(usize, String, String, usize)>) {
        for &c in &tree.nodes[i].children {
            let node = format!("{up}/{}", tree.nodes[c].id);
            out.push((c, node.clone(), up.to_string(), depth));
            if tree.nodes[c].kit && !tree.nodes[c].leaf {
                walk(tree, c, &node, depth + 1, out);
            }
        }
    }
    let mut order = Vec::new();
    walk(&tree, 0, "", 0, &mut order);
    for (i, node, up, depth) in order {
        let n = &tree.nodes[i];
        let mut r = if n.kit {
            kit_row(t, e, lib, &n.id, &n.name, &n.path, n.total)
        } else {
            let Some(line) = lines.get(n.id.as_str()) else { continue };
            part_row(t, e, lib, line, n.total)
        };
        r.depth = depth;
        r.node = node;
        r.up = up;
        r.parent_kit = n.parent.map(|p| tree.nodes[p].id.clone()).unwrap_or_default();
        r.total = n.total;
        r.per_parent = if depth == 0 { String::new() } else { per_parent_text(tree.per_parent(i)) };
        r.expandable = n.kit && !n.leaf;
        r.forced_leaf = n.forced_leaf;
        r.counted = !r.expandable;
        rows.push(r);
    }
    manual_rows(t, e, lib, &mut rows);
    let totals = totals_of(t, &rows);
    (rows, totals)
}

/// 各行的层级编号(按 depth 顺序数: 1, 1.1, 1.1.1, 1.2, 2 …)。
pub fn level_numbers(rows: &[Row]) -> Vec<String> {
    let mut stack: Vec<usize> = Vec::new();
    rows.iter()
        .map(|r| {
            let d = r.depth;
            stack.truncate(d + 1);
            while stack.len() < d + 1 {
                stack.push(0);
            }
            stack[d] += 1;
            stack.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(".")
        })
        .collect()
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
    // 树形 BOM: 前面加一列层级编号(1 / 1.1 / 1.2 / 2 …)
    let tree = rows.iter().any(|r| r.depth > 0);
    let levels = level_numbers(rows);
    if tree {
        s.push_str("层级,");
    }
    s.push_str(&t.columns.iter().map(|c| csv_cell(&c.header)).collect::<Vec<_>>().join(","));
    s.push_str("\r\n");
    for (r, lv) in rows.iter().zip(&levels) {
        if tree {
            s.push_str(lv);
            s.push(',');
        }
        s.push_str(&r.cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        s.push_str("\r\n");
    }
    if let Some(first) = t.columns.iter().position(|c| c.sum) {
        let mut tot: Vec<String> = totals.to_vec();
        if tree {
            tot.insert(0, String::new());
        }
        let first = first + tree as usize;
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
            assert_eq!(build_tree(&scan, &t, &e, &crate::parts_lib::Library::default(), None).0[0].cells[rc], "模组");
            e.rename_kind("模组", "电机模组");
            assert_eq!(build_tree(&scan, &t, &e, &crate::parts_lib::Library::default(), None).0[0].cells[rc], "电机模组");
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

    /// 成品 P(组 1)里: 模组 M 两份(组 11 / 12, 内容一样), 每份里一块 PCBA(组 21 / 22)+ 2 个螺钉; P 里另有底板 + 4 个螺钉;
    /// 中间有一层没标的组 9(包着 M 那一份), 不进树。
    fn tree_scan() -> Value {
        let m = |id: &str, gp: &[(&str, &str)]| json!({ "id": id, "name": "x", "path": gp.iter().map(|g| g.1).collect::<Vec<_>>(), "gpath": gp.iter().map(|g| g.0).collect::<Vec<_>>() });
        let p = [("1", "P")];
        let m1 = [("1", "P"), ("9", "wrap"), ("11", "M")];
        let m2 = [("1", "P"), ("12", "M copy")];
        let b1 = [("1", "P"), ("9", "wrap"), ("11", "M"), ("21", "Board")];
        let b2 = [("1", "P"), ("12", "M copy"), ("22", "Board")];
        json!({ "lines": [
            { "key": "base", "name": "Base", "qty": 1, "material": "", "path": "", "members": [m("b", &p)] },
            { "key": "arm", "name": "Arm", "qty": 2, "material": "", "path": "", "members": [m("a1", &m1), m("a2", &m2)] },
            { "key": "chip", "name": "Chip", "qty": 2, "material": "", "path": "", "members": [m("c1", &b1), m("c2", &b2)] },
            { "key": "screw", "name": "M2", "qty": 8, "material": "", "path": "",
              "members": [m("s1", &m1), m("s2", &m1), m("s3", &m2), m("s4", &m2), m("s5", &p), m("s6", &p), m("s7", &p), m("s8", &p)] },
        ]})
    }

    #[test]
    fn row_solids_cover_instances_and_kit_copies() {
        let mut scan = tree_scan();
        for l in scan["lines"].as_array_mut().unwrap() {
            for m in l["members"].as_array_mut().unwrap() {
                m["solid"] = json!(format!("v{}", m["id"].as_str().unwrap()));
            }
        }
        let marks: Vec<String> = vec!["1".into(), "11".into()];
        assert_eq!(row_solids(&scan, &marks, "arm"), vec!["va1", "va2"]);
        // 组件 11 的另一份是组 12(内容一样): 两份都选
        let mut k = row_solids(&scan, &marks, &group_key("11"));
        k.sort();
        assert_eq!(k, vec!["va1", "va2", "vc1", "vc2", "vs1", "vs2", "vs3", "vs4"]);
        assert!(row_solids(&scan, &marks, "manual:1").is_empty());
        assert!(row_solids(&scan, &marks, "@vk:1").is_empty());
    }

    #[test]
    fn nested_kits_make_a_tree() {
        let t = builtin();
        let lib = crate::parts_lib::Library::default();
        let scan = tree_scan();
        let mut e = Edits::default();
        e.pcba = vec!["1".into(), "11".into(), "21".into()];
        e.kit_kind.insert("1".into(), "模组".into());
        e.kit_kind.insert("11".into(), "模组".into());
        let tree = kit_tree(&scan, &e, &lib, None);
        let p = tree.kit("1").unwrap();
        let m = tree.kit("11").unwrap();
        let b = tree.kit("21").unwrap();
        assert_eq!(tree.roots(), &[p], "根下只有成品");
        assert_eq!((tree.nodes[m].parent, tree.nodes[m].total), (Some(p), 2), "M 挂在 P 下(没标的 wrap 跳过), 两份");
        assert_eq!((tree.nodes[b].parent, tree.nodes[b].total, tree.per_parent(b)), (Some(m), 2, 1.0), "PCBA 挂在 M 下, 每份 M 一块");
        assert!(tree.nodes[b].leaf && tree.nodes[b].forced_leaf, "PCBA 默认 采购 → 外购 → 底层");
        assert!(!tree.nodes[m].leaf, "模组默认可展开");
        let screw_in_m = tree.nodes[m].children.iter().find(|&&c| tree.nodes[c].id == "screw").copied().unwrap();
        assert_eq!((tree.nodes[screw_in_m].total, tree.per_parent(screw_in_m)), (4, 2.0));
        // 树形行: P > [M > [Board, Arm, M2 ×2], Base, M2 ×4]
        let (rows, totals) = build_tree(&scan, &t, &e, &lib, None);
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        let view: Vec<(usize, &str, &str, &str)> = rows.iter().map(|r| (r.depth, r.key.as_str(), r.cells[col("per_set")].as_str(), r.per_parent.as_str())).collect();
        assert_eq!(view, vec![(0, "@grp:1", "1", ""), (1, "@grp:11", "2", "×2"), (2, "@grp:21", "2", ""), (2, "arm", "2", ""), (2, "screw", "4", "×2"), (1, "base", "1", ""), (1, "screw", "4", "×4")]);
        assert_eq!(rows.iter().filter(|r| r.counted).count(), 5, "可展开的 P / M 不计");
        assert!(rows[0].expandable && !rows[2].expandable);
        assert_eq!(level_numbers(&rows), vec!["1", "1.1", "1.1.1", "1.1.2", "1.1.3", "1.2", "1.3"]);
        assert_eq!(totals.len(), t.columns.len());
        // 右键 M 作为底层: 下级不出
        e.leaf.insert("11".into(), true);
        let (rows, _) = build_tree(&scan, &t, &e, &lib, None);
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["@grp:1", "@grp:11", "base", "screw"]);
        // 外购组件不能设成可展开
        e.leaf.insert("21".into(), false);
        assert!(kit_tree(&scan, &e, &lib, None).nodes[b].leaf);
        // 生产清单: 只有外购的 PCBA 合成一行; 模组(自制)不成行, 它的零件按 key 合计
        let (rows, _) = build(&scan, &t, &e, &lib);
        let flat: Vec<(&str, &str)> = rows.iter().map(|r| (r.key.as_str(), r.cells[col("per_set")].as_str())).collect();
        assert_eq!(flat, vec![("base", "1"), ("arm", "2"), ("@grp:21", "2"), ("screw", "8")]);
        // 模组来源改成采购 → 外购 → 整组一行
        e.set_cell("@grp:11", "origin", "采购", "自制");
        assert_eq!(build(&scan, &t, &e, &lib).0.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["base", "@grp:11", "screw"]);
    }

    #[test]
    fn config_reparents_moves_and_virtual_kits() {
        let t = builtin();
        let lib = crate::parts_lib::Library::default();
        let scan = tree_scan();
        let mut e = Edits::default();
        e.pcba = vec!["1".into(), "11".into(), "21".into()];
        e.kit_kind.insert("1".into(), "模组".into());
        e.kit_kind.insert("11".into(), "模组".into());
        let vk = e.new_vkit_id();
        e.kit_kind.insert(vk.clone(), "组件".into());
        e.set_cell(&vk, "origin", "自制", "采购");
        let mut c = BomConfig { name: "治具".into(), ..Default::default() };
        c.virtual_kits.push(VirtualKit { id: vk.clone(), name: "底座组件".into() });
        c.parent.insert(vk.clone(), "1".into());
        c.leaf.insert(vk.clone(), false);
        // 底板 + 4 个螺钉里的 2 个挪进虚拟组件; PCBA 改挂到根; 把 P 挂到自己的下级 M 下(成环)→ 不改
        c.moves.push(PartMove { key: "base".into(), from: "1".into(), to: vk.clone(), qty: 1 });
        c.moves.push(PartMove { key: "screw".into(), from: "1".into(), to: vk.clone(), qty: 2 });
        c.parent.insert("21".into(), String::new());
        c.parent.insert("1".into(), "11".into());
        let tree = kit_tree(&scan, &e, &lib, Some(&c));
        let p = tree.kit("1").unwrap();
        let v = tree.kit(&vk).unwrap();
        assert_eq!(tree.nodes[p].parent, Some(0), "成环的改挂不生效");
        assert_eq!((tree.nodes[v].parent, tree.nodes[v].total), (Some(p), 1));
        assert_eq!(tree.roots().len(), 2, "PCBA 挂到根 → 两个根");
        let (rows, _) = build_tree(&scan, &t, &e, &lib, Some(&c));
        let col = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        let view: Vec<(usize, &str, &str)> = rows.iter().map(|r| (r.depth, r.key.as_str(), r.cells[col("per_set")].as_str())).collect();
        assert_eq!(view, vec![(0, "@grp:1", "1"), (1, "@grp:11", "2"), (2, "arm", "2"), (2, "screw", "4"), (1, vk.as_str(), "1"), (2, "base", "1"), (2, "screw", "2"), (1, "screw", "2"), (0, "@grp:21", "2")]);
        assert_eq!(rows[4].cells[col("name")], "底座组件");
        // 模型视图不受配置影响
        assert_eq!(kit_tree(&scan, &e, &lib, None).roots().len(), 1);
        // 挪的个数超过原来的 → 只挪有的
        c.moves[1].qty = 99;
        let tree = kit_tree(&scan, &e, &lib, Some(&c));
        assert!(!tree.nodes[p].children.iter().any(|&i| tree.nodes[i].id == "screw"));
    }

    #[test]
    fn config_editing_ops() {
        let lib = crate::parts_lib::Library::default();
        let scan = tree_scan();
        let mut e = Edits::default();
        e.pcba = vec!["1".into(), "11".into(), "21".into()];
        e.leaf.insert("11".into(), false);
        // 模型视图里改结构 → 自动新建配置并切过去, 带上模型视图的底层设置
        let (c, created) = e.config_for_edit();
        assert_eq!(created.as_deref(), Some("配置 1"));
        assert_eq!(c.leaf.get("11"), Some(&false));
        c.move_part("screw", "1", "11", 1);
        c.move_part("screw", "1", "11", 1);
        assert_eq!(c.moves.len(), 1, "紧接着的同向移动合并");
        assert_eq!(c.moves[0].qty, 2);
        let vk = e.new_vkit_id();
        let (c, created) = e.config_for_edit();
        assert!(created.is_none());
        c.add_virtual(&vk, "底座", "1");
        c.move_part("base", "1", &vk, 1);
        c.reparent("21", &vk);
        let tree = kit_tree(&scan, &e, &lib, e.config());
        let v = tree.kit(&vk).unwrap();
        assert_eq!(tree.nodes[tree.kit("21").unwrap()].parent, Some(v));
        // 删掉虚拟组件: 底板放回, PCBA 回到模型里的上级(M)
        e.config_for_edit().0.remove_virtual(&vk);
        let tree = kit_tree(&scan, &e, &lib, e.config());
        assert!(tree.kit(&vk).is_none());
        assert_eq!(tree.nodes[tree.kit("21").unwrap()].parent, tree.kit("11"));
        assert!(tree.nodes[tree.kit("1").unwrap()].children.iter().any(|&i| tree.nodes[i].id == "base"));
        // 复制 / 改名 / 删除
        let copy = e.add_config(Some("配置 1"));
        assert_eq!((copy.as_str(), e.active_config.as_str()), ("配置 2", "配置 2"));
        assert_eq!(e.config().unwrap().moves.len(), 1);
        assert!(e.rename_config("配置 2", "配置 1").is_err());
        e.rename_config("配置 2", "治具").unwrap();
        assert_eq!(e.active_config, "治具");
        e.remove_config("治具");
        assert!(e.config().is_none() && e.configs.len() == 1);
        // 放回原处
        e.active_config = "配置 1".into();
        e.config_for_edit().0.restore_part("screw", "11");
        assert!(e.config().unwrap().moves.is_empty());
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
