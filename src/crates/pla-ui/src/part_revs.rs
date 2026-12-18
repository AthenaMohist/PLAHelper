//! B5: 推荐绑定 + 料号版本(设计 `docs/DESIGN-part-match-versions.md` §3 / §4 / §7)。
//!
//! - 版本不写进 BOM 链接: 链接仍是 `行 key → 料号`, 这一行是哪一版由它的指纹落在哪一版推出(一处真相)。
//! - 指纹不在该料号任何一版 = 绑定后模型改过 → 「已改」; 人可以标"待升版(小 / 大)"、"仍是现行版"或另起料号。
//! - 只在外发时与 ECN 一起定版(用户 2026-12-18): `plan_release` 算每个零件的版本 → 写进外发快照 → `apply_release` 写进库。
//!   同一批补发(还是那个 R)改这一版, 不再升一版。没有版本记录的已链接零件首次外发定 A01。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bom_table::Edits;
use crate::part_match::{self as pm, Candidate, PoolItem, Print, Rev};
use crate::parts_lib::{Entry, Library};

/// 一行的"待升版"标记(外发时定版)。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RevPending {
    /// true = 大改(升字母), false = 小改(加数字)。
    #[serde(default)]
    pub major: bool,
    /// 变更说明(人填, 可空; 外发时并进版本说明)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// 一行的版本状态。
#[derive(Debug, Clone, PartialEq)]
pub enum RowRev {
    /// 没链接 / 条目找不到 / 标准件 / 手动行。
    None,
    /// 链接了, 条目还没有版本记录(首次外发定 A01)。pending = 标了新版本(Some(大改?)): 同一批里有原版时在 A01 之上升版。
    Unreleased { pending: Option<bool> },
    /// 指纹属于某一版(rev ≠ current = 用的是旧版)。
    At { rev: String, current: String },
    /// 指纹不在任何一版: 绑定后模型改过, 或绑成了新版本。next = 已标待升版时外发会定的版本。
    Modified { current: String, next: Option<String>, suggest_major: bool, diff: String },
}

fn linked<'a>(lib: &'a Library, edits: &Edits, key: &str) -> Option<&'a Entry> {
    edits.links.get(key).and_then(|pn| lib.find_any(pn))
}

/// 一行的版本状态。
pub fn row_rev(lib: &Library, edits: &Edits, key: &str) -> RowRev {
    let Some(now) = Print::parse(key) else { return RowRev::None };
    let Some(e) = linked(lib, edits, key) else { return RowRev::None };
    if !e.spec.is_empty() {
        return RowRev::None;
    }
    let Some(cur) = e.revs.last() else { return RowRev::Unreleased { pending: edits.rev_pending.get(key).map(|p| p.major) } };
    if let Some(r) = pm::rev_of(&e.revs, key) {
        return RowRev::At { rev: r.rev.clone(), current: cur.rev.clone() };
    }
    let (suggest_major, diff) = match cur.keys.iter().find_map(|k| Print::parse(k)) {
        Some(old) => (pm::score(&now, &old).suggest_major(), pm::diff_text(&now, &old)),
        None => (false, String::new()),
    };
    let next = edits.rev_pending.get(key).map(|p| pm::next_rev(&cur.rev, p.major));
    RowRev::Modified { current: cur.rev.clone(), next, suggest_major, diff }
}

/// 一行(没链接、不是标准件)的相似候选: 去掉点过「忽略」的料号。`pool` 由 `part_match::pool_of` 一次算好。
pub fn row_candidates(pool: &[PoolItem], edits: &Edits, key: &str, name: &str) -> Vec<Candidate> {
    if edits.links.contains_key(key) {
        return Vec::new();
    }
    let ignored = edits.match_ignore.get(key);
    pm::candidates(key, name, pool).into_iter().filter(|c| !ignored.is_some_and(|v| v.contains(&c.pn))).collect()
}

