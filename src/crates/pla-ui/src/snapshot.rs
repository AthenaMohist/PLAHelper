//! [PLA-000 P0-1] 快照文件管家 — 文件级快照(PRD 兜底方案, 唯一实锤可行路径)。
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use pla_bridge::i18n::tr;
use pla_bridge::t;

/// 快照目录策略(R7-4 跟随文档; R36 起与其它存档一起放进 `.pla`): `<文档目录>/.pla/snapshots/`
/// (同一文件夹的文档共用一面快照墙, 源文档记在 meta.json)。旧位置 `<文档目录>/snapshot/` 首次访问时迁移。
/// doc 为 None(尚未定位到文档)时退回 exe 同级 snapshots/(旧行为兜底)。
pub fn snapshot_dir_for(doc: Option<&PathBuf>) -> PathBuf {
    match doc.and_then(|d| d.parent()) {
        Some(p) => {
            let dir = p.join(".pla").join("snapshots");
            migrate_legacy_snapshots(&p.join("snapshot"), &dir);
            dir
        }
        None => fallback_dir(),
    }
}

/// 本进程已检查过迁移的旧目录(快照目录每帧都会取, 迁移检查只做一次)。
static MIGRATED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// R36: 旧快照目录 → `.pla/snapshots`。只**移动**本工具自己产生的文件(SS###.plasticity / SS###.png / meta.json),
/// 其它东西(例如 Plasticity 打开快照时自己建的 `plasticity/` 自动保存目录)原地不动; 旧目录空了才删。
/// 目标已有同名文件 / 文件被占用(快照正开着)→ 跳过, 下次启动再试。
fn migrate_legacy_snapshots(legacy: &std::path::Path, new: &std::path::Path) {
    if let Ok(mut done) = MIGRATED.lock() {
        if done.iter().any(|p| p == legacy) {
            return;
        }
        done.push(legacy.to_path_buf());
    }
    migrate_legacy_snapshots_now(legacy, new);
}

fn is_own_snapshot_file(name: &str) -> bool {
    if name.eq_ignore_ascii_case("meta.json") {
        return true;
    }
    let stem = name
        .strip_suffix(".plasticity")
        .or_else(|| name.strip_suffix(".png"))
        .unwrap_or("");
    stem.len() > 2 && stem[..2].eq_ignore_ascii_case("SS") && stem[2..].chars().all(|c| c.is_ascii_digit())
}

/// 迁移本体(测试直接调)。返回移动的文件数。
fn migrate_legacy_snapshots_now(legacy: &std::path::Path, new: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(legacy) else { return 0 };
    let files: Vec<_> = rd
        .flatten()
        .filter(|e| e.path().is_file() && is_own_snapshot_file(&e.file_name().to_string_lossy()))
        .collect();
    if files.is_empty() || std::fs::create_dir_all(new).is_err() {
        return 0;
    }
    let mut moved = 0;
    for e in files {
        let dst = new.join(e.file_name());
        if !dst.exists() && std::fs::rename(e.path(), &dst).is_ok() {
            moved += 1;
        }
    }
    // 旧目录空了才删(remove_dir 只删空目录)
    let _ = std::fs::remove_dir(legacy);
    moved
}

fn fallback_dir() -> PathBuf {
    let exe = std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    exe.join("snapshots")
}

/// 本地时间显示串 "YYYY-MM-DD HH:MM:SS"(快照 meta 元数据用, 含 ':' 无妨 — 不进文件名)。
pub fn now_local_display() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 8 * 3600;
    let (y, mo, d) = civil_from_days((t / 86400) as i64);
    let secs = t % 86400;
    format!(
        "{y:04}-{mo:02}-{d:02} {:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// 天数 → (年, 月, 日)。Howard Hinnant civil_from_days 算法(不引 chrono)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 下一个快照序号名(R7-10): 扫目录里 SS### / ss### 序列取 max+1 → "SS001"。
/// 短名是产品决定; 源文档/拍摄时间等富信息进 meta.json(R7-10), 不再塞文件名。
fn next_snapshot_stem(dir: &std::path::Path) -> String {
    let mut max = 0u32;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let stem = n
                .strip_suffix(".plasticity")
                .or_else(|| n.strip_suffix(".png"))
                .unwrap_or("");
            let num = stem
                .strip_prefix("SS")
                .or_else(|| stem.strip_prefix("ss"))
                .unwrap_or("");
            if let Ok(v) = num.parse::<u32>() {
                max = max.max(v);
            }
        }
    }
    format!("SS{:03}", max + 1)
}

/// Windows 文件名净化: 非法字符 `\/:*?"<>|` → '-', 去首尾空白与结尾点,
/// 空结果退回 "snapshot"。(QA Bug A: 冒号落盘 os error 123)
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() {
        "snapshot".into()
    } else {
        trimmed
    }
}

/// 手动快照: 定位当前文档(最近修改的 .plasticity), 复制到文档同级 snapshot/ 文件夹,
/// 并截取 Plasticity 主窗口画面存为同名 .png(快照墙缩略图, 尽力而为, 失败不阻断)。
/// 文档定位三路(R7-3, 本机实测 D 盘项目目录的文档只有 Recent 能覆盖):
///   1. Windows Recent *.plasticity.lnk 解析(IShellLink COM) — 覆盖任意保存位置, 最可靠;
///   2. 已知文件夹(SHGetKnownFolderPath, 处理下载重定向到 D:\下载 之类)递归扫深度 2;
///   3. USERPROFILE 下的 Documents/Desktop/Downloads 兜底。
/// doc_key 是软过滤: 命中则取命中集合里最新的, 全体为空时回退全局最新(不再因硬过滤报"找不到")。
pub fn take_manual_snapshot(doc_key: &str, plasticity_hwnd: Option<isize>) -> Result<String, String> {
    let src = find_latest_doc(doc_key).ok_or_else(|| {
        t!(
            "未找到最近修改的 .plasticity 文档 — 已扫 Windows Recent 记录 + 已知文件夹(文档/桌面/下载), \
             关键字 '{doc_key}' 无命中且无任何 .plasticity 候选。请先在 Plasticity 中 Ctrl+S 保存一次。",
            "No recently modified .plasticity document found — scanned Windows Recent + known folders \
             (Documents/Desktop/Downloads); key '{doc_key}' had no match and no .plasticity candidates. \
             Press Ctrl+S in Plasticity once first."
        )
    })?;
    let dir = snapshot_dir_for(Some(&src));
    let _ = std::fs::create_dir_all(&dir);
    // R7-10: 简短序号名 SS001/SS002…; 富信息(源文档/拍摄时间)写 meta.json,
    // 不再拼进文件名。
    let stem = next_snapshot_stem(&dir);
    write_snapshot(doc_key, &src, &dir, &stem, plasticity_hwnd)?;
    Ok(stem)
}

