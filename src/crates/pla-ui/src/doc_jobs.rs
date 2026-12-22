//! 按文档的作业逻辑(BOM 零件 / 零件身份迁移 / 出图方案 / 外发包), pla-ui 和后台作业(pla-mcp 的 background_*)共用 —— 唯一来源。
//! 用户 2026-11-18: 后台 Plasticity 实例也要能出图、扫 BOM、出外发包。这里只管数据(读写文档的 `.pla/…` 存档), 不碰界面 / CDP。

use crate::bom_table::{self, Edits, Row, Template};
use crate::drawing::{self, Prefs, Sheet, Sheets};
use crate::mcp_bridge::PartInfo;
use crate::parts_lib::{self, Library};
use crate::release::{self, PartSnap, Suppliers};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 一个零件: 标题栏字段(pn / name / material / finish / qty)、第一个实例(稳定 id, 名字)、摘要。
pub type Part = (BTreeMap<String, String>, (String, String), PartInfo);

/// 一个文档的作业状态(从存档读; pla-ui 里同样的东西放在界面状态里)。
pub struct DocState {
    pub key: String,
    pub tpl: Template,
    pub edits: Edits,
    pub lib: Library,
    pub suppliers: Suppliers,
    pub sheets: Sheets,
}

impl DocState {
    /// 按 pla-ui 的规则读: BOM 模板 = 本文档记住的那个(没有就模板目录里第一个, 再没有就内置)。
    pub fn load(key: &str) -> Self {
        let edits = bom_table::load_edits(key);
        let dir = bom_table::dir();
        let list = bom_table::list_in(&dir);
        let name = if !edits.template.is_empty() && list.contains(&edits.template) { edits.template.clone() } else { list.first().cloned().unwrap_or_default() };
        let mut tpl = if name.is_empty() { bom_table::builtin() } else { bom_table::load_in(&dir, &name).unwrap_or_else(|_| bom_table::builtin()) };
        let mut lib = parts_lib::load_in(&parts_lib::dir());
        // 单选列的候选以零件库为准(同 pla-ui): 模板里有、库里还没有的先收进库
        if bom_table::import_template_choices(&tpl, &mut lib) {
            let _ = parts_lib::save_in(&parts_lib::dir(), &lib);
        }
        bom_table::sync_lib_options(&mut tpl, &lib);
        DocState {
            key: key.to_string(),
            tpl,
            edits,
            lib,
            suppliers: Suppliers::load(),
            sheets: drawing::load_in(&drawing::dir(key)),
        }
    }
    pub fn save_sheets(&self) -> Result<(), String> {
        drawing::save_in(&drawing::dir(&self.key), &self.sheets)
    }
}

/// BOM「来源」列(id = origin)是人填的(本文档覆盖或零件库条目)就返回它; 默认值不算。
pub fn origin_override(r: &bom_table::Row, cols: &[bom_table::Col]) -> Option<String> {
    let i = cols.iter().position(|c| c.id == "origin")?;
    (r.overridden.get(i).copied().unwrap_or(false) || r.from_lib.get(i).copied().unwrap_or(false)).then(|| r.cells[i].trim().to_string())
}

/// 出图当外购组件的组(组名): 人标的外购组 + 标成 PCBA 的组的现在名字(装配图明细合成一行, 组里零件不出零件图)。
pub fn bought_groups(purchased: &[String], edits: &Edits, scan: &Value, lib: &Library) -> Vec<String> {
    let mut v = purchased.to_vec();
    // 只有外购组件(来源含 采购 / 外购); 代工 / 自制的组件里的零件照常出图
    for k in bom_table::kit_counts(scan, &edits.bought_marks(lib)) {
        // 每一份(含自动认出的同内容组)的组名都算外购
        for (_, name, _) in k.copies {
            if !v.contains(&name) {
                v.push(name);
            }
        }
        if !v.contains(&k.name) {
            v.push(k.name);
        }
    }
    v
}

/// BOM 扫描结果 → 零件(手填行除外; PCBA 组算一个外购零件)。
pub fn bom_parts(scan: &Value, tpl: &Template, edits: &Edits, lib: &Library, purchased: &[String]) -> Vec<Part> {
    let (rows, _) = bom_table::build(scan, tpl, edits, lib);
    let cols = &tpl.columns;
    let whole = drawing::import_is_whole_model(&scan["lines"]);
    let bought_groups = bought_groups(purchased, edits, scan, lib);
    let purchased = bought_groups.as_slice();
    let kset = bom_table::Kits::resolve(scan, &edits.bought_marks(lib));
    let kit_qty = bom_table::kit_counts_in(scan, &kset);
    let mut out = Vec::new();
    for r in rows.iter().filter(|r| !r.manual) {
        let get = |id: &str| cols.iter().position(|c| c.id == id).map(|i| r.cells[i].trim().to_string()).unwrap_or_default();
        let line = scan["lines"].as_array().into_iter().flatten().find(|l| l["key"].as_str() == Some(r.key.as_str()));
        let m = line.and_then(|l| l["members"].as_array()).and_then(|a| a.first());
        let member = m.map(|m| (m["id"].as_str().unwrap_or("").to_string(), m["name"].as_str().unwrap_or("").to_string())).unwrap_or_default();
        // PCBA 组的行: 数量 = 套数; 零件行: 组外剩下的
        let kit = r.key.strip_prefix(bom_table::GROUP_KEY);
        let qty = match kit {
            Some(k) => kit_qty.iter().find(|x| x.id == k).map(|x| x.qty).unwrap_or(1),
            None => line.map(|l| bom_table::qty_outside_kits(l, &kset)).unwrap_or(1),
        };
        let mut title = BTreeMap::new();
        for id in ["pn", "name", "material", "finish"] {
            let x = get(id);
            if !x.is_empty() {
                title.insert(id.to_string(), x);
            }
        }
        title.insert("qty".into(), qty.to_string());
        let name = if get("name").is_empty() { member.1.clone() } else { get("name") };
        let (b, std_) = drawing::bought_kind(origin_override(r, cols).as_deref(), line.map(|l| &l["members"]), purchased, whole, &name, &get("pn"));
        let bought = b || std_ || kit.is_some();
        let info = PartInfo { key: r.key.clone(), pn: get("pn"), name, qty, material: get("material"), supplier: release::process_of(edits, &r.key).to_string(), bought };
        out.push((title, member, info));
    }
    out
}

/// 零件身份迁移的结果: 改过几何的零件(key 变了、实体还是那个)把 BOM 填写 / 出图设置 / 版本记录跟过去。
#[derive(Debug, Default)]
pub struct Migrated {
    pub renames: Vec<(String, String)>,
    pub bom: usize,
    pub drawings: usize,
}

/// 存档里做零件身份迁移(读 → 改 → 写)。pla-ui 调完按需重读界面状态。
pub fn identity_migrate(key: &str, scan: &Value) -> Result<Migrated, String> {
    let dir = drawing::dir(key);
    let mut sheets = drawing::load_in(&dir);
    let mut ids = crate::identity::load(key);
    for s in sheets.sheets.iter().filter(|s| !drawing::is_asm(&s.key) && !s.member.is_empty()) {
        ids.entry(s.key.clone()).or_insert_with(|| vec![s.member.clone()]);
    }
    let renames = crate::identity::track(&mut ids, scan);
    crate::identity::save(key, &ids).map_err(|e| format!("saving part identities: {e}"))?;
    let mut m = Migrated { renames, ..Default::default() };
    if m.renames.is_empty() {
        return Ok(m);
    }
    let mut edits = bom_table::load_edits(key);
    let rroot = release::STORE.dir(key);
    let mut hist = release::History::load(&rroot);
    let mut hist_changed = false;
    for (old, new) in &m.renames {
        m.bom += usize::from(edits.rename_key(old, new));
        m.drawings += usize::from(sheets.rename_key(&dir, old, new));
        hist_changed |= hist.rename_key(old, new);
    }
    if hist_changed {
        hist.save(&rroot).map_err(|e| format!("saving the version history: {e}"))?;
    }
    if m.bom > 0 {
        bom_table::save_edits(key, &edits).map_err(|e| format!("saving BOM entries: {e}"))?;
    }
    if m.drawings > 0 {
        drawing::save_in(&dir, &sheets).map_err(|e| format!("saving drawing settings: {e}"))?;
    }
    Ok(m)
}