/// 绑定方式。
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    /// 同一版本: 差异只是建模误差 → 指纹并进该版(`rev` 空 = 现行版; 条目还没版本 → 只记进 keys)。
    Same { rev: String },
    /// 新版本: 标"待升版", 外发时定版; 库里先不记这个指纹。
    NewRev { major: bool, note: String },
}

/// 把一行绑到料号(现料号或旧料号都认)。返回条目的现料号。不存盘。
pub fn bind(lib: &mut Library, edits: &mut Edits, row: &str, pn: &str, how: Bind) -> Result<String, String> {
    let ek = lib.find_any(pn).map(|e| e.key()).ok_or_else(|| format!("part number {pn} is not in the library"))?;
    edits.links.insert(row.to_string(), ek.clone());
    match how {
        Bind::Same { rev } => {
            edits.rev_pending.remove(row);
            if Print::parse(row).is_some() {
                let e = lib.find_mut(&ek).ok_or("entry vanished")?;
                if !e.keys.iter().any(|k| k == row) {
                    e.keys.push(row.to_string());
                }
                let target = if rev.is_empty() { e.revs.last_mut() } else { e.revs.iter_mut().find(|r| r.rev == rev) };
                if let Some(r) = target {
                    if !r.keys.iter().any(|k| k == row) {
                        r.keys.push(row.to_string());
                    }
                }
            }
        }
        Bind::NewRev { major, note } => {
            edits.rev_pending.insert(row.to_string(), RevPending { major, note });
        }
    }
    Ok(ek)
}

/// 「忽略」: 这一行不再推荐这个料号。
pub fn ignore(edits: &mut Edits, row: &str, pn: &str) {
    let v = edits.match_ignore.entry(row.to_string()).or_default();
    if !v.iter().any(|p| p == pn) {
        v.push(pn.to_string());
    }
}

/// 外发时一个零件的版本。
#[derive(Debug, Clone, PartialEq)]
pub struct RevPlan {
    pub key: String,
    /// 条目 key(现料号)。
    pub pn: String,
    pub rev: String,
    /// true = 这次外发要写进库(新版本, 或同一批补发改这一版); false = 指纹已在某一版里。
    pub set: bool,
}

/// 外发前: 算出每个已链接零件这次的版本(写进外发快照)。`src` = `<文档 key>#<R 版本>`。
/// 同一料号在这一批里有几种几何: 没标待升版的(原版)先定, 标了的在它之上升版; 同一批里同类的并进同一版。
pub fn plan_release<'a>(lib: &Library, edits: &Edits, keys: impl IntoIterator<Item = &'a str>, src: &str) -> Vec<RevPlan> {
    let mut keys: Vec<&str> = keys.into_iter().collect();
    keys.sort_by_key(|k| edits.rev_pending.contains_key(*k));
    let mut out: Vec<RevPlan> = Vec::new();
    // 这一批里每个料号: (没标的定的版, 标了的定的版)
    let mut batch: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    for key in keys {
        if Print::parse(key).is_none() {
            continue;
        }
        let Some(e) = linked(lib, edits, key) else { continue };
        if !e.spec.is_empty() {
            continue;
        }
        let pn = e.key();
        if let Some(r) = pm::rev_of(&e.revs, key) {
            out.push(RevPlan { key: key.into(), pn, rev: r.rev.clone(), set: false });
            continue;
        }
        let pending = edits.rev_pending.get(key);
        let b = batch.entry(pn.clone()).or_default();
        let rev = match pending {
            // 没标: 这批里已有原版 → 并进; 否则 首版 / 同一批补发改这一版 / 小改
            None => match (&b.0, e.revs.last()) {
                (Some(r), _) => r.clone(),
                (None, None) => pm::FIRST_REV.to_string(),
                (None, Some(last)) if last.src == src => last.rev.clone(),
                (None, Some(last)) => pm::next_rev(&last.rev, false),
            },
            // 标了: 这批里已有标过的 → 并进; 否则在(这批的原版 / 库里现行版)之上升; 库里没有任何版本 → 首版
            Some(p) => match (&b.1, &b.0, e.revs.last()) {
                (Some(r), ..) => r.clone(),
                (None, Some(base), _) => pm::next_rev(base, p.major),
                (None, None, None) => pm::FIRST_REV.to_string(),
                (None, None, Some(last)) if last.src == src => last.rev.clone(),
                (None, None, Some(last)) => pm::next_rev(&last.rev, p.major),
            },
        };
        if pending.is_some() {
            b.1 = Some(rev.clone());
        } else {
            b.0 = Some(rev.clone());
        }
        out.push(RevPlan { key: key.into(), pn, rev, set: true });
    }
    out
}

