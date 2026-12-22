//! B4: 零件库(全局, 跨文档; PRD-bom-drawings §3)。`<exe 目录>/parts-library/library.json`。
//!
//! 一条 = 料号(唯一)+ 采购名 + 字段(键 = BOM 模板的列 id: model / origin / unit / pcs_unit / flag …)
//! + 供应商列表(名称 / 链接 / 单价 / 币种 / 起订量 / 交期 / 记录日期)+ 首选供应商 + 匹配信息(别名、零件 key)。
//! BOM 里某个零件链接到料号后, 名称 / 这些字段 / 单价(首选供应商)从库里带出; 文档里的手工覆盖仍然优先。
//! 只记录采购信息, 不做采购动作。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Supplier {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    /// 供应商料号(用户 2026-12-17: 标准件库先不给料号, 用它暂时区分; 如嘉立创 EDLA-S1-M4-L10)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sku: String,
    /// 单价(文本, 允许空)。
    #[serde(default)]
    pub price: String,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub moq: String,
    #[serde(default)]
    pub lead: String,
    /// 价格记录日期(YYYY-MM-DD; 改价格时自动更新), 便于判断是否过期。
    #[serde(default)]
    pub date: String,
    /// 这条报价对应的加工方式(用户 2026-12-21: 零件库汇总各种加工方式的报价, BOM 按每个配置选的加工方式取价); 空 = 未定(哪种都可用)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub process: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub pn: String,
    #[serde(default)]
    pub name: String,
    /// 料号分类码(料号规则里的一段, 如 001 / 002 / 009)。
    #[serde(default)]
    pub category: String,
    /// BOM 模板列 id → 值(model / origin / unit / pcs_unit / flag …)。
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    #[serde(default)]
    pub suppliers: Vec<Supplier>,
    #[serde(default)]
    pub preferred: usize,
    /// 匹配: 模型里的名字别名、零件 key(几何指纹)。
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub keys: Vec<String>,
    /// 标准件规格 key(std_parts: "screw-cap M4x12" …): 指纹不同的同规格件(asset pack / 自己画的)也能建议到这条。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec: String,
    #[serde(default)]
    pub notes: String,
    /// 改号前用过的料号(旧表 / 旧 BOM 还写着它们; 搜索、导入、链接都认)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former: Vec<String>,
    /// B5: 版本记录(A01, A02 … B01; 最后一个 = 现行版)。只在外发时与 ECN 一起定版(见 part_revs)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revs: Vec<crate::part_match::Rev>,
}

/// 粘进来的链接: 淘宝 / 1688 等分享文字里带着别的字 → 只留网址; 没有网址就原样(去空格)。
pub fn clean_link(t: &str) -> String {
    let t = t.trim();
    let Some(i) = [t.find("https://"), t.find("http://")].into_iter().flatten().min() else { return t.to_string() };
    t[i..].split(|c: char| c.is_whitespace() || "，。；、「」『』【】《》（）\"<>".contains(c)).next().unwrap_or("").to_string()
}

impl Entry {
    /// 条目的标识: 有料号 = 料号; 还没给料号 = `sku:<供应商>:<供应商料号>`(首选供应商, 没有就第一个有 sku 的)。
    /// 库里的查找 / 更新 / 删除 / BOM 链接都按它; 以后补料号走"改料号"流程, 旧 key 记进 former, 链接仍认得。
    pub fn key(&self) -> String {
        if !self.pn.trim().is_empty() {
            return self.pn.clone();
        }
        let s = self.suppliers.get(self.preferred).filter(|s| !s.sku.is_empty()).or_else(|| self.suppliers.iter().find(|s| !s.sku.is_empty()));
        s.map(|s| format!("sku:{}:{}", s.name, s.sku)).unwrap_or_default()
    }

    /// 首选供应商的供应商料号(表格列显示用)。
    pub fn sku(&self) -> &str {
        self.suppliers.get(self.preferred).filter(|s| !s.sku.is_empty()).or_else(|| self.suppliers.iter().find(|s| !s.sku.is_empty())).map(|s| s.sku.as_str()).unwrap_or("")
    }
}

/// 按名称 / 型号 / 材料 / 来源猜类型码(关键词表; 先认工具、耗材, 再认具体件类, 最后按材料分塑胶 / 金属)。认不出 → None。
pub fn guess_category(name: &str, model: &str, material: &str, origin: &str) -> Option<&'static str> {
    let s = format!("{name} {model}").to_lowercase();
    const RULES: [(&str, &[&str]); 7] = [
        ("009", &["电钻", "批头", "手钻", "手捻钻", "螺丝刀", "攻丝", "电子秤", "锉刀", "老虎夹", "扳手", "钳子", "卡尺", "游标", "量具", "工具"]),
        ("008", &["砂纸", "抛光", "搅拌棒", "胶带", "标签", "包装", "胶水", "手套", "耗材"]),
        ("003", &["橡胶", "硅胶", "密封", "胶塞", "脚垫", "o型圈", "防震垫"]),
        ("007", &["快速夹", "夹钳", "合页", "铰链", "搭扣", "浮动接头", "气缸", "柱塞", "把手", "拉手", "磁铁", "脚轮"]),
        ("005", &["轴承", "光轴", "钢珠", "钢球", "轴套", "导轨", "滑块", "丝杆", "同步带", "同步轮", "齿轮", "联轴器"]),
        ("004", &["螺丝", "螺钉", "螺栓", "螺母", "垫片", "垫圈", "销", "卡簧", "挡圈", "铆钉", "钢丝圈"]),
        ("006", &["线缆", "电线", "导线", "连接器", "端子", "传感器", "pcb", "电机", "开关", "电源"]),
    ];
    if let Some((c, _)) = RULES.iter().find(|(_, ks)| ks.iter().any(|k| s.contains(k))) {
        return Some(c);
    }
    if origin.contains("采购") || origin.to_lowercase().contains("purchas") {
        return Some("007");
    }
    material_category(material)
}

/// 料号规则(用户 2026-11-15): 前三位 = 项目编号(904 = OYM; 每个文档在 BOM 里设自己的项目编号, 这里是默认值),
/// 中间三位 = 类型, 后三位 = 序号。分类: 码 → 说明(001 塑胶非金属 / 002 金属 / 009 配件工具 由用户定, 其余为建议, 可在 library.json 里改)。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PnRule {
    pub prefix: String,
    pub digits: usize,
    pub categories: BTreeMap<String, String>,
    /// 工具 / 耗材(C-9xxx)不属于某个项目, 用这个公共项目编号(用户 2026-12-18: MLX00000-C-9xxx)。
    #[serde(default = "default_tools_project")]
    pub tools_project: String,
    /// 改过名的分类: 旧名 → 码(文档里存的旧类型名照样认; 用户 2026-12-21 在零件库里改分类名)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub renamed: BTreeMap<String, String>,
}

fn default_tools_project() -> String {
    "MLX00000".into()
}

impl Default for PnRule {
    fn default() -> Self {
        let c: BTreeMap<String, String> = [
            // 用户 2026-12-21 在 OYM 模板里定的短名(原来的括号说明太啰嗦)
            ("001", "塑胶 / 非金属件"),
            ("002", "五金件"),
            ("003", "橡胶 / 硅胶 / 密封件"),
            ("004", "标准紧固件"),
            ("005", "传动 / 导向件"),
            ("006", "电子电气"),
            ("007", "外购组件"),
            ("008", "包装 / 标签 / 耗材"),
            ("009", "配件工具"),
            ("010", PCBA_CATEGORY),
            ("011", OTHER_STD_CATEGORY),
            ("012", SEMI_CATEGORY),
            ("013", FINISHED_CATEGORY),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        PnRule { prefix: "904".into(), digits: 3, categories: c, tools_project: default_tools_project(), renamed: BTreeMap::new() }
    }
}

/// PCBA 分类的说明(用户 2026-12-16: PCBA 是一个零件类型; 组标成 PCBA 后整组一个料号)。
pub const PCBA_CATEGORY: &str = "PCBA";
/// 用户 2026-12-21 与 OYM 模板的类型合并后新加的三类: 其他标品(区别于紧固件等标品)、半成品、成品。
pub const OTHER_STD_CATEGORY: &str = "其他标品";
pub const SEMI_CATEGORY: &str = "半成品";
pub const FINISHED_CATEGORY: &str = "成品";

impl PnRule {
    /// 补上 011 其他标品 / 012 半成品 / 013 成品(码空着、表里也还没有这个名字时)。返回是否补了。
    pub fn ensure_merged_types(&mut self) -> bool {
        let mut changed = false;
        for (code, name) in [("011", OTHER_STD_CATEGORY), ("012", SEMI_CATEGORY), ("013", FINISHED_CATEGORY)] {
            if !self.categories.contains_key(code) && !self.categories.values().any(|v| v == name) {
                self.categories.insert(code.into(), name.into());
                changed = true;
            }
        }
        changed
    }