/// 外发快照: 当前全部零件(外发时存, 之后跟它比出变更)。
pub fn rel_snapshot(key: &str, parts: &[Part], sheets: &Sheets) -> BTreeMap<String, PartSnap> {
    let ids = crate::identity::load(key);
    parts
        .iter()
        .map(|(_, member, p)| {
            let sh = sheets.get(&p.key);
            let snap = PartSnap {
                pn: p.pn.clone(),
                name: p.name.clone(),
                qty: p.qty,
                material: p.material.clone(),
                supplier: p.supplier.clone(),
                ids: ids.get(&p.key).cloned().unwrap_or_else(|| if member.0.is_empty() { vec![] } else { vec![member.0.clone()] }),
                sheet: sh.map(release::sheet_hash).unwrap_or_default(),
                upload: sh.and_then(|s| s.uploaded.as_ref()).map(|u| format!("{} {}", u.file, u.date)).unwrap_or_default(),
                rev: String::new(),
            };
            (p.key.clone(), snap)
        })
        .collect()
}

/// 外发记录 + 料号定版(B5, 用户 2026-12-18: 只在外发时与 ECN 一起定版): 先算各零件这次的版本写进快照, 记外发(新外发冻结 ECN /
/// 同一批补发重算), 再把新版本写进零件库(说明取 ECN, 图纸只记路径)。返回 (R 版本, ECN 号, 写进库的 (料号, 版本))。
/// 不存盘: 调用方存 history / 零件库 / BOM 填写(清了待升版标记)。
#[allow(clippy::too_many_arguments)]
pub fn rel_record(
    hist: &mut release::History,
    mut snapshot: BTreeMap<String, PartSnap>,
    amend: bool,
    doc_key: &str,
    doc_label: &str,
    lib: &mut Library,
    edits: &mut Edits,
    sheets: &Sheets,
) -> (String, Option<String>, Vec<(String, String)>) {
    let amend = amend && hist.last().is_some();
    let ver = match hist.last() {
        Some(l) if amend => l.ver.clone(),
        _ => hist.next_ver(),
    };
    let src = format!("{doc_key}#{ver}");
    let plans = crate::part_revs::plan_release(lib, edits, snapshot.keys().map(String::as_str), &src);
    for p in &plans {
        if let Some(s) = snapshot.get_mut(&p.key) {
            s.rev = p.rev.clone();
        }
    }
    let date = parts_lib::today();
    let (ver, no) = hist.record(snapshot, &date, amend);
    let ecn = no.as_ref().and_then(|n| hist.ecns.iter().find(|e| &e.no == n));
    let label = match &no {
        Some(n) => format!("{doc_label} {ver} {n}"),
        None => format!("{doc_label} {ver}"),
    };
    let dir = drawing::dir(doc_key);
    let drawings: BTreeMap<String, String> = plans
        .iter()
        .filter_map(|p| {
            let s = sheets.get(&p.key)?;
            let f = match s.uploaded.as_ref().filter(|u| u.locked) {
                Some(u) => dir.join(&u.file),
                None => drawing::file(&dir, s, "pdf"),
            };
            Some((p.key.clone(), f.display().to_string()))
        })
        .collect();
    let revs = crate::part_revs::apply_release(lib, edits, &plans, ecn, &label, &src, &date, &drawings);
    (ver, no, revs)
}

/// 各家的包内容(按当前 BOM / 填写 / 图)+ 总 BOM 的 CSV。
pub fn rel_packs(key: &str, suppliers: &Suppliers, tpl: &Template, rows: &[Row], totals: &[String], edits: &Edits, sheets: &Sheets) -> (Vec<release::Pack>, String) {
    let ddir = drawing::dir(key);
    let mut packs = Vec::new();
    for s in &suppliers.list {
        let (h, t, keys) = release::supplier_table(s, tpl, rows, edits);
        if t.is_empty() {
            continue;
        }
        let mut files = Vec::new();
        let mut missing = Vec::new();
        for (k, row) in keys.iter().zip(&t) {
            let (f, m) = release::part_files(&ddir, sheets.get(k), &s.files);
            files.extend(f);
            if !m.is_empty() {
                missing.push((row.get(2).cloned().unwrap_or_default(), m));
            }
        }
        packs.push(release::Pack { supplier: s.clone(), csv: release::table_csv(&h, &t), files, missing });
    }
    (packs, bom_table::to_csv(tpl, rows, totals))
}

/// 零件第一次出图: 建一张图(图名 = 料号或名字, 重名加 -2…; 密度按材料猜); 已有的跟着 BOM 换实例。返回是否改了。
pub fn ensure_sheet(sheets: &mut Sheets, key: &str, title: &BTreeMap<String, String>, member: &(String, String)) -> bool {
    if sheets.get(key).is_none() {
        let want = drawing::base_name(title.get("pn").map(|s| s.as_str()).unwrap_or(""), title.get("name").map(|s| s.as_str()).unwrap_or(&member.1));
        let base = sheets.unique_base(key, &want);
        let mut s = Sheet::new(key, &base, &member.0, &member.1);
        s.density = title.get("material").and_then(|m| drawing::guess_density(m));
        sheets.upsert(s);
        return true;
    }
    if let Some(mut s) = sheets.get(key).cloned() {
        if !member.0.is_empty() && (s.member != member.0 || s.model_name != member.1) {
            s.member = member.0.clone();
            s.model_name = member.1.clone();
            sheets.upsert(s);
            return true;
        }
    }
    false
}

/// 一张零件图的编译输入: 偏好垫底 + BOM / 本图覆盖, 变更表(最近两条 ECN), 装配图记下的配合 → 写 spec.json, 返回它的路径。
pub fn write_part_spec(doc_key: &str, key: &str, sheets: &Sheets, prefs: &Prefs, bom_title: &BTreeMap<String, String>) -> Result<PathBuf, String> {
    let s = sheets.get(key).cloned().ok_or_else(|| format!("no sheet {key}"))?;
    let dir = drawing::dir(doc_key);
    let (title, mut run) = prefs.apply(&s, bom_title);
    run.title = title;
    let hist = release::History::load(&release::STORE.dir(doc_key));
    for (i, (no, desc, by, date)) in hist.rev_rows(key).into_iter().enumerate() {
        let r = i + 1;
        run.title.insert(format!("rev{r}_ecn"), no);
        run.title.insert(format!("rev{r}_desc"), desc);
        run.title.insert(format!("rev{r}_by"), by);
        run.title.insert(format!("rev{r}_date"), date);
    }
    let mut v = drawing::spec(&run, &dir, Some(&crate::dims::path(doc_key)));
    let fits: Vec<Value> = sheets.sheets.iter().filter(|a| drawing::is_asm(&a.key)).flat_map(|a| drawing::part_fits(&a.fits, key)).collect();
    if !fits.is_empty() {
        v["fits"] = serde_json::json!(fits);
    }
    let spec_file = drawing::file(&dir, &s, "spec.json");
    std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&spec_file, serde_json::to_vec_pretty(&v).unwrap_or_default())).map_err(|e| format!("writing the drawing spec: {e}"))?;
    Ok(spec_file)
}