/// R35: 用当前文档覆盖已有快照(名字、收藏保留; 截图与拍摄时间更新)。`name` 可带 `.plasticity` 后缀。
pub fn update_snapshot(doc_key: &str, name: &str, plasticity_hwnd: Option<isize>) -> Result<String, String> {
    let src = find_latest_doc(doc_key).ok_or_else(|| {
        t!(
            "未找到当前文档(关键字 '{doc_key}') — 请先在 Plasticity 中 Ctrl+S 保存一次",
            "Current document not found (key '{doc_key}') — press Ctrl+S in Plasticity once first"
        )
    })?;
    let dir = snapshot_dir_for(Some(&src));
    let stem = name.trim_end_matches(".plasticity").to_string();
    if !dir.join(format!("{stem}.plasticity")).exists() {
        return Err(t!("快照 {stem} 不存在", "Snapshot {stem} does not exist"));
    }
    write_snapshot(doc_key, &src, &dir, &stem, plasticity_hwnd)?;
    Ok(stem)
}

/// 复制当前文档到 `<dir>/<stem>.plasticity` + 窗口截图 + 写元数据(新建与更新共用)。
fn write_snapshot(
    doc_key: &str,
    src: &std::path::Path,
    dir: &std::path::Path,
    stem: &str,
    plasticity_hwnd: Option<isize>,
) -> Result<(), String> {
    let dst = dir.join(format!("{stem}.plasticity"));
    std::fs::copy(&src, &dst).map_err(|e| t!("复制失败: {e}", "Copy failed: {e}"))?;
    // 缩略图: PrintWindow 抓 Plasticity 主窗口 → 同名 .png
    if let Some(hwnd) = plasticity_hwnd {
        let png = dir.join(format!("{stem}.png"));
        if let Err(e) = crate::wincap::capture_window_png(hwnd, &png) {
            eprintln!("[snapshot] 窗口截图失败(不阻断快照): {e}");
        }
    }
    // 元数据: 源文档 + 拍摄时间(悬浮截图时 HUD 右侧文本框显示)
    {
        let (favs, mut info) = load_meta2(doc_key);
        info.insert(
            format!("{stem}.plasticity"),
            (
                src.file_stem().and_then(|s| s.to_str()).unwrap_or("doc").to_string(),
                now_local_display(),
            ),
        );
        let _ = save_meta2(doc_key, &favs, &info); // 尽力而为, 失败不阻断
    }
    Ok(())
}

/// 当前文档对应的快照目录(不创建)。
pub fn snapshot_dir_of(doc_key: &str) -> PathBuf {
    snapshot_dir_for(latest_doc_cached(doc_key).as_ref())
}

// ---------------- R9: 文档跟随型存档(选择集/视口状态) ----------------
/// 文档定位结果缓存(`find_latest_doc` 要扫 Recent 的 .lnk 并逐个解析
/// IShellLinkW, 单帧会被调用十几次 → 不缓存会拖慢 UI)。TTL 2s: 文档切换后
/// 最多延迟 2s 生效, 不影响正确性(目录只用于读写存档)。
static DOC_CACHE: std::sync::Mutex<Option<(String, PathBuf, std::time::Instant)>> =
    std::sync::Mutex::new(None);
const DOC_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// 带缓存的「当前文档路径」。
/// 后台作业(pla-mcp background_*)明确知道文档路径: 钉住 doc_key → 路径, 优先于"最近打开"的查找
/// (后台实例开的文件不一定在用户的最近列表里)。
static DOC_PINS: std::sync::Mutex<Option<std::collections::HashMap<String, PathBuf>>> = std::sync::Mutex::new(None);

pub fn pin_doc_path(doc_key: &str, path: &std::path::Path) {
    if let Ok(mut g) = DOC_PINS.lock() {
        g.get_or_insert_with(Default::default).insert(doc_key.to_string(), path.to_path_buf());
    }
}

pub fn latest_doc_cached(doc_key: &str) -> Option<PathBuf> {
    if let Some(p) = DOC_PINS.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(doc_key).cloned())) {
        return Some(p);
    }
    let now = std::time::Instant::now();
    if let Ok(g) = DOC_CACHE.lock() {
        if let Some((k, p, t)) = &*g {
            if k == doc_key && now.duration_since(*t) < DOC_CACHE_TTL {
                return Some(p.clone());
            }
        }
    }
    let p = find_latest_doc(doc_key)?;
    if let Ok(mut g) = DOC_CACHE.lock() {
        *g = Some((doc_key.to_string(), p.clone(), now));
    }
    Some(p)
}