    /// 分类改名(旧名记进 renamed, 文档里存的旧名照样认)。名字空 / 和别的分类重名 → 错。
    pub fn rename_category(&mut self, code: &str, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(pla_bridge::t!("分类名不能为空", "The category name cannot be empty"));
        }
        if self.categories.iter().any(|(k, v)| k != code && v == name) {
            return Err(pla_bridge::t!("已经有叫「{name}」的分类", "A category named {name} already exists"));
        }
        let Some(old) = self.categories.get(code).cloned() else { return Err(format!("no category {code}")) };
        if old != name {
            self.renamed.retain(|k, _| k != name);
            self.renamed.insert(old, code.to_string());
            self.categories.insert(code.to_string(), name.to_string());
        }
        Ok(())
    }

    /// 新加一个分类(第一个空着的码, 从 001 起)。返回码。
    pub fn add_category(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(pla_bridge::t!("分类名不能为空", "The category name cannot be empty"));
        }
        if self.categories.values().any(|v| v == name) {
            return Err(pla_bridge::t!("已经有叫「{name}」的分类", "A category named {name} already exists"));
        }
        let code = (1..1000).map(|n| format!("{n:03}")).find(|c| !self.categories.contains_key(c)).ok_or("no free category code")?;
        self.categories.insert(code.clone(), name.to_string());
        Ok(code)
    }

    /// PCBA 的类型码: 说明里带 PCBA 的那个(用户的表可能改过码)。
    pub fn pcba_code(&self) -> String {
        self.categories.iter().find(|(_, v)| v.to_lowercase().contains("pcba")).map(|(k, _)| k.clone()).unwrap_or_else(|| "010".into())
    }

    /// 没有 PCBA 分类就补一个(用第一个空着的码, 从 010 起)。返回是否补了。
    pub fn ensure_pcba(&mut self) -> bool {
        if self.categories.values().any(|v| v.to_lowercase().contains("pcba")) {
            return false;
        }
        let code = (10..1000).map(|n| format!("{n:03}")).find(|c| !self.categories.contains_key(c)).unwrap_or_else(|| "010".into());
        self.categories.insert(code, PCBA_CATEGORY.into());
        true
    }
}

/// 料号的类型字母(用户 2026-12-18, MLX40900 编号规则 + proposal):
/// P 零件 / A 装配 / E 电子组件(PCBA) / C 标准件、外购件 / S 半成品装配(装配过程中逐站追踪) / J JIG(治具总成与治具自制件)。
pub const PN_TYPES: [(char, &str); 6] = [
    ('P', "Part 零件"),
    ('A', "Assembly 装配"),
    ('E', "Electronic assembly 电子组件"),
    ('C', "standard Component 标准件 / 外购件"),
    ('S', "Semi-assembly 半成品装配"),
    ('J', "JIG 治具(总成 + 自制件)"),
];

/// 产品文档的号段(后四位的千位): 0 通用 / 1 拇指 / 2 食指 / 3 小指。
pub const PRODUCT_SERIES: [(u32, &str); 4] = [(0, "0xxx 通用"), (1, "1xxx 拇指 Thumb"), (2, "2xxx 食指 Index"), (3, "3xxx 小指 Pinky")];

/// 给料号用的文档上下文(每个文档在 BOM 里设: 项目名 / 项目编号 / 文档类型 / 号段)。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PnCtx {
    /// 项目编号, 如 MLX40900; 旧式纯数字前缀(904)= 老规则。
    pub project: String,
    /// true = JIG 文档(自制件走 J, 后四位按 1xxx 塑胶 / 2xxx 金属, 同 OYM testbed BOM)。
    pub jig: bool,
    /// 产品文档的号段(千位, 见 PRODUCT_SERIES)。
    pub series: u32,
}

/// 新式料号 `<项目>-<类型>-<4 位>` 拆开: (项目, 类型字母, 数字)。
pub fn parse_typed(pn: &str) -> Option<(&str, char, u32)> {
    let (rest, num) = pn.rsplit_once('-')?;
    let (proj, t) = rest.rsplit_once('-')?;
    let mut tc = t.chars();
    let c = tc.next()?;
    if tc.next().is_some() || proj.is_empty() || num.len() != 4 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((proj, c, num.parse().ok()?))
}

/// 项目编号是新式的(含字母, 如 MLX40900)→ 用 `<项目>-<类型>-<4 位>`; 纯数字(904)→ 老规则。
pub fn is_typed_project(project: &str) -> bool {
    project.chars().any(|c| c.is_ascii_alphabetic())
}

/// 按零件分类 + 文档上下文定 (类型字母, 千位号段):
/// PCBA → E + 文档号段; 工具 / 耗材(008 / 009)→ C + 9; 其它外购(003–007)→ C + 0(标准件, 与图纸 C-000x 一致);
/// 自制件(001 / 002 / 认不出): JIG 文档 → J + 1(塑胶)/ 2(金属); 产品文档 → P + 文档号段。
pub fn pn_class(category: &str, pcba_code: &str, ctx: &PnCtx) -> (char, u32) {
    match category {
        c if c == pcba_code => ('E', ctx.series),
        "008" | "009" => ('C', 9),
        "003" | "004" | "005" | "006" | "007" | "011" => ('C', 0),
        // 半成品 / 成品(用户 2026-12-21 合并进类型): S 半成品装配 / A 装配
        "012" => ('S', ctx.series),
        "013" => ('A', ctx.series),
        "002" if ctx.jig => ('J', 2),
        _ if ctx.jig => ('J', 1),
        _ => ('P', ctx.series),
    }
}

/// 一组料号里出现不止一次的(空的不算): BOM / 零件库表格高亮用。
pub fn duplicates<'a>(pns: impl IntoIterator<Item = &'a str>) -> std::collections::HashSet<String> {
    let mut seen = std::collections::HashSet::new();
    let mut dup = std::collections::HashSet::new();
    for p in pns.into_iter().map(str::trim).filter(|p| !p.is_empty()) {
        if !seen.insert(p.to_string()) {
            dup.insert(p.to_string());
        }
    }
    dup
}

/// 名字像 PCBA(电路板组件)。
pub fn looks_pcba(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("pcba") || n.contains("电路板组件") || n.contains("线路板组件")
}

/// 由材料名猜类型码(导入时的一致性检查、存入库时给分类; 不改已有料号): 塑胶 → 001, 金属 → 002, 认不出 → None。
pub fn material_category(material: &str) -> Option<&'static str> {
    let m = material.to_lowercase();
    const METAL: [&str; 10] = ["钢", "铝", "铜", "铁", "钛", "不锈", "steel", "alu", "brass", "6061"];
    const PLASTIC: [&str; 14] = ["pom", "pc", "abs", "pa6", "pa12", "尼龙", "电木", "塑", "pla", "petg", "树脂", "nylon", "peek", "亚克力"];
    if METAL.iter().any(|k| m.contains(k)) {
        Some("002")
    } else if PLASTIC.iter().any(|k| m.contains(k)) {
        Some("001")
    } else {
        None
    }
}

/// 导入报告。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportReport {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    /// (CSV 行号, 原因)
    pub skipped: Vec<(usize, String)>,
    /// 料号类型码与材料不一致: (料号, 材料, 料号里的类型码, 按材料应是)
    pub mismatched: Vec<(String, String, String, String)>,
    /// 表里重复料号的后一条给了新料号: (CSV 行号, 表里料号, 新料号)
    pub renumbered: Vec<(usize, String, String)>,
}

/// 解析 CSV(支持双引号包裹、引号转义、字段内换行)。
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.trim_start_matches('\u{feff}');
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            (true, '"') => quoted = false,
            (true, _) => cell.push(c),
            (false, '"') if cell.is_empty() => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut cell)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            (false, _) => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// 从现有 BOM 表(CSV, 如 OYM testbed BOM)导入零件库。表头行 = 同时含"名称"和"料号"列标题的那一行(前面的空行跳过);