/// B4: BOM 的一行存成零件库新条目(料号按规则自动给 —— 行里已有且库里没占用就用它; 字段 / 单价取这一行的当前值;
/// 记下零件 key 与模型名作匹配; 认出的标准件规格记进 spec)并链接到这一行; 已进库的字段不再作为文档覆盖重复保存。返回料号。不存盘。
pub fn lib_add_from_row(lib: &mut Library, edits: &mut Edits, tpl: &Template, row: &Row, model_name: &str) -> String {
    let kind = bom_table::row_kit_id(&row.key).map(|k| edits.kind_of(k));
    let en = lib_proposal(lib, &edits.pn_ctx(), tpl, row, model_name, kind);
    lib_commit(lib, edits, tpl, en, &row.key)
}

/// 零件库里出现过的供应商名(用得多的在前): 条目表单 / 扫描新零件的供应商下拉。
pub fn known_suppliers(lib: &Library, extra: &[String]) -> Vec<String> {
    let mut n: BTreeMap<String, usize> = BTreeMap::new();
    for e in &lib.entries {
        for s in &e.suppliers {
            let k = s.name.trim();
            if !k.is_empty() {
                *n.entry(k.to_string()).or_default() += 1;
            }
        }
    }
    for x in extra {
        if !x.trim().is_empty() {
            n.entry(x.trim().to_string()).or_default();
        }
    }
    let mut v: Vec<(String, usize)> = n.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().map(|(k, _)| k).collect()
}

/// 推荐供应商: 同类型条目里最常用的首选供应商(没有就空)。
pub fn suggest_supplier(lib: &Library, category: &str) -> Option<String> {
    let mut n: BTreeMap<String, usize> = BTreeMap::new();
    for e in lib.entries.iter().filter(|e| e.category == category) {
        if let Some(s) = e.suppliers.get(e.preferred).or_else(|| e.suppliers.first()) {
            if !s.name.trim().is_empty() {
                *n.entry(s.name.trim().to_string()).or_default() += 1;
            }
        }
    }
    n.into_iter().max_by_key(|(_, c)| *c).map(|(k, _)| k)
}

/// 一行 BOM → 建议的零件库条目(不改库): 料号按规则给、类型按名称 / 型号 / 材料 / 来源猜、字段取这一行、
/// 单价 + 推荐供应商(同类型最常用的)进供应商表、认出的标准件规格进 spec。
/// kit_kind = 组件行的类别(Edits::kind_of); 非组件行传 None。
pub fn lib_proposal(lib: &Library, ctx: &parts_lib::PnCtx, tpl: &Template, row: &Row, model_name: &str, kit_kind: Option<&str>) -> parts_lib::Entry {
    let cols = &tpl.columns;
    let get = |id: &str| cols.iter().position(|c| c.id == id).map(|i| row.cells[i].clone()).unwrap_or_default();
    let origin = get("origin");
    let pcba_code = lib.pn_rule.pcba_code();
    // 组件行: 分类 / 料号类型按它的类别(PCBA / 组件 / 模组 …)
    let kit = kit_kind.filter(|_| bom_table::row_kit_id(&row.key).is_some()).map(|k| lib.kit_pn(ctx, k));
    // 类型列手动选过(橙色)→ 按它; 只是模板默认值 → 照旧按名称 / 型号 / 材料猜
    let picked = tpl.role_col(bom_table::ROLE_TYPE).filter(|(i, _)| row.overridden.get(*i).copied().unwrap_or(false)).and_then(|(i, _)| bom_table::type_code(lib, &row.cells[i]));
    let category = match (&kit, &picked) {
        (_, Some(c)) => c.as_str(),
        (Some((c, _)), None) => c.as_str(),
        (None, None) if row.key.starts_with(bom_table::GROUP_KEY) || parts_lib::looks_pcba(&get("name")) => pcba_code.as_str(),
        (None, None) => parts_lib::guess_category(&get("name"), &get("model"), &get("material"), &origin).unwrap_or("001"),
    };
    let process = tpl.role_col(bom_table::ROLE_PROCESS).map(|(i, _)| row.cells[i].trim().to_string()).unwrap_or_default();
    let pn = if get("pn").trim().is_empty() || lib.find_any(get("pn").trim()).is_some() {
        kit.as_ref().map(|k| k.1.clone()).unwrap_or_else(|| lib.auto_pn(ctx, category))
    } else {
        get("pn").trim().to_string()
    };
    let mut en = parts_lib::Entry { pn, name: get("name"), category: category.into(), ..Default::default() };
    // 类型进 category、加工方式是每个 BOM 配置自己的(报价上注明), 都不当条目字段存
    for c in cols.iter().filter(|c| c.source.as_deref() == Some("field") && c.formula.is_none() && c.id != "pn" && c.id != "unit_price" && c.role != bom_table::ROLE_TYPE && !c.per_config()) {
        let v = get(&c.id);
        if !v.trim().is_empty() {
            en.fields.insert(c.id.clone(), v);
        }
    }
    let price = get("unit_price");
    let has_price = price.trim().parse::<f64>().is_ok_and(|p| p != 0.0);
    // 供应商: BOM 里填了就用它, 否则推荐同类型最常用的
    let picked_sup = tpl.role_col(bom_table::ROLE_SUPPLIER).map(|(i, _)| row.cells[i].trim().to_string()).unwrap_or_default();
    let sup = if picked_sup.is_empty() { suggest_supplier(lib, category).unwrap_or_default() } else { picked_sup };
    let url = tpl.role_col(bom_table::ROLE_LINK).map(|(i, _)| row.cells[i].trim().to_string()).unwrap_or_default();
    if has_price || !sup.is_empty() || !url.is_empty() {
        en.suppliers.push(parts_lib::Supplier { name: sup, url, price: if has_price { price } else { String::new() }, currency: "CNY".into(), date: parts_lib::today(), process: if has_price { process } else { String::new() }, ..Default::default() });
    }
    if !model_name.is_empty() && model_name != en.name {
        en.aliases.push(model_name.to_string());
    }
    // 虚拟组件的 id(@vk:n)只在本文档里有意义, 不当匹配用的零件 key 记进库
    if !row.manual && !row.key.starts_with(bom_table::VKIT_PREFIX) {
        en.keys.push(row.key.clone());
    }
    if let Some(sp) = &row.spec {
        en.spec = sp.key.clone();
        if en.fields.get("model").is_none_or(|m| m.trim().is_empty()) {
            en.fields.insert("model".into(), sp.text());
        }
    }
    en
}

/// 建议的条目存进库并链接到这一行(料号空了 / 被占了就重新给); 已进库的字段不再作为文档覆盖重复保存。返回料号。不存盘。
pub fn lib_commit(lib: &mut Library, edits: &mut Edits, tpl: &Template, mut en: parts_lib::Entry, row_key: &str) -> String {
    en.pn = en.pn.trim().to_string();
    if en.pn.is_empty() || lib.find_any(&en.pn).is_some() {
        en.pn = lib.auto_pn(&edits.pn_ctx(), &en.category);
    }
    en.suppliers.retain(|s| !s.name.trim().is_empty() || !s.price.trim().is_empty() || !s.url.trim().is_empty());
    let pn = en.pn.clone();
    lib.upsert(en);
    edits.links.insert(row_key.to_string(), pn.clone());
    // 进了库的去掉(字段 / 名称 / 料号 / 单价 / 类型); 本文档自己的(用途 / 套数)、加工方式(每个配置各自)、没进库的(如材料)留着
    let type_col = tpl.role_col(bom_table::ROLE_TYPE).map(|(_, c)| c.id.clone());
    let proc_col = tpl.role_col(bom_table::ROLE_PROCESS).map(|(_, c)| c.id.clone());
    let sup_col = tpl.role_col(bom_table::ROLE_SUPPLIER).map(|(_, c)| c.id.clone());
    let link_col = tpl.role_col(bom_table::ROLE_LINK).map(|(_, c)| c.id.clone());
    let en = lib.find(&pn).cloned().unwrap_or_default();
    if let Some(m) = edits.parts.get_mut(row_key) {
        m.retain(|k, _| k == "usage" || k == "sets" || Some(k) == proc_col.as_ref() || !(en.fields.contains_key(k) || matches!(k.as_str(), "name" | "pn" | "unit_price") || Some(k) == type_col.as_ref() || Some(k) == sup_col.as_ref() || Some(k) == link_col.as_ref()));
        if m.is_empty() {
            edits.parts.remove(row_key);
        }
    }
    pn
}