/// 外发记录之后: 新版本写进库(说明 = ECN 条目描述 + 人填的说明 + ECN 原因; 图纸只记路径), 清掉这些行的待升版标记。
/// `ecn_label` 如 "底座.3dm R3 ECN-002"; `drawings` = 行 key → 图纸路径。返回 (料号, 版本) 写进库的那些。不存盘。
#[allow(clippy::too_many_arguments)]
pub fn apply_release(
    lib: &mut Library,
    edits: &mut Edits,
    plans: &[RevPlan],
    ecn: Option<&crate::release::Ecn>,
    ecn_label: &str,
    src: &str,
    date: &str,
    drawings: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut done: Vec<(String, String)> = Vec::new();
    for p in plans.iter().filter(|p| p.set) {
        let mut note: Vec<String> = Vec::new();
        if let Some(it) = ecn.and_then(|e| e.items.iter().find(|i| i.key == p.key)) {
            note.push(it.desc.clone());
        }
        if let Some(n) = edits.rev_pending.remove(&p.key).map(|x| x.note).filter(|n| !n.trim().is_empty()) {
            note.push(n.trim().to_string());
        }
        if let Some(n) = ecn.map(|e| e.note.trim()).filter(|n| !n.is_empty()) {
            note.push(n.to_string());
        }
        let Some(e) = lib.find_mut(&p.pn) else { continue };
        if !e.keys.iter().any(|k| k == &p.key) {
            e.keys.push(p.key.clone());
        }
        let drawing = drawings.get(&p.key).cloned().unwrap_or_default();
        match e.revs.iter_mut().rev().find(|r| r.src == src && r.rev == p.rev) {
            // 同一批(补发, 或这批里同料号的另一个指纹): 改这一版
            Some(r) => {
                if !r.keys.iter().any(|k| k == &p.key) {
                    r.keys.push(p.key.clone());
                }
                r.date = date.into();
                r.ecn = ecn_label.into();
                if !drawing.is_empty() {
                    r.drawing = drawing;
                }
                if !note.is_empty() {
                    r.note = note.join("; ");
                }
            }
            None => e.revs.push(Rev { rev: p.rev.clone(), date: date.into(), note: note.join("; "), keys: vec![p.key.clone()], drawing, ecn: ecn_label.into(), src: src.into() }),
        }
        if !done.iter().any(|d| d.0 == p.pn && d.1 == p.rev) {
            done.push((p.pn.clone(), p.rev.clone()));
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(len: f64, faces: &str) -> String {
        let s = 12f64.sqrt();
        format!("{}|{}|{}/{}/{}|{faces}|0", len * 600.0, 2.0 * (len * 70.0 + 600.0), 10.0 / s, 60.0 / s, len / s)
    }

    fn lib_with(pn: &str, k: &str) -> Library {
        let mut lib = Library::default();
        lib.entries.push(Entry { pn: pn.into(), name: "底板".into(), keys: vec![k.into()], ..Default::default() });
        lib
    }

    #[test]
    fn first_release_sets_a01_then_minor_bump_at_release() {
        let k1 = key(100.0, "Plane6");
        let mut lib = lib_with("P-1", &k1);
        let mut ed = Edits::default();
        ed.links.insert(k1.clone(), "P-1".into());
        assert_eq!(row_rev(&lib, &ed, &k1), RowRev::Unreleased { pending: None });
        // R1: 定 A01
        let plans = plan_release(&lib, &ed, [k1.as_str()], "doc#R1");
        assert_eq!(plans[0].rev, "A01");
        let done = apply_release(&mut lib, &mut ed, &plans, None, "doc R1", "doc#R1", "2026-12-18", &BTreeMap::from([(k1.clone(), "D:/x/底板.pdf".to_string())]));
        assert_eq!(done, vec![("P-1".to_string(), "A01".to_string())]);
        assert_eq!(lib.entries[0].revs[0].drawing, "D:/x/底板.pdf");
        assert_eq!(row_rev(&lib, &ed, &k1), RowRev::At { rev: "A01".into(), current: "A01".into() });
        // 模型改长 4 mm: identity 把链接迁到新 key → 「已改」, 不建议大改
        let k2 = key(104.0, "Plane6");
        assert!(ed.rename_key(&k1, &k2));
        match row_rev(&lib, &ed, &k2) {
            RowRev::Modified { current, next, suggest_major, diff } => {
                assert_eq!((current.as_str(), next, suggest_major), ("A01", None, false));
                assert!(diff.contains("+4.0"), "{diff}");
            }
            r => panic!("{r:?}"),
        }
        // 本地改动不升版: 库不变; R2 外发 → A02(没标 = 小改)
        let plans = plan_release(&lib, &ed, [k2.as_str()], "doc#R2");
        assert_eq!((plans[0].rev.as_str(), plans[0].set), ("A02", true));
        apply_release(&mut lib, &mut ed, &plans, None, "doc R2 ECN-001", "doc#R2", "2026-12-19", &BTreeMap::new());
        assert_eq!(lib.entries[0].revs.iter().map(|r| r.rev.as_str()).collect::<Vec<_>>(), vec!["A01", "A02"]);
        // 同一批补发(还是 R2)又改了: 改 A02, 不出 A03
        let k3 = key(105.0, "Plane6");
        ed.rename_key(&k2, &k3);
        let plans = plan_release(&lib, &ed, [k3.as_str()], "doc#R2");
        assert_eq!(plans[0].rev, "A02");
        apply_release(&mut lib, &mut ed, &plans, None, "doc R2 ECN-001", "doc#R2", "2026-12-19", &BTreeMap::new());
        assert_eq!(lib.entries[0].revs.len(), 2);
        assert!(lib.entries[0].revs[1].keys.contains(&k3));
    }

    #[test]
    fn major_pending_and_ecn_note() {
        let k1 = key(100.0, "Plane6");
        let mut lib = lib_with("P-1", &k1);
        lib.entries[0].revs.push(Rev { rev: "A03".into(), keys: vec![k1.clone()], ..Default::default() });
        let mut ed = Edits::default();
        // 多一个孔: 相似但建议大改
        let k2 = key(100.0, "Cylinder1.Plane6");
        let pool = pm::pool_of(&lib);
        let c = row_candidates(&pool, &ed, &k2, "底板");
        assert_eq!(c[0].pn, "P-1");
        bind(&mut lib, &mut ed, &k2, "P-1", Bind::NewRev { major: true, note: "加安装孔".into() }).unwrap();
        assert!(!lib.entries[0].keys.contains(&k2), "新版本: 外发前库里不记");
        match row_rev(&lib, &ed, &k2) {
            RowRev::Modified { next, suggest_major, .. } => assert_eq!((next.as_deref(), suggest_major), (Some("B01"), true)),
            r => panic!("{r:?}"),
        }
        let ecn = crate::release::Ecn {
            no: "ECN-002".into(),
            note: "客户要求".into(),
            items: vec![crate::release::EcnItem { key: k2.clone(), label: "P-1 底板".into(), kinds: vec!["model".into()], desc: "模型修改".into() }],
            ..Default::default()
        };
        let plans = plan_release(&lib, &ed, [k2.as_str()], "doc#R3");
        apply_release(&mut lib, &mut ed, &plans, Some(&ecn), "doc R3 ECN-002", "doc#R3", "d", &BTreeMap::new());
        let r = lib.entries[0].revs.last().unwrap();
        assert_eq!((r.rev.as_str(), r.note.as_str(), r.ecn.as_str()), ("B01", "模型修改; 加安装孔; 客户要求", "doc R3 ECN-002"));
        assert!(ed.rev_pending.is_empty());
    }

    #[test]
    fn first_release_with_old_and_new_geometry() {
        // model1 演示的情形: 库里只有原版(还没定版), 同文档里另一个零件绑成"新版本(大改)" → 首次外发 原版 A01、新的 B01
        let old = key(100.0, "Plane6");
        let new = key(100.0, "Cylinder1.Plane7");
        let mut lib = lib_with("P-1", &old);
        let mut ed = Edits::default();
        ed.links.insert(old.clone(), "P-1".into());
        bind(&mut lib, &mut ed, &new, "P-1", Bind::NewRev { major: true, note: String::new() }).unwrap();
        assert_eq!(row_rev(&lib, &ed, &new), RowRev::Unreleased { pending: Some(true) });
        // 顺序无关: 标了的排在原版之后
        let plans = plan_release(&lib, &ed, [new.as_str(), old.as_str()], "doc#R1");
        let rev_of_key = |k: &str| plans.iter().find(|p| p.key == k).unwrap().rev.clone();
        assert_eq!((rev_of_key(&old), rev_of_key(&new)), ("A01".to_string(), "B01".to_string()));
        apply_release(&mut lib, &mut ed, &plans, None, "doc R1", "doc#R1", "d", &BTreeMap::new());
        assert_eq!(lib.entries[0].revs.iter().map(|r| r.rev.as_str()).collect::<Vec<_>>(), vec!["A01", "B01"]);
        assert_eq!(row_rev(&lib, &ed, &old), RowRev::At { rev: "A01".into(), current: "B01".into() }, "原版现在是旧版");
        assert_eq!(row_rev(&lib, &ed, &new), RowRev::At { rev: "B01".into(), current: "B01".into() });
        // 同一批补发: 不变, 不重复建版
        let plans = plan_release(&lib, &ed, [old.as_str(), new.as_str()], "doc#R1");
        assert!(plans.iter().all(|p| !p.set));
    }

    #[test]
    fn same_bind_ignore_and_skips() {
        let k1 = key(100.0, "Plane6");
        let mut lib = lib_with("P-1", &k1);
        lib.entries[0].revs.push(Rev { rev: "A01".into(), keys: vec![k1.clone()], ..Default::default() });
        lib.entries.push(Entry { pn: "C-1".into(), spec: "screw-cap M4x12".into(), keys: vec![key(101.0, "Plane6")], ..Default::default() });
        let mut ed = Edits::default();
        let k2 = key(100.3, "Plane6");
        let pool = pm::pool_of(&lib);
        assert!(row_candidates(&pool, &ed, &k2, "").iter().all(|c| c.pn != "C-1"), "标准件条目不参与");
        ignore(&mut ed, &k2, "P-1");
        assert!(row_candidates(&pool, &ed, &k2, "").is_empty());
        // 「同一版本」: 指纹并进 A01, 之后认作 A01
        bind(&mut lib, &mut ed, &k2, "P-1", Bind::Same { rev: String::new() }).unwrap();
        assert_eq!(row_rev(&lib, &ed, &k2), RowRev::At { rev: "A01".into(), current: "A01".into() });
        assert!(row_candidates(&pool, &ed, &k2, "").is_empty(), "已链接不再推荐");
        // 手动行 / 标准件 不参与版本
        ed.links.insert("manual:m1".into(), "P-1".into());
        assert_eq!(row_rev(&lib, &ed, "manual:m1"), RowRev::None);
        assert!(plan_release(&lib, &ed, ["manual:m1"], "doc#R1").is_empty());
        let ks = key(101.0, "Plane6");
        ed.links.insert(ks.clone(), "C-1".into());
        assert!(plan_release(&lib, &ed, [ks.as_str()], "doc#R1").is_empty());
        assert!(bind(&mut lib, &mut ed, &k2, "NOPE", Bind::Same { rev: String::new() }).is_err());
    }
}