/// R9: 文档同级存档目录 —— `<文档目录>/.pla/<sub>/<doc_key>`。
/// 选择集/视口状态/材质状态走 `.pla/selections`、`.pla/viewstates`、`.pla/materials`;
/// 快照走 `.pla/snapshots/`(按文件夹共用, 见 snapshot_dir_for)。定位不到文档 → None,
/// 由调用方退回 exe 同级的旧位置。
pub fn doc_side_dir(doc_key: &str, sub: &str) -> Option<PathBuf> {
    let doc = latest_doc_cached(doc_key)?;
    let parent = doc.parent()?;
    Some(parent.join(".pla").join(sub).join(sanitize_filename(doc_key)))
}

/// R9: 旧存档(exe 同级)首次使用时迁到文档同级 — 只复制不删旧文件,
/// 换机/换文档都不会丢历史选择集。失败静默(下次再试)。
pub fn migrate_dir(legacy: &std::path::Path, new: &std::path::Path) {
    if legacy == new || !legacy.is_dir() || new.exists() {
        return;
    }
    copy_tree(legacy, new);
}

/// 递归复制(外发包按供应商分子目录)。失败的条目跳过。
fn copy_tree(src: &std::path::Path, dst: &std::path::Path) {
    if std::fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(src) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_tree(&p, &dst.join(e.file_name()));
        } else {
            let _ = std::fs::copy(&p, dst.join(e.file_name()));
        }
    }
}

// ---------------- 收藏/改名/删除/元数据(R7-6, R7-10) ----------------
/// 边车 meta.json 双段结构(R7-10):
///   { "favs": {快照名: bool}, "info": {快照名: {"doc": 源文档stem, "created": "YYYY-MM-DD HH:MM:SS"}} }
/// 旧格式(整个对象就是 favs map)读取时自动兼容。轻量边车, 不动快照本体。

fn meta_path(dir: &PathBuf) -> PathBuf {
    dir.join("meta.json")
}

type Meta = (
    std::collections::HashMap<String, bool>,
    std::collections::HashMap<String, (String, String)>,
);

fn load_meta2(doc_key: &str) -> Meta {
    let p = meta_path(&snapshot_dir_of(doc_key));
    let v: serde_json::Value = std::fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(serde_json::Value::Null);
    // 旧格式: 根对象没有 "favs" 键 → 整个根就是 favs map
    let (favs_v, info_v) = match v.get("favs") {
        Some(f) => (
            f.clone(),
            v.get("info").cloned().unwrap_or(serde_json::Value::Null),
        ),
        None => (v, serde_json::Value::Null),
    };
    let mut favs = std::collections::HashMap::new();
    if let Some(obj) = favs_v.as_object() {
        for (k, val) in obj {
            if val.as_bool().unwrap_or(false) {
                favs.insert(k.clone(), true);
            }
        }
    }
    let mut info = std::collections::HashMap::new();
    if let Some(obj) = info_v.as_object() {
        for (k, val) in obj {
            let d = val.get("doc").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let c = val
                .get("created")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            info.insert(k.clone(), (d, c));
        }
    }
    (favs, info)
}

fn save_meta2(
    doc_key: &str,
    favs: &std::collections::HashMap<String, bool>,
    info: &std::collections::HashMap<String, (String, String)>,
) -> Result<(), String> {
    let dir = snapshot_dir_of(doc_key);
    let _ = std::fs::create_dir_all(&dir);
    let mut root = serde_json::Map::new();
    root.insert(
        "favs".into(),
        serde_json::to_value(favs).map_err(|e| t!("序列化 favs: {e}", "Serialize favs: {e}"))?,
    );
    let mut info_obj = serde_json::Map::new();
    for (k, (d, c)) in info {
        info_obj.insert(
            k.clone(),
            serde_json::json!({ "doc": d, "created": c }),
        );
    }
    root.insert("info".into(), serde_json::Value::Object(info_obj));
    std::fs::write(
        meta_path(&dir),
        serde_json::to_vec_pretty(&serde_json::Value::Object(root))
            .map_err(|e| t!("序列化 meta: {e}", "Serialize meta: {e}"))?,
    )
    .map_err(|e| t!("写 meta: {e}", "Write meta: {e}"))
}

/// 快照富信息(源文档, 拍摄时间)。快照墙打开时整表读一次, 悬浮显示用。
pub fn load_meta_infos(
    doc_key: &str,
) -> std::collections::HashMap<String, (String, String)> {
    load_meta2(doc_key).1
}

fn load_meta(doc_key: &str) -> std::collections::HashMap<String, bool> {
    load_meta2(doc_key).0
}

/// 收藏的快照名集合。
pub fn load_favs(doc_key: &str) -> std::collections::HashSet<String> {
    load_meta(doc_key)
        .into_iter()
        .filter(|(_, v)| *v)
        .map(|(k, _)| k)
        .collect()
}

/// 设置/取消收藏。
pub fn set_fav(doc_key: &str, name: &str, fav: bool) -> Result<(), String> {
    let (mut favs, info) = load_meta2(doc_key);
    favs.insert(name.to_string(), fav);
    save_meta2(doc_key, &favs, &info)
}

/// 批量删除快照(.plasticity + 同名 .png + meta 条目)。返回实际删除个数。
pub fn delete_snapshots(doc_key: &str, names: &[String]) -> Result<usize, String> {
    let dir = snapshot_dir_of(doc_key);
    let mut removed = 0usize;
    let mut errs = Vec::new();
    for n in names {
        let stem = n.trim_end_matches(".plasticity");
        let mut ok = true;
        for f in [format!("{n}"), format!("{stem}.png")] {
            let p = dir.join(sanitize_filename(&f));
            match std::fs::remove_file(&p) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    ok = false;
                    errs.push(format!("{}: {e}", p.display()));
                }
            }
        }
        if ok {
            removed += 1;
        }
    }
    let (mut favs, mut info) = load_meta2(doc_key);
    let before = favs.len() + info.len();
    favs.retain(|k, _| !names.iter().any(|n| n == k));
    info.retain(|k, _| !names.iter().any(|n| n == k));
    if favs.len() + info.len() != before {
        save_meta2(doc_key, &favs, &info)?;
    }
    if !errs.is_empty() {
        return Err(t!("部分删除失败: {}", "Some deletions failed: {}", errs.join("; ")));
    }
    Ok(removed)
}