/// 列按 BOM 模板的表头对到列 id(headers: 列 id → 表头文字)。每行有料号才导入: 新料号 → 新条目; 已有 → 非空字段覆盖、单价写进首选供应商。
/// 表里的料号也认库里条目的旧料号(former), 所以改号后再导同一张表不会重复建。
/// 同一个料号在表里出现两次且型号不同 → 后一个给新料号(旧号记进 former)并报告; 料号类型码与材料不符 → 只报告, 料号不改。
pub fn import_csv(lib: &mut Library, text: &str, headers: &[(String, String)]) -> ImportReport {
    let mut rep = ImportReport::default();
    let rows = parse_csv(text);
    let find_col = |row: &[String], h: &str| row.iter().position(|c| c.trim() == h);
    let header_of = |id: &str| headers.iter().find(|(i, _)| i == id).map(|(_, h)| h.clone()).unwrap_or_default();
    let (name_h, pn_h) = (header_of("name"), header_of("pn"));
    let Some(hr) = rows.iter().position(|r| find_col(r, &name_h).is_some() && find_col(r, &pn_h).is_some()) else {
        rep.skipped.push((0, format!("no header row with \"{name_h}\" and \"{pn_h}\"")));
        return rep;
    };
    let head = &rows[hr];
    let idx: BTreeMap<String, usize> = headers.iter().filter_map(|(id, h)| find_col(head, h).map(|i| (id.clone(), i))).collect();
    let get = |r: &[String], id: &str| idx.get(id).and_then(|&i| r.get(i)).map(|s| s.trim().to_string()).unwrap_or_default();
    // 只进库的字段(项目相关的 用途 / 套数 / 冗余系数 / 一套用量 不进库; 用途记进备注)
    const LIB_FIELDS: [&str; 6] = ["model", "origin", "pcs_unit", "unit", "flag", "material"];
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for (ri, r) in rows.iter().enumerate().skip(hr + 1) {
        let pn = get(r, "pn");
        let name = get(r, "name");
        if pn.is_empty() {
            if !name.is_empty() {
                rep.skipped.push((ri + 1, format!("{name}: no part number")));
            }
            continue;
        }
        let model = get(r, "model");
        let dup = match seen.get(&pn) {
            Some(prev) if *prev == model => continue,
            Some(_) => true,
            None => false,
        };
        seen.insert(pn.clone(), model.clone());
        // 认库里的条目: 现料号或旧料号 = 表里料号; 同料号多条时按型号分
        let cands: Vec<&Entry> = lib.entries.iter().filter(|e| e.pn == pn || e.former.contains(&pn)).collect();
        let same_model = cands.iter().find(|e| e.fields.get("model").map(String::as_str).unwrap_or("") == model);
        let hit = same_model.or(if dup { None } else { cands.first() }).map(|e| (*e).clone());
        let existed = hit.is_some();
        let mut e = hit.unwrap_or_else(|| {
            if dup {
                // 表里同一料号给了两个不同零件 → 后一个给新料号(同项目, 按名称猜类型, 猜不出用原类型码)
                let n = pn.len().min(lib.pn_rule.prefix.len());
                let typ = guess_category(&name, &model, &get(r, "material"), &get(r, "origin")).map(str::to_string).unwrap_or_else(|| pn.get(n..n + 3).unwrap_or("").to_string());
                let new_pn = lib.auto_pn(&lib.ctx_of(&pn), &typ);
                rep.renumbered.push((ri + 1, pn.clone(), new_pn.clone()));
                Entry { pn: new_pn, category: typ, former: vec![pn.clone()], ..Default::default() }
            } else {
                Entry { pn: pn.clone(), ..Default::default() }
            }
        });
        let pn = e.pn.clone();
        if !name.is_empty() {
            e.name = name;
        }
        if e.category.is_empty() && parse_typed(&pn).is_none() && pn.len() >= lib.pn_rule.prefix.len() + 3 {
            e.category = pn[lib.pn_rule.prefix.len()..lib.pn_rule.prefix.len() + 3].to_string();
        }
        for f in LIB_FIELDS {
            let v = get(r, f);
            if !v.is_empty() {
                e.fields.insert(f.into(), v);
            }
        }
        let usage = get(r, "usage");
        if !usage.is_empty() && !e.notes.contains(&usage) {
            e.notes = if e.notes.is_empty() { usage } else { format!("{}; {usage}", e.notes) };
        }
        let price = get(r, "unit_price");
        if price.parse::<f64>().is_ok() {
            match e.suppliers.get_mut(e.preferred) {
                Some(s) if s.price != price => {
                    s.price = price;
                    s.date = today();
                }
                Some(_) => {}
                None => e.suppliers.push(Supplier { price, currency: "CNY".into(), date: today(), ..Default::default() }),
            }
        }
        let mat = e.fields.get("material").cloned().unwrap_or_default();
        if let Some(want) = material_category(&mat) {
            if !e.category.is_empty() && e.category != want && (e.category == "001" || e.category == "002") {
                rep.mismatched.push((pn.clone(), mat, e.category.clone(), want.to_string()));
            }
        }
        lib.upsert(e);
        if existed { rep.updated.push(pn) } else { rep.added.push(pn) }
    }
    rep
}

/// 组件类别(用户 2026-12-20: 标记的组 = 组件, 每条选类别 PCBA / 组件 / 模组, 类别可增删改)。
/// 整组一行、组里零件不单列、出图当外购; 类别决定备注列文字和存入零件库时的分类 / 料号类型。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KitKind {
    pub name: String,
    /// 存入零件库时的分类码(空 = PCBA 分类)。
    #[serde(default)]
    pub category: String,
    /// 新式料号的类型字母(E / C / A …; 空 = 按分类定, 见 pn_class)。
    #[serde(default)]
    pub pn_type: String,
    /// 新标记的组件默认是底层(BOM 里一行、不能展开; 2026-12-20 组件树)。None = 按名字: 模组可展开, 其余底层。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf: Option<bool>,
    /// 组件行「来源」列的默认值(含 采购 / 外购 = 外购组件, 一定是底层、出图当外购)。None = 按名字: 模组 自制, 其余 采购。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

impl KitKind {
    pub fn leaf_default(&self) -> bool {
        self.leaf.unwrap_or(self.name != "模组")
    }
    pub fn origin_default(&self) -> String {
        self.origin.clone().unwrap_or_else(|| if self.name == "模组" { "自制".into() } else { "采购".into() })
    }
}

/// 来源列的值算外购(采购 / 外购 / bought / purchased)。
pub fn origin_is_bought(o: &str) -> bool {
    let l = o.to_lowercase();
    o.contains("采购") || o.contains("外购") || l.contains("bought") || l.contains("purchas")
}

/// 老标记(没选过类别)算这个类别。
pub const KIT_DEFAULT: &str = "PCBA";

