//! C0: 配置 = 固化一个方案(用户 2026-11-15)—— 可见性(稳定 id)+ 材质指派, 附抓取时可见的实体清单(BOM 用)。
//!
//! 存储布局(跟随文档): `<文档目录>/.pla/configs/<doc_key>/CF001.json` + `CF001.png`。
//! 状态本体是垫片 `cfg.save` 的 JSON, 恢复时原样交给垫片 `cfg.restore`(memento, 不进撤销栈)。
//! 目录 / 列表 / 收藏 / 改名 / 删除 / 更新与视口状态、材质状态共用 `state_store`。

use pla_bridge::t;

use crate::state_store::StateStore;

pub const STORE: StateStore = StateStore { subdir: "configs", legacy_subdir: None, prefix: "CF" };

/// 配置里的可见实体(稳定 id, 名字); 解析不了 → 空。
pub fn members(state: &str) -> Vec<(String, String)> {
    serde_json::from_str::<serde_json::Value>(state)
        .ok()
        .and_then(|v| v["members"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| Some((m["id"].as_str()?.to_string(), m["name"].as_str().unwrap_or("").to_string())))
        .collect()
}

/// 悬浮摘要: 可见实体数 · 隐藏数 · 材质数 · 前几个可见实体名。解析不了如实说。
pub fn brief(state: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(state) else {
        return pla_bridge::i18n::tr("配置数据无法解析", "Configuration data unparsable").into();
    };
    let ms = members(state);
    let hidden = v["vis"]["hidden"].as_array().map_or(0, |a| a.len()) + v["vis"]["invisible"].as_array().map_or(0, |a| a.len());
    let mats = v["mat"]["materials"].as_array().map_or(0, |a| a.len());
    let mut names: Vec<String> = ms.iter().take(4).map(|m| m.1.clone()).collect();
    if ms.len() > 4 {
        names.push("…".into());
    }
    t!(
        "可见 {} 件 · 隐藏 {} · 材质 {} 个 · {}",
        "{} visible · {} hidden · {} materials · {}",
        ms.len(),
        hidden,
        mats,
        if names.is_empty() { "-".to_string() } else { names.join(", ") }
    )
}

/// bom.scan 回包里的实体 id(可见集合)。
pub fn scan_ids(scan: &serde_json::Value) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for l in scan["lines"].as_array().into_iter().flatten() {
        for m in l["members"].as_array().into_iter().flatten() {
            match &m["id"] {
                serde_json::Value::String(s) => {
                    out.insert(s.clone());
                }
                serde_json::Value::Number(n) => {
                    out.insert(n.to_string());
                }
                _ => {}
            }
        }
    }
    out
}

/// 可见集合对上哪个模型配置(BOM 配置的可见性前提, 用户 2026-12-20)。
/// 恰好等于某个配置抓取时的可见实体 → Ok(配置名); 否则 Err(报警文字: 最接近的配置差几个零件)。
pub fn match_visible(doc_key: &str, visible: &std::collections::BTreeSet<String>) -> Result<String, String> {
    let list = STORE.list(doc_key);
    if list.is_empty() {
        return Err(pla_bridge::i18n::tr(
            "这个文档还没有模型配置: BOM 配置要建立在一个模型配置(固定的可见零件)上, 先在「配置」里存一个",
            "This document has no model configuration yet: a BOM configuration has to sit on one (a fixed set of visible parts) - save one under Configurations first",
        )
        .into());
    }
    let mut best: Option<(usize, usize, usize, String)> = None;
    for m in &list {
        let Some(st) = STORE.load(doc_key, &m.name) else { continue };
        let ids: std::collections::BTreeSet<String> = members(&st).into_iter().map(|x| x.0).collect();
        let shown = visible.difference(&ids).count();
        let hidden = ids.difference(visible).count();
        if shown + hidden == 0 {
            return Ok(m.name.clone());
        }
        if best.as_ref().map_or(true, |b| shown + hidden < b.0) {
            best = Some((shown + hidden, shown, hidden, m.name.clone()));
        }
    }
    let (_, shown, hidden, name) = best.unwrap_or_default();
    Err(t!(
        "当前可见零件和任何模型配置都对不上(最接近「{name}」: 多显示 {shown} 个、多隐藏 {hidden} 个, 多半是加载配置后又手动改了显示): 这时的 BOM 不能绑定模型配置。请重新应用那个模型配置, 或把现在的显示另存成新配置",
        "The visible parts match no model configuration (closest: {name}, {shown} extra shown / {hidden} extra hidden - probably visibility was changed by hand after loading it): this BOM cannot be bound to a model configuration. Re-apply that configuration, or save the current visibility as a new one"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_set_must_match_a_config() {
        let doc = format!("__test_cfm_{}", std::process::id());
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>();
        assert!(match_visible(&doc, &ids(&["a"])).is_err());
        let s = r#"{"v":1,"vis":{},"mat":{},"members":[{"id":"a","name":"A"},{"id":"b","name":"B"}]}"#;
        let stem = STORE.save(&doc, s, None).unwrap();
        assert_eq!(match_visible(&doc, &ids(&["a", "b"])).unwrap(), stem);
        let e = match_visible(&doc, &ids(&["a", "c"])).unwrap_err();
        assert!(e.contains(&stem) && e.contains('1'), "{e}");
        let scan = serde_json::json!({ "lines": [{ "members": [{ "id": "a" }, { "id": 7 }] }] });
        assert_eq!(scan_ids(&scan), ids(&["7", "a"]));
        let _ = STORE.delete(&doc, &[stem]);
        let _ = std::fs::remove_dir_all(STORE.dir(&doc));
    }

    #[test]
    fn cf_prefix_members_brief() {
        let doc = format!("__test_cf_{}", std::process::id());
        let s = r#"{"v":1,"vis":{"hidden":["h1"],"invisible":[],"isolations":[]},"mat":{"v":1,"materials":[{"name":"Steel","uuid":"u1"}],"assign":[["a","u1"]]},"members":[{"id":"a","name":"底板"},{"id":"b","name":"螺钉"}]}"#;
        let stem = STORE.save(&doc, s, None).unwrap();
        assert_eq!(stem, "CF001");
        let loaded = STORE.load(&doc, &stem).unwrap();
        assert_eq!(members(&loaded), vec![("a".to_string(), "底板".to_string()), ("b".to_string(), "螺钉".to_string())]);
        let b = brief(&loaded);
        assert!(b.contains('2') && b.contains("底板"), "{b}");
        assert!(brief("nope").contains("无法解析") || brief("nope").contains("unparsable"));
        let _ = STORE.delete(&doc, &[stem]);
        let _ = std::fs::remove_dir_all(STORE.dir(&doc));
    }
}