/// 快照改名(同步 .plasticity/.png/meta 键)。new_stem 会过文件名净化。
pub fn rename_snapshot(doc_key: &str, old_name: &str, new_stem: &str) -> Result<String, String> {
    let old_stem = old_name.trim_end_matches(".plasticity");
    let new_stem = sanitize_filename(new_stem);
    if new_stem.is_empty() {
        return Err(tr("新名称无效", "Invalid new name").into());
    }
    let dir = snapshot_dir_of(doc_key);
    for (a, b) in [
        (format!("{old_stem}.plasticity"), format!("{new_stem}.plasticity")),
        (format!("{old_stem}.png"), format!("{new_stem}.png")),
    ] {
        let pa = dir.join(sanitize_filename(&a));
        let pb = dir.join(sanitize_filename(&b));
        if pa.exists() {
            if pb.exists() {
                return Err(t!("目标已存在: {}", "Target already exists: {}", pb.display()));
            }
            std::fs::rename(&pa, &pb).map_err(|e| t!("重命名 {} 失败: {e}", "Failed to rename {}: {e}", pa.display()))?;
        }
    }
    let (mut favs, mut info) = load_meta2(doc_key);
    let mut changed = false;
    if let Some(v) = favs.remove(old_name) {
        favs.insert(format!("{new_stem}.plasticity"), v);
        changed = true;
    }
    if let Some(v) = info.remove(old_name) {
        info.insert(format!("{new_stem}.plasticity"), v);
        changed = true;
    }
    if changed {
        save_meta2(doc_key, &favs, &info)?;
    }
    Ok(format!("{new_stem}.plasticity"))
}

/// 快照墙点击 → 用 Plasticity 打开快照文件(新进程 → 新窗口)。
pub fn open_in_plasticity(snapshot_name: &str, doc_key: &str) -> Result<(), String> {
    let dir = snapshot_dir_of(doc_key);
    let path = dir.join(sanitize_filename(snapshot_name));
    if !path.is_file() {
        return Err(t!("快照文件不存在: {}", "Snapshot file does not exist: {}", path.display()));
    }
    let exe = crate::window_finder::plasticity_exe_path()
        .ok_or_else(|| tr("未找到 Plasticity 进程 — 请先打开 Plasticity", "Plasticity process not found — open Plasticity first").to_string())?;
    std::process::Command::new(&exe)
        .arg(&path)
        .spawn()
        .map_err(|e| t!("启动 Plasticity 失败: {e}", "Failed to launch Plasticity: {e}"))?;
    Ok(())
}

/// 打开当前文档的快照文件夹(explorer); 目录不存在则先创建。
pub fn open_snapshot_dir(doc_key: &str) -> Result<(), String> {
    let doc = find_latest_doc(doc_key).ok_or_else(|| {
        t!("未找到当前文档 '{doc_key}.plasticity' 的保存位置，请先在 Plasticity 中 Ctrl+S 保存一次", "Save location of current document '{doc_key}.plasticity' not found — press Ctrl+S in Plasticity once first")
    })?;
    let dir = snapshot_dir_for(Some(&doc));
    std::fs::create_dir_all(&dir).map_err(|e| t!("创建快照目录失败: {e}", "Failed to create snapshot directory: {e}"))?;
    std::process::Command::new("explorer")
        .arg(dir.as_os_str())
        .spawn()
        .map(|_| ())
        .map_err(|e| t!("打开失败: {e}", "Failed to open: {e}"))
}

/// 列出当前文档的现有快照(原 TODO G2-2): 文档同级 snapshot/*.plasticity, 文件名新→旧。
pub fn list_snapshots(doc_key: &str) -> Vec<String> {
    let Some(doc) = find_latest_doc(doc_key) else {
        return Vec::new();
    };
    let dir = snapshot_dir_for(Some(&doc));
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .map(|x| x == "plasticity")
                        .unwrap_or(false)
                })
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.reverse();
    names
}

/// R13: 目录深扫未命中的负缓存 (doc_key, 时刻)。深扫在冷缓存下可达十几秒,
/// 面板每帧都会取文档目录 → 不缓存未命中会让 UI 线程每 2s 卡死一次
/// (切换面板时旧面板滞留、新面板不出现, 实测)。
static NEG_CACHE: std::sync::Mutex<Vec<(String, std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());
const NEG_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);
/// 负缓存最多记几个 doc_key(切换文档/多窗口时互不覆盖)。
const NEG_CACHE_CAP: usize = 16;

/// 候选文档收集器(去重 + 排除快照)。
#[derive(Default)]
struct DocCandidates {
    cands: Vec<(SystemTime, PathBuf)>,
    seen: std::collections::HashSet<PathBuf>,
}

impl DocCandidates {
    fn push(&mut self, p: PathBuf) {
        if !p.is_file() {
            return; // Recent / LevelDB 里可能有已删除/改名的旧目标, 只收现存文件
        }
        // R7-6 & R7-9: 排除 snapshot 目录及历史 -snap-d 快照文件, 杜绝快照套快照。
        let in_snapshot_dir = p.components().any(|c| {
            c.as_os_str()
                .to_str()
                .map(|s| s.eq_ignore_ascii_case("snapshot") || s.eq_ignore_ascii_case("snapshots") || s.eq_ignore_ascii_case(".pla"))
                .unwrap_or(false)
        });
        if in_snapshot_dir {
            return;
        }
        if p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.contains("-snap-d"))
            .unwrap_or(false)
        {
            return;
        }
        let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
        if !self.seen.insert(canon) {
            return;
        }
        if let Ok(meta) = p.metadata() {
            let mt = meta.modified().unwrap_or(UNIX_EPOCH);
            self.cands.push((mt, p));
        }
    }
}