pub fn default_kit_kinds() -> Vec<KitKind> {
    vec![
        KitKind { name: "PCBA".into(), category: String::new(), pn_type: "E".into(), ..Default::default() },
        KitKind { name: "组件".into(), category: "007".into(), pn_type: "C".into(), ..Default::default() },
        KitKind { name: "模组".into(), category: String::new(), pn_type: "A".into(), ..Default::default() },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Library {
    #[serde(default)]
    pub pn_rule: PnRule,
    #[serde(default)]
    pub entries: Vec<Entry>,
    /// 组件类别表(所有文档共用)。
    #[serde(default = "default_kit_kinds")]
    pub kit_kinds: Vec<KitKind>,
    /// 单选列的候选(用户 2026-12-21: 候选以零件库为准, BOM 不再从模板读): BOM 列 id → 候选值。
    /// 类型列不在这里(= 分类表 pn_rule.categories)。模板里有、这里还没有的第一次自动收进来。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub choices: BTreeMap<String, Vec<String>>,
    /// 候选改过名: 列 id → 旧值 → 新值(文档里存的旧值照样认、显示成新值)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub choices_renamed: BTreeMap<String, BTreeMap<String, String>>,
}

impl Default for Library {
    fn default() -> Self {
        Library { pn_rule: PnRule::default(), entries: Vec::new(), kit_kinds: default_kit_kinds(), choices: BTreeMap::new(), choices_renamed: BTreeMap::new() }
    }
}

/// 零件库 choices 里供应商名单的键(BOM 供应商列不管列 id 叫什么都用它; 用户 2026-12-21: 供应商名单在零件库维护)。
/// 和外发的「供应商」(suppliers.json, 按加工类别分的发包对象)是两回事, 不合并。
pub const SUPPLIER_CHOICES: &str = "supplier";

impl Library {
    /// 还没有供应商名单 → 用报价里出现过的供应商名建一份(用得多的在前)。返回是否建了。
    pub fn ensure_supplier_choices(&mut self) -> bool {
        if self.choices.contains_key(SUPPLIER_CHOICES) {
            return false;
        }
        let mut n: BTreeMap<String, usize> = BTreeMap::new();
        for s in self.entries.iter().flat_map(|e| e.suppliers.iter()) {
            if !s.name.trim().is_empty() {
                *n.entry(s.name.trim().to_string()).or_default() += 1;
            }
        }
        let mut v: Vec<(String, usize)> = n.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.choices.insert(SUPPLIER_CHOICES.into(), v.into_iter().map(|(k, _)| k).collect());
        true
    }

    /// 供应商名单(零件库维护)。
    pub fn supplier_list(&self) -> Vec<String> {
        self.choices.get(SUPPLIER_CHOICES).cloned().unwrap_or_default()
    }

    /// 单选列的一个值 → 现在的写法(改过名的旧值换成新值; 别的原样)。
    pub fn choice_value(&self, col: &str, v: &str) -> String {
        let mut cur = v.trim().to_string();
        // 连着改过几次名也跟到底(防环: 最多跟 8 次)
        for _ in 0..8 {
            match self.choices_renamed.get(col).and_then(|m| m.get(&cur)) {
                Some(n) if *n != cur => cur = n.clone(),
                _ => break,
            }
        }
        cur
    }

    /// 改一列的候选表(新表 + 改名 [(旧, 新)])。改名会跟着改零件库里存的值(条目字段 / 报价的加工方式)并记进 choices_renamed。
    pub fn set_choices(&mut self, col: &str, list: Vec<String>, renames: &[(String, String)]) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        let list: Vec<String> = list.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        for v in &list {
            if !seen.insert(v.clone()) {
                return Err(pla_bridge::t!("候选「{v}」重复了", "Option {v} appears twice"));
            }
        }
        let is_sup = col == SUPPLIER_CHOICES;
        for (old, new) in renames.iter().filter(|(o, n)| o.trim() != n.trim() && !n.trim().is_empty()) {
            let (old, new) = (old.trim(), new.trim());
            let m = self.choices_renamed.entry(col.to_string()).or_default();
            m.remove(new);
            m.insert(old.to_string(), new.to_string());
            for e in self.entries.iter_mut() {
                let key = e.key();
                if e.fields.get(col).is_some_and(|x| x.trim() == old) {
                    e.fields.insert(col.to_string(), new.to_string());
                }
                for s in e.suppliers.iter_mut() {
                    if is_sup {
                        if s.name.trim() == old {
                            s.name = new.to_string();
                        }
                    } else if s.process.trim() == old {
                        s.process = new.to_string();
                    }
                }
                e.remember_key(&key);
            }
        }
        self.choices.insert(col.to_string(), list);
        Ok(())
    }
}

pub fn dir() -> PathBuf {
    crate::prefs::data_dir().join("parts-library")
}

fn path_in(dir: &Path) -> PathBuf {
    dir.join("library.json")
}

pub fn load_in(dir: &Path) -> Library {
    let mut lib: Library = std::fs::read_to_string(path_in(dir)).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default();
    // 早期默认分类表(001 代工 非金属 / 002 代工 金属 / 009 采购件)原样未改过 → 换成现在的默认表
    let old: [(&str, &str); 3] = [("001", "代工 非金属"), ("002", "代工 金属"), ("009", "采购件")];
    if lib.pn_rule.categories.len() == 3 && old.iter().all(|(k, v)| lib.pn_rule.categories.get(*k).map(String::as_str) == Some(*v)) {
        lib.pn_rule.categories = PnRule::default().categories;
    }
    lib.pn_rule.ensure_pcba();
    lib.pn_rule.ensure_merged_types();
    lib.ensure_supplier_choices();
    lib
}

pub fn save_in(dir: &Path, lib: &Library) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = path_in(dir);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(lib).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn mtime_in(dir: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path_in(dir)).and_then(|m| m.modified()).ok()
}

/// 今天(本地日期; Windows 用 GetLocalTime —— 用户在 UTC+8, 凌晨记成"昨天"会让人以为没出新图)。
pub fn today() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            ms: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(t: *mut SystemTime);
        }
        let mut t = SystemTime::default();
        // SAFETY: GetLocalTime 只写入调用方提供的 SYSTEMTIME 结构(8 个 u16, 与上面布局一致)。
        unsafe { GetLocalTime(&mut t) };
        if t.year > 0 {
            return format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
        }
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    // 1970-01-01 起的天数 → 公历(Howard Hinnant 算法)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

impl Library {
    pub fn kit_kind(&self, name: &str) -> Option<&KitKind> {
        self.kit_kinds.iter().find(|k| k.name == name)
    }

    /// 某类别组件存入库时的 (分类码, 料号): 分类空 = PCBA 分类; 类型字母有值且新式项目 → 按字母给号。
    pub fn kit_pn(&self, ctx: &PnCtx, kind: &str) -> (String, String) {
        let k = self.kit_kind(kind);
        let cat = k.map(|k| k.category.trim()).filter(|c| !c.is_empty()).map(str::to_string).unwrap_or_else(|| self.pn_rule.pcba_code());
        let p = if ctx.project.trim().is_empty() { self.pn_rule.prefix.trim() } else { ctx.project.trim() };
        let pn = match k.and_then(|k| k.pn_type.trim().chars().next()) {
            Some(t) if is_typed_project(p) => self.auto_pn_typed(ctx, t.to_ascii_uppercase()),
            _ => self.auto_pn(ctx, &cat),
        };
        (cat, pn)
    }

    /// 按 key 找(料号; 没料号的条目 = `sku:<供应商>:<供应商料号>`, 见 Entry::key)。
    pub fn find(&self, pn: &str) -> Option<&Entry> {
        if pn.is_empty() {
            return None;
        }
        self.entries.iter().find(|e| e.key() == pn)
    }

    pub fn find_mut(&mut self, pn: &str) -> Option<&mut Entry> {
        if pn.is_empty() {
            return None;
        }
        self.entries.iter_mut().find(|e| e.key() == pn)
    }