/// 能写回零件库的列: 名称、材料、单价(按加工方式记成报价)、类型(→ 分类)、模板里来源 = 字段的普通列;
/// 料号(改号走零件库)、公式列、本文档自己的用途 / 套数、每个 BOM 配置各自的加工方式不算。
/// 供应商 / 采购链接: 零件库里还没有这样的报价时才算, 见 writeback_diff。
fn writeback_col(c: &bom_table::Col) -> bool {
    c.formula.is_none()
        && c.role != bom_table::ROLE_PROCESS
        && !matches!(c.id.as_str(), "pn" | "usage" | "sets")
        && (c.id == "name" || c.id == "unit_price" || matches!(c.source.as_deref(), Some("field") | Some("name") | Some("material")))
}

/// 一行当前的加工方式(模板没有加工方式列 = 空)。
pub fn row_process(tpl: &Template, row: &Row) -> String {
    tpl.role_col(bom_table::ROLE_PROCESS).and_then(|(i, _)| row.cells.get(i)).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// 一行里选的供应商 / 采购链接(没选 = 空; 显示的是报价带出来的也算没选)。
pub fn row_choice(tpl: &Template, row: &Row, role: &str) -> String {
    tpl.role_col(role).filter(|(i, _)| row.overridden.get(*i).copied().unwrap_or(false)).and_then(|(i, _)| row.cells.get(i)).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// 已链接的一行: 本文档改过(橙色覆盖)、和零件库不一样的格 → [(列 id, 列名, 库里的值, 本文档的值)](用户 2026-12-20)。
pub fn writeback_diff(lib: &Library, tpl: &Template, row: &Row) -> Vec<(String, String, String, String)> {
    let Some(en) = row.link.as_deref().and_then(|pn| lib.find_any(pn)) else { return Vec::new() };
    let process = row_process(tpl, row);
    let (sup, link) = (row_choice(tpl, row, bom_table::ROLE_SUPPLIER), row_choice(tpl, row, bom_table::ROLE_LINK));
    let libf = bom_table::lib_values(lib, tpl, en, &process, &sup, &link);
    // 没在 BOM 里选时库给的供应商 / 链接(对照用)
    let lib_default = bom_table::lib_values(lib, tpl, en, &process, "", "");
    tpl.columns
        .iter()
        .enumerate()
        .filter(|(i, c)| row.overridden.get(*i).copied().unwrap_or(false) && writeback_col(c))
        .filter_map(|(i, c)| {
            let id = if c.source.as_deref() == Some("name") { "name" } else { c.id.as_str() };
            let old = libf.get(id).cloned().unwrap_or_default();
            let new = row.cells[i].trim().to_string();
            // 供应商 / 采购链接是每个 BOM 配置各自选的: 库里已经有这家 / 这个链接的报价就不用写
            if c.per_config() {
                let known = if c.role == bom_table::ROLE_LINK { en.has_quote("", "", &new) } else { en.has_quote(&process, &new, "") };
                return (!new.is_empty() && !known).then(|| (c.id.clone(), c.header.clone(), lib_default.get(id).cloned().unwrap_or_default(), new));
            }
            (old.trim() != new).then(|| (c.id.clone(), c.header.clone(), old, new))
        })
        .collect()
}

/// 把一个值写进零件库条目的某一列(名称 / 类型 → 分类 / 单价、供应商、采购链接 → 报价 / 其它 → 字段)。
/// (process, supplier, link) = 这一行在 BOM 里选的, 决定写哪条报价。
fn set_entry_value(lib: &mut Library, tpl: &Template, cur: &str, id: &str, new: &str, (process, supplier, link): (&str, &str, &str)) -> Result<(), String> {
    let col = tpl.columns.iter().find(|c| c.id == id);
    let code = if col.is_some_and(|c| c.role == bom_table::ROLE_TYPE) {
        Some(bom_table::type_code(lib, new).ok_or_else(|| pla_bridge::t!("类型「{new}」不在零件库的分类表里", "Type {new} is not in the library's categories"))?)
    } else {
        None
    };
    let en = lib.find_mut(cur).ok_or_else(|| pla_bridge::t!("零件库里没有 {cur}", "{cur} is not in the parts library"))?;
    let is_name = id == "name" || col.is_some_and(|c| c.source.as_deref() == Some("name"));
    if let Some(code) = code {
        en.category = code;
    } else if is_name {
        en.name = new.to_string();
    } else if col.is_some_and(|c| c.role == bom_table::ROLE_SUPPLIER) {
        en.attach_quote(process, supplier, "");
    } else if col.is_some_and(|c| c.role == bom_table::ROLE_LINK) {
        en.attach_quote(process, supplier, link);
    } else if id == "unit_price" {
        let i = en.price_slot(process, supplier, link);
        en.suppliers[i].price = new.to_string();
        en.suppliers[i].date = parts_lib::today();
    } else if new.is_empty() {
        en.fields.remove(id);
    } else {
        en.fields.insert(id.to_string(), new.to_string());
    }
    Ok(())
}

/// 一行当前的加工方式(按编辑数据算, 同 fill_row: 当前 BOM 配置选的 > 本文档的 > 文档默认 > 模板默认)。
pub fn edits_process(edits: &Edits, tpl: &Template, row_key: &str) -> String {
    let Some((_, c)) = tpl.role_col(bom_table::ROLE_PROCESS) else { return String::new() };
    edits
        .config()
        .and_then(|cf| cf.cells.get(row_key))
        .and_then(|m| m.get(&c.id))
        .or_else(|| edits.parts.get(row_key).and_then(|m| m.get(&c.id)))
        .or_else(|| edits.defaults.get(&c.id))
        .or(c.default.as_ref())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 一行选的供应商 / 采购链接(当前 BOM 配置选的 > 本文档的; 没选 = 空), 同 fill_row。
pub fn edits_choice(lib: &Library, edits: &Edits, tpl: &Template, row_key: &str, role: &str) -> String {
    let Some((_, c)) = tpl.role_col(role) else { return String::new() };
    edits
        .config()
        .and_then(|cf| cf.cells.get(row_key))
        .and_then(|m| m.get(&c.id))
        .or_else(|| edits.parts.get(row_key).and_then(|m| m.get(&c.id)))
        .map(|s| lib.choice_value(bom_table::choice_key(c), s))
        .unwrap_or_default()
}

/// 把一行的改动写进零件库条目, 并去掉本文档里对应的覆盖(之后这些格显示库里的值)。单价记到这一行供应商 + 链接 + 加工方式的报价上;
/// 选的供应商 / 链接留在 BOM 里(每个配置各自的选择)。
/// 返回写了几项。不存盘。
pub fn writeback_apply(lib: &mut Library, edits: &mut Edits, tpl: &Template, row_key: &str, pn: &str, changes: &[(String, String, String, String)]) -> Result<usize, String> {
    let process = edits_process(edits, tpl, row_key);
    let process = process.as_str();
    let supplier = edits_choice(lib, edits, tpl, row_key, bom_table::ROLE_SUPPLIER);
    let link = edits_choice(lib, edits, tpl, row_key, bom_table::ROLE_LINK);
    let keep = |id: &str| tpl.columns.iter().any(|c| c.id == id && c.per_config());
    for (id, _, _, new) in changes {
        // 每次重新认: 补上供应商名可能换了条目标识(没料号的), 旧标识照样认得
        let cur = lib.find_any(pn).map(|e| e.key()).ok_or_else(|| pla_bridge::t!("零件库里没有 {pn}", "{pn} is not in the parts library"))?;
        set_entry_value(lib, tpl, &cur, id, new, (process, &supplier, &link))?;
        if let Some(m) = edits.parts.get_mut(row_key).filter(|_| !keep(id)) {
            m.remove(id);
        }
    }
    if edits.parts.get(row_key).is_some_and(|m| m.is_empty()) {
        edits.parts.remove(row_key);
    }
    Ok(changes.len())
}

/// 改一格写到哪了。
#[derive(Debug, Clone, PartialEq)]
pub enum CellTarget {
    /// 本文档(覆盖 / 手动行)。
    Doc,
    /// 当前 BOM 配置(加工方式 / 供应商 / 采购链接; 模型视图 = 本文档的默认)。
    Config,
    /// 零件库条目(零件自身属性: 来源 / 类型; 已链接的行)。
    Library(String),
}

/// BOM 里改一格(用户 2026-12-21): 加工方式 / 供应商 / 采购链接 → 当前 BOM 配置; 已链接的行改零件自身属性(来源 / 类型)→ 直接改零件库;
/// 其它 → 本文档覆盖(空 = 去掉覆盖)。类型的值统一成零件库分类名。界面和 MCP 共用。不存盘。
pub fn apply_cell_edit(lib: &mut Library, edits: &mut Edits, tpl: &Template, row_key: &str, col_id: &str, value: &str) -> Result<CellTarget, String> {
    let Some(col) = tpl.columns.iter().find(|c| c.id == col_id) else { return Err(format!("no column {col_id}")) };
    let value = value.trim();
    let value = if col.role == bom_table::ROLE_TYPE && !value.is_empty() {
        bom_table::type_code(lib, value).and_then(|c| lib.pn_rule.categories.get(&c).cloned()).ok_or_else(|| pla_bridge::t!("类型「{value}」不在零件库的分类表里", "Type {value} is not in the library's categories"))?
    } else if col.role == bom_table::ROLE_LINK {
        parts_lib::clean_link(value)
    } else {
        value.to_string()
    };
    let manual = row_key.starts_with("manual:");
    if col.per_config() && !manual {
        edits.set_config_cell(row_key, col_id, &value);
        // 换了加工方式, 原来选的供应商没有这个加工方式的报价 → 去掉选择, 供应商和单价一起跟着新报价走。
        // 采购链接不和供应商绑定(用户 2026-12-22): 换什么都不动它。
        if col.role == bom_table::ROLE_PROCESS {
            if let (Some((_, sc)), Some(en)) = (tpl.role_col(bom_table::ROLE_SUPPLIER), edits.links.get(row_key).and_then(|pn| lib.find_any(pn))) {
                let sup = edits_choice(lib, edits, tpl, row_key, bom_table::ROLE_SUPPLIER);
                if !sup.is_empty() && !en.has_quote(&edits_process(edits, tpl, row_key), &sup, "") {
                    edits.set_config_cell(row_key, &sc.id, "");
                }
            }
        }
        return Ok(CellTarget::Config);
    }
    if col.is_part_prop() && !value.is_empty() {
        if let Some(cur) = edits.links.get(row_key).and_then(|pn| lib.find_any(pn)).map(|e| e.key()) {
            set_entry_value(lib, tpl, &cur, col_id, &value, ("", "", ""))?;
            if let Some(m) = edits.parts.get_mut(row_key) {
                m.remove(col_id);
                if m.is_empty() {
                    edits.parts.remove(row_key);
                }
            }
            return Ok(CellTarget::Library(cur));
        }
    }
    let base = if manual || !value.is_empty() { "\u{0}" } else { "" };
    edits.set_cell(row_key, col_id, &value, base);
    Ok(CellTarget::Doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OYM 式模板: 类型 / 加工方式 / 来源 三列认出角色。
    fn oym_tpl() -> Template {
        let mut t = bom_table::builtin();
        let f = |id: &str, h: &str, d: &str| bom_table::Col { id: id.into(), header: h.into(), source: Some("field".into()), formula: None, default: Some(d.into()), sum: false, options: Vec::new(), role: String::new() };
        t.columns.insert(2, f("type", "类型", "标品"));
        t.columns.insert(3, f("ManufactureMethod", "加工方式", "CNC"));
        for c in t.columns.iter_mut() {
            c.role.clear();
        }
        assert!(bom_table::assign_roles(&mut t));
        t
    }

    #[test]
    fn type_and_origin_sync_with_library_process_per_config() {
        let t = oym_tpl();
        assert_eq!(t.role_col(bom_table::ROLE_TYPE).unwrap().1.id, "type");
        assert_eq!(t.role_col(bom_table::ROLE_PROCESS).unwrap().1.id, "ManufactureMethod");
        assert_eq!(t.role_col(bom_table::ROLE_PART).unwrap().1.id, "origin");
        let mut lib = Library::default();
        assert!(!lib.pn_rule.ensure_merged_types(), "默认表已含 011-013");
        let mut en = parts_lib::Entry { pn: "P1".into(), name: "Plate".into(), category: "001".into(), ..Default::default() };
        en.suppliers.push(parts_lib::Supplier { name: "A".into(), price: "50".into(), process: "CNC".into(), ..Default::default() });
        en.suppliers.push(parts_lib::Supplier { name: "B".into(), price: "20".into(), process: "3D 打印".into(), ..Default::default() });
        en.suppliers.push(parts_lib::Supplier { name: "C".into(), price: "99".into(), ..Default::default() });
        lib.upsert(en);
        let mut e = Edits::default();
        e.links.insert("k".into(), "P1".into());
        let scan = serde_json::json!({ "lines": [{ "key": "k", "name": "Solid", "qty": 1, "material": "", "path": "", "members": [{ "id": "s1", "name": "Solid", "path": [], "gpath": [] }] }] });
        let ci = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        let row = |e: &Edits, lib: &Library| bom_table::build_tree(&scan, &t, e, lib, e.config()).0.into_iter().find(|r| r.key == "k").unwrap();
        // 类型 = 零件库分类名; 单价 = 默认加工方式 CNC 的报价
        let r = row(&e, &lib);
        assert_eq!(r.cells[ci("type")], lib.pn_rule.categories["001"]);
        assert!(r.from_lib[ci("type")]);
        assert_eq!(r.cells[ci("unit_price")], "50");
        // 已链接的行改类型(老的 OYM 名也认)→ 改零件库分类
        assert_eq!(apply_cell_edit(&mut lib, &mut e, &t, "k", "type", "五金件"), Ok(CellTarget::Library("P1".into())));
        assert_eq!(lib.find("P1").unwrap().category, "002");
        assert!(apply_cell_edit(&mut lib, &mut e, &t, "k", "type", "不存在的类型").is_err());
        // 来源 = 零件自身属性 → 零件库
        assert_eq!(apply_cell_edit(&mut lib, &mut e, &t, "k", "origin", "代工"), Ok(CellTarget::Library("P1".into())));
        assert_eq!(lib.find("P1").unwrap().fields["origin"], "代工");
        assert!(!e.parts.contains_key("k"));
        // 加工方式按 BOM 配置: 配置 1 选 3D 打印 → 单价 20; 模型视图仍是 CNC
        e.add_config(None);
        assert_eq!(apply_cell_edit(&mut lib, &mut e, &t, "k", "ManufactureMethod", "3D 打印"), Ok(CellTarget::Config));
        let r = row(&e, &lib);
        assert_eq!((r.cells[ci("ManufactureMethod")].as_str(), r.cells[ci("unit_price")].as_str()), ("3D 打印", "20"));
        let c1 = e.active_config.clone();
        e.active_config.clear();
        assert_eq!(row(&e, &lib).cells[ci("unit_price")], "50");
        // 没有专门报价的加工方式 → 用加工方式未定的
        e.active_config = c1;
        apply_cell_edit(&mut lib, &mut e, &t, "k", "ManufactureMethod", "钣金").unwrap();
        assert_eq!(row(&e, &lib).cells[ci("unit_price")], "99");
        // BOM 里填新价 → 写回 = 记成这个加工方式的报价
        apply_cell_edit(&mut lib, &mut e, &t, "k", "unit_price", "77").unwrap();
        let r = row(&e, &lib);
        let d = writeback_diff(&lib, &t, &r);
        assert_eq!(d.len(), 1);
        writeback_apply(&mut lib, &mut e, &t, "k", "P1", &d).unwrap();
        let en = lib.find("P1").unwrap();
        assert!(en.suppliers.iter().any(|s| s.process == "钣金" && s.price == "77"));
        assert_eq!(row(&e, &lib).cells[ci("unit_price")], "77");
        // 新建配置(复制当前)带上加工方式
        let cur = e.active_config.clone();
        e.add_config(Some(&cur));
        assert_eq!(row(&e, &lib).cells[ci("ManufactureMethod")], "钣金");
        // 零件库里改分类名: 模板候选 / 默认跟着变, 旧名照样认
        let mut t2 = t.clone();
        t2.columns[ci("type")].default = Some("其他标品".into());
        lib.pn_rule.rename_category("011", "通用标品").unwrap();
        assert!(lib.pn_rule.rename_category("001", "通用标品").is_err());
        assert!(bom_table::sync_lib_options(&mut t2, &lib));
        assert!(t2.columns[ci("type")].options.contains(&"通用标品".to_string()));
        assert_eq!(t2.columns[ci("type")].default.as_deref(), Some("通用标品"));
        assert_eq!(bom_table::type_code(&lib, "其他标品").as_deref(), Some("011"));
        assert_eq!(lib.pn_rule.add_category("新类").unwrap(), "014");
        // 单选候选以零件库为准: 模板的先收进库, 之后库改了模板跟着; 改名 → 库里存的值跟着改, 文档里的旧值显示成新值
        let mut t3 = t.clone();
        t3.columns[ci("origin")].options = vec!["自制".into(), "代工".into(), "采购".into()];
        t3.columns[ci("ManufactureMethod")].options = vec!["CNC".into(), "钣金".into()];
        assert!(bom_table::import_template_choices(&t3, &mut lib));
        assert!(!bom_table::import_template_choices(&t3, &mut lib));
        lib.set_choices("origin", vec!["自制".into(), "外协".into(), "采购".into()], &[("代工".into(), "外协".into())]).unwrap();
        assert!(lib.set_choices("origin", vec!["a".into(), "a".into()], &[]).is_err());
        lib.set_choices("ManufactureMethod", vec!["CNC".into(), "钣金加工".into(), "3D 打印".into()], &[("钣金".into(), "钣金加工".into())]).unwrap();
        assert!(bom_table::sync_lib_options(&mut t3, &lib));
        assert_eq!(t3.columns[ci("origin")].options, vec!["自制", "外协", "采购"]);
        let en = lib.find("P1").unwrap();
        assert_eq!(en.fields["origin"], "外协");
        assert!(en.suppliers.iter().any(|s| s.process == "钣金加工"));
        // 文档(BOM 配置)里存的旧加工方式 "钣金" → 显示 "钣金加工", 价格照样取到
        let r = bom_table::build_tree(&scan, &t3, &e, &lib, e.config()).0.into_iter().find(|r| r.key == "k").unwrap();
        assert_eq!(r.cells[ci("ManufactureMethod")], "钣金加工");
        assert_eq!(r.cells[ci("origin")], "外协");
    }

    #[test]
    fn supplier_column_follows_the_quote_and_the_library_list() {
        let mut t = oym_tpl();
        let f = bom_table::Col { id: "supplier".into(), header: "供应商".into(), source: Some("field".into()), formula: None, default: None, sum: false, options: Vec::new(), role: String::new() };
        t.columns.push(f);
        assert!(bom_table::assign_roles(&mut t));
        let si = t.columns.len() - 1;
        assert_eq!(t.columns[si].role, bom_table::ROLE_SUPPLIER);
        let mut lib = Library::default();
        let mut en = parts_lib::Entry { pn: "P1".into(), name: "Plate".into(), category: "001".into(), ..Default::default() };
        en.suppliers.push(parts_lib::Supplier { name: "甲厂".into(), price: "50".into(), process: "CNC".into(), ..Default::default() });
        en.suppliers.push(parts_lib::Supplier { name: "乙厂".into(), price: "20".into(), process: "3D 打印".into(), ..Default::default() });
        en.suppliers.push(parts_lib::Supplier { name: "甲厂".into(), price: "".into(), process: "钣金".into(), ..Default::default() });
        lib.upsert(en);
        // 名单从报价里建(用得多的在前), 模板跟着
        assert!(lib.ensure_supplier_choices());
        assert_eq!(lib.supplier_list(), vec!["甲厂", "乙厂"]);
        assert!(bom_table::sync_lib_options(&mut t, &lib));
        assert_eq!(t.columns[si].options, vec!["甲厂", "乙厂"]);
        let mut e = Edits::default();
        e.links.insert("k".into(), "P1".into());
        let scan = serde_json::json!({ "lines": [{ "key": "k", "name": "Solid", "qty": 1, "material": "", "path": "", "members": [{ "id": "s1", "name": "Solid", "path": [], "gpath": [] }] }] });
        let row = |e: &Edits, lib: &Library| bom_table::build_tree(&scan, &t, e, lib, e.config()).0.into_iter().find(|r| r.key == "k").unwrap();
        // 供应商随加工方式(= 单价取的那条报价)
        assert_eq!(row(&e, &lib).cells[si], "甲厂");
        e.add_config(None);
        apply_cell_edit(&mut lib, &mut e, &t, "k", "ManufactureMethod", "3D 打印").unwrap();
        assert_eq!(row(&e, &lib).cells[si], "乙厂");
        // 在 BOM 里选供应商(用户 2026-12-22: 要能直接改): 记在当前配置, 单价取这家的; 这家没报价 → 不拿别家的价充数
        let pi = t.columns.iter().position(|c| c.id == "unit_price").unwrap();
        lib.set_choices(parts_lib::SUPPLIER_CHOICES, vec!["甲厂".into(), "乙厂".into(), "丙厂".into()], &[]).unwrap();
        assert_eq!(row(&e, &lib).cells[pi], "20");
        assert_eq!(apply_cell_edit(&mut lib, &mut e, &t, "k", "supplier", "丙厂"), Ok(CellTarget::Config));
        let r = row(&e, &lib);
        assert_eq!(r.cells[si], "丙厂");
        assert_ne!(r.cells[pi], "20");
        // 填价 → 写回 = 丙厂 + 3D 打印 的新报价, 乙厂的不动; 写完没有剩下的改动, 选择还在
        apply_cell_edit(&mut lib, &mut e, &t, "k", "unit_price", "15").unwrap();
        let d = writeback_diff(&lib, &t, &row(&e, &lib));
        assert_eq!(d.len(), 2, "{d:?}");
        writeback_apply(&mut lib, &mut e, &t, "k", "P1", &d).unwrap();
        let q: Vec<(String, String, String)> = lib.find("P1").unwrap().suppliers.iter().map(|s| (s.name.clone(), s.process.clone(), s.price.clone())).collect();
        assert_eq!(q.len(), 4);
        assert!(q.contains(&("丙厂".into(), "3D 打印".into(), "15".into())) && q.contains(&("乙厂".into(), "3D 打印".into(), "20".into())));
        let r = row(&e, &lib);
        assert_eq!((r.cells[si].as_str(), r.cells[pi].as_str()), ("丙厂", "15"));
        assert!(writeback_diff(&lib, &t, &r).is_empty());
        // 选库里已有报价的乙厂 → 单价跟着变, 没有要写回的
        apply_cell_edit(&mut lib, &mut e, &t, "k", "supplier", "乙厂").unwrap();
        let r = row(&e, &lib);
        assert_eq!(r.cells[pi], "20");
        assert!(writeback_diff(&lib, &t, &r).is_empty());
        // 换加工方式: 乙厂没有 CNC 报价 → 选择去掉, 供应商和单价跟 CNC 的报价
        apply_cell_edit(&mut lib, &mut e, &t, "k", "ManufactureMethod", "CNC").unwrap();
        let r = row(&e, &lib);
        assert_eq!((r.cells[si].as_str(), r.cells[pi].as_str()), ("甲厂", "50"));
        // 没写供应商的报价: 选了供应商 → 价照用, 写回 = 给那条报价填上供应商(不新加)
        let mut l3 = Library::default();
        let mut en = parts_lib::Entry { pn: "P1".into(), name: "Plate".into(), category: "001".into(), ..Default::default() };
        en.suppliers.push(parts_lib::Supplier { price: "7".into(), process: "CNC".into(), ..Default::default() });
        l3.upsert(en);
        let mut e3 = Edits::default();
        e3.links.insert("k".into(), "P1".into());
        apply_cell_edit(&mut l3, &mut e3, &t, "k", "supplier", "丙厂").unwrap();
        let r = row(&e3, &l3);
        assert_eq!((r.cells[si].as_str(), r.cells[pi].as_str()), ("丙厂", "7"));
        let d = writeback_diff(&l3, &t, &r);
        writeback_apply(&mut l3, &mut e3, &t, "k", "P1", &d).unwrap();
        let s3 = &l3.find("P1").unwrap().suppliers;
        assert_eq!((s3.len(), s3[0].name.as_str(), s3[0].price.as_str()), (1, "丙厂", "7"));
        // 名单改名 → 报价上的供应商名跟着改
        lib.set_choices(parts_lib::SUPPLIER_CHOICES, vec!["甲精密".into(), "乙厂".into()], &[("甲厂".into(), "甲精密".into())]).unwrap();
        assert_eq!(lib.find("P1").unwrap().suppliers.iter().filter(|s| s.name == "甲精密").count(), 2);
        // 没链接的行: 填的供应商存进零件库时成为报价的供应商
        let mut e2 = Edits::default();
        apply_cell_edit(&mut lib, &mut e2, &t, "k", "supplier", "乙厂").unwrap();
        apply_cell_edit(&mut lib, &mut e2, &t, "k", "unit_price", "33").unwrap();
        let r = row(&e2, &lib);
        assert_eq!(r.cells[si], "乙厂");
        let pn = lib_add_from_row(&mut lib, &mut e2, &t, &r, "Solid");
        let en = lib.find(&pn).unwrap();
        assert_eq!((en.suppliers[0].name.as_str(), en.suppliers[0].price.as_str()), ("乙厂", "33"));
        assert!(!e2.parts.get("k").is_some_and(|m| m.contains_key("supplier")));
    }

    /// 采购链接(用户 2026-12-22): 每个 BOM 配置各自一个, 不和供应商绑定, 零件库汇总全部。
    #[test]
    fn purchase_link_per_config_library_keeps_all() {
        let mut t = oym_tpl();
        for (id, h) in [("supplier", "供应商"), ("buy_link", "采购链接")] {
            t.columns.push(bom_table::Col { id: id.into(), header: h.into(), source: Some("field".into()), formula: None, default: None, sum: false, options: Vec::new(), role: String::new() });
        }
        assert!(bom_table::assign_roles(&mut t));
        let ci = |id: &str| t.columns.iter().position(|c| c.id == id).unwrap();
        let (si, li, pi) = (ci("supplier"), ci("buy_link"), ci("unit_price"));
        assert_eq!(t.columns[li].role, bom_table::ROLE_LINK);
        let (a, b, n) = ("https://a.com/item?id=1&sku=2", "https://b.com/item?id=9", "https://c.com/x?p=1&q=2");
        // 没料号的外购件: 标识 = sku:<供应商>:<供应商料号>
        let mut lib = Library::default();
        let mut en = parts_lib::Entry { name: "螺丝".into(), category: "004".into(), ..Default::default() };
        en.suppliers.push(parts_lib::Supplier { name: "甲店".into(), sku: "S1".into(), url: a.into(), price: "5".into(), ..Default::default() });
        en.suppliers.push(parts_lib::Supplier { name: "乙店".into(), url: b.into(), price: "8".into(), ..Default::default() });
        lib.upsert(en);
        let pn = "sku:甲店:S1";
        let mut e = Edits::default();
        e.links.insert("k".into(), pn.into());
        let scan = serde_json::json!({ "lines": [{ "key": "k", "name": "Solid", "qty": 1, "material": "", "path": "", "members": [{ "id": "s1", "name": "Solid", "path": [], "gpath": [] }] }] });
        let row = |e: &Edits, lib: &Library| bom_table::build_tree(&scan, &t, e, lib, e.config()).0.into_iter().find(|r| r.key == "k").unwrap();
        let get = |r: &Row| (r.cells[si].clone(), r.cells[li].clone(), r.cells[pi].clone());
        let s3 = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        // 没选: 跟着报价走
        assert_eq!(get(&row(&e, &lib)), s3("甲店", a, "5"));
        // 配置 1 选库里别家的链接 → 供应商 / 单价不动, 没有要写回的; 模型视图不变
        e.add_config(None);
        assert_eq!(apply_cell_edit(&mut lib, &mut e, &t, "k", "buy_link", b), Ok(CellTarget::Config));
        let r = row(&e, &lib);
        assert_eq!(get(&r), s3("甲店", b, "5"));
        assert!(writeback_diff(&lib, &t, &r).is_empty());
        let c1 = e.active_config.clone();
        e.active_config.clear();
        assert_eq!(get(&row(&e, &lib)), s3("甲店", a, "5"));
        e.active_config = c1;
        // 换供应商 → 单价跟着, 选过的链接不动
        apply_cell_edit(&mut lib, &mut e, &t, "k", "supplier", "乙店").unwrap();
        assert_eq!(get(&row(&e, &lib)), s3("乙店", b, "8"));
        apply_cell_edit(&mut lib, &mut e, &t, "k", "supplier", "甲店").unwrap();
        assert_eq!(get(&row(&e, &lib)), s3("甲店", b, "5"));
        // 粘分享文字 → 只留网址; 供应商 / 单价不动
        apply_cell_edit(&mut lib, &mut e, &t, "k", "buy_link", &format!("【淘宝】超值 {n} 点击打开")).unwrap();
        assert_eq!(get(&row(&e, &lib)), s3("甲店", n, "5"));
        // 没选供应商, 新链接 + 新单价 → 记成显示的那家的一条新报价, 原来那条的价不改
        let (mut lib2, mut e3) = (Library::default(), Edits::default());
        lib2.upsert(lib.find_any(pn).unwrap().clone());
        e3.links.insert("k".into(), pn.into());
        apply_cell_edit(&mut lib2, &mut e3, &t, "k", "buy_link", n).unwrap();
        apply_cell_edit(&mut lib2, &mut e3, &t, "k", "unit_price", "4").unwrap();
        let d = writeback_diff(&lib2, &t, &row(&e3, &lib2));
        assert_eq!(d.len(), 2, "{d:?}");
        writeback_apply(&mut lib2, &mut e3, &t, "k", pn, &d).unwrap();
        let q: Vec<_> = lib2.find_any(pn).unwrap().suppliers.iter().map(|s| (s.name.clone(), s.url.clone(), s.price.clone())).collect();
        assert_eq!(q, vec![s3("甲店", a, "5"), s3("乙店", b, "8"), s3("甲店", n, "4")]);
        assert_eq!(get(&row(&e3, &lib2)), s3("甲店", n, "4"));
        // 供应商 + 单价 → 写回成一条新报价, 原来两条都在; 之后没有剩下的改动
        apply_cell_edit(&mut lib, &mut e, &t, "k", "supplier", "丙店").unwrap();
        apply_cell_edit(&mut lib, &mut e, &t, "k", "unit_price", "3").unwrap();
        assert_eq!(row(&e, &lib).cells[li], n, "刚填的新链接不因选供应商丢掉");
        let d = writeback_diff(&lib, &t, &row(&e, &lib));
        assert_eq!(d.len(), 3, "{d:?}");
        writeback_apply(&mut lib, &mut e, &t, "k", pn, &d).unwrap();
        let q: Vec<_> = lib.find_any(pn).unwrap().suppliers.iter().map(|s| (s.name.clone(), s.url.clone(), s.price.clone())).collect();
        assert_eq!(q, vec![s3("甲店", a, "5"), s3("乙店", b, "8"), s3("丙店", n, "3")]);
        let r = row(&e, &lib);
        assert_eq!(get(&r), s3("丙店", n, "3"));
        assert!(writeback_diff(&lib, &t, &r).is_empty());
        // 库里报价没写链接 → 链接补到那条上, 不新加
        lib.find_mut(pn).unwrap().suppliers[2].url.clear();
        let d = writeback_diff(&lib, &t, &row(&e, &lib));
        assert_eq!(d.len(), 1);
        writeback_apply(&mut lib, &mut e, &t, "k", pn, &d).unwrap();
        assert_eq!(lib.find_any(pn).unwrap().suppliers.len(), 3);
        assert_eq!(lib.find_any(pn).unwrap().suppliers[2].url, n);
        // 供应商名单改名 → 没料号条目的标识变了, 文档里的旧链接照样认
        lib.ensure_supplier_choices();
        lib.set_choices(parts_lib::SUPPLIER_CHOICES, vec!["甲旗舰店".into(), "乙店".into(), "丙店".into()], &[("甲店".into(), "甲旗舰店".into())]).unwrap();
        assert!(lib.find_any(pn).is_some());
        assert!(row(&e, &lib).link.is_some());
        // 没链接的行: 链接存进零件库时进报价, 不当普通字段
        let mut e2 = Edits::default();
        apply_cell_edit(&mut lib, &mut e2, &t, "k", "buy_link", n).unwrap();
        let r2 = row(&e2, &lib);
        let pn2 = lib_add_from_row(&mut lib, &mut e2, &t, &r2, "Solid");
        let en = lib.find(&pn2).unwrap();
        assert_eq!(en.suppliers[0].url, n);
        assert!(!en.fields.contains_key("buy_link"));
    }

    #[test]
    fn column_view_order_and_hidden() {
        let t = oym_tpl();
        let ids = |v: Vec<usize>| v.into_iter().map(|i| t.columns[i].id.clone()).collect::<Vec<_>>();
        let all: Vec<String> = t.columns.iter().map(|c| c.id.clone()).collect();
        let none = std::collections::BTreeSet::new();
        assert_eq!(ids(bom_table::col_view(&t.columns, &[], &none)), all);
        // 最后一列挪到第一列后面, 再挪回去
        let (first, last, prev) = (all[0].clone(), all[all.len() - 1].clone(), all[all.len() - 2].clone());
        let o = bom_table::col_move(&t.columns, &[], &last, &first, true);
        assert_eq!((o[1].clone(), o.len()), (last.clone(), all.len()));
        assert_eq!(bom_table::col_move(&t.columns, &o, &last, &prev, true), all);
        assert_eq!(bom_table::col_move(&t.columns, &o, &last, "nope", true), o);
        // 模板新加的列(顺序里没有)跟在模板里前一列后面; 顺序里已删的列忽略
        let part: Vec<String> = std::iter::once("gone".to_string()).chain(all.iter().filter(|x| **x != all[2]).cloned()).collect();
        assert_eq!(ids(bom_table::col_view(&t.columns, &part, &none)), all);
        // 隐藏; 名称列不能隐藏
        let name = t.columns.iter().find(|c| !bom_table::col_hideable(c)).unwrap().id.clone();
        let v = ids(bom_table::col_view(&t.columns, &[], &[last.clone(), name.clone()].into_iter().collect()));
        assert!(!v.contains(&last) && v.contains(&name));
    }

    #[test]
    fn virtual_kit_rows_can_be_saved_to_the_library() {
        let t = bom_table::builtin();
        let mut lib = Library::default();
        let mut e = Edits::default();
        let vk = e.new_vkit_id();
        e.kit_kind.insert(vk.clone(), "模组".into());
        let row = Row { key: vk.clone(), kit_id: Some(vk.clone()), cells: vec![String::new(); t.columns.len()], overridden: vec![false; t.columns.len()], from_lib: vec![false; t.columns.len()], ..Default::default() };
        let pn = lib_add_from_row(&mut lib, &mut e, &t, &row, "");
        let en = lib.find(&pn).unwrap();
        assert!(en.keys.is_empty(), "虚拟组件 id 不进库的匹配 key");
        assert_eq!(e.links.get(&vk), Some(&pn));
        assert_eq!(bom_table::row_kit_id(&vk), Some(vk.as_str()));
        assert_eq!(bom_table::row_kit_id(&bom_table::group_key("7")), Some("7"));
        assert_eq!(bom_table::row_kit_id("partkey"), None);
    }

    #[test]
    fn writeback_moves_overrides_into_the_library() {
        let t = bom_table::builtin();
        let mut lib = Library::default();
        let mut en = parts_lib::Entry { pn: "P1".into(), name: "Plate".into(), category: "001".into(), ..Default::default() };
        en.fields.insert("material".into(), "6061".into());
        lib.upsert(en);
        let mut e = Edits::default();
        e.links.insert("k".into(), "P1".into());
        e.set_cell("k", "material", "7075 Al", "\u{0}");
        let row = |e: &Edits, lib: &Library| {
            let scan = serde_json::json!({ "lines": [{ "key": "k", "name": "Solid", "qty": 1, "material": "", "path": "", "members": [] }] });
            bom_table::build(&scan, &t, e, lib).0.into_iter().find(|r| r.key == "k").unwrap()
        };
        let d = writeback_diff(&lib, &t, &row(&e, &lib));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].0.as_str(), d[0].2.as_str(), d[0].3.as_str()), ("material", "6061", "7075 Al"));
        assert_eq!(writeback_apply(&mut lib, &mut e, &t, "k", "P1", &d), Ok(1));
        assert_eq!(lib.find("P1").unwrap().fields["material"], "7075 Al");
        assert!(!e.parts.contains_key("k"));
        assert!(writeback_diff(&lib, &t, &row(&e, &lib)).is_empty());
    }

    #[test]
    fn ensure_sheet_creates_and_follows_member() {
        let mut sh = Sheets::default();
        let mut t = BTreeMap::new();
        t.insert("pn".to_string(), "P-001".to_string());
        t.insert("material".to_string(), "6061".to_string());
        assert!(ensure_sheet(&mut sh, "k1", &t, &("12".into(), "Body".into())));
        assert_eq!(sh.get("k1").map(|s| s.member.as_str()), Some("12"));
        assert!(!ensure_sheet(&mut sh, "k1", &t, &("12".into(), "Body".into())), "没变就不改");
        assert!(ensure_sheet(&mut sh, "k1", &t, &("34".into(), "Body".into())), "实例换了跟过去");
        assert_eq!(sh.get("k1").map(|s| s.member.as_str()), Some("34"));
    }
}