/// 文档定位(R13 分阶段):
/// ① Plasticity 自身最近文件(leveldb) + Windows Recent .lnk — 快, 命中即返回;
/// ② 仅当 ① 未命中: 程序/工作目录祖先 + 已知文件夹深扫 — 慢, 未命中结果负缓存 60s。
fn find_latest_doc(doc_key: &str) -> Option<PathBuf> {
    let mut c = DocCandidates::default();
    // 1) Plasticity 自身 Local Storage (leveldb) 最近打开文件列表 —
    //    Plasticity 内部打开/保存的任何路径(含深层目录/任意盘符)均实时记录在此。
    for p in plasticity_leveldb_targets() {
        c.push(p);
    }
    // 2) Windows Recent .lnk 解析(资源管理器双击打开的文档)。
    for p in recent_plasticity_targets() {
        c.push(p);
    }
    if let Some(p) = match_doc(&mut c.cands, doc_key) {
        return Some(cache_doc_hit(doc_key, p));
    }
    let neg_hit = NEG_CACHE.lock().ok().map_or(false, |g| {
        g.iter()
            .any(|(k, t)| k == doc_key && t.elapsed() < NEG_CACHE_TTL)
    });
    if neg_hit {
        return None;
    }
    // 3) 当前程序/工作目录向上回溯 4 层(覆盖项目仓内 test-docs 等目录)。
    for root in exe_and_cwd_roots() {
        scan_dir_recursive(&root, 3, &mut |p| c.push(p));
    }
    // 4) 已知文件夹(SHGetKnownFolderPath, 跟随系统重定向) 递归深度 5。
    for (root, depth) in known_roots() {
        scan_dir_recursive(&root, depth, &mut |p| c.push(p));
    }
    match match_doc(&mut c.cands, doc_key) {
        Some(p) => Some(cache_doc_hit(doc_key, p)),
        None => {
            if let Ok(mut g) = NEG_CACHE.lock() {
                g.retain(|(k, t)| k != doc_key && t.elapsed() < NEG_CACHE_TTL);
                if g.len() >= NEG_CACHE_CAP {
                    g.remove(0);
                }
                g.push((doc_key.to_string(), std::time::Instant::now()));
            }
            None
        }
    }
}

/// 命中写入正缓存并清掉该 doc_key 的负缓存。
fn cache_doc_hit(doc_key: &str, p: PathBuf) -> PathBuf {
    if let Ok(mut g) = DOC_CACHE.lock() {
        *g = Some((doc_key.to_string(), p.clone(), std::time::Instant::now()));
    }
    if let Ok(mut g) = NEG_CACHE.lock() {
        g.retain(|(k, _)| k != doc_key);
    }
    p
}

/// 候选 → doc_key 精确/子串过滤 → 取最新。
fn match_doc(cands: &mut [(SystemTime, PathBuf)], doc_key: &str) -> Option<PathBuf> {
    if cands.is_empty() {
        return None;
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0)); // 新→旧
    let key = doc_key.trim().trim_end_matches(".plasticity").trim();
    let matched = if key.is_empty() || key.eq_ignore_ascii_case("untitled") {
        cands.first().map(|(_, p)| p.clone())
    } else {
        let key_lower = key.to_lowercase();
        // 优先 1: 文件名 stem 精确匹配(忽略大小写) — 例如 key="model1" 精确命中 model1.plasticity,
        // 绝不会被同目录的 model1_prev1.plasticity 或其它目录的 testbed.plasticity 劫持。
        cands
            .iter()
            .find(|(_, p)| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case(key))
                    .unwrap_or(false)
            })
            .or_else(|| {
                // 优先 2: 文件名包含 key(排除 Plasticity 自动备份后缀 _prev/_hour/_day/_autosave)。
                cands.iter().find(|(_, p)| {
                    let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                        return false;
                    };
                    let s_low = stem.to_lowercase();
                    let is_auto_backup = s_low.contains("_prev")
                        || s_low.contains("_hour")
                        || s_low.contains("_day")
                        || s_low.contains("_autosave");
                    !is_auto_backup && s_low.contains(&key_lower)
                })
            })
            .map(|(_, p)| p.clone())
        // 注意: 当 doc_key 为明确文档名(如 "model1")时, 若未找到匹配文档, 绝不回退 cands.first()!
        // 否则会把毫不相干的其它文档(如 testbed/testjig)当成当前文档拍快照或打开。
    };
    matched
}

/// 解析 `%APPDATA%\Plasticity\Local Storage\leveldb\*.{log,ldb}` 中记录的 `.plasticity` 路径。
/// Plasticity 将最近打开的文档列表以 JSON (`[{"path":"C:\\...\\model1.plasticity","lastOpened":...}]`)
/// 写入 LevelDB(可能为 UTF-8 或偶/奇字节对齐的 UTF-16LE)。
/// 读整个文件, 允许别的进程同时开着写 / 删(Windows 共享模式全开)。
fn read_shared(p: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0x1 | 0x2 | 0x4); // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    }
    let mut f = o.open(p).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn plasticity_leveldb_targets() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let appdata = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs_home().join("AppData").join("Roaming"));
    let leveldb_dir = appdata
        .join("Plasticity")
        .join("Local Storage")
        .join("leveldb");
    let Ok(rd) = std::fs::read_dir(&leveldb_dir) else {
        return out;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|x| x.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("log") || ext.eq_ignore_ascii_case("ldb"))
                .unwrap_or(false)
        })
        .map(|p| {
            let mt = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (mt, p)
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0)); // 新→旧

    for (_, file_path) in files {
        // Plasticity 开着时它自己的 .log(最新的最近文件都在里面)按独占写打开着: 普通读会被拒(共享冲突),
        // 必须带 FILE_SHARE_READ | WRITE | DELETE 打开(2026-12-15: 最近打开的 "firmware JIG" 因此没找到, 存档落到了 exe 旁边)
        let Some(bytes) = read_shared(&file_path) else {
            continue;
        };
        // 视图 1: UTF-8
        extract_plasticity_paths_from_text(&String::from_utf8_lossy(&bytes), &mut out);
        // 视图 2: UTF-16LE (偶数偏移)
        if bytes.len() >= 2 {
            let u16s: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            extract_plasticity_paths_from_text(&String::from_utf16_lossy(&u16s), &mut out);
        }
        // 视图 3: UTF-16LE (奇数偏移 — LevelDB 变长键后常出现奇数起点)
        if bytes.len() >= 3 {
            let u16s: Vec<u16> = bytes[1..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            extract_plasticity_paths_from_text(&String::from_utf16_lossy(&u16s), &mut out);
        }
    }
    out
}