    /// 某供应商的某供应商料号对应的条目(标准件库导入时去重)。
    pub fn find_sku(&self, supplier: &str, sku: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.suppliers.iter().any(|s| s.name == supplier && s.sku == sku))
    }

    /// 某项目某分类的下一个料号(项目编号 + 分类 + 该组合已有最大序号 + 1, 补零到 digits 位); project 空 = 规则里的默认前缀。
    pub fn next_pn_for(&self, project: &str, category: &str) -> String {
        let p = if project.trim().is_empty() { self.pn_rule.prefix.as_str() } else { project.trim() };
        let head = format!("{p}{category}");
        let max = self.entries.iter().filter_map(|e| e.pn.strip_prefix(&head).and_then(|s| s.parse::<u64>().ok())).max().unwrap_or(0);
        format!("{head}{:0width$}", max + 1, width = self.pn_rule.digits)
    }

    /// 默认项目编号下某分类的下一个料号。
    pub fn next_pn(&self, category: &str) -> String {
        self.next_pn_for("", category)
    }

    /// 新式: `<项目>-<类型>-<千位号段><3 位序号>` 的下一个(该项目、类型、号段里已有最大 + 1; 旧号 former 也算占用)。
    pub fn next_typed(&self, project: &str, typ: char, series: u32) -> String {
        let lo = series * 1000;
        let max = self
            .entries
            .iter()
            .flat_map(|e| std::iter::once(e.pn.as_str()).chain(e.former.iter().map(String::as_str)))
            .filter_map(parse_typed)
            .filter(|(p, t, n)| *p == project && *t == typ && *n > lo && *n < lo + 1000)
            .map(|(_, _, n)| n)
            .max()
            .unwrap_or(lo);
        format!("{project}-{typ}-{:04}", (max + 1).min(lo + 999))
    }

    /// 按文档上下文 + 分类自动给号: 新式项目编号 → next_typed(类型 / 号段见 pn_class); 老式 → next_pn_for。
    pub fn auto_pn(&self, ctx: &PnCtx, category: &str) -> String {
        let p = if ctx.project.trim().is_empty() { self.pn_rule.prefix.trim() } else { ctx.project.trim() };
        if is_typed_project(p) {
            let (t, s) = pn_class(category, &self.pn_rule.pcba_code(), ctx);
            // 工具耗材走公共项目编号(MLX00000-C-9xxx)
            let p = if (t, s) == ('C', 9) && !self.pn_rule.tools_project.trim().is_empty() { self.pn_rule.tools_project.trim() } else { p };
            self.next_typed(p, t, s)
        } else {
            self.next_pn_for(p, category)
        }
    }

    /// 同项目、同类型、同号段的下一个(手动挑了类型字母时用, 如 S 半成品 / A 装配)。
    pub fn auto_pn_typed(&self, ctx: &PnCtx, typ: char) -> String {
        let p = if ctx.project.trim().is_empty() { self.pn_rule.prefix.trim() } else { ctx.project.trim() };
        let s = match typ {
            'J' | 'C' => 0,
            _ => ctx.series,
        };
        self.next_typed(p, typ, s)
    }

    /// 从已有料号反推它的上下文(改分类 / 导入重复号时按同项目重新给号)。
    pub fn ctx_of(&self, pn: &str) -> PnCtx {
        match parse_typed(pn) {
            // 公共工具号(MLX00000)不是项目: 改分类时回到默认项目编号
            Some((p, t, n)) => PnCtx { project: if p == self.pn_rule.tools_project { self.pn_rule.prefix.clone() } else { p.to_string() }, jig: t == 'J', series: if matches!(t, 'P' | 'A' | 'E' | 'S') { n / 1000 } else { 0 } },
            None => PnCtx { project: pn.get(..pn.len().min(self.pn_rule.prefix.len())).unwrap_or("").to_string(), ..Default::default() },
        }
    }

    /// 库里重复的料号(同一个号挂在两条上; 含"现料号 = 别条的旧号"不算)。
    pub fn duplicate_pns(&self) -> std::collections::HashSet<String> {
        duplicates(self.entries.iter().map(|e| e.pn.as_str()))
    }

    /// 建议链接: 零件 key 精确命中 > 标准件规格相同 > 名字等于别名 / 采购名 > 名字互相包含。返回料号。
    /// 规格认出来了但库里没有同规格 → 不再按名字猜(名字像、规格不同 = 不同物料, 如改了长度的螺钉)。
    pub fn suggest(&self, name: &str, key: &str, spec: Option<&str>) -> Option<String> {
        if let Some(e) = self.entries.iter().find(|e| e.keys.iter().any(|k| k == key)) {
            return Some(e.key());
        }
        if let Some(sp) = spec.filter(|s| !s.is_empty()) {
            return self.entries.iter().find(|e| e.spec == sp).map(|e| e.key());
        }
        let n = name.trim().to_lowercase();
        if n.is_empty() {
            return None;
        }
        if let Some(e) = self.entries.iter().find(|e| e.name.to_lowercase() == n || e.aliases.iter().any(|a| a.to_lowercase() == n)) {
            return Some(e.key());
        }
        self.entries
            .iter()
            .find(|e| {
                let en = e.name.to_lowercase();
                (!en.is_empty() && (en.contains(&n) || n.contains(&en))) || e.aliases.iter().any(|a| { let a = a.to_lowercase(); !a.is_empty() && (a.contains(&n) || n.contains(&a)) })
            })
            .map(|e| e.key())
    }

    /// 现料号(key)或旧料号命中的条目。
    pub fn find_any(&self, pn: &str) -> Option<&Entry> {
        self.find(pn).or_else(|| self.entries.iter().find(|e| e.former.iter().any(|f| f == pn)))
    }

    /// 改分类并按新分类重新编号(同项目编号, 该分类下一个序号); 旧料号记进 former。返回新料号; 分类没变或料号不存在 → None。
    /// 还没给料号的条目(标准件库)只改分类, 不给号, 返回 None。
    pub fn reclassify(&mut self, pn: &str, category: &str) -> Option<String> {
        let e = self.find(pn)?;
        if e.category == category {
            return None;
        }
        if e.pn.is_empty() {
            self.find_mut(pn)?.category = category.to_string();
            return None;
        }
        let new_pn = self.auto_pn(&self.ctx_of(pn), category);
        if parse_typed(pn).zip(parse_typed(&new_pn)).is_some_and(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2 / 1000 == b.2 / 1000) {
            // 新式料号: 类型字母和号段都没变(如 003 → 004 都是 C-0xxx)→ 只改分类, 不换号
            self.find_mut(pn)?.category = category.to_string();
            return None;
        }
        let e = self.find_mut(pn)?;
        e.former.push(pn.to_string());
        e.pn = new_pn.clone();
        e.category = category.to_string();
        self.entries.sort_by_key(|a| (a.pn.is_empty(), a.key()));
        Some(new_pn)
    }

    /// 新增或更新一条(按 key: 料号, 没料号按供应商料号)。有料号的排前面按料号排, 没料号的随后按 key 排。
    pub fn upsert(&mut self, e: Entry) {
        let k = e.key();
        match self.entries.iter_mut().find(|x| !k.is_empty() && x.key() == k) {
            Some(x) => *x = e,
            None => self.entries.push(e),
        }
        self.entries.sort_by_key(|a| (a.pn.is_empty(), a.key()));
    }

    pub fn remove(&mut self, pn: &str) {
        self.entries.retain(|e| e.key() != pn);
    }
}

impl Entry {
    /// 给 BOM 用的报价: 按 BOM 里选的(加工方式, 供应商)挑一条, 空 = 没选。唯一来源, 单价 / 供应商 / 默认链接都从它取。
    /// 选了的必须对上, 或者那条报价没写(加工方式未定 / 没写供应商); 对上的优先(供应商 > 加工方式), 再首选优先。
    /// 对不上 → None: 不拿别家的价充数。priced = 只要有价的。
    /// 采购链接不和供应商绑定(用户 2026-12-22): 只在挑中的那家、那个加工方式有好几条报价时, 用来认是哪一条。
    pub fn pick_quote(&self, process: &str, supplier: &str, link: &str, priced: bool) -> Option<usize> {
        // 0 = 对上 / 没选, 1 = 报价没写, None = 写的是别的
        let rank = |want: &str, have: &str| match (want.trim(), have.trim()) {
            ("", _) => Some(0),
            (w, h) if w == h => Some(0),
            (_, "") => Some(1),
            _ => None,
        };
        let ok = |s: &Supplier| !priced || !s.price.trim().is_empty();
        let base = self
            .suppliers
            .iter()
            .enumerate()
            .filter(|(_, s)| ok(s))
            .filter_map(|(i, s)| Some(((rank(supplier, &s.name)?, rank(process, &s.process)?, i != self.preferred, i), i)))
            .min()
            .map(|(_, i)| i)?;
        let b = &self.suppliers[base];
        self.same_quote(&b.name, &b.process, link).filter(|&i| ok(&self.suppliers[i])).or(Some(base))
    }

    /// 这家 + 这个加工方式 + 这个链接的那条(链接空 = None)。
    fn same_quote(&self, name: &str, process: &str, link: &str) -> Option<usize> {
        let l = link.trim();
        self.suppliers.iter().position(|s| !l.is_empty() && s.url.trim() == l && s.name.trim() == name.trim() && s.process.trim() == process.trim())
    }

    /// 库里有没有这家 / 这个链接在这个加工方式下的报价(空 = 不限; 加工方式未定的也算; 没填价也算)。
    pub fn has_quote(&self, process: &str, supplier: &str, link: &str) -> bool {
        let (p, n, l) = (process.trim(), supplier.trim(), link.trim());
        self.suppliers.iter().any(|s| (n.is_empty() || s.name.trim() == n) && (l.is_empty() || s.url.trim() == l) && (p.is_empty() || s.process.trim() == p || s.process.trim().is_empty()))
    }

    /// 把供应商 / 链接记进库: 给挑中的那条报价补上没写的; 它已经有别的链接 → 同一家新加一条(原有的都留着)。返回下标。
    pub fn attach_quote(&mut self, process: &str, supplier: &str, link: &str) -> usize {
        self.quote_slot(process, supplier, link, false)
    }

    /// 写单价用: 同 attach_quote, 但只写正好是这个加工方式的报价, 没有就新加。返回下标。
    pub fn price_slot(&mut self, process: &str, supplier: &str, link: &str) -> usize {
        self.quote_slot(process, supplier, link, true)
    }

    fn quote_slot(&mut self, process: &str, supplier: &str, link: &str, exact: bool) -> usize {
        let same = |i: &usize| !exact || self.suppliers[*i].process.trim() == process.trim();
        let (priced, any) = (self.pick_quote(process, supplier, link, true), self.pick_quote(process, supplier, link, false));
        let base = priced.filter(same).or(any.filter(same));
        // 没选供应商 = 用着的那条报价的供应商(BOM 里显示的就是它)
        let name = if supplier.trim().is_empty() { priced.or(any).map(|i| self.suppliers[i].name.clone()).unwrap_or_default() } else { supplier.to_string() };
        if let Some(i) = self.same_quote(&name, process, link) {
            return i;
        }
        // 库里别处已经有这个链接(如别家的): 不往这家抄
        let link = if self.has_quote("", "", link) { "" } else { link.trim() };
        let i = base.filter(|&i| link.is_empty() || self.suppliers[i].url.trim().is_empty());
        self.fill_quote(i, process, &name, link)
    }