/// 从解码后的文本中提取 `"path":"...*.plasticity"`。
fn extract_plasticity_paths_from_text(text: &str, out: &mut Vec<PathBuf>) {
    let needle = "\"path\":\"";
    let mut rest = text;
    while let Some(idx) = rest.find(needle) {
        let after = &rest[idx + needle.len()..];
        if let Some(end_q) = after.find('"') {
            let raw = &after[..end_q];
            let unescaped = raw.replace("\\\\", "\\").replace("\\/", "/");
            if unescaped.to_lowercase().ends_with(".plasticity") {
                out.push(PathBuf::from(unescaped));
            }
            rest = &after[end_q + 1..];
        } else {
            break;
        }
    }
}

/// 当前 exe 及工作目录的向上祖先目录(覆盖项目工作区内的测试文档)。
fn exe_and_cwd_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in [std::env::current_exe().ok(), std::env::current_dir().ok()].into_iter().flatten() {
        let mut cur = if base.is_file() {
            base.parent().map(|p| p.to_path_buf())
        } else {
            Some(base)
        };
        for _ in 0..5 {
            let Some(p) = cur else { break };
            roots.push(p.clone());
            cur = p.parent().map(|parent| parent.to_path_buf());
        }
    }
    let mut seen = std::collections::HashSet::new();
    roots.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    roots
}

/// 已知文件夹扫描根: SHGetKnownFolderPath(跟随重定向) + USERPROFILE 兜底, 去重。
fn known_roots() -> Vec<(PathBuf, u8)> {
    use known_folder::folder_id;
    let mut roots = Vec::new();
    for fid in [
        folder_id::DOCUMENTS,
        folder_id::DESKTOP,
        folder_id::DOWNLOADS,
    ] {
        if let Some(p) = known_folder::path(fid) {
            roots.push((p, 5));
        }
    }
    let home = dirs_home();
    roots.push((home.join("Documents"), 5));
    roots.push((home.join("Desktop"), 4));
    roots.push((home.join("Downloads"), 4));
    roots.push((home.clone(), 2));
    let mut seen = std::collections::HashSet::new();
    roots.retain(|(p, _)| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    roots
}

/// 深度受限递归扫描 .plasticity 文件(深度 0 = 只扫本层)。
fn scan_dir_recursive(dir: &PathBuf, depth: u8, push: &mut impl FnMut(PathBuf)) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            // 跳过明显的系统/构建/缓存/快照目录, 避免深扫时耗时或踩进快照目录
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.')
                || matches!(
                    name,
                    "AppData"
                        | "target"
                        | "node_modules"
                        | "snapshot"
                        | "snapshots"
                        | "Programs"
                        | "Windows"
                        | "Program Files"
                        | "Program Files (x86)"
                )
            {
                continue;
            }
            if depth > 0 {
                scan_dir_recursive(&p, depth - 1, push);
            }
        } else if p
            .extension()
            .map(|x| x == "plasticity")
            .unwrap_or(false)
        {
            push(p);
        }
    }
}

/// Known Folder API 封装(windows crate, 仅 cfg(windows) 生效, 其它平台空实现)。
mod known_folder {
    #[cfg(windows)]
    pub mod folder_id {
        pub use windows::Win32::UI::Shell::{
            FOLDERID_Desktop as DESKTOP, FOLDERID_Documents as DOCUMENTS,
            FOLDERID_Downloads as DOWNLOADS,
        };
    }

    /// SHGetKnownFolderPath → PWSTR(调用方持有, 用完 CoTaskMemFree)。
    #[cfg(windows)]
    pub fn path(fid: windows::core::GUID) -> Option<std::path::PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
        unsafe {
            match SHGetKnownFolderPath(&fid, KNOWN_FOLDER_FLAG(0), None) {
                Ok(pw) => {
                    let s = pw.to_string().ok();
                    CoTaskMemFree(Some(pw.as_ptr() as *const _));
                    s.map(std::path::PathBuf::from)
                }
                Err(_) => None,
            }
        }
    }

    #[cfg(not(windows))]
    pub mod folder_id {
        pub const DOCUMENTS: u32 = 0;
        pub const DESKTOP: u32 = 0;
        pub const DOWNLOADS: u32 = 0;
    }
    #[cfg(not(windows))]
    pub fn path(_fid: u32) -> Option<std::path::PathBuf> {
        None
    }
}

/// 解析 Windows Recent 中所有 *.plasticity.lnk 的目标完整路径。
/// COM: CoInitializeEx → CoCreateInstance(ShellLink) → IPersistFile::Load → IShellLinkW::GetPath。
/// 注: windows-0.52 未生成 CLSID_ShellLink 常量, 手写 GUID(00021401-0000-0000-C000-000000000046)。
#[cfg(windows)]
fn recent_plasticity_targets() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{ComInterface, GUID, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, SHGetKnownFolderPath, FOLDERID_Recent, KNOWN_FOLDER_FLAG};

    // CLSID_ShellLink 的稳定值(自 Windows 95 起未变)
    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);

    let mut out = Vec::new();
    unsafe {
        // 可能已被宿主初始化为其它模式, RPC_E_CHANGED_MODE 时 apartment 仍就绪, 照常继续
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let recent_dir = match SHGetKnownFolderPath(&FOLDERID_Recent, KNOWN_FOLDER_FLAG(0), None) {
            Ok(pw) => {
                let s = pw.to_string().ok().map(PathBuf::from);
                windows::Win32::System::Com::CoTaskMemFree(Some(pw.as_ptr() as *const _));
                s
            }
            Err(_) => None,
        };
        let Some(recent_dir) = recent_dir else { return out };

        let Ok(rd) = std::fs::read_dir(&recent_dir) else { return out };
        let mut lnks: Vec<std::path::PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.to_lowercase().ends_with(".plasticity.lnk"))
                    .unwrap_or(false)
            })
            .collect();
        lnks.sort_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH)
        });
        lnks.reverse(); // 新→旧

        let shell_link: IShellLinkW =
            match CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER) {
                Ok(sl) => sl,
                Err(_) => return out,
            };
        let persist: IPersistFile = match shell_link.cast() {
            Ok(p) => p,
            Err(_) => return out,
        };

        for lnk in lnks {
            let wide: Vec<u16> = std::ffi::OsStr::new(&lnk)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            if persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).is_err() {
                continue;
            }
            let mut buf = [0u16; 1024];
            // GetPath(pszfile, pfd: *mut WIN32_FIND_DATAW, fflags) — 不需要 find data, 传 null
            if shell_link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_err() {
                continue;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            if len == 0 {
                continue;
            }
            let target = String::from_utf16_lossy(&buf[..len]);
            let target = target.trim_end_matches('\0').trim();
            if target.to_lowercase().ends_with(".plasticity") {
                out.push(PathBuf::from(target));
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn recent_plasticity_targets() -> Vec<PathBuf> {
    Vec::new()
}

fn dirs_home() -> PathBuf {
    std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("C:\\Users"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本机排查用(cargo test -- --ignored probe_doc_lookup --nocapture, PLA_PROBE_DOC=文档名)。
    #[test]
    #[ignore]
    fn probe_doc_lookup() {
        let key = std::env::var("PLA_PROBE_DOC").unwrap_or_default();
        let ld = plasticity_leveldb_targets();
        println!("leveldb targets: {}", ld.len());
        for p in ld.iter().filter(|p| p.to_string_lossy().contains(&key)) {
            println!("  ld hit: {} exists={}", p.display(), p.exists());
        }
        println!("find_latest_doc: {:?}", find_latest_doc(&key));
    }

    /// 净化函数: 非法字符全替换, 边界输入兜底(返工单要求)。
    #[test]
    fn sanitize_filename_replaces_illegal_chars() {
        assert_eq!(sanitize_filename("12:30:45"), "12-30-45");
        assert_eq!(sanitize_filename("a/b\\c:d*e?f\"g<h>i|j"), "a-b-c-d-e-f-g-h-i-j");
        assert_eq!(sanitize_filename("普通:名称"), "普通-名称");
        assert_eq!(sanitize_filename("  "), "snapshot");
        assert_eq!(sanitize_filename("..."), "snapshot");
        assert_eq!(sanitize_filename("end."), "end");
        // 组合名(文档 stem + 时间戳)整体净化后可直接落盘。
        let name = sanitize_filename(&format!("my{}doc-{}", ":", now_local_display()));
        let path = std::env::temp_dir().join(format!("{name}.plasticity"));
        std::fs::write(&path, b"probe").expect("净化后文件名仍无法落盘");
        std::fs::remove_file(&path).ok();
    }

    /// 回归(QA Bug A): 快照文件名不得含 Windows 非法字符, 且能实际落盘。
    #[test]
    fn snapshot_filename_legal_and_writable_on_windows() {
        let name = sanitize_filename(&format!("test_doc-{}", now_local_display()));
        assert!(!name.contains(':'), "文件名含非法字符 ':' : {name}");
        assert!(!name.contains(['\\', '/', '*', '?', '"', '<', '>', '|']));
        let path = std::env::temp_dir().join(format!("{name}.plasticity"));
        std::fs::write(&path, b"probe").expect("快照文件名无法落盘");
        assert!(path.exists());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn extract_leveldb_paths_and_strict_doc_key_match() {
        let mut out = Vec::new();
        let sample = r#"[{"path":"C:\\Users\\frg\\Documents\\BaiduSyncdisk\\AIAgent\\PLAHelper\\test-docs\\model1.plasticity","lastOpened":1793848641814},{"path":"C:\\Users\\frg\\Documents\\testbed.plasticity","lastOpened":1793818174157}]"#;
        extract_plasticity_paths_from_text(sample, &mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0].ends_with("model1.plasticity"));
        assert!(out[1].ends_with("testbed.plasticity"));

        // 严格过滤: 不存在的文档名绝不静默回退到 testbed 等其它文档
        assert!(find_latest_doc("__nonexistent_doc_99999__").is_none());
    }

    /// R13: 未命中走一次深扫后进负缓存, 再查同名不再深扫(UI 线程不再周期性卡死)。
    #[test]
    fn doc_lookup_miss_is_negatively_cached() {
        let key = "__nonexistent_doc_neg_cache__";
        let t0 = std::time::Instant::now();
        assert!(find_latest_doc(key).is_none());
        let first = t0.elapsed();
        let t1 = std::time::Instant::now();
        assert!(find_latest_doc(key).is_none());
        let second = t1.elapsed();
        assert!(
            second < first / 2 || second < std::time::Duration::from_millis(300),
            "second lookup should skip the deep scan: first={first:?} second={second:?}"
        );
    }

    #[test]
    fn legacy_snapshot_dir_migrates_own_files_only() {
        let base = std::env::temp_dir().join(format!("__pla_snapmig_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("snapshot");
        let new = base.join(".pla").join("snapshots");
        std::fs::create_dir_all(legacy.join("plasticity")).unwrap();
        for f in ["SS001.plasticity", "SS001.png", "SS012.plasticity", "meta.json", "notes.txt"] {
            std::fs::write(legacy.join(f), f).unwrap();
        }
        assert_eq!(migrate_legacy_snapshots_now(&legacy, &new), 4);
        for f in ["SS001.plasticity", "SS001.png", "SS012.plasticity", "meta.json"] {
            assert_eq!(std::fs::read_to_string(new.join(f)).unwrap(), f, "{f} 移到 .pla/snapshots");
            assert!(!legacy.join(f).exists(), "{f} 旧位置不再保留");
        }
        assert!(legacy.join("notes.txt").exists(), "不是本工具的文件原地不动");
        assert!(legacy.join("plasticity").is_dir(), "Plasticity 自己的目录原地不动");
        // 目标已有同名 → 不覆盖
        std::fs::write(legacy.join("SS001.png"), "old").unwrap();
        assert_eq!(migrate_legacy_snapshots_now(&legacy, &new), 0);
        assert_eq!(std::fs::read_to_string(new.join("SS001.png")).unwrap(), "SS001.png");
        // 只剩本工具文件且都已迁完 → 旧目录删掉
        let base2 = base.join("b");
        std::fs::create_dir_all(base2.join("snapshot")).unwrap();
        std::fs::write(base2.join("snapshot").join("SS002.plasticity"), "x").unwrap();
        assert_eq!(migrate_legacy_snapshots_now(&base2.join("snapshot"), &base2.join(".pla").join("snapshots")), 1);
        assert!(!base2.join("snapshot").exists(), "空的旧目录删除");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 冒烟(本机手动跑: cargo test -p pla-ui --release -- --ignored --nocapture):
    /// 验证 Recent .lnk 解析能定位到真实文档(用户实际文档在 D 盘项目目录,
    /// 旧版只扫 USERPROFILE 必然报"未找到" — R7-3 根因回归)。
    #[test]
    #[ignore]
    fn recent_lnk_resolves_real_doc_and_snapshot_succeeds() {
        let targets = recent_plasticity_targets();
        println!("Recent 解析到 {} 个 .plasticity 目标:", targets.len());
        for t in &targets {
            println!("  {t:?} (exists={})", t.is_file());
        }
        match find_latest_doc("model1") {
            Some(p) => println!("doc_key=model1 → {p:?}"),
            None => println!("doc_key=model1 → 无候选"),
        }
        let result = take_manual_snapshot("model1", None);
        println!("take_manual_snapshot(model1) = {result:?}");
        assert!(result.is_ok(), "手动快照失败: {result:?}");
        // R7-4 / R36: 快照必须落在文档同级 .pla/snapshots/ 目录
        if let Some(doc) = find_latest_doc("model1") {
            let expect = snapshot_dir_for(Some(&doc));
            println!("期望快照目录: {expect:?} (exists={})", expect.is_dir());
            assert!(expect.is_dir(), "文档同级 snapshot/ 目录未创建");
            let list = list_snapshots("model1");
            println!("list_snapshots(model1) = {list:?}");
            assert!(!list.is_empty(), "文档同级 snapshot/ 中列不到快照");
        }
        // doc_key 无命中时软过滤回退全局最新, 也应成功
        let fallback = take_manual_snapshot("no-such-key-xyz", None);
        println!("take_manual_snapshot(无命中key) = {fallback:?}");
        assert!(fallback.is_ok(), "软过滤回退失败: {fallback:?}");
    }
}


/// 当前文档路径(R7-15 自动快照用: mtime 判断"是否有新保存内容")。
pub fn latest_doc_path(doc_key: &str) -> Option<PathBuf> {
    latest_doc_cached(doc_key)
}

/// 清理策略(R7-15): 按数量上限 + 按时间。返回删除个数。
/// 顺序: 先删超龄, 再按旧→新删到 max_count 以内。附带同名 png/meta 同步删除。
pub fn cleanup_snapshots(doc_key: &str, max_count: usize, max_age_days: u64) -> Result<usize, String> {
    let dir = snapshot_dir_of(doc_key);
    // 收藏快照永不清理(R7-16): favs 来自 meta.json(快照墙 ★)。
    let favs = load_favs(doc_key);
    let mut entries: Vec<(String, std::time::SystemTime)> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .map(|x| x == "plasticity")
                        .unwrap_or(false)
                })
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_string();
                    if favs.contains(&name) {
                        return None; // 收藏项不参与清理
                    }
                    let mt = e.metadata().and_then(|m| m.modified()).ok()?;
                    Some((name, mt))
                })
                .collect()
        })
        .unwrap_or_default();
    if entries.is_empty() {
        return Ok(0);
    }
    entries.sort_by(|a, b| a.1.cmp(&b.1)); // 旧→新
    let now = std::time::SystemTime::now();
    let mut to_delete: Vec<String> = Vec::new();
    if max_age_days > 0 {
        let ttl = std::time::Duration::from_secs(max_age_days * 86400);
        for (name, mt) in &entries {
            if now.duration_since(*mt).map(|d| d > ttl).unwrap_or(false) {
                to_delete.push(name.clone());
            }
        }
    }
    if max_count > 0 {
        let aged = to_delete.len();
        let alive = entries.len() - aged;
        if alive > max_count {
            let mut need = alive - max_count;
            for (name, _) in &entries {
                if need == 0 {
                    break;
                }
                if to_delete.contains(name) {
                    continue;
                }
                to_delete.push(name.clone());
                need -= 1;
            }
        }
    }
    if to_delete.is_empty() {
        return Ok(0);
    }
    delete_snapshots(doc_key, &to_delete)
}