    /// 标识变了(没料号的条目 = sku:<供应商>:<料号>, 改供应商名会变)→ 旧标识记进 former, BOM 里的链接照样认。
    fn remember_key(&mut self, old: &str) {
        if !old.is_empty() && self.key() != old && !self.former.iter().any(|f| f == old) {
            self.former.push(old.to_string());
        }
    }

    fn fill_quote(&mut self, i: Option<usize>, process: &str, supplier: &str, link: &str) -> usize {
        let key = self.key();
        let i = i.unwrap_or_else(|| {
            self.suppliers.push(Supplier { currency: "CNY".into(), process: process.trim().to_string(), date: today(), ..Default::default() });
            if self.suppliers.len() == 1 {
                self.preferred = 0;
            }
            self.suppliers.len() - 1
        });
        let s = &mut self.suppliers[i];
        if !supplier.trim().is_empty() {
            s.name = supplier.trim().to_string();
        }
        if !link.trim().is_empty() {
            s.url = link.trim().to_string();
        }
        self.remember_key(&key);
        i
    }

    /// 带进 BOM 的字段: 自身字段 + name + pn + 首选供应商单价(列 id "unit_price")。
    pub fn bom_fields(&self) -> BTreeMap<String, String> {
        let mut f = self.fields.clone();
        f.insert("pn".into(), self.pn.clone());
        if !self.name.is_empty() {
            f.insert("name".into(), self.name.clone());
        }
        if let Some(s) = self.suppliers.get(self.preferred).or_else(|| self.suppliers.first()) {
            if !s.price.trim().is_empty() {
                f.insert("unit_price".into(), s.price.trim().to_string());
            }
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_pn_suggest_fields_roundtrip() {
        let mut lib = Library::default();
        assert_eq!(lib.next_pn("009"), "904009001");
        let mut e = Entry { pn: lib.next_pn("009"), name: "304不锈钢杯头内六角螺丝".into(), category: "009".into(), ..Default::default() };
        e.fields.insert("model".into(), "M4*14[50个]".into());
        e.fields.insert("origin".into(), "采购".into());
        e.fields.insert("pcs_unit".into(), "50".into());
        e.fields.insert("unit".into(), "包".into());
        e.suppliers.push(Supplier { name: "淘宝 A".into(), price: "6.1".into(), date: "2026-11-15".into(), ..Default::default() });
        e.suppliers.push(Supplier { name: "淘宝 B".into(), price: "5.8".into(), ..Default::default() });
        e.aliases.push("杯内六M4x14".into());
        e.keys.push("k-screw".into());
        lib.upsert(e);
        assert_eq!(lib.next_pn("009"), "904009002");
        assert_eq!(lib.next_pn("001"), "904001001");
        // 建议: key > 别名 > 包含
        assert_eq!(lib.suggest("whatever", "k-screw", None).as_deref(), Some("904009001"));
        assert_eq!(lib.suggest("杯内六M4x14", "x", None).as_deref(), Some("904009001"));
        assert_eq!(lib.suggest("杯内六M4x14 copy", "x", None).as_deref(), Some("904009001"));
        assert_eq!(lib.suggest("Base side", "x", None), None);
        // 规格层: 指纹不同、名字也不同, 规格相同 → 建议; 规格不同(改了长度)→ 不按名字瞎猜
        lib.find_mut("904009001").unwrap().spec = "screw-cap M4x14".into();
        assert_eq!(lib.suggest("Bolt (1)", "y", Some("screw-cap M4x14")).as_deref(), Some("904009001"));
        assert_eq!(lib.suggest("杯内六M4x14", "y", Some("screw-cap M4x20")), None);
        // 带进 BOM: 首选供应商的单价
        let f = lib.find("904009001").unwrap().bom_fields();
        assert_eq!((f["pn"].as_str(), f["unit_price"].as_str(), f["pcs_unit"].as_str()), ("904009001", "6.1", "50"));
        lib.find_mut("904009001").unwrap().preferred = 1;
        assert_eq!(lib.find("904009001").unwrap().bom_fields()["unit_price"], "5.8");
        // 落盘
        let d = std::env::temp_dir().join(format!("pla_parts_lib_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        save_in(&d, &lib).unwrap();
        // 读的时候补上供应商名单(从报价里建)
        lib.ensure_supplier_choices();
        assert_eq!(load_in(&d), lib);
        assert_eq!(today().len(), 10);
        let _ = std::fs::remove_dir_all(&d);
        // 其它项目编号
        assert_eq!(lib.next_pn_for("905", "001"), "905001001");
    }

    /// 手动: (可选)先按类型整理, 再把一份真实 BOM CSV 导入某个零件库目录。
    /// PLA_LIB_DIR=<dir> [PLA_RECLASS=<料号=类型,…|guess>] [PLA_IMPORT_CSV=<csv>] cargo test -p pla-ui --release --lib import_real_csv -- --ignored --nocapture
    /// PLA_RECLASS: guess = 按 guess_category; 也可写 "guess,904009011=008" 在猜测上逐条改。
    #[test]
    fn entries_without_pn_keyed_by_supplier_sku() {
        let mut lib = Library::default();
        let sup = |n: &str, sku: &str| Supplier { name: n.into(), sku: sku.into(), url: format!("https://x/{sku}"), ..Default::default() };
        lib.upsert(Entry { pn: "904004001".into(), name: "有号".into(), ..Default::default() });
        lib.upsert(Entry { name: "M4x10".into(), suppliers: vec![sup("嘉立创FA", "EDLA-S1-M4-L10")], ..Default::default() });
        lib.upsert(Entry { name: "M5x10".into(), suppliers: vec![sup("嘉立创FA", "EDLA-S1-M5-L10")], ..Default::default() });
        assert_eq!(lib.entries.len(), 3);
        // 有料号的排前面; 没料号的按 sku key
        assert_eq!(lib.entries[0].pn, "904004001");
        let k = "sku:嘉立创FA:EDLA-S1-M4-L10";
        assert_eq!(lib.find(k).map(|e| e.name.as_str()), Some("M4x10"));
        assert_eq!(lib.find(k).map(|e| e.sku()), Some("EDLA-S1-M4-L10"));
        assert!(lib.find("").is_none());
        assert!(lib.find_sku("嘉立创FA", "EDLA-S1-M5-L10").is_some());
        // 同 key 再存 = 更新, 不重复
        lib.upsert(Entry { name: "M4x10 改".into(), suppliers: vec![sup("嘉立创FA", "EDLA-S1-M4-L10")], ..Default::default() });
        assert_eq!(lib.entries.len(), 3);
        assert_eq!(lib.find(k).unwrap().name, "M4x10 改");
        // 改分类不给号
        assert_eq!(lib.reclassify(k, "004"), None);
        assert_eq!(lib.find(k).unwrap().category, "004");
        assert!(lib.find(k).unwrap().pn.is_empty());
        // 建议链接返回 key
        assert_eq!(lib.suggest("M4x10 改", "", None).as_deref(), Some(k));
        lib.remove(k);
        assert_eq!(lib.entries.len(), 2);
        // 存盘往返保留 sku / url
        let s = serde_json::to_string(&lib).unwrap();
        let back: Library = serde_json::from_str(&s).unwrap();
        assert_eq!(back.find("sku:嘉立创FA:EDLA-S1-M5-L10").unwrap().suppliers[0].url, "https://x/EDLA-S1-M5-L10");
    }

    #[test]
    #[ignore]
    fn import_real_csv() {
        let Ok(dir) = std::env::var("PLA_LIB_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let mut lib = load_in(&dir);
        if let Ok(spec) = std::env::var("PLA_RECLASS") {
            let mut plan: BTreeMap<String, String> = BTreeMap::new();
            for part in spec.split(',').map(str::trim) {
                if part == "guess" {
                    for e in &lib.entries {
                        let f = |k: &str| e.fields.get(k).cloned().unwrap_or_default();
                        if let Some(g) = guess_category(&e.name, &f("model"), &f("material"), &f("origin")) {
                            plan.insert(e.pn.clone(), g.to_string());
                        }
                    }
                } else if let Some((pn, c)) = part.split_once('=') {
                    plan.insert(pn.to_string(), c.to_string());
                }
            }
            for (pn, c) in &plan {
                if let Some(n) = lib.reclassify(pn, c) {
                    println!("{pn} -> {n}  {}", lib.find(&n).map(|e| e.name.as_str()).unwrap_or(""));
                }
            }
        }
        let Ok(csv) = std::env::var("PLA_IMPORT_CSV") else {
            save_in(&dir, &lib).unwrap();
            return;
        };
        let headers: Vec<(String, String)> = crate::bom_table::builtin().columns.iter().map(|c| (c.id.clone(), c.header.clone())).collect();
        let rep = import_csv(&mut lib, &std::fs::read_to_string(csv).unwrap(), &headers);
        save_in(&dir, &lib).unwrap();
        println!("added {:?} updated {}\nrenumbered {:?}\nskipped {:#?}\nmismatched {:#?}", rep.added, rep.updated.len(), rep.renumbered, rep.skipped, rep.mismatched);
    }

    #[test]
    fn import_oym_like_csv() {
        // 前面空行 + 表头 + 代工 / 采购行 + 同料号两次 + 带引号逗号的用途 + 一行类型码与材料不符(铝放在 001)
        let csv = "\u{feff},,,\r\n,,,\r\n,名称,料号,Column 16,型号,用途,材料,来源,一套用量,套数,总数量,冗余系数,pcs/unit,unit,unit quantity,unit price,total cost\r\n\
,Base down,904001001,,1,,电木,代工,1,5,5,1.2,1,pc,6,300,1800\r\n\
,big platform,904002001,,1,,铝合金6061,代工,1,5,5,1.2,1,pc,6,350,2100\r\n\
,odd plate,904001002,,1,,铝合金6061,代工,1,5,5,1.2,1,pc,6,50,300\r\n\
,304不锈钢杯头内六角螺丝,904009022,1,M3*12[100个],锁舌固定x2,,采购,6,5,30,1.2,100,包,1,7.3,7.3\r\n\
,304不锈钢杯头内六角螺丝,904009022,1,M4*18[50个],固定x4,,采购,8,5,40,1.2,50,包,1,7.3,7.3\r\n\
,304不锈钢杯头内六角螺丝,904009023,1,M4*14[50个],\"箱体前立面x7，箱体后立面x8, 光轴x2\",,采购,53,5,265,1.2,50,包,7,6.1,42.7\r\n\
,没有料号的行,,,,,,,,,,,,,,,\r\n,,,,,,,,,,,,,,,total,38169.1\r\n";
        let headers: Vec<(String, String)> = crate::bom_table::builtin().columns.iter().map(|c| (c.id.clone(), c.header.clone())).collect();
        let mut lib = Library::default();
        let rep = import_csv(&mut lib, csv, &headers);
        // 重复料号的 M4*18 → 按名称猜成 004 紧固件, 新号 904004001, 旧号记进 former
        assert_eq!(rep.added, vec!["904001001", "904002001", "904001002", "904009022", "904004001", "904009023"]);
        assert_eq!(rep.renumbered.iter().map(|r| (r.1.as_str(), r.2.as_str())).collect::<Vec<_>>(), vec![("904009022", "904004001")]);
        assert_eq!(lib.find("904004001").unwrap().fields["model"], "M4*18[50个]");
        assert_eq!(rep.skipped.len(), 1);
        assert!(rep.skipped[0].1.contains("没有料号的行"));
        assert_eq!(rep.mismatched, vec![("904001002".to_string(), "铝合金6061".to_string(), "001".to_string(), "002".to_string())]);
        let s = lib.find("904009023").unwrap();
        assert_eq!((s.category.as_str(), s.fields["model"].as_str(), s.fields["pcs_unit"].as_str(), s.fields["unit"].as_str()), ("009", "M4*14[50个]", "50", "包"));
        assert_eq!(s.bom_fields()["unit_price"], "6.1");
        assert!(s.notes.contains("光轴x2"), "带逗号的用途完整: {}", s.notes);
        assert_eq!(lib.find("904001001").unwrap().fields["material"], "电木");
        // 按类型重新编号: 旧号进 former, find_any 认旧号
        assert_eq!(lib.reclassify("904009023", "004").as_deref(), Some("904004002"));
        assert_eq!(lib.reclassify("904009022", "004").as_deref(), Some("904004003"));
        assert_eq!(lib.reclassify("904004003", "004"), None);
        assert_eq!(lib.find_any("904009023").unwrap().pn, "904004002");
        // 再导同一张表(还写着旧号): 全部是更新, 不重复建、不重复加供应商
        let rep2 = import_csv(&mut lib, csv, &headers);
        assert_eq!((rep2.added.len(), rep2.updated.len(), rep2.renumbered.len()), (0, 6, 0), "{rep2:?}");
        assert_eq!(lib.entries.len(), 6);
        assert_eq!(lib.find("904004002").unwrap().suppliers.len(), 1);
    }

    /// 一次性迁移(用户 2026-12-18): 904CCCNNN → MLX40900-T-NNNN。
    /// 001 → J-1NNN / 002 → J-2NNN(JIG 自制件, 后三位不变); 008 / 009 → C-9NNN(后三位取原 904009 号); 003–007 → C-0009 起(按原 904009 号排);
    /// 再按 PLA_MIGRATE_ADD 的 CSV(pn,name,category,model,material,origin,unit,pcs_unit,notes; pn = 具体号 或 C0 / J1 = 该号段下一个)加条目;
    /// 最后给标准件库(没料号的)按分类 + key 顺序给 C-0xxx, 旧 sku key 进 former。映射表写到 PLA_MIGRATE_MAP。
    /// PLA_LIB_DIR=<dir> PLA_MIGRATE_ADD=<csv> PLA_MIGRATE_MAP=<csv> cargo test -p pla-ui --release --lib migrate_mlx40900 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn migrate_mlx40900() {
        let Ok(dir) = std::env::var("PLA_LIB_DIR") else { return };
        let dir = PathBuf::from(dir);
        let mut lib = load_in(&dir);
        const P: &str = "MLX40900";
        let mut map: Vec<(String, String, String, String)> = Vec::new();
        let orig9 = |e: &Entry| e.former.iter().find(|f| f.starts_with("904009")).cloned().unwrap_or_else(|| e.pn.clone());
        let old_pns: Vec<String> = lib.entries.iter().filter(|e| e.pn.starts_with("904")).map(|e| e.pn.clone()).collect();
        // 旧号互相占用的 former(如 904001018 既是 tip CF10 的现号又记在一颗螺钉的旧号里)→ 去掉, 免得旧号认错条目
        for e in lib.entries.iter_mut() {
            let me = e.pn.clone();
            e.former.retain(|f| f == &me || !old_pns.contains(f));
        }
        let mut buy: Vec<usize> = Vec::new();
        for i in 0..lib.entries.len() {
            let e = &lib.entries[i];
            if !e.pn.starts_with("904") {
                continue;
            }
            let ser = &e.pn[e.pn.len() - 3..];
            let new = match e.category.as_str() {
                "001" => format!("{P}-J-1{ser}"),
                "002" => format!("{P}-J-2{ser}"),
                "008" | "009" => {
                    let o = orig9(e);
                    format!("{P}-C-9{}", &o[o.len() - 3..])
                }
                _ => {
                    buy.push(i);
                    continue;
                }
            };
            map.push((e.pn.clone(), new.clone(), e.name.clone(), e.fields.get("model").cloned().unwrap_or_default()));
            let e = &mut lib.entries[i];
            e.former.insert(0, std::mem::replace(&mut e.pn, new));
        }
        buy.sort_by_key(|&i| {
            let e = &lib.entries[i];
            let o = orig9(e);
            (if o.starts_with("904009") { o[6..].to_string() } else { "999".into() }, e.pn.clone())
        });
        for (n, i) in buy.into_iter().enumerate() {
            let new = format!("{P}-C-{:04}", 9 + n);
            let e = &mut lib.entries[i];
            map.push((e.pn.clone(), new.clone(), e.name.clone(), e.fields.get("model").cloned().unwrap_or_default()));
            e.former.insert(0, std::mem::replace(&mut e.pn, new));
        }
        // 新条目(产品三张装配图的 BOM + JIG 总成 + firmware JIG 的件)
        if let Ok(add) = std::env::var("PLA_MIGRATE_ADD") {
            let rows = parse_csv(&std::fs::read_to_string(add).unwrap());
            for r in rows.iter().skip(1).filter(|r| r.len() >= 2 && !r[1].trim().is_empty()) {
                let g = |i: usize| r.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
                let pn = match g(0).as_str() {
                    "C0" => lib.next_typed(P, 'C', 0),
                    "J1" => lib.next_typed(P, 'J', 1),
                    p => p.to_string(),
                };
                assert!(lib.find_any(&pn).is_none(), "{pn} already taken");
                let mut e = Entry { pn: pn.clone(), name: g(1), category: g(2), notes: g(8), ..Default::default() };
                for (k, i) in [("model", 3), ("material", 4), ("origin", 5), ("unit", 6), ("pcs_unit", 7)] {
                    if !g(i).is_empty() {
                        e.fields.insert(k.into(), g(i));
                    }
                }
                map.push((String::new(), pn, e.name.clone(), g(3)));
                lib.upsert(e);
            }
        }
        // 标准件库(还没料号的)
        let mut std_idx: Vec<usize> = (0..lib.entries.len()).filter(|&i| lib.entries[i].pn.is_empty()).collect();
        std_idx.sort_by_key(|&i| (lib.entries[i].category.clone(), lib.entries[i].key()));
        for i in std_idx {
            let new = lib.next_typed(P, 'C', 0);
            let e = &mut lib.entries[i];
            let old = e.key();
            map.push((old.clone(), new.clone(), e.name.clone(), e.fields.get("model").cloned().unwrap_or_default()));
            e.former.insert(0, old);
            e.pn = new;
        }
        lib.pn_rule.prefix = P.into();
        lib.entries.sort_by_key(|a| (a.pn.is_empty(), a.key()));
        let dups = lib.duplicate_pns();
        assert!(dups.is_empty(), "duplicates: {dups:?}");
        save_in(&dir, &lib).unwrap();
        if let Ok(out) = std::env::var("PLA_MIGRATE_MAP") {
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            let body: String = map.iter().map(|(o, n, nm, m)| format!("{},{},{},{}\r\n", q(o), q(n), q(nm), q(m))).collect();
            std::fs::write(out, format!("\u{feff}old,new,name,model\r\n{body}")).unwrap();
        }
        println!("entries {} · mapped {}", lib.entries.len(), map.len());
    }

    /// 一次性(用户 2026-12-18): 工具耗材 <项目>-C-9xxx → MLX00000-C-9xxx(后四位不变, 旧号进 former)。
    /// PLA_LIB_DIR=<dir> PLA_MIGRATE_MAP=<csv> cargo test -p pla-ui --release --lib retag_tools_mlx00000 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn retag_tools_mlx00000() {
        let Ok(dir) = std::env::var("PLA_LIB_DIR") else { return };
        let dir = PathBuf::from(dir);
        let mut lib = load_in(&dir);
        let tp = lib.pn_rule.tools_project.clone();
        let mut map = String::from("\u{feff}old,new,name\r\n");
        for e in lib.entries.iter_mut() {
            let Some((p, 'C', n)) = parse_typed(&e.pn) else { continue };
            if p == tp || n / 1000 != 9 {
                continue;
            }
            let new = format!("{tp}-C-{n:04}");
            map.push_str(&format!("{},{},\"{}\"\r\n", e.pn, new, e.name.replace('"', "\"\"")));
            e.former.insert(0, std::mem::replace(&mut e.pn, new));
        }
        lib.entries.sort_by_key(|a| (a.pn.is_empty(), a.key()));
        assert!(lib.duplicate_pns().is_empty());
        save_in(&dir, &lib).unwrap();
        if let Ok(out) = std::env::var("PLA_MIGRATE_MAP") {
            std::fs::write(out, &map).unwrap();
        }
        print!("{map}");
    }

    #[test]
    fn typed_pn_rule_mlx() {
        let mut lib = Library::default();
        let add = |lib: &mut Library, pn: &str, cat: &str| lib.upsert(Entry { pn: pn.into(), category: cat.into(), ..Default::default() });
        for (pn, c) in [("MLX40900-P-2001", "001"), ("MLX40900-P-2004", "001"), ("MLX40900-C-0008", "004"), ("MLX40900-E-2002", "010"), ("MLX40900-J-1019", "001"), ("MLX00000-C-9041", "009")] {
            add(&mut lib, pn, c);
        }
        assert_eq!(parse_typed("MLX40900-P-2004"), Some(("MLX40900", 'P', 2004)));
        assert_eq!(parse_typed("904001001"), None);
        let index = PnCtx { project: "MLX40900".into(), jig: false, series: 2 };
        let jig = PnCtx { project: "MLX40900".into(), jig: true, series: 0 };
        assert_eq!(lib.auto_pn(&index, "001"), "MLX40900-P-2005");
        assert_eq!(lib.auto_pn(&index, "010"), "MLX40900-E-2003");
        assert_eq!(lib.auto_pn(&index, "004"), "MLX40900-C-0009");
        assert_eq!(lib.auto_pn(&index, "009"), "MLX00000-C-9042");
        assert_eq!(lib.auto_pn(&jig, "008"), "MLX00000-C-9042");
        assert_eq!(lib.auto_pn(&PnCtx { series: 1, ..index.clone() }, "001"), "MLX40900-P-1001");
        assert_eq!(lib.auto_pn(&jig, "001"), "MLX40900-J-1020");
        assert_eq!(lib.auto_pn(&jig, "002"), "MLX40900-J-2001");
        assert_eq!(lib.auto_pn(&jig, "005"), "MLX40900-C-0009");
        assert_eq!(lib.auto_pn_typed(&index, 'S'), "MLX40900-S-2001");
        assert_eq!(lib.auto_pn_typed(&jig, 'J'), "MLX40900-J-0001");
        // 老式项目编号照旧
        assert_eq!(lib.auto_pn(&PnCtx { project: "904".into(), ..Default::default() }, "001"), "904001001");
        // 改分类: 同类型同号段只改分类; 跨号段换号, 旧号进 former 且不再被分配
        assert_eq!(lib.reclassify("MLX40900-C-0008", "005"), None);
        assert_eq!(lib.reclassify("MLX40900-J-1019", "002").as_deref(), Some("MLX40900-J-2001"));
        assert_eq!(lib.auto_pn(&jig, "001"), "MLX40900-J-1020");
        assert_eq!(lib.ctx_of("MLX40900-P-3002").series, 3);
        assert!(duplicates(["A", "B", "A", ""]).contains("A") && duplicates(["A", "B"]).is_empty());
    }

    #[test]
    fn kit_kinds_pick_category_and_type() {
        let lib = Library::default();
        assert_eq!(lib.kit_kinds.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), vec!["PCBA", "组件", "模组"]);
        let ctx = PnCtx { project: "MLX40900".into(), series: 2, ..Default::default() };
        assert_eq!(lib.kit_pn(&ctx, "PCBA"), ("010".to_string(), "MLX40900-E-2001".to_string()));
        assert_eq!(lib.kit_pn(&ctx, "组件"), ("007".to_string(), "MLX40900-C-0001".to_string()));
        assert_eq!(lib.kit_pn(&ctx, "模组"), ("010".to_string(), "MLX40900-A-2001".to_string()));
        // 删掉的 / 不认识的类别 → PCBA 分类
        assert_eq!(lib.kit_pn(&ctx, "旧类别").0, "010");
        // 老式项目编号: 按分类给号
        assert_eq!(lib.kit_pn(&PnCtx { project: "904".into(), ..Default::default() }, "组件").1, "904007001");
        // 老 library.json 没有 kit_kinds → 默认三个
        let old: Library = serde_json::from_str(r#"{"entries": []}"#).unwrap();
        assert_eq!(old.kit_kinds.len(), 3);
    }

    #[test]
    fn guess_types() {
        let g = |n: &str, m: &str| guess_category(n, m, "", "采购");
        assert_eq!(g("硅胶孔塞耐高温橡胶堵孔塞子", "Φ50"), Some("003"));
        assert_eq!(g("平头自攻螺丝", "M3*12"), Some("004"));
        assert_eq!(g("304不锈钢销轴平头带孔圆柱销", "M3x35"), Some("004"));
        assert_eq!(g("直线双切边法兰轴承 LMH", "LMH8UU"), Some("005"));
        assert_eq!(g("快速夹具固定器推紧器工装夹钳推拉式靠山", "305E"), Some("007"));
        assert_eq!(g("海绵抛光板砂纸打磨抛光块", ""), Some("008"));
        assert_eq!(g("德力西小型手捻钻", "手钻/螺丝刀套装"), Some("009"));
        assert_eq!(guess_category("Base down", "", "电木", "代工"), Some("001"));
        assert_eq!(guess_category("big platform", "", "铝合金6061", "代工"), Some("002"));
        assert_eq!(guess_category("bracket", "", "", "代工"), None);
    }
}
