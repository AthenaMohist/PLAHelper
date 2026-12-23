//! A1 装配过程 + 爆炸图(设计 docs/DESIGN-assembly-explode.md)。
//!
//! 一份数据两种用法: 每一步 = 一组零件 + 它装进去的路径(从装好的位置往外的若干段)。
//! 光标 `cursor` = 已经装好的步数: 0 = 全部拆开(爆炸图), n = 全部装好; 逐步前进 = 装配过程。
//! 爆炸系数 = 所有偏移乘一个数(滑块 0–100 %)。一步可以"跟随"前面某一步: 那一步拆开时本步跟着一起走(盖板上的螺钉跟盖板)。
//!
//! 只是数据 + 计算: 显示由垫片 `asm.show`(只动显示)做, 这里生成它的参数; 存档在 `<文档目录>/.pla/assembly/<doc>/assembly.json`。
//! 零件引用 = 实体稳定 id(配置也用它, 跨会话不变)或 `g:<组 id>`(PCBA / 外购组整组一起动)。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state_store::StateStore;

/// 只借用"按文档的目录"规则。
pub const STORE: StateStore = StateStore { subdir: "assembly", legacy_subdir: None, prefix: "ASM" };

pub const SRC_AUTO: &str = "auto";
pub const SRC_MANUAL: &str = "manual";

fn src_auto() -> String {
    SRC_AUTO.into()
}
fn yes() -> bool {
    true
}
fn one() -> f64 {
    1.0
}
fn v1() -> u32 {
    1
}

/// 路径的一段: 沿 dir(单位向量)走 dist(文档单位)。src = auto(自动生成, 重新规划会改) / manual(人拖过 / 改过, 锁定)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seg {
    pub dir: [f64; 3],
    pub dist: f64,
    #[serde(default = "src_auto")]
    pub src: String,
}

impl Seg {
    pub fn vec(&self) -> [f64; 3] {
        [self.dir[0] * self.dist, self.dir[1] * self.dist, self.dir[2] * self.dist]
    }
    pub fn manual(&self) -> bool {
        self.src == SRC_MANUAL
    }
}

/// 作业指导书里一步的视角: 标准视角(name = VIEWS 里的, 自动缩放)或记下的视口(name = custom, pose = 垫片 cam.pose 的回包)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepView {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose: Option<Value>,
    /// 记视角时的爆炸系数: 作业指导书这一页按它摆零件, 否则取景对不上(用户 2026-12-23: 150 % 时记的, 按 100 % 摆就偏出画面)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

impl StepView {
    pub fn named(name: &str) -> Self {
        StepView { name: name.into(), pose: None, scale: None }
    }
    pub fn custom(pose: Value, scale: f64) -> Self {
        StepView { name: "custom".into(), pose: Some(pose), scale: Some(scale) }
    }
}

/// 可指定的标准视角(名字 = 垫片 cam.view 的 view)。没指定 = DEFAULT_VIEW。
pub const VIEWS: &[(&str, &str, &str)] = &[("front", "前视", "Front"), ("back", "后视", "Back"), ("left", "左视", "Left"), ("right", "右视", "Right"), ("top", "俯视", "Top"), ("bottom", "仰视", "Bottom")];
pub const DEFAULT_VIEW: &str = "iso";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// 零件引用: "<稳定 id>" / "g:<组 id>"。
    pub items: Vec<String>,
    /// 与 items 同序的显示名(建步骤时记下; 只用于显示)。
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub path: Vec<Seg>,
    /// 跟随的步骤 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
    /// 确定了(只是核对过的标记; 用户 2026-12-22 起虚线不再要求先确定)。
    #[serde(default)]
    pub confirmed: bool,
    /// 这一步的虚线开关。
    #[serde(default = "yes")]
    pub trail: bool,
    #[serde(default)]
    pub note: String,
    /// 步骤本身(成员 / 位置)是人定的: 重新自动规划时原样保留。
    #[serde(default)]
    pub manual: bool,
    /// 绑定 BOM 配置时(docs/DESIGN-kit-tree-bom-configs.md): 这一步属于哪个工序(组件名, 几份时带 #n)。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stage: String,
    /// 搬运步: 把一个装好的下级组件整体装进上级(自己没有零件; 值 = 组件实例 "<组件 id>#<第几份>")。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
    /// 所在组件这一份的搬运步 id: 那一步还没装时, 本步(即使已装进下级组件)跟着它整体偏移。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    /// 静止位置(用户 2026-12-22): 这道工序摆在哪(离装好的位置多远), 不是装配动作、不画虚线。同一工序里的零件都跟着它;
    /// 工序装进上级以后就不再起作用。一般记在工序的底座(第一步)上。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rest: [f64; 3],
    /// 作业指导书这一步用的视角; None = 默认视角(等轴测, 自动缩放)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<StepView>,
}

fn is_zero(v: &[f64; 3]) -> bool {
    norm(*v) < 1e-9
}

impl Step {
    pub fn new(id: String, items: Vec<String>, names: Vec<String>) -> Self {
        Step { id, title: String::new(), items, names, path: Vec::new(), follows: None, confirmed: false, trail: true, note: String::new(), manual: true, stage: String::new(), kit: None, carrier: None, rest: [0.0; 3], view: None }
    }
    /// 没有装配动作。
    pub fn flat(&self) -> bool {
        self.path.iter().all(|g| g.dist.abs() < 1e-9)
    }
    pub fn has_rest(&self) -> bool {
        !is_zero(&self.rest)
    }
    /// 本步自己的总偏移(各段之和)。
    pub fn own(&self) -> [f64; 3] {
        self.path.iter().fold([0.0; 3], |a, s| add(a, s.vec()))
    }
    /// 有人定的东西(步骤本身或任一段)→ 自动规划不动它。
    pub fn locked(&self) -> bool {
        self.manual || self.has_rest() || self.path.iter().any(|s| s.manual())
    }
    pub fn label(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.clone();
        }
        let mut n: Vec<&str> = self.names.iter().map(|s| s.as_str()).filter(|s| !s.is_empty()).collect();
        n.dedup();
        match n.len() {
            0 => format!("{} ×{}", self.id, self.items.len()),
            1 if self.items.len() > 1 => format!("{} ×{}", n[0], self.items.len()),
            1 => n[0].to_string(),
            _ => format!("{} …(+{})", n[0], self.items.len() - 1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assembly {
    #[serde(default = "v1")]
    pub version: u32,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// 爆炸系数(0–1)。
    #[serde(default = "one")]
    pub explode_scale: f64,
    /// 全局虚线总开关 / 只显示当前步(虚线和零件) / 虚线透过零件(放最前)。
    #[serde(default = "yes")]
    pub trails: bool,
    #[serde(default)]
    pub only_current_trail: bool,
    #[serde(default)]
    pub trails_on_top: bool,
    /// 播放 / 逐步前进时, 视口自动切到每一步的视角(没指定的 = 默认视角, 自动缩放)。
    #[serde(default)]
    pub follow_view: bool,
    #[serde(default)]
    pub next_id: u32,
    /// 绑定的 BOM 配置(Some("") = 模型视图; None = 不绑定, 全局按接触规划)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_config: Option<String>,
}

impl Default for Assembly {
    fn default() -> Self {
        Assembly { version: 1, steps: Vec::new(), explode_scale: 1.0, trails: true, only_current_trail: false, trails_on_top: false, follow_view: false, next_id: 0, bom_config: None }
    }
}

pub fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
fn r6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}
fn r6v(a: [f64; 3]) -> [f64; 3] {
    [r6(a[0]), r6(a[1]), r6(a[2])]
}

/// 方向的简写: ±X / ±Y / ±Z, 其它 = 分量。
pub fn dir_text(d: [f64; 3]) -> String {
    for (i, n) in ["X", "Y", "Z"].iter().enumerate() {
        if (d[i].abs() - 1.0).abs() < 1e-6 {
            return format!("{}{n}", if d[i] > 0.0 { "+" } else { "-" });
        }
    }
    format!("({:.2}, {:.2}, {:.2})", d[0], d[1], d[2])
}

/// 路径的简写: "+Z 60, +X 30"。
pub fn path_text(p: &[Seg]) -> String {
    p.iter().map(|s| format!("{} {}", dir_text(s.dir), fmt_num(s.dist))).collect::<Vec<_>>().join(", ")
}

pub fn fmt_num(x: f64) -> String {
    let s = format!("{:.2}", x);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ---------------------------------------------------------------------
// 存档

pub fn path(doc_key: &str) -> PathBuf {
    STORE.dir(doc_key).join("assembly.json")
}

pub fn load(doc_key: &str) -> Assembly {
    std::fs::read_to_string(path(doc_key)).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
}

pub fn mtime(doc_key: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path(doc_key)).and_then(|m| m.modified()).ok()
}

pub fn save(doc_key: &str, a: &Assembly) -> Result<(), String> {
    let p = path(doc_key);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, serde_json::to_vec_pretty(a).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------
// 编辑

impl Assembly {
    pub fn new_id(&mut self) -> String {
        loop {
            self.next_id += 1;
            let id = format!("s{}", self.next_id);
            if !self.steps.iter().any(|s| s.id == id) {
                return id;
            }
        }
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.steps.iter().position(|s| s.id == id)
    }

    /// 哪一步含这个零件引用(稳定 id 直接对; 组引用另由调用方展开)。
    pub fn step_of_item(&self, item: &str) -> Option<usize> {
        self.steps.iter().position(|s| s.items.iter().any(|i| i == item))
    }

    /// 新建一步(从选择)。已在别的步骤里的零件先从那边拿掉(一个零件只属于一步)。返回新步骤下标。
    pub fn add_step(&mut self, items: Vec<(String, String)>, at: Option<usize>) -> usize {
        let ids: BTreeSet<&String> = items.iter().map(|x| &x.0).collect();
        for s in self.steps.iter_mut() {
            let keep: Vec<(String, String)> =
                s.items.iter().cloned().zip(s.names.iter().cloned().chain(std::iter::repeat(String::new()))).filter(|(i, _)| !ids.contains(i)).collect();
            s.items = keep.iter().map(|x| x.0.clone()).collect();
            s.names = keep.iter().map(|x| x.1.clone()).collect();
        }
        self.steps.retain(|s| !s.items.is_empty() || s.kit.is_some());
        let id = self.new_id();
        let st = Step::new(id, items.iter().map(|x| x.0.clone()).collect(), items.iter().map(|x| x.1.clone()).collect());
        let at = at.unwrap_or(self.steps.len()).min(self.steps.len());
        self.steps.insert(at, st);
        self.fix_follows();
        at
    }

    /// 把零件加进某一步(从别的步骤拿过来)。
    pub fn add_items(&mut self, step: usize, items: Vec<(String, String)>) {
        let Some(target) = self.steps.get(step).map(|s| s.id.clone()) else { return };
        let ids: BTreeSet<String> = items.iter().map(|x| x.0.clone()).collect();
        for s in self.steps.iter_mut().filter(|s| s.id != target) {
            let keep: Vec<(String, String)> =
                s.items.iter().cloned().zip(s.names.iter().cloned().chain(std::iter::repeat(String::new()))).filter(|(i, _)| !ids.contains(i)).collect();
            s.items = keep.iter().map(|x| x.0.clone()).collect();
            s.names = keep.iter().map(|x| x.1.clone()).collect();
        }
        if let Some(s) = self.steps.iter_mut().find(|s| s.id == target) {
            s.names.resize(s.items.len(), String::new());
            for (i, n) in items {
                if !s.items.contains(&i) {
                    s.items.push(i);
                    s.names.push(n);
                }
            }
            s.manual = true;
        }
        self.steps.retain(|s| !s.items.is_empty() || s.kit.is_some());
        self.fix_follows();
    }

    pub fn remove_item(&mut self, step: usize, item: &str) {
        if let Some(s) = self.steps.get_mut(step) {
            s.names.resize(s.items.len(), String::new());
            if let Some(i) = s.items.iter().position(|x| x == item) {
                s.items.remove(i);
                s.names.remove(i);
            }
            s.manual = true;
        }
        self.steps.retain(|s| !s.items.is_empty() || s.kit.is_some());
        self.fix_follows();
    }

    pub fn remove_step(&mut self, step: usize) {
        if step < self.steps.len() {
            self.steps.remove(step);
            self.fix_follows();
        }
    }

    /// 上移 / 下移一步(人排过序 = manual)。
    pub fn move_step(&mut self, step: usize, up: bool) -> usize {
        let to = if up { step.checked_sub(1) } else { Some(step + 1).filter(|&t| t < self.steps.len()) };
        let Some(to) = to else { return step };
        self.steps.swap(step, to);
        self.steps[to].manual = true;
        self.fix_follows();
        to
    }

    /// 工序的底座: 同一工序里的第一步, 自己没有装配动作 → 拖它改的是静止位置。
    pub fn is_base(&self, i: usize) -> bool {
        let s = &self.steps[i];
        s.path.is_empty() && s.kit.is_none() && !self.steps[..i].iter().any(|o| o.stage == s.stage && o.carrier == s.carrier)
    }

    /// 这一步涉及的零件引用: 自己的零件; 搬运步 = 那个下级组件里的全部零件(含更下层的)。
    pub fn refs_of(&self, i: usize) -> Vec<String> {
        if self.steps[i].kit.is_none() {
            return self.steps[i].items.clone();
        }
        (0..self.steps.len()).filter(|&j| j != i && self.chain(j).contains(&i)).flat_map(|j| self.steps[j].items.iter().cloned()).collect()
    }

    /// 跟随别的步骤、自己没有路径 → 跟那一步一起装(同一步): 返回那一步; 其它 = 自己。
    pub fn lead(&self, i: usize) -> usize {
        let mut x = i;
        while self.steps[x].kit.is_none() && self.steps[x].flat() {
            match self.steps[x].follows.as_ref().and_then(|f| self.index_of(f)) {
                Some(j) if j < x => x = j,
                _ => return i,
            }
        }
        if self.steps[x].flat() { i } else { x }
    }

    /// 自己 + 一层层往上的搬运步。
    fn chain(&self, i: usize) -> Vec<usize> {
        let mut v = vec![i];
        while let Some(j) = self.steps[v[v.len() - 1]].carrier.as_ref().and_then(|c| self.index_of(c)).filter(|j| !v.contains(j)) {
            v.push(j);
        }
        v
    }

    /// 「只显示当前步」时第 j 步留不留: 当前步 cur 本身, 和同一工序里已经装上的(含整体装进来的下级组件); 没有工序 = 已装的都留。
    pub fn in_focus(&self, j: usize, cur: usize) -> bool {
        let Some(c) = self.steps.get(cur) else { return true };
        let (ch, at) = (self.chain(j), self.lead(j));
        if at == cur || ch.contains(&cur) {
            return true;
        }
        at <= cur && (c.stage.is_empty() || ch.iter().any(|&x| x <= cur && self.steps[x].stage == c.stage))
    }

    /// 下级组件要先装好才能装进上级: 顺序反了的步数。
    fn carrier_errors(steps: &[Step]) -> usize {
        steps.iter().enumerate().filter(|(i, s)| s.carrier.as_ref().is_some_and(|c| steps[..*i].iter().any(|o| o.id == *c))).count()
    }

    fn set_order(&mut self, order: Vec<Step>) -> Result<(), String> {
        if Self::carrier_errors(&order) > Self::carrier_errors(&self.steps) {
            return Err(pla_bridge::t!("下级组件要先装好, 才能装进上级: 不能挪到「装入」它的那一步后面", "A sub-kit must be finished before it is installed: it cannot go after its Install step"));
        }
        self.steps = order;
        self.fix_follows();
        Ok(())
    }

    /// 拖动排序: 把一步挪到另一步的前 / 后(同一工序里)。→ 新下标。
    pub fn move_to(&mut self, id: &str, target: &str, after: bool) -> Result<usize, String> {
        let (Some(from), Some(to)) = (self.index_of(id), self.index_of(target)) else { return Err(format!("no step {id} / {target}")) };
        if from == to {
            return Ok(from);
        }
        if self.steps[from].stage != self.steps[to].stage {
            return Err(pla_bridge::t!("步骤只能在自己的工序里换位置(哪个零件属于哪道工序由 BOM 配置决定); 整道工序可以拖它的标题", "A step can only move within its own stage (the BOM configuration decides which stage a part belongs to); drag the stage title to move the whole stage"));
        }
        let mut v = self.steps.clone();
        let mut s = v.remove(from);
        s.manual = true;
        let p = v.iter().position(|x| x.id == target).unwrap_or(0) + after as usize;
        v.insert(p, s);
        self.set_order(v)?;
        self.rebase(self.group_first(p));
        Ok(p)
    }

    /// 把整道工序挪到另一道工序的前 / 后。
    pub fn move_stage(&mut self, stage: &str, target: &str, after: bool) -> Result<(), String> {
        if stage == target {
            return Ok(());
        }
        let (mut block, mut v): (Vec<Step>, Vec<Step>) = self.steps.iter().cloned().partition(|s| s.stage == stage);
        let at = if after { v.iter().rposition(|s| s.stage == target).map(|p| p + 1) } else { v.iter().position(|s| s.stage == target) };
        let (Some(at), Some(first)) = (at, block.first_mut()) else { return Err(format!("no stage {stage} / {target}")) };
        first.manual = true;
        v.splice(at..at, block);
        self.set_order(v)
    }

    /// 视口里拖了底座: 改静止位置(dist = 显示上的距离, 当时爆炸系数 k)。
    pub fn apply_rest_drag(&mut self, step: usize, dir: [f64; 3], dist: f64, k: f64) {
        let d = if k.abs() > 1e-9 { dist / k } else { dist };
        if let Some(s) = self.steps.get_mut(step) {
            s.rest = r6v(add(s.rest, scale(dir, d)));
        }
    }

    /// 跟随只能指向更早的步骤(否则拆开时会互相等)。指向不存在 / 更晚的 → 去掉。
    pub fn fix_follows(&mut self) {
        let ids: Vec<String> = self.steps.iter().map(|s| s.id.clone()).collect();
        for (i, s) in self.steps.iter_mut().enumerate() {
            if let Some(f) = &s.follows {
                if !ids[..i].contains(f) {
                    s.follows = None;
                }
            }
        }
    }

    /// 视口里沿 dir 拖了 dist(显示上的, 文档单位; 当时爆炸系数 k)→ 改本步路径: 最后一段同轴 → 改它的长度(过零翻向, 归零删掉);
    /// 否则接一段新的。改过的段都是 manual。
    pub fn apply_drag(&mut self, step: usize, dir: [f64; 3], dist: f64, k: f64) {
        let Some(s) = self.steps.get_mut(step) else { return };
        let d = if k.abs() > 1e-9 { dist / k } else { dist };
        if d.abs() < 1e-9 {
            return;
        }
        let n = norm(dir);
        if n < 1e-12 {
            return;
        }
        let u = scale(dir, 1.0 / n);
        if let Some(last) = s.path.last_mut() {
            let c = dot(last.dir, u);
            if (c.abs() - 1.0).abs() < 1e-6 {
                let v = last.dist * c + d; // 沿 u 的分量
                if v.abs() < 1e-6 {
                    s.path.pop();
                } else {
                    last.dir = if v > 0.0 { u } else { scale(u, -1.0) };
                    last.dist = r6(v.abs());
                    last.src = SRC_MANUAL.into();
                }
                return;
            }
        }
        s.path.push(Seg { dir: if d > 0.0 { u } else { scale(u, -1.0) }, dist: r6(d.abs()), src: SRC_MANUAL.into() });
    }

    /// 「还给自动」: 本步和它的段都标回 auto(下次自动规划重算)。
    pub fn release(&mut self, step: usize) {
        if let Some(s) = self.steps.get_mut(step) {
            s.manual = false;
            s.rest = [0.0; 3];
            for g in s.path.iter_mut() {
                g.src = SRC_AUTO.into();
            }
        }
    }

    // -----------------------------------------------------------------
    // 显示

    /// 第 i 步在光标 cursor、系数 k 时的 (跟随带来的偏移, 本步总偏移)。已装好的步 = 零。
    pub fn offset_of(&self, i: usize, cursor: usize, k: f64) -> ([f64; 3], [f64; 3]) {
        let mut carry = [0.0; 3];
        if i < cursor {
            return (carry, carry);
        }
        let mut seen = BTreeSet::new();
        let mut cur = self.steps[i].follows.clone();
        while let Some(f) = cur {
            if !seen.insert(f.clone()) {
                break;
            }
            match self.index_of(&f) {
                Some(j) if j < i => {
                    if j >= cursor {
                        carry = add(carry, scale(self.steps[j].own(), k));
                    }
                    cur = self.steps[j].follows.clone();
                }
                _ => break,
            }
        }
        let own = scale(self.steps[i].own(), k);
        (carry, add(carry, own))
    }

    /// 每一步所在工序摆在哪(离模型原位的偏移)。用户 2026-12-22: 前面的步骤决定后面的位置, 不能反过来 ——
    ///   没有下级组件的工序 = 自己的静止位置; 接收下级组件的工序从最早开始做的那个下级往上推: 上级 = 下级现在的位置 − 装入路径;
    ///   下级就是底座(工序第一步)时没有装入路径, 上级就在下级那里。并行的另一个下级组件: 摆在上级旁边, 离它一段自己的装入路径。
    fn frames(&self, k: f64) -> Vec<[f64; 3]> {
        let n = self.steps.len();
        // 工序 = 同名同搬运步的一组, 用第一步的下标代表
        let gid: Vec<usize> = (0..n).map(|i| self.group_first(i)).collect();
        // 工序 → (它的搬运步, 上级工序)
        let up: Vec<Option<(usize, usize)>> = (0..n).map(|g| self.steps[g].carrier.as_ref().and_then(|c| self.index_of(c)).map(|j| (j, gid[j]))).collect();
        // 工序(含它的全部下级)最早从哪一步开始
        let mut start: Vec<usize> = gid.clone();
        for g in (0..n).filter(|&g| gid[g] == g) {
            let (mut cur, mut guard) = (g, 0);
            while let Some((_, p)) = up[cur].filter(|_| guard < 64) {
                start[p] = start[p].min(g);
                cur = p;
                guard += 1;
            }
        }
        // 工序 → 最早的下级 (搬运步, 下级工序)
        let mut first: Vec<Option<(usize, usize)>> = vec![None; n];
        for g in (0..n).filter(|&g| gid[g] == g) {
            if let Some((j, p)) = up[g] {
                if first[p].is_none_or(|(_, q)| start[g] < start[q]) {
                    first[p] = Some((j, g));
                }
            }
        }
        let wait = |j: usize| self.offset_of(j, 0, k).1;
        let rest = |g: usize| -> [f64; 3] {
            if self.steps[g].kit.is_some() {
                return [0.0; 3]; // 底座是下级组件: 位置由它定
            }
            (0..n).filter(|&i| gid[i] == g).fold([0.0; 3], |a, i| add(a, scale(self.steps[i].rest, k)))
        };
        // 从最早的下级一路推上来(不算分支的起点)
        let rise = |g: usize| -> [f64; 3] {
            let mut line = vec![g];
            while let Some((_, c)) = first[line[line.len() - 1]].filter(|(_, c)| !line.contains(c)) {
                line.push(c);
            }
            let mut p = [0.0; 3];
            for (d, &x) in line.iter().enumerate().rev() {
                if d + 1 < line.len() {
                    p = sub(p, wait(first[x].map(|f| f.0).unwrap_or(x)));
                }
                p = add(p, rest(x));
            }
            p
        };
        // 分支起点: 沿"最早的下级"关系往上走到头; 到根 = 0, 否则 = 那个上级 + 它的装入路径
        let mut out = vec![[0.0; 3]; n];
        for i in 0..n {
            let (mut g, mut p, mut guard) = (gid[i], rise(gid[i]), 0);
            while let Some((j, q)) = up[g].filter(|_| guard < 64) {
                if first[q].map(|f| f.1) != Some(g) {
                    p = add(p, add(wait(j), rise(q)));
                }
                g = q;
                guard += 1;
            }
            out[i] = p;
        }
        out
    }

    /// 同一工序(同名、同一个搬运步)的第一步。
    fn group_first(&self, i: usize) -> usize {
        let s = &self.steps[i];
        self.steps.iter().position(|o| o.stage == s.stage && o.carrier == s.carrier).unwrap_or(i)
    }

    /// 底座是下级组件: 它留在前面步骤装好的地方, 没有装入动作。
    pub fn is_kit_base(&self, i: usize) -> bool {
        self.steps[i].kit.is_some() && self.steps[i].path.is_empty() && self.group_first(i) == i
    }

    /// 同 offset_of, 再加上所在工序摆的位置(所在下级组件还没装进上级 = 下级自己的位置, 装了 = 上级的位置; 可多层)。
    /// 显示 / 爆炸 STEP 都用这个。
    pub fn offset_full(&self, i: usize, cursor: usize, k: f64) -> ([f64; 3], [f64; 3]) {
        let (carry, total) = self.offset_of(i, cursor, k);
        let (mut x, mut guard) = (i, 0);
        while let Some(j) = self.steps[x].carrier.as_ref().and_then(|c| self.index_of(c)).filter(|&j| j < cursor && guard < 64) {
            x = j;
            guard += 1;
        }
        let p = self.frames(k)[x];
        (add(carry, p), add(total, p))
    }

    /// 每道工序的第一步 = 底座, 没有装配动作。第一步带着路径、原来的底座(没有路径)还在 → 两者对调:
    /// 原底座沿反方向装过来(相对运动不变)。静止位置归到新底座(底座是下级组件时由下级定, 去掉)。
    fn rebase(&mut self, g: usize) {
        let mem: Vec<usize> = (0..self.steps.len()).filter(|&i| self.group_first(i) == g).collect();
        if !self.steps[g].path.is_empty() {
            if let Some(&b) = mem.iter().find(|&&i| i != g && self.steps[i].path.is_empty()) {
                let p = std::mem::take(&mut self.steps[g].path);
                self.steps[b].path = p.into_iter().rev().map(|s| Seg { dir: scale(s.dir, -1.0), ..s }).collect();
                self.steps[g].follows = None;
            }
        }
        let r = mem.iter().fold([0.0; 3], |a, &i| add(a, self.steps[i].rest));
        for i in mem {
            self.steps[i].rest = [0.0; 3];
        }
        if self.steps[g].kit.is_none() {
            self.steps[g].rest = r;
        }
    }
    /// 第 i 步的虚线点(件中心的偏移): 跟随偏移 → 逐段累加。
    pub fn trail_of(&self, i: usize, cursor: usize, k: f64) -> Vec<[f64; 3]> {
        let i = self.lead(i); // 跟着别的步骤走的, 走的是那一步的路径
        let (carry, _) = self.offset_full(i, cursor, k);
        let mut pts = vec![carry];
        let mut p = carry;
        for s in &self.steps[i].path {
            p = add(p, scale(s.vec(), k));
            pts.push(r6v(p));
        }
        // 搬运步: 下级组件还没装进来时停在它自己的静止位置上
        if self.steps[i].kit.is_some() && i >= cursor {
            if let Some(j) = self.steps.iter().position(|s| s.carrier.as_ref() == Some(&self.steps[i].id)) {
                let q = self.frames(k)[j];
                if norm(sub(q, p)) > 1e-6 {
                    pts.push(r6v(q));
                }
            }
        }
        pts
    }

    /// 每一步是不是静止的(用户 2026-12-23): 装它时什么都不动(底座、留在原处的半成品、没给路径的零件)。
    /// 静止的不单独占一步: 播放跳过, 不编号, 作业指导书并到下一个会动的步骤那一页。
    pub fn still(&self) -> Vec<bool> {
        let n = self.steps.len();
        let flat: Vec<bool> = self.steps.iter().map(|s| s.flat()).collect();
        if !flat.contains(&true) {
            return flat;
        }
        let f = self.frames(1.0);
        // 搬运步没有路径, 但下级组件和上级摆的地方不同 → 装入时还是会动
        (0..n).map(|i| flat[i] && !(self.steps[i].kit.is_some() && (0..n).any(|j| self.steps[j].carrier.as_ref() == Some(&self.steps[i].id) && norm(sub(f[j], f[i])) > 1e-6))).collect()
    }

    /// 给人看的步号: 只数会动的步骤, 从 1 开始; 静止的 = None。
    pub fn numbers(&self) -> Vec<Option<usize>> {
        let mut k = 0;
        self.still()
            .into_iter()
            .map(|s| {
                (!s).then(|| {
                    k += 1;
                    k
                })
            })
            .collect()
    }

    /// 这一步的零件表: 搬运步 = 那个下级组件 ×1, 其它 = 自己的零件。
    pub fn parts_in(&self, i: usize) -> Vec<(String, usize)> {
        let s = &self.steps[i];
        if s.kit.is_none() {
            return parts_of(s);
        }
        let name = self.steps.iter().find(|o| o.carrier.as_ref() == Some(&s.id)).map(|o| o.stage.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| s.label());
        vec![(name, 1)]
    }

    fn trail_visible(&self, i: usize, cursor: usize) -> bool {
        let l = self.lead(i);
        self.trails && self.steps[i].trail && !self.steps[l].path.is_empty() && l >= cursor && (!self.only_current_trail || l == cursor)
    }
}

/// 从 from 起第一个会动的步骤(没有 = 步数, 即全部装好)。
pub fn next_move(still: &[bool], from: usize) -> usize {
    (from..still.len()).find(|&i| !still[i]).unwrap_or(still.len())
}

/// before 之前最近的一个会动的步骤。
pub fn prev_move(still: &[bool], before: usize) -> Option<usize> {
    (0..before.min(still.len())).rev().find(|&i| !still[i])
}

/// 一次显示的选项。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewOpts {
    /// 已装好的步数(0 = 全拆开)。
    pub cursor: usize,
    /// 爆炸系数。
    pub k: f64,
    /// 光标之后(还没轮到)的步骤隐藏(作业指导书: 每页只看到已装的 + 当前这步)。
    pub hide_after: bool,
    /// 只显示当前这步和它要装到的零件(见 Assembly::in_focus)。
    pub only_current: bool,
    /// 只显示当前步时以哪一步为准(None = cursor): 播放时刚装的这步先移动到位, 再换到下一步的零件。
    pub focus: Option<usize>,
    /// 当前这步(focus)着色, 连同跟着它走的、它整体装进来的零件。
    pub tint_current: Option<u32>,
    /// 补间毫秒(0 = 直接到位)。
    pub anim_ms: u32,
}

impl Default for ViewOpts {
    fn default() -> Self {
        ViewOpts { cursor: 0, k: 1.0, hide_after: false, only_current: false, focus: None, tint_current: None, anim_ms: 0 }
    }
}

/// 给垫片 `asm.show` 的参数。
pub fn show_args(a: &Assembly, o: &ViewOpts) -> Value {
    let mut parts = Vec::new();
    let mut paths = Vec::new();
    // 最后一个会动的步骤之后只剩静止的零件: 没有下一页了, 跟它一起显示
    let focus = o.focus.unwrap_or(o.cursor);
    let tail = o.hide_after && a.still().iter().skip(focus + 1).all(|s| *s);
    for (i, s) in a.steps.iter().enumerate() {
        let at = a.lead(i);
        let hide = !(tail && at > focus) && ((o.hide_after && at > focus) || (o.only_current && !a.in_focus(i, focus)));
        let (_, total) = a.offset_full(i, o.cursor, o.k);
        let trail = if !hide && a.trail_visible(i, o.cursor) { Some(a.trail_of(i, o.cursor, o.k)) } else { None };
        // 搬运步自己没有零件: 整组一条, 从组的中心
        if let (true, Some(t)) = (s.kit.is_some(), &trail) {
            paths.push(json!({ "ids": a.refs_of(i), "trail": t }));
        }
        for item in &s.items {
            let mut p = json!({ "id": item });
            if hide {
                p["hide"] = json!(true);
            } else {
                p["offset"] = json!(r6v(total));
                // 每个件一条(中心到中心): 多颗螺钉各连到自己的孔
                if let Some(t) = &trail {
                    p["trail"] = json!(t);
                }
                if let Some(c) = o.tint_current.filter(|_| at == focus || a.chain(i).contains(&focus)) {
                    p["tint"] = json!(c);
                }
            }
            parts.push(p);
        }
    }
    let mut v = json!({ "parts": parts, "paths": paths, "trailsOnTop": a.trails_on_top });
    if o.anim_ms > 0 {
        v["anim"] = json!(o.anim_ms);
    }
    v
}

// ---------------------------------------------------------------------
// 自动规划(P2): 包围盒 + 接触 → 顺序; 方向 = 第一个沿途不碰已装件的方向(紧固件沿自身轴线朝外); 距离 = 包围盒尺寸 × 系数。

/// 规划单元(一个零件实例或一整组)。坐标 = 文档单位。
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// 引用: 稳定 id / g:<组 id>。
    pub id: String,
    pub name: String,
    pub bbox: [[f64; 3]; 2],
    /// 回转件主轴(紧固件用)。
    pub axis: Option<[f64; 3]>,
    /// 紧固件(螺钉 / 销 / 垫圈 / 螺母)。
    pub fastener: bool,
    /// 规格 key(同规格的紧固件合成一步)。
    pub spec: String,
}

impl Unit {
    pub fn center(&self) -> [f64; 3] {
        scale(add(self.bbox[0], self.bbox[1]), 0.5)
    }
    pub fn size(&self) -> [f64; 3] {
        sub(self.bbox[1], self.bbox[0])
    }
    pub fn volume(&self) -> f64 {
        let s = self.size();
        s[0].max(0.0) * s[1].max(0.0) * s[2].max(0.0)
    }
    /// 沿 d 的尺寸。
    pub fn extent(&self, d: [f64; 3]) -> f64 {
        let s = self.size();
        s[0] * d[0].abs() + s[1] * d[1].abs() + s[2] * d[2].abs()
    }
}

/// 接触容差(文档单位, 按 mm 设计)。
pub const TOUCH_TOL: f64 = 0.1;

fn touch(a: &[[f64; 3]; 2], b: &[[f64; 3]; 2], tol: f64) -> bool {
    (0..3).all(|j| a[0][j] <= b[1][j] + tol && b[0][j] <= a[1][j] + tol)
}

/// 两盒在垂直于 d 的平面上的投影是否重叠(各缩 tol)。d 是坐标轴方向时精确; 其余按包围盒近似。
fn overlap_perp(a: &[[f64; 3]; 2], b: &[[f64; 3]; 2], d: [f64; 3], tol: f64) -> bool {
    (0..3).filter(|&j| d[j].abs() < 0.999).all(|j| a[0][j] < b[1][j] - tol && b[0][j] < a[1][j] - tol)
}

/// 沿 d 拿出 p 时被 q 挡住: q 在 p 的前方(沿 d 超过 p 的前沿)且投影重叠。
fn blocks(p: &Unit, q: &Unit, d: [f64; 3]) -> bool {
    let lead = |u: &Unit| dot(u.center(), d) + u.extent(d) / 2.0;
    lead(q) > lead(p) + TOUCH_TOL && overlap_perp(&p.bbox, &q.bbox, d, TOUCH_TOL)
}

const AXES: [[f64; 3]; 6] = [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]];

/// 拆开方向: 紧固件沿自身轴线、朝背离所装零件的一侧; 其余在 ±X/Y/Z 里按"朝外"(背离基座中心)排序, 取第一个沿途不被已装件挡的。
/// 都被挡(包围盒判不出开口)→ 取最朝外的那个。
pub fn pick_dir(p: &Unit, installed: &[&Unit], base_center: [f64; 3]) -> [f64; 3] {
    let free = |d: [f64; 3]| installed.iter().all(|q| !blocks(p, q, d));
    if let (true, Some(a)) = (p.fastener, p.axis) {
        let n = norm(a).max(1e-12);
        let a = scale(a, 1.0 / n);
        let hosts: Vec<&&Unit> = installed.iter().filter(|q| touch(&p.bbox, &q.bbox, TOUCH_TOL)).collect();
        let hc = if hosts.is_empty() {
            base_center
        } else {
            scale(hosts.iter().fold([0.0; 3], |s, q| add(s, q.center())), 1.0 / hosts.len() as f64)
        };
        let out = if dot(a, sub(p.center(), hc)) >= 0.0 { a } else { scale(a, -1.0) };
        if free(out) || !free(scale(out, -1.0)) {
            return r6v(out);
        }
        return r6v(scale(out, -1.0));
    }
    let rel = sub(p.center(), base_center);
    let mut cands: Vec<[f64; 3]> = AXES.to_vec();
    // 朝外优先; 同样朝外时 +Z 优先(AXES 顺序, 稳定排序)
    cands.sort_by(|x, y| dot(*y, rel).partial_cmp(&dot(*x, rel)).unwrap_or(std::cmp::Ordering::Equal));
    cands.iter().copied().find(|d| free(*d)).unwrap_or(cands[0])
}

/// 自动规划。keep = 保留的步骤(locked); 其余零件重新排顺序、定方向和距离。返回全部步骤(保留的放回原来的位置)。
pub fn plan(units: &[Unit], keep: &[(usize, Step)], next_id: &mut u32) -> Vec<Step> {
    plan_on(units, keep, None, next_id)
}

/// 同 plan, 指定基座(单元 id; None = 自动挑)。
fn plan_on(units: &[Unit], keep: &[(usize, Step)], base_id: Option<&str>, next_id: &mut u32) -> Vec<Step> {
    let kept_items: BTreeSet<&str> = keep.iter().flat_map(|(_, s)| s.items.iter().map(|x| x.as_str())).collect();
    let by_id: BTreeMap<&str, &Unit> = units.iter().map(|u| (u.id.as_str(), u)).collect();
    let free_units: Vec<&Unit> = units.iter().filter(|u| !kept_items.contains(u.id.as_str())).collect();
    let bodies: Vec<&Unit> = free_units.iter().copied().filter(|u| !u.fastener).collect();
    // 基座: 保留步骤里的第一步(若有), 否则最大件
    let base: Option<&Unit> = base_id.and_then(|b| by_id.get(b).copied()).or_else(|| keep
        .iter()
        .min_by_key(|(i, _)| *i)
        .and_then(|(_, s)| s.items.iter().find_map(|i| by_id.get(i.as_str()).copied()))
        .or_else(|| bodies.iter().copied().max_by(|a, b| a.volume().partial_cmp(&b.volume()).unwrap_or(std::cmp::Ordering::Equal))));
    let Some(base) = base else { return keep.iter().map(|(_, s)| s.clone()).collect() };
    let base_center = base.center();
    // 顺序: 从基座沿接触关系 BFS(同层按体积大的先), 断开的按体积接在后面
    let mut order: Vec<&Unit> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut frontier: Vec<&Unit> = Vec::new();
    // 已装的(保留步骤)也作 BFS 起点
    for (_, s) in keep {
        for i in &s.items {
            if let Some(u) = by_id.get(i.as_str()) {
                seen.insert(u.id.as_str());
                frontier.push(u);
            }
        }
    }
    if !seen.contains(base.id.as_str()) {
        seen.insert(base.id.as_str());
        order.push(base);
        frontier.push(base);
    }
    let vol_desc = |a: &&Unit, b: &&Unit| b.volume().partial_cmp(&a.volume()).unwrap_or(std::cmp::Ordering::Equal);
    loop {
        while !frontier.is_empty() {
            let mut next: Vec<&Unit> = bodies.iter().copied().filter(|u| !seen.contains(u.id.as_str()) && frontier.iter().any(|f| touch(&u.bbox, &f.bbox, TOUCH_TOL))).collect();
            next.sort_by(vol_desc);
            for u in &next {
                seen.insert(u.id.as_str());
                order.push(u);
            }
            frontier = next;
        }
        let mut rest: Vec<&Unit> = bodies.iter().copied().filter(|u| !seen.contains(u.id.as_str())).collect();
        if rest.is_empty() {
            break;
        }
        rest.sort_by(vol_desc);
        seen.insert(rest[0].id.as_str());
        order.push(rest[0]);
        frontier = vec![rest[0]];
    }
    // 紧固件: 接在它碰到的零件里最晚装的那个后面
    let mut fast: Vec<(usize, &Unit)> = free_units
        .iter()
        .copied()
        .filter(|u| u.fastener)
        .map(|u| (order.iter().rposition(|b| touch(&u.bbox, &b.bbox, TOUCH_TOL)).map(|x| x + 1).unwrap_or(order.len()), u))
        .collect();
    fast.sort_by_key(|x| x.0);
    // 组合成"步骤草稿": 每个零件一步; 同一插入点、同规格、同方向的紧固件合成一步
    let mut drafts: Vec<&Unit> = Vec::new();
    let mut fi = 0;
    for pos in 0..=order.len() {
        while fi < fast.len() && fast[fi].0 == pos {
            drafts.push(fast[fi].1);
            fi += 1;
        }
        if pos < order.len() {
            drafts.push(order[pos]);
        }
    }
    // 已装集合 = 保留步骤的件 + 前面草稿的件; 逐个定方向
    let mut installed: Vec<&Unit> = keep.iter().flat_map(|(_, s)| s.items.iter().filter_map(|i| by_id.get(i.as_str()).copied())).collect();
    let mut dirs: Vec<[f64; 3]> = Vec::new();
    for u in &drafts {
        dirs.push(pick_dir(u, &installed, base_center));
        installed.push(u);
    }
    // 同插入位置相邻、同规格、同方向的紧固件合并
    let mut merged: Vec<(Vec<&Unit>, [f64; 3])> = Vec::new();
    for (u, dir) in drafts.iter().copied().zip(dirs.iter()) {
        if let Some(last) = merged.last_mut() {
            let lu = last.0[0];
            if u.fastener && lu.fastener && !u.spec.is_empty() && u.spec == lu.spec && norm(sub(last.1, *dir)) < 1e-6 {
                last.0.push(u);
                continue;
            }
        }
        merged.push((vec![u], *dir));
    }
    // 距离 + 跟随: 同方向、前面已经拆出去、投影重叠且本件在它前方 → 跟随它(盖板上的螺钉跟盖板走)
    let mut out_auto: Vec<Step> = Vec::new();
    let mut placed: Vec<(String, [[f64; 3]; 2], [f64; 3])> = Vec::new(); // (步骤 id, 包围盒, 方向)
    for (us, dir) in &merged {
        if us[0].id == base.id {
            // 基座不动(没有路径)
            *next_id += 1;
            let mut st = Step::new(format!("s{}", next_id), vec![us[0].id.clone()], vec![us[0].name.clone()]);
            st.manual = false;
            placed.push((st.id.clone(), us[0].bbox, [0.0; 3]));
            out_auto.push(st);
            continue;
        }
        let bb = us.iter().skip(1).fold(us[0].bbox, |b, u| [[b[0][0].min(u.bbox[0][0]), b[0][1].min(u.bbox[0][1]), b[0][2].min(u.bbox[0][2])], [b[1][0].max(u.bbox[1][0]), b[1][1].max(u.bbox[1][1]), b[1][2].max(u.bbox[1][2])]]);
        let probe = Unit { id: String::new(), name: String::new(), bbox: bb, axis: None, fastener: false, spec: String::new() };
        let ext = probe.extent(*dir);
        let gap = (0.3 * ext).max(5.0);
        let dist = r6((ext + gap).max(1.0));
        // "在它前方" = 本件沿方向的前沿不落后于它的前沿(螺钉穿过盖板、头露在外面也算)
        let lead = |b: &[[f64; 3]; 2]| {
            let u = Unit { id: String::new(), name: String::new(), bbox: *b, axis: None, fastener: false, spec: String::new() };
            dot(u.center(), *dir) + u.extent(*dir) / 2.0
        };
        let follows = placed
            .iter()
            .rev()
            // 严格超出(包围盒一样的重叠 / 嵌套件不串起来, 否则一摞同尺寸的件会越推越远)
            .find(|(_, qb, qd)| norm(sub(*qd, *dir)) < 1e-6 && overlap_perp(&bb, qb, *dir, TOUCH_TOL) && lead(&bb) > lead(qb) + TOUCH_TOL)
            .map(|x| x.0.clone());
        *next_id += 1;
        let mut st = Step::new(format!("s{}", next_id), us.iter().map(|u| u.id.clone()).collect(), us.iter().map(|u| u.name.clone()).collect());
        st.manual = false;
        st.path = vec![Seg { dir: *dir, dist, src: SRC_AUTO.into() }];
        st.follows = follows;
        placed.push((st.id.clone(), bb, *dir));
        out_auto.push(st);
    }
    // 保留步骤放回原位置, 其余按规划顺序填空
    let total = keep.len() + out_auto.len();
    let mut kept: Vec<(usize, Step)> = keep.to_vec();
    kept.sort_by_key(|x| x.0);
    let mut ki = 0;
    let mut ai = out_auto.into_iter();
    let mut out = Vec::with_capacity(total);
    for pos in 0..total {
        if ki < kept.len() && kept[ki].0 <= pos {
            out.push(kept[ki].1.clone());
            ki += 1;
        } else if let Some(s) = ai.next() {
            out.push(s);
        } else if ki < kept.len() {
            out.push(kept[ki].1.clone());
            ki += 1;
        }
    }
    let mut a = Assembly { steps: out, ..Default::default() };
    a.fix_follows();
    a.steps
}

/// 由 `bom.scan` 的回包 + `asm.geom` 的回包 + PCBA 组 → 规划单元。PCBA 组整组一个单元(引用 g:<组 id>)。
/// 标准件(紧固件)按 BOM 行的回转面摘要识别(std_parts), 轴向取各实例自己的(asm.geom)。
pub fn units_from(scan: &Value, geom: &Value, pcba: &[String]) -> Vec<Unit> {
    let mut geo: BTreeMap<String, &Value> = BTreeMap::new();
    for g in geom["solids"].as_array().into_iter().flatten() {
        if let Some(id) = g["id"].as_str() {
            geo.insert(id.to_string(), g);
        }
    }
    let bbox_of = |v: &Value| -> Option<[[f64; 3]; 2]> {
        let a = v.as_array()?;
        let p = |x: &Value| -> Option<[f64; 3]> {
            let b = x.as_array()?;
            Some([b.first()?.as_f64()?, b.get(1)?.as_f64()?, b.get(2)?.as_f64()?])
        };
        Some([p(a.first()?)?, p(a.get(1)?)?])
    };
    let mut out: Vec<Unit> = Vec::new();
    let mut groups: BTreeMap<String, Unit> = BTreeMap::new();
    // 标记的组件 + 内容相同的另一份(各份分别是一个单元, 分别装)
    let kset = crate::bom_table::Kits::resolve(scan, pcba);
    for l in scan["lines"].as_array().into_iter().flatten() {
        let spec = crate::std_parts::classify(&l["shape"]);
        for m in l["members"].as_array().into_iter().flatten() {
            let id = match &m["id"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            let name = m["name"].as_str().unwrap_or("").to_string();
            let g = geo.get(&id);
            let Some(bb) = g.and_then(|g| bbox_of(&g["bbox"])).or_else(|| bbox_of(&m["bbox"])) else { continue };
            // PCBA 组成员 → 并进组单元
            let gpath: Vec<String> = m["gpath"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from).or_else(|| x.as_u64().map(|n| n.to_string()))).collect();
            if let Some(gid) = gpath.iter().find(|g| kset.mark_of(g, "").is_some()) {
                let gname = m["path"].as_array().and_then(|p| p.get(gpath.iter().position(|x| x == gid).unwrap_or(0))).and_then(|x| x.as_str()).unwrap_or("PCBA").to_string();
                let e = groups.entry(gid.clone()).or_insert_with(|| Unit { id: format!("g:{gid}"), name: gname, bbox: bb, axis: None, fastener: false, spec: String::new() });
                for j in 0..3 {
                    e.bbox[0][j] = e.bbox[0][j].min(bb[0][j]);
                    e.bbox[1][j] = e.bbox[1][j].max(bb[1][j]);
                }
                continue;
            }
            let axis = g.and_then(|g| {
                let a = g["axis"].as_array()?;
                Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
            });
            out.push(Unit { id, name, bbox: bb, axis, fastener: spec.is_some(), spec: spec.as_ref().map(|s| s.key.clone()).unwrap_or_default() });
        }
    }
    out.extend(groups.into_values());
    out
}

// ---------------------------------------------------------------------
// 绑定 BOM 配置(docs/DESIGN-kit-tree-bom-configs.md P3): 树的根 = 成品; 每个可展开组件的每一份 = 一个工序
// (把它的直接下级装成它); 工序从最深一层往上排, 同层并行; 工序里仍按接触 / 包围盒自动规划。

/// 配置能不能绑定: 根下恰好一个组件(成品)、没有散件、成品可展开。返回成品节点。
pub fn bind_check(tree: &crate::bom_table::KitTree) -> Result<usize, String> {
    let roots = tree.roots();
    let kits = roots.iter().filter(|&&i| tree.nodes[i].kit).count();
    let parts = roots.len() - kits;
    if kits == 1 && parts == 0 {
        let r = roots[0];
        if tree.nodes[r].leaf {
            return Err(format!("成品「{}」是底层组件, 没有下级可装 / The product {} is a leaf kit - nothing to assemble", tree.nodes[r].name, tree.nodes[r].name));
        }
        return Ok(r);
    }
    Err(format!(
        "装配要一棵树: 根下恰好一个组件(成品)、没有散件; 现在根下 {kits} 个组件 / {parts} 行零件 / An assembly needs one tree: exactly one kit (the product) at the top and no loose parts; now {kits} kit(s) / {parts} part row(s) at the top"
    ))
}

/// 一个实体(零件实例)。
struct Solid {
    id: String,
    name: String,
    key: String,
    bbox: [[f64; 3]; 2],
    axis: Option<[f64; 3]>,
    spec: String,
}

fn bb_union(a: [[f64; 3]; 2], b: [[f64; 3]; 2]) -> [[f64; 3]; 2] {
    [[a[0][0].min(b[0][0]), a[0][1].min(b[0][1]), a[0][2].min(b[0][2])], [a[1][0].max(b[1][0]), a[1][1].max(b[1][1]), a[1][2].max(b[1][2])]]
}

fn center_of(b: &[[f64; 3]; 2]) -> [f64; 3] {
    scale(add(b[0], b[1]), 0.5)
}

/// 绑定配置的自动规划 → 全部步骤(含搬运步)。cfg = 配置(None = 模型视图)。
pub fn plan_bound(scan: &Value, geom: &Value, e: &crate::bom_table::Edits, lib: &crate::parts_lib::Library, cfg: Option<&crate::bom_table::BomConfig>, next_id: &mut u32) -> Result<Vec<Step>, String> {
    use crate::bom_table::{kit_tree, member_groups, Kits};
    let tree = kit_tree(scan, e, lib, cfg);
    let product = bind_check(&tree)?;
    let nn = tree.nodes.len();
    // ---- 实体 + 模型里的归属(路径上最里层的组件, 哪一份) ----
    let mut geo: BTreeMap<String, &Value> = BTreeMap::new();
    for g in geom["solids"].as_array().into_iter().flatten() {
        if let Some(id) = g["id"].as_str() {
            geo.insert(id.to_string(), g);
        }
    }
    let v3 = |x: &Value| -> Option<[f64; 3]> {
        let b = x.as_array()?;
        Some([b.first()?.as_f64()?, b.get(1)?.as_f64()?, b.get(2)?.as_f64()?])
    };
    let bbox_of = |v: &Value| -> Option<[[f64; 3]; 2]> {
        let a = v.as_array()?;
        Some([v3(a.first()?)?, v3(a.get(1)?)?])
    };
    let kset = Kits::resolve(scan, &e.pcba);
    let mut solids: Vec<Solid> = Vec::new();
    // 实体 → (节点, 第几份)
    let mut at: Vec<(usize, usize)> = Vec::new();
    // 组件节点每一份的上级(节点, 第几份); 模型里的
    let mut inst_parent: BTreeMap<(usize, usize), (usize, usize)> = BTreeMap::new();
    for l in scan["lines"].as_array().into_iter().flatten() {
        let key = l["key"].as_str().unwrap_or("").to_string();
        if e.excluded.contains(&key) {
            continue;
        }
        let spec = crate::std_parts::classify(&l["shape"]).map(|s| s.key).unwrap_or_default();
        for m in l["members"].as_array().into_iter().flatten() {
            let id = match &m["id"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            let g = geo.get(&id);
            let Some(bb) = g.and_then(|g| bbox_of(&g["bbox"])).or_else(|| bbox_of(&m["bbox"])) else { continue };
            // 路径上的组件链(外 → 内): (节点, 第几份)
            let mut chain: Vec<(usize, usize)> = Vec::new();
            let mut last = String::new();
            for (gid, gname) in member_groups(m) {
                let Some(mk) = kset.mark_of(&gid, &gname) else { continue };
                if mk == last {
                    continue;
                }
                last = mk.clone();
                let Some(ni) = tree.kit(&mk) else { continue };
                let ci = tree.nodes[ni].copies.iter().position(|c| c.0 == gid).unwrap_or(0);
                chain.push((ni, ci));
            }
            for w in chain.windows(2) {
                inst_parent.entry(w[1]).or_insert(w[0]);
            }
            let here = chain.last().copied().unwrap_or((0, 0));
            // 这个 key 在配置里不挂在这个组件下(被挪走了)→ 先留在原处, 下面按移动重新分
            at.push(here);
            solids.push(Solid { id, name: m["name"].as_str().unwrap_or("").to_string(), key: key.clone(), bbox: bb, axis: g.and_then(|g| v3(&g["axis"])), spec: spec.clone() });
        }
    }
    // ---- 各组件节点有几份; 每份的上级 ----
    let inst_count = |i: usize| -> usize { tree.nodes[i].copies.len().max(1) };
    // 一份的包围盒(它和下级的实体)— 先按模型归属算, 给"最近的"用
    let inst_bbox = |at: &[(usize, usize)], inst_parent: &BTreeMap<(usize, usize), (usize, usize)>, k: (usize, usize)| -> Option<[[f64; 3]; 2]> {
        let mut out: Option<[[f64; 3]; 2]> = None;
        for (s, &a) in solids.iter().zip(at) {
            // a 在 k 下面(a == k 或沿上级链能到 k)
            let mut cur = Some(a);
            let mut guard = 0;
            while let Some(c) = cur {
                if c == k {
                    out = Some(out.map(|o| bb_union(o, s.bbox)).unwrap_or(s.bbox));
                    break;
                }
                cur = inst_parent.get(&c).copied().or_else(|| tree.nodes[c.0].parent.map(|p| (p, 0)).filter(|_| c.0 != 0));
                guard += 1;
                if guard > 64 {
                    break;
                }
            }
        }
        out
    };
    // 配置改挂的组件 / 虚拟组件: 每份挂到上级里离它最近的那份(虚拟组件: 上级每份一个)
    for i in 1..nn {
        let n = &tree.nodes[i];
        if !n.kit {
            continue;
        }
        let Some(p) = n.parent else { continue };
        let virt = n.copies.is_empty();
        for ci in 0..inst_count(i) {
            let ok = inst_parent.get(&(i, ci)).is_some_and(|q| q.0 == p) || (p == 0 && !inst_parent.contains_key(&(i, ci)));
            if ok && !virt {
                continue;
            }
            let target = if p == 0 {
                (0, 0)
            } else if virt {
                (p, ci.min(inst_count(p) - 1))
            } else {
                let me = inst_bbox(&at, &inst_parent, (i, ci)).map(|b| center_of(&b)).unwrap_or([0.0; 3]);
                let best = (0..inst_count(p))
                    .min_by(|&a, &b| {
                        let da = inst_bbox(&at, &inst_parent, (p, a)).map(|x| norm(sub(center_of(&x), me))).unwrap_or(f64::MAX);
                        let db = inst_bbox(&at, &inst_parent, (p, b)).map(|x| norm(sub(center_of(&x), me))).unwrap_or(f64::MAX);
                        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or(0);
                (p, best)
            };
            if target.0 == 0 {
                inst_parent.remove(&(i, ci));
            } else {
                inst_parent.insert((i, ci), target);
            }
        }
    }
    // ---- 配置里挪的零件: 按个数, 挑离目标那份最近的实例 ----
    if let Some(c) = cfg {
        for mv in &c.moves {
            let from = if mv.from.is_empty() { Some(0) } else { tree.kit(&mv.from) };
            let to = if mv.to.is_empty() { Some(0) } else { tree.kit(&mv.to) };
            let (Some(from), Some(to)) = (from, to) else { continue };
            let targets: Vec<(usize, [f64; 3])> = (0..inst_count(to)).map(|ti| (ti, inst_bbox(&at, &inst_parent, (to, ti)).map(|b| center_of(&b)).unwrap_or([0.0; 3]))).collect();
            let mut cands: Vec<(f64, usize, usize)> = solids
                .iter()
                .enumerate()
                .filter(|(si, s)| s.key == mv.key && at[*si].0 == from)
                .map(|(si, s)| {
                    let c = center_of(&s.bbox);
                    let (ti, d) = targets.iter().map(|(ti, tc)| (*ti, norm(sub(c, *tc)))).min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)).unwrap_or((0, 0.0));
                    (d, si, ti)
                })
                .collect();
            cands.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            for (_, si, ti) in cands.into_iter().take(mv.qty as usize) {
                at[si] = (to, ti);
            }
        }
    }
    // 实体实际挂在哪个节点(底层组件里的实体算到那个底层组件; 可展开组件的直接下级)
    // ---- 工序: 可展开组件的每一份 ----
    struct Stage {
        node: usize,
        inst: usize,
        depth: usize,
    }
    let mut stages: Vec<Stage> = Vec::new();
    fn collect(tree: &crate::bom_table::KitTree, i: usize, out: &mut Vec<usize>) {
        out.push(i);
        for &c in &tree.nodes[i].children {
            if tree.nodes[c].kit && !tree.nodes[c].leaf {
                collect(tree, c, out);
            }
        }
    }
    let mut order = Vec::new();
    collect(&tree, product, &mut order);
    for &i in &order {
        for ci in 0..inst_count(i) {
            stages.push(Stage { node: i, inst: ci, depth: tree.depth(i) });
        }
    }
    // 最深的在前(同深度保持树的顺序 = 并行)
    stages.sort_by(|a, b| b.depth.cmp(&a.depth));
    // 一个实例 (节点, 份) 的上级实例
    let up_of = |k: (usize, usize)| -> (usize, usize) { inst_parent.get(&k).copied().unwrap_or_else(|| (tree.nodes[k.0].parent.unwrap_or(0), 0)) };
    // 实体最终属于哪个"直接下级单元": 从实体所在实例往上走, 直到上级是 stage 实例
    let mut out: Vec<Step> = Vec::new();
    let mut carrier_of: BTreeMap<(usize, usize), String> = BTreeMap::new();
    let mut stage_steps: Vec<((usize, usize), Vec<usize>)> = Vec::new(); // 工序实例 → 它的步骤下标
    for st in &stages {
        let me = (st.node, st.inst);
        let multi = inst_count(st.node) > 1;
        let stage_name = if multi { format!("{} #{}", tree.nodes[st.node].name, st.inst + 1) } else { tree.nodes[st.node].name.clone() };
        // 单元: 直接挂在这份下的实体; 下级组件的每一份(底层 = 整体一个单元; 可展开 = 搬运)
        let mut units: Vec<Unit> = Vec::new();
        let mut unit_items: BTreeMap<String, (Vec<String>, Vec<String>, Option<(usize, usize)>)> = BTreeMap::new();
        let mut sub: BTreeMap<(usize, usize), [[f64; 3]; 2]> = BTreeMap::new();
        let mut sub_items: BTreeMap<(usize, usize), Vec<(String, String)>> = BTreeMap::new();
        for (si, s) in solids.iter().enumerate() {
            // 往上走到 me 的直接下级
            let mut cur = at[si];
            let mut child: Option<(usize, usize)> = None;
            let mut guard = 0;
            while cur != me && cur.0 != 0 && guard < 64 {
                child = Some(cur);
                cur = up_of(cur);
                guard += 1;
            }
            if cur != me {
                continue;
            }
            match child {
                None => units.push(Unit { id: s.id.clone(), name: s.name.clone(), bbox: s.bbox, axis: s.axis, fastener: !s.spec.is_empty(), spec: s.spec.clone() }),
                Some(c) => {
                    sub.entry(c).and_modify(|b| *b = bb_union(*b, s.bbox)).or_insert(s.bbox);
                    sub_items.entry(c).or_default().push((s.id.clone(), s.name.clone()));
                }
            }
        }
        for (c, bb) in sub {
            let n = &tree.nodes[c.0];
            let uid = format!("@kit:{}#{}", n.id, c.1);
            let name = if inst_count(c.0) > 1 { format!("{} #{}", n.name, c.1 + 1) } else { n.name.clone() };
            let items = sub_items.remove(&c).unwrap_or_default();
            let (ids, names): (Vec<String>, Vec<String>) = if n.leaf {
                // 底层组件整体: 标记的组 → 组引用; 虚拟组件 → 逐个实体
                match n.copies.get(c.1) {
                    Some(copy) => (vec![format!("g:{}", copy.0)], vec![name.clone()]),
                    None => items.into_iter().unzip(),
                }
            } else {
                (Vec::new(), Vec::new())
            };
            unit_items.insert(uid.clone(), (ids, names, (!n.leaf).then_some(c)));
            units.push(Unit { id: uid, name, bbox: bb, axis: None, fastener: false, spec: String::new() });
        }
        if units.is_empty() {
            continue;
        }
        // 只接一个下级组件的工序: 它就是底座, 留在装好的地方, 别的零件朝它装(用户 2026-12-22)。
        // 接好几个的: 仍按最大件当底座, 各下级装上去(要换就把某一步拖到工序最前面)
        let kits: Vec<&String> = unit_items.iter().filter(|(_, v)| v.2.is_some()).map(|(k, _)| k).collect();
        let on = if kits.len() == 1 { Some(kits[0].clone()) } else { None };
        let steps = plan_on(&units, &[], on.as_deref(), next_id);
        let mut idx = Vec::new();
        for mut s in steps {
            s.stage = stage_name.clone();
            // 合成单元 → 组引用 / 实体 / 搬运步
            let mut items = Vec::new();
            let mut names = Vec::new();
            for (it, nm) in s.items.iter().zip(s.names.iter().chain(std::iter::repeat(&String::new()))) {
                match unit_items.get(it) {
                    Some((ids, ns, carry)) => {
                        if let Some(c) = carry {
                            s.kit = Some(format!("{}#{}", tree.nodes[c.0].id, c.1));
                            s.title = format!("装入 {nm} / Install {nm}");
                            carrier_of.insert(*c, s.id.clone());
                        }
                        items.extend(ids.iter().cloned());
                        names.extend(ns.iter().cloned());
                    }
                    None => {
                        items.push(it.clone());
                        names.push(nm.clone());
                    }
                }
            }
            s.items = items;
            s.names = names;
            idx.push(out.len());
            out.push(s);
        }
        stage_steps.push((me, idx));
    }
    // 下级组件工序里的步骤(含它自己的搬运步)跟着它在上级里的搬运步走
    for (inst, idx) in stage_steps {
        if let Some(c) = carrier_of.get(&inst) {
            for i in idx {
                if out[i].id != *c {
                    out[i].carrier = Some(c.clone());
                }
            }
        }
    }
    let mut a = Assembly { steps: out, ..Default::default() };
    a.fix_follows();
    Ok(a.steps)
}

/// 绑定 BOM 配置的可见性前提(用户 2026-12-20): scan = 当前可见零件的扫描; 必须正好是一个模型配置,
/// BOM 配置记了模型配置的还必须就是那个。→ Ok(模型配置名) / Err(报警文字)。
pub fn bind_scope_check(doc_key: &str, scan: &Value, cfg: Option<&crate::bom_table::BomConfig>) -> Result<String, String> {
    let vis = crate::configs::match_visible(doc_key, &crate::configs::scan_ids(scan)).map_err(|e| format!("装配绑定 BOM 配置时, Plasticity 里显示的零件必须正好是一个模型配置 / With a bound BOM configuration the parts shown in Plasticity must be exactly one model configuration: {e}"))?;
    match cfg {
        Some(c) if !c.model_config.is_empty() && c.model_config != vis => Err(format!(
            "BOM 配置「{}」属于模型配置「{}」, 但 Plasticity 里现在显示的是「{vis}」: 先应用「{}」 / BOM configuration {} belongs to model configuration {}, but Plasticity currently shows {vis}: apply {} first",
            c.name, c.model_config, c.model_config, c.name, c.model_config, c.model_config
        )),
        _ => Ok(vis),
    }
}

/// 人工排过序 → 重新规划后按原来的顺序排(新出现的步骤跟在它前一步后面); 排完不成立(下级还没装好就装入 / 工序被拆散)→ 用自动的顺序。
fn keep_order(old: &[Step], steps: Vec<Step>) -> Vec<Step> {
    let mut last = 0;
    let mut v: Vec<(usize, Step)> = steps
        .iter()
        .map(|s| {
            last = old.iter().position(|o| o.items == s.items && o.kit == s.kit).unwrap_or(last);
            (last, s.clone())
        })
        .collect();
    v.sort_by_key(|x| x.0);
    let v: Vec<Step> = v.into_iter().map(|x| x.1).collect();
    let mut seen: Vec<&str> = Vec::new();
    let whole = v.iter().all(|s| {
        let ok = seen.last() == Some(&s.stage.as_str()) || !seen.contains(&s.stage.as_str());
        seen.push(&s.stage);
        ok
    });
    if whole && Assembly::carrier_errors(&v) == 0 {
        v
    } else {
        steps
    }
}

/// 自动规划(界面 / MCP 共用)。绑定了 BOM 配置 → 按层重排全部步骤(plan_bound); 否则全局按接触规划、保留人工步骤。
/// 新步骤按零件(和搬运的组件)对上旧步骤, 带过去确定 / 虚线开关 / 说明 / 标题。返回 (步数, 保留的人工步数)。
pub fn replan(doc_key: &str, data: &mut Assembly, scan: &Value, geom: &Value, edits: &crate::bom_table::Edits, lib: &crate::parts_lib::Library) -> Result<(usize, usize), String> {
    let mut nid = data.next_id;
    let (steps, kept) = match &data.bom_config {
        Some(name) => {
            let cfg = edits.config_named(name);
            if !name.is_empty() && cfg.is_none() {
                return Err(format!("绑定的 BOM 配置「{name}」不存在了 / The bound BOM configuration {name} no longer exists"));
            }
            bind_scope_check(doc_key, scan, cfg)?;
            (plan_bound(scan, geom, edits, lib, cfg, &mut nid)?, 0)
        }
        None => {
            let units = units_from(scan, geom, &edits.pcba);
            if units.is_empty() {
                return Err("没有可见零件 / No visible parts".into());
            }
            let keep: Vec<(usize, Step)> = data.steps.iter().enumerate().filter(|(_, s)| s.locked()).map(|(i, s)| (i, s.clone())).collect();
            (plan(&units, &keep, &mut nid), keep.len())
        }
    };
    let old = std::mem::take(&mut data.steps);
    let bound = data.bom_config.is_some();
    let steps: Vec<Step> = steps
        .into_iter()
        .map(|mut s| {
            if let Some(o) = old.iter().find(|o| o.items == s.items && o.kit == s.kit) {
                s.confirmed = o.confirmed;
                s.trail = o.trail;
                s.note = o.note.clone();
                s.rest = o.rest;
                s.view = o.view.clone();
                if bound {
                    s.manual = o.manual;
                }
                if !o.title.is_empty() {
                    s.title = o.title.clone();
                }
            }
            s
        })
        .collect();
    data.steps = if bound && old.iter().any(|o| o.manual) { keep_order(&old, steps) } else { steps };
    data.next_id = nid;
    if bound {
        for g in (0..data.steps.len()).filter(|&g| data.group_first(g) == g).collect::<Vec<_>>() {
            data.rebase(g);
        }
        // 人工改过的路径带过去(不绑定时 plan 已经保留); 现在的底座原来不是底座 → 不带(它留在原处)
        let was = Assembly { steps: old, ..Default::default() };
        for i in 0..data.steps.len() {
            let Some(oi) = was.steps.iter().position(|o| o.items == data.steps[i].items && o.kit == data.steps[i].kit) else { continue };
            let o = &was.steps[oi];
            let hand = o.path.iter().any(|g| g.manual()) || (o.manual && !o.path.is_empty() && !data.steps[i].path.is_empty());
            if hand && (data.group_first(i) != i || was.group_first(oi) == oi) {
                data.steps[i].path = o.path.clone();
            }
        }
    }
    data.fix_follows();
    Ok((data.steps.len(), kept))
}

// ---------------------------------------------------------------------
// 爆炸 STEP(P5): 每个实体的真实平移(文档单位)。组引用由调用方按 bom.scan 展开。

/// 全拆开(光标 0)、系数 k 时每个零件引用的平移。
pub fn moves(a: &Assembly, k: f64) -> Vec<(String, [f64; 3])> {
    let mut out = Vec::new();
    for (i, s) in a.steps.iter().enumerate() {
        let (_, t) = a.offset_full(i, 0, k);
        if norm(t) < 1e-9 {
            continue;
        }
        for it in &s.items {
            out.push((it.clone(), r6v(t)));
        }
    }
    out
}

/// 全拆开时的虚线(爆炸装配图用): 每步一条 [(零件引用, 中心偏移点…)]。
pub fn trails_all(a: &Assembly, k: f64) -> Vec<(String, Vec<[f64; 3]>)> {
    a.steps
        .iter()
        .enumerate()
        .filter(|(i, s)| a.trails && s.trail && !a.steps[a.lead(*i)].path.is_empty())
        .flat_map(|(i, s)| s.items.iter().map(move |it| (it.clone(), a.trail_of(i, 0, k))))
        .collect()
}

/// bom.scan 的实例: (稳定 id, 组路径 id, 包围盒)。
fn scan_members(scan: &Value) -> Vec<(String, Vec<String>, [[f64; 3]; 2])> {
    let s = |x: &Value| x.as_str().map(String::from).or_else(|| x.as_u64().map(|n| n.to_string()));
    let p = |x: &Value| -> Option<[f64; 3]> {
        let b = x.as_array()?;
        Some([b.first()?.as_f64()?, b.get(1)?.as_f64()?, b.get(2)?.as_f64()?])
    };
    let mut out = Vec::new();
    for l in scan["lines"].as_array().into_iter().flatten() {
        for m in l["members"].as_array().into_iter().flatten() {
            let (Some(id), Some(b)) = (s(&m["id"]), m["bbox"].as_array()) else { continue };
            let (Some(b0), Some(b1)) = (b.first().and_then(p), b.get(1).and_then(p)) else { continue };
            let g: Vec<String> = m["gpath"].as_array().into_iter().flatten().filter_map(s).collect();
            out.push((id, g, [b0, b1]));
        }
    }
    out
}

/// 爆炸装配图(P4)/ 爆炸 STEP(P5): 全拆开、系数 k 时每个实体的平移(按 bom.scan 的实例包围盒定位实体:
/// FreeCAD 那边按包围盒中心 + 尺寸对上 STEP 里的实体)+ 每件一条虚线(世界坐标点, 从装好的中心到拆开的中心)。
/// → { moves: [{ id, center, size, offset }], trails: [{ points }] }(文档单位)
pub fn explode_spec(a: &Assembly, scan: &Value, k: f64) -> Value {
    let mem = scan_members(scan);
    let expand = |r: &str| -> Vec<&(String, Vec<String>, [[f64; 3]; 2])> {
        match r.strip_prefix("g:") {
            Some(g) => mem.iter().filter(|m| m.1.iter().any(|x| x == g)).collect(),
            None => mem.iter().filter(|m| m.0 == r).collect(),
        }
    };
    let mut mv = Vec::new();
    for (r, off) in moves(a, k) {
        for m in expand(&r) {
            mv.push(json!({ "id": m.0, "center": r6v(scale(add(m.2[0], m.2[1]), 0.5)), "size": r6v(sub(m.2[1], m.2[0])), "offset": off }));
        }
    }
    let mut trails = Vec::new();
    for (r, pts) in trails_all(a, k) {
        let ms = expand(&r);
        if ms.is_empty() {
            continue;
        }
        let mut b = ms[0].2;
        for m in &ms[1..] {
            for j in 0..3 {
                b[0][j] = b[0][j].min(m.2[0][j]);
                b[1][j] = b[1][j].max(m.2[1][j]);
            }
        }
        let c = scale(add(b[0], b[1]), 0.5);
        trails.push(json!({ "points": pts.iter().map(|p| r6v(add(c, *p))).collect::<Vec<_>>() }));
    }
    json!({ "moves": mv, "trails": trails })
}

// ---------------------------------------------------------------------
// 作业指导书(P3): 每步一页 A4 横向 = 视口截图 + 本步零件表 + 说明。

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// 一步的零件表: (名字, 数量), 同名合并, 按首次出现排序。
pub fn parts_of(s: &Step) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for (i, id) in s.items.iter().enumerate() {
        let n = s.names.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| id.clone());
        match out.iter_mut().find(|x| x.0 == n) {
            Some(x) => x.1 += 1,
            None => out.push((n, 1)),
        }
    }
    out
}

/// 作业指导书的一页: 一个会动的步骤 + 跟着它一起装的 + 在它之前要先放好的静止零件。
#[derive(Debug, Clone, PartialEq)]
pub struct BookPage {
    pub step: usize,
    pub with: Vec<usize>,
    pub still: Vec<usize>,
}

/// 一张截图(垫片 cam.thumbnail 的回包)。
#[derive(Debug, Clone, Default)]
pub struct Shot {
    pub png: String,
    pub w: u32,
    pub h: u32,
}

impl Shot {
    pub fn from(v: &Value) -> Shot {
        Shot { png: v["data"].as_str().unwrap_or("").into(), w: v["width"].as_u64().unwrap_or(1) as u32, h: v["height"].as_u64().unwrap_or(1) as u32 }
    }
}

/// 分页(界面 / MCP 共用): 只有会动的步骤占一页; 静止的并到它后面第一个会动的步骤, 最后剩下的并到最后一页。
pub fn book_plan(a: &Assembly) -> Vec<BookPage> {
    let mut out: Vec<BookPage> = Vec::new();
    let mut wait = Vec::new();
    for (i, s) in a.still().into_iter().enumerate() {
        let l = a.lead(i);
        if !s {
            out.push(BookPage { step: i, with: Vec::new(), still: std::mem::take(&mut wait) });
        } else if let Some(p) = out.iter_mut().find(|p| l != i && p.step == l) {
            p.with.push(i);
        } else {
            wait.push(i);
        }
    }
    if let Some(p) = out.last_mut() {
        p.still.extend(wait);
    }
    out
}

/// 一页的显示(after = 装好以后, 否则 = 装之前: 本步拆开、带虚线): 本步着色 + 它要装到的零件。
/// 爆炸系数 = 记视角时的; 没记 = 装配标签上的(拉到 0 时按 1, 否则两张图一样)。前后两张的 bbox 相同 → 自动取景也相同。
pub fn book_show(a: &Assembly, step: usize, after: bool, tint: u32) -> Value {
    let mut a = a.clone();
    a.trails = true;
    a.only_current_trail = true;
    let k = a.steps[step].view.as_ref().and_then(|v| v.scale).unwrap_or(a.explode_scale);
    let k = if k < 0.01 { 1.0 } else { k };
    let at = |after: bool| show_args(&a, &ViewOpts { cursor: step + after as usize, k, hide_after: true, only_current: true, focus: Some(step), tint_current: Some(tint), ..Default::default() });
    let mut v = at(after);
    frame_with(&mut v, &at(!after));
    v
}

/// 取景时把 other 里各件的位置也算进去(同一套步骤的 show_args): 装之前、装好以后都在画面里。
pub fn frame_with(v: &mut Value, other: &Value) {
    for (p, q) in v["parts"].as_array_mut().into_iter().flatten().zip(other["parts"].as_array().into_iter().flatten()) {
        if q["offset"].is_array() {
            p["also"] = q["offset"].clone();
        }
    }
}

/// 一页的取景(垫片 cam.view 的参数): 步骤指定的视角; 没指定 = 默认视角, 自动缩放到这一页显示的零件。不看用户当前的视角。
pub fn book_cam(s: &Step, bbox: &Value) -> Value {
    let mut v = json!({ "view": DEFAULT_VIEW, "shot": false, "margin": 1.08 });
    match &s.view {
        Some(StepView { pose: Some(p), .. }) => v["pose"] = p.clone(),
        Some(x) => v["view"] = json!(x.name),
        None => {}
    }
    if bbox.is_array() {
        v["bbox"] = bbox.clone();
    }
    v
}

/// 一页的截图参数(垫片 cam.thumbnail): 取景后等画面更新了再截。
pub fn book_shot() -> Value {
    json!({ "maxWidth": 1800, "settle": 5000 })
}

/// 一页 SVG(297 × 210 mm)。shots = 装配前、装配后(上下两张; 用户 2026-12-23)。
pub fn book_page_svg(doc: &str, no: usize, total: usize, a: &Assembly, page: &BookPage, shots: &[Shot; 2]) -> String {
    let s = &a.steps[page.step];
    const PW: f64 = 297.0;
    const PH: f64 = 210.0;
    const M: f64 = 10.0;
    const TABLE_W: f64 = 80.0;
    let img_w = PW - 3.0 * M - TABLE_W;
    let img_h = PH - 2.0 * M - 14.0;
    const CAP: f64 = 6.0;
    let cell = (img_h - 2.0) / 2.0;
    let mut o = String::new();
    o.push_str(&format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{PW}mm" height="{PH}mm" viewBox="0 0 {PW} {PH}" font-family="Microsoft YaHei, SimHei, sans-serif">"#));
    o.push_str(&format!(r#"<rect x="0" y="0" width="{PW}" height="{PH}" fill="white"/><rect x="{}" y="{}" width="{}" height="{}" fill="none" stroke="black" stroke-width="0.5"/>"#, M / 2.0, M / 2.0, PW - M, PH - M));
    o.push_str(&format!(r#"<text x="{M}" y="{}" font-size="6" font-weight="bold">{} {no} / {total}: {}</text>"#, M + 6.0, xml(&pla_bridge::i18n::tr("步骤", "Step")), xml(&s.label())));
    o.push_str(&format!(r#"<text x="{}" y="{}" font-size="3" text-anchor="end" fill="dimgray">{}</text>"#, PW - M, M + 6.0, xml(doc)));
    o.push_str(&format!(r#"<line x1="{M}" y1="{}" x2="{}" y2="{}" stroke="black" stroke-width="0.3"/>"#, M + 10.0, PW - M, M + 10.0));
    for (i, (s, cap)) in shots.iter().zip([pla_bridge::i18n::tr("装配前", "Before"), pla_bridge::i18n::tr("装配后", "After")]).enumerate() {
        let r = (s.w.max(1) as f64) / (s.h.max(1) as f64);
        let (bw, bh) = (img_w, cell - CAP);
        let (iw, ih) = if bw / bh > r { (bh * r, bh) } else { (bw, bw / r) };
        let y0 = M + 13.0 + i as f64 * (cell + 2.0);
        let (ix, iy) = (M + (bw - iw) / 2.0, y0 + CAP + (bh - ih) / 2.0);
        o.push_str(&format!(r#"<text x="{ix:.2}" y="{:.2}" font-size="4" font-weight="bold">{}</text>"#, iy - 1.8, xml(&cap)));
        o.push_str(&format!(r#"<image x="{ix:.2}" y="{iy:.2}" width="{iw:.2}" height="{ih:.2}" href="data:image/png;base64,{}"/>"#, s.png));
        o.push_str(&format!(r#"<rect x="{ix:.2}" y="{iy:.2}" width="{iw:.2}" height="{ih:.2}" fill="none" stroke="gray" stroke-width="0.2"/>"#));
    }
    // 零件表
    let tx = PW - M - TABLE_W;
    let mut y = M + 20.0;
    o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="4" font-weight="bold">{}</text>"#, xml(&pla_bridge::i18n::tr("本步零件", "Parts in this step"))));
    y += 3.0;
    o.push_str(&format!(r#"<line x1="{tx}" y1="{y}" x2="{}" y2="{y}" stroke="black" stroke-width="0.3"/>"#, tx + TABLE_W));
    let merged = |ids: &mut dyn Iterator<Item = usize>| {
        let mut v: Vec<(String, usize)> = Vec::new();
        for (n, q) in ids.flat_map(|i| a.parts_in(i)) {
            match v.iter_mut().find(|x| x.0 == n) {
                Some(x) => x.1 += q,
                None => v.push((n, q)),
            }
        }
        v
    };
    let still = merged(&mut page.still.iter().copied());
    fn rows(o: &mut String, tx: f64, y: &mut f64, list: Vec<(String, usize)>) {
        for (n, q) in list {
            *y += 6.0;
            if *y > PH - 50.0 {
                o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="3.2">…</text>"#));
                break;
            }
            let name: String = n.chars().take(28).collect();
            o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="3.2">{}</text><text x="{}" y="{y}" font-size="3.2" text-anchor="end">× {q}</text>"#, xml(&name), tx + TABLE_W));
        }
    }
    rows(&mut o, tx, &mut y, merged(&mut std::iter::once(page.step).chain(page.with.iter().copied())));
    if !still.is_empty() && y < PH - 70.0 {
        y += 10.0;
        o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="4" font-weight="bold">{}</text>"#, xml(&pla_bridge::i18n::tr("先放好(不动)", "Put in place first (stays put)"))));
        rows(&mut o, tx, &mut y, still);
    }
    // 路径 + 说明
    y = y.max(PH - 50.0) + 6.0;
    if !s.path.is_empty() {
        o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="3" fill="dimgray">{} {}</text>"#, xml(&pla_bridge::i18n::tr("装入方向(反向):", "Insert along (reverse of):")), xml(&path_text(&s.path))));
        y += 6.0;
    }
    for line in s.note.lines().take(6) {
        let l: String = line.chars().take(34).collect();
        o.push_str(&format!(r#"<text x="{tx}" y="{y}" font-size="3.2">{}</text>"#, xml(&l)));
        y += 5.0;
    }
    o.push_str("</svg>");
    o
}

/// 作业指导书文件: <文档目录>/.pla/assembly/<doc>/<文档名>.assembly.pdf; 页面 SVG 在 book/ 下。
pub fn book_dir(doc_key: &str) -> PathBuf {
    STORE.dir(doc_key).join("book")
}
pub fn book_file(doc_key: &str) -> PathBuf {
    let stem = doc_key.rsplit(['/', '\\']).next().unwrap_or("assembly");
    let stem = stem.strip_suffix(".plasticity").unwrap_or(stem);
    STORE.dir(doc_key).join(format!("{}.assembly.pdf", crate::snapshot::sanitize_filename(stem)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 成品 P(组 1): 底板 + 4 个螺钉 + 两份模组 M(组 11 / 12, 各: 支架 + PCBA 组 21 / 22 + 2 个螺钉)。
    fn bound_scan() -> Value {
        let m = |id: &str, gp: &[(&str, &str)], lo: [f64; 3], hi: [f64; 3]| json!({ "id": id, "name": id, "path": gp.iter().map(|g| g.1).collect::<Vec<_>>(), "gpath": gp.iter().map(|g| g.0).collect::<Vec<_>>(), "bbox": [lo, hi] });
        let p = [("1", "P")];
        let m1 = [("1", "P"), ("11", "M")];
        let m2 = [("1", "P"), ("12", "M copy")];
        let b1 = [("1", "P"), ("11", "M"), ("21", "Board")];
        let b2 = [("1", "P"), ("12", "M copy"), ("22", "Board")];
        json!({ "lines": [
            { "key": "base", "name": "Base", "qty": 1, "members": [m("base", &p, [0.0, 0.0, 0.0], [100.0, 100.0, 10.0])] },
            { "key": "arm", "name": "Arm", "qty": 2, "members": [m("arm1", &m1, [10.0, 10.0, 10.0], [30.0, 30.0, 40.0]), m("arm2", &m2, [60.0, 10.0, 10.0], [80.0, 30.0, 40.0])] },
            { "key": "chip", "name": "Chip", "qty": 2, "members": [m("chip1", &b1, [12.0, 12.0, 40.0], [28.0, 28.0, 42.0]), m("chip2", &b2, [62.0, 12.0, 40.0], [78.0, 28.0, 42.0])] },
            { "key": "nut", "name": "Nut", "qty": 8, "members": [
                m("n1", &m1, [11.0, 11.0, 42.0], [13.0, 13.0, 44.0]), m("n2", &m1, [27.0, 27.0, 42.0], [29.0, 29.0, 44.0]),
                m("n3", &m2, [61.0, 11.0, 42.0], [63.0, 13.0, 44.0]), m("n4", &m2, [77.0, 27.0, 42.0], [79.0, 29.0, 44.0]),
                m("n5", &p, [0.0, 0.0, 10.0], [2.0, 2.0, 12.0]), m("n6", &p, [98.0, 0.0, 10.0], [100.0, 2.0, 12.0]),
                m("n7", &p, [0.0, 98.0, 10.0], [2.0, 100.0, 12.0]), m("n8", &p, [98.0, 98.0, 10.0], [100.0, 100.0, 12.0])] },
        ]})
    }

    #[test]
    fn bound_plan_goes_deepest_first_and_carries_subassemblies() {
        let scan = bound_scan();
        let lib = crate::parts_lib::Library::default();
        let mut e = crate::bom_table::Edits::default();
        e.pcba = vec!["1".into(), "11".into(), "21".into()];
        e.kit_kind.insert("1".into(), "模组".into());
        e.kit_kind.insert("11".into(), "模组".into());
        let mut nid = 0;
        let steps = plan_bound(&scan, &json!({}), &e, &lib, None, &mut nid).unwrap();
        let stages: Vec<&str> = steps.iter().map(|s| s.stage.as_str()).collect();
        let first_p = stages.iter().position(|s| *s == "P").unwrap();
        assert!(stages[..first_p].iter().all(|s| s.starts_with("M")), "两份模组的工序在成品前面: {stages:?}");
        assert!(stages[first_p..].iter().all(|s| *s == "P"));
        assert!(stages.contains(&"M #1") && stages.contains(&"M #2"));
        // 模组里: PCBA(外购底层)整体一个单元(组引用), 支架 / 螺钉各自
        let m1: Vec<&Step> = steps.iter().filter(|s| s.stage == "M #1").collect();
        assert!(m1.iter().any(|s| s.items == vec!["g:21".to_string()]));
        assert!(m1.iter().any(|s| s.items.contains(&"arm1".to_string())));
        // 成品工序: 两个搬运步(没有零件), 模组工序的步骤都跟着各自的搬运步
        let carriers: Vec<&Step> = steps.iter().filter(|s| s.kit.is_some()).collect();
        assert_eq!(carriers.len(), 2);
        assert!(carriers.iter().all(|s| s.items.is_empty() && s.stage == "P"));
        let c1 = carriers.iter().find(|s| s.kit.as_deref() == Some("11#0")).unwrap();
        assert!(m1.iter().all(|s| s.carrier.as_deref() == Some(c1.id.as_str())));
        // 显示: 模组 #1 装好了(光标过了它的工序)、但还没装进成品 → 它的零件跟着搬运步偏
        let a = Assembly { steps: steps.clone(), ..Default::default() };
        let ci = a.index_of(&c1.id).unwrap();
        let arm = a.steps.iter().position(|s| s.items.contains(&"arm1".to_string())).unwrap();
        let cursor = first_p; // 模组工序都装完, 成品工序还没开始
        let carried = a.offset_full(arm, cursor, 1.0).1;
        assert_eq!(carried, [0.0; 3], "最早做的模组留在原处, 后面的步骤不推它");
        let plate = a.steps.iter().position(|s| s.items.contains(&"base".to_string())).unwrap();
        assert!(a.is_base(plate), "接两个模组: 底板当底座");
        let w = a.offset_of(ci, 0, 1.0).1;
        assert_eq!(a.offset_full(plate, cursor, 1.0).1, scale(w, -1.0), "成品的底板摆在模组旁边, 离它一段装入路径");
        assert_eq!(a.offset_full(arm, a.steps.len(), 1.0).1, scale(w, -1.0), "全装好 = 都在底板那里");
        assert_eq!(a.offset_full(plate, a.steps.len(), 1.0).1, scale(w, -1.0), "底板从头到尾没动");
        // 两个根 → 不能绑定
        let mut c = crate::bom_table::BomConfig { name: "x".into(), ..Default::default() };
        c.parent.insert("21".into(), String::new());
        assert!(plan_bound(&scan, &json!({}), &e, &lib, Some(&c), &mut nid).unwrap_err().contains("2"));
        // 配置: 成品里的 4 个螺钉挪 2 个进模组 M → 离 M 最近的那两个(按每份分)
        let mut c = crate::bom_table::BomConfig { name: "y".into(), ..Default::default() };
        c.moves.push(crate::bom_table::PartMove { key: "nut".into(), from: "1".into(), to: "11".into(), qty: 2 });
        let steps = plan_bound(&scan, &json!({}), &e, &lib, Some(&c), &mut nid).unwrap();
        let in_m: usize = steps.iter().filter(|s| s.stage.starts_with('M')).map(|s| s.items.iter().filter(|i| ["n5", "n6", "n7", "n8"].contains(&i.as_str())).count()).sum();
        assert_eq!(in_m, 2);
    }

    /// 用户 2026-12-22: 一个接一个的半成品(A → B → P): 装好的留在原处当底座, 后面的零件朝它装, 一直不用挪。
    #[test]
    fn finished_kit_stays_and_next_stage_builds_on_it() {
        let m = |id: &str, gp: &[(&str, &str)], lo: [f64; 3], hi: [f64; 3]| json!({ "id": id, "name": id, "path": gp.iter().map(|g| g.1).collect::<Vec<_>>(), "gpath": gp.iter().map(|g| g.0).collect::<Vec<_>>(), "bbox": [lo, hi] });
        let l = |id: &str, gp: &[(&str, &str)], lo, hi| json!({ "key": id, "name": id, "qty": 1, "members": [m(id, gp, lo, hi)] });
        let (p, b, a_) = ([("1", "P")], [("1", "P"), ("2", "B")], [("1", "P"), ("2", "B"), ("3", "A")]);
        let scan = json!({ "lines": [
            l("plate", &a_, [0.0, 0.0, 0.0], [10.0, 10.0, 2.0]), l("pcb", &a_, [1.0, 1.0, 2.0], [9.0, 9.0, 4.0]),
            l("skin", &b, [-5.0, -5.0, -10.0], [40.0, 40.0, 0.0]), l("body", &p, [-20.0, -20.0, 4.0], [60.0, 60.0, 60.0]) ] });
        let lib = crate::parts_lib::Library::default();
        let mut e = crate::bom_table::Edits::default();
        e.pcba = vec!["1".into(), "2".into(), "3".into()];
        for k in ["1", "2", "3"] {
            e.kit_kind.insert(k.into(), "模组".into());
        }
        let mut nid = 0;
        let mut a = Assembly { steps: plan_bound(&scan, &json!({}), &e, &lib, None, &mut nid).unwrap(), ..Default::default() };
        let at = |a: &Assembly, id: &str| a.steps.iter().position(|s| s.items.contains(&id.to_string())).unwrap();
        let kits: Vec<usize> = (0..a.steps.len()).filter(|&i| a.steps[i].kit.is_some()).collect();
        assert_eq!(kits.len(), 2);
        assert!(kits.iter().all(|&i| a.is_kit_base(i)), "半成品是下一道工序的底座");
        assert!(!a.steps[at(&a, "skin")].path.is_empty() && !a.steps[at(&a, "body")].path.is_empty(), "后面的零件朝它装");
        let still = a.still();
        assert!(kits.iter().all(|&i| still[i]), "半成品当底座 = 静止, 不占一步");
        let plan = book_plan(&a);
        assert_eq!(plan.len(), still.iter().filter(|s| !**s).count());
        assert!(plan.iter().any(|p| p.still.iter().any(|&i| a.parts_in(i) == vec![("A".to_string(), 1)])), "页上写半成品的名字");
        // 摆一次第一步, 从头到尾都在那里
        let pl = at(&a, "plate");
        a.apply_rest_drag(pl, [1.0, 0.0, 0.0], 7.0, 1.0);
        for c in 0..=a.steps.len() {
            assert_eq!(a.offset_full(pl, c, 1.0).1, [7.0, 0.0, 0.0], "光标 {c}");
        }
        assert_eq!(a.offset_full(at(&a, "body"), a.steps.len(), 1.0).1, [7.0, 0.0, 0.0]);
        // 把外壳拖到最前 → 外壳当底座, 半成品沿反方向装过去; 半成品等着的位置还是不变
        let (skin, kit) = (a.steps[at(&a, "skin")].clone(), a.steps[kits[0]].id.clone());
        let i = a.move_to(&skin.id, &kit, false).unwrap();
        assert!(a.is_base(i));
        let k = a.index_of(&kit).unwrap();
        assert_eq!(a.steps[k].own(), scale(skin.own(), -1.0));
        assert_eq!(a.offset_full(pl, k, 1.0).1, [7.0, 0.0, 0.0]);
        assert_eq!(a.offset_full(i, 0, 1.0).1, add([7.0, 0.0, 0.0], skin.own()), "外壳摆在原来等着的地方");
        assert_eq!(a.offset_full(pl, k + 1, 1.0).1, a.offset_full(i, 0, 1.0).1, "半成品装过去");
        // 再拖回来 → 复原
        a.move_to(&skin.id, &kit, true).unwrap();
        assert!(a.is_kit_base(a.index_of(&kit).unwrap()));
        assert_eq!(a.steps[a.index_of(&skin.id).unwrap()].own(), skin.own());
    }

    #[test]
    fn book_page_has_image_and_table() {
        let a = asm3();
        let mut s = a.steps[2].clone();
        s.note = "拧紧 <2Nm>".into();
        let mut b = a.clone();
        b.steps[2] = s.clone();
        let plan = book_plan(&b);
        assert_eq!(plan, vec![BookPage { step: 1, with: vec![], still: vec![0] }, BookPage { step: 2, with: vec![], still: vec![] }], "底板不占页, 并到盖板那页");
        let shot = |p: &str| Shot { png: p.into(), w: 1600, h: 900 };
        let shots = [shot("AAAA"), shot("BBBB")];
        let first = book_page_svg("d", 1, 2, &b, &plan[0], &shots);
        assert!(first.contains("盖板") && first.contains("底板"));
        let svg = book_page_svg("demo & co", 2, 2, &b, &plan[1], &shots);
        assert!(!svg.contains("底板"));
        assert!(svg.contains(r#"width="297mm""#));
        let (p, q) = (svg.find("base64,AAAA").unwrap(), svg.find("base64,BBBB").unwrap());
        assert!(p < q && svg.contains("装配前") && svg.contains("装配后"), "一页两张: 先装配前, 后装配后");
        assert!(svg.contains("× 2"), "同名合并计数");
        assert!(svg.contains("&lt;2Nm&gt;") && svg.contains("demo &amp; co"));
        assert_eq!(parts_of(&s), vec![("螺钉".to_string(), 2)]);
    }

    /// 用户 2026-12-23: 静止的零件不占一步(播放 / 编号 / 作业指导书); 每步视角指定了按指定的, 没指定回默认, 不看当前视角。
    #[test]
    fn still_parts_take_no_step_and_pages_use_their_own_view() {
        let mut a = asm3();
        a.steps.push(Step::new("s4".into(), vec!["5".into()], vec!["铭牌".into()]));
        let still = a.still();
        assert_eq!(still, vec![true, false, false, true]);
        assert_eq!(a.numbers(), vec![None, Some(1), Some(2), None]);
        assert_eq!((next_move(&still, 0), next_move(&still, 2), next_move(&still, 3)), (1, 2, 4));
        assert_eq!((prev_move(&still, 4), prev_move(&still, 2), prev_move(&still, 1)), (Some(2), Some(1), None));
        let plan = book_plan(&a);
        assert_eq!(plan, vec![BookPage { step: 1, with: vec![], still: vec![0] }, BookPage { step: 2, with: vec![], still: vec![3] }], "最后没有会动的了 → 并到最后一页");
        let hidden = |v: &Value| v["parts"].as_array().unwrap().iter().filter(|p| p["hide"] == json!(true)).map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(hidden(&book_show(&a, 1, false, 1)), vec!["3", "4", "5"]);
        // 装配后: 同样的零件, 都在装好的位置, 没有虚线; 两张的取景范围一样
        let (v0, v1) = (book_show(&a, 1, false, 1), book_show(&a, 1, true, 1));
        assert_eq!(hidden(&v1), vec!["3", "4", "5"]);
        assert_eq!((&v0["parts"][1]["offset"], &v0["parts"][1]["also"]), (&json!([0.0, 0.0, 50.0]), &json!([0.0, 0.0, 0.0])));
        assert_eq!((&v1["parts"][1]["offset"], &v1["parts"][1]["also"]), (&json!([0.0, 0.0, 0.0]), &json!([0.0, 0.0, 50.0])));
        assert!(v0["parts"][1]["trail"].is_array() && v1["parts"][1]["trail"].is_null());
        assert_eq!(v1["parts"][1]["tint"], json!(1));
        assert!(hidden(&book_show(&a, 2, false, 1)).is_empty(), "最后一页连后面静止的一起显示");
        // 播放的过渡: 光标已经到下一步, 仍以刚装的这步为准
        let v = show_args(&a, &ViewOpts { cursor: 2, only_current: true, focus: Some(1), ..Default::default() });
        assert_eq!(hidden(&v), vec!["3", "4", "5"]);
        // 视角
        let bb = json!([[0, 0, 0], [1, 1, 1]]);
        assert_eq!(book_cam(&a.steps[1], &bb), json!({ "view": "iso", "shot": false, "margin": 1.08, "bbox": bb }));
        a.steps[1].view = Some(StepView::named("top"));
        assert_eq!(book_cam(&a.steps[1], &bb)["view"], json!("top"));
        a.steps[1].view = Some(StepView::custom(json!({ "halfHeight": 5.0 }), 1.5));
        assert_eq!(book_show(&a, 1, false, 1)["parts"][1]["offset"], json!([0.0, 0.0, 75.0]), "按记视角时的爆炸系数摆");
        assert_eq!(book_cam(&a.steps[1], &Value::Null)["pose"]["halfHeight"], json!(5.0));
        a.follow_view = true;
        let back: Assembly = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a, "视角存得下来");
        assert!(!serde_json::from_str::<Assembly>("{}").unwrap().follow_view, "旧存档没有这一项 = 不跟随");
    }

    /// 用户 2026-12-23: 一颗螺丝跟随另一颗(自己没有路径)→ 两颗一起等着、一起装上, 算同一步; 以前当成静止件, 播放时直接消失。
    #[test]
    fn follower_without_a_path_is_installed_with_its_leader() {
        let mut a = asm3();
        let mut s4 = Step::new("s4".into(), vec!["5".into()], vec!["长螺钉".into()]);
        s4.follows = Some("s3".into());
        a.steps.push(s4);
        a.steps.push(Step::new("s5".into(), vec!["6".into()], vec!["铭牌".into()]));
        a.steps[4].path = vec![seg([0.0, 1.0, 0.0], 9.0)];
        assert_eq!(a.lead(3), 2);
        assert_eq!((a.lead(0), a.lead(2), a.lead(4)), (0, 2, 4));
        let part = |v: &Value, id: &str| v["parts"].as_array().unwrap().iter().find(|p| p["id"] == json!(id)).unwrap().clone();
        let only = |cursor, focus| show_args(&a, &ViewOpts { cursor, only_current: true, focus, ..Default::default() });
        // 等着: 和它跟的那颗偏移一样; 装上的过程(光标已过, 仍看这一步)和装好以后都在
        let v = only(2, None);
        assert_eq!(part(&v, "5")["offset"], part(&v, "3")["offset"]);
        assert_eq!(part(&v, "5")["trail"], part(&v, "3")["trail"], "各画各的虚线");
        for v in [only(4, Some(2)), only(4, None)] {
            assert_eq!(part(&v, "5")["offset"], json!([0.0, 0.0, 0.0]));
        }
        assert_eq!(part(&only(1, None), "5")["hide"], json!(true), "还没轮到");
        // 编号和页: 跟它跟的那步在同一页, 不算"先放好"
        assert_eq!(a.numbers(), vec![None, Some(1), Some(2), None, Some(3)]);
        let plan = book_plan(&a);
        assert_eq!(plan[1], BookPage { step: 2, with: vec![3], still: vec![] });
        assert_eq!(part(&book_show(&a, 2, false, 7), "5")["tint"], json!(7));
        let svg = book_page_svg("d", 2, 3, &a, &plan[1], &Default::default());
        assert!(svg.contains("长螺钉") && !svg.contains("先放好"));
    }

    fn seg(d: [f64; 3], x: f64) -> Seg {
        Seg { dir: d, dist: x, src: SRC_AUTO.into() }
    }

    fn asm3() -> Assembly {
        let mut a = Assembly::default();
        let mut s1 = Step::new("s1".into(), vec!["1".into()], vec!["底板".into()]);
        s1.confirmed = true;
        let mut s2 = Step::new("s2".into(), vec!["2".into()], vec!["盖板".into()]);
        s2.path = vec![seg([0.0, 0.0, 1.0], 50.0)];
        s2.confirmed = true;
        let mut s3 = Step::new("s3".into(), vec!["3".into(), "4".into()], vec!["螺钉".into(), "螺钉".into()]);
        s3.path = vec![seg([0.0, 0.0, 1.0], 20.0), seg([1.0, 0.0, 0.0], 10.0)];
        s3.follows = Some("s2".into());
        s3.confirmed = true;
        a.steps = vec![s1, s2, s3];
        a
    }

    #[test]
    fn offsets_follow_and_cursor() {
        let a = asm3();
        // 全拆开: 螺钉 = 跟随盖板 50 + 自己 (10, 0, 20)
        assert_eq!(a.offset_of(2, 0, 1.0), ([0.0, 0.0, 50.0], [10.0, 0.0, 70.0]));
        // 盖板装好了(光标 2): 螺钉只剩自己的
        assert_eq!(a.offset_of(2, 2, 1.0), ([0.0; 3], [10.0, 0.0, 20.0]));
        // 系数 0.5
        assert_eq!(a.offset_of(1, 0, 0.5).1, [0.0, 0.0, 25.0]);
        // 已装的步 = 零
        assert_eq!(a.offset_of(1, 2, 1.0).1, [0.0; 3]);
        // 虚线: 跟随偏移 → 逐段
        assert_eq!(a.trail_of(2, 0, 1.0), vec![[0.0, 0.0, 50.0], [0.0, 0.0, 70.0], [10.0, 0.0, 70.0]]);
    }

    #[test]
    fn show_args_shape() {
        let a = asm3();
        let v = show_args(&a, &ViewOpts::default());
        let parts = v["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0]["offset"], json!([0.0, 0.0, 0.0]));
        assert!(parts[0].get("trail").is_none(), "没有路径的步不画虚线");
        assert_eq!(parts[2]["offset"], json!([10.0, 0.0, 70.0]));
        assert_eq!(parts[2]["trail"][0], json!([0.0, 0.0, 50.0]));
        assert_eq!(parts[3]["trail"], parts[2]["trail"], "同一步每个件各一条(中心到中心)");
        // 作业指导书: 光标 1 → 第 1 步着色, 之后隐藏
        let v = show_args(&a, &ViewOpts { cursor: 1, hide_after: true, tint_current: Some(0xff8800), ..Default::default() });
        let parts = v["parts"].as_array().unwrap();
        assert_eq!(parts[1]["tint"], json!(0xff8800));
        assert_eq!(parts[2]["hide"], json!(true));
        assert!(parts[0].get("tint").is_none());
        // 没确定的步也画虚线(用户 2026-12-22); 只显示当前步
        let mut b = asm3();
        b.steps[1].confirmed = false;
        assert!(show_args(&b, &ViewOpts::default())["parts"][1].get("trail").is_some());
        b.only_current_trail = true;
        let p = show_args(&b, &ViewOpts { cursor: 2, ..Default::default() });
        assert!(p["parts"][2].get("trail").is_some());
        assert!(show_args(&b, &ViewOpts::default())["parts"][2].get("trail").is_none(), "不是当前步");
        // 只显示当前步: 没有工序 → 已装的 + 当前这步, 后面的藏起来
        let p = show_args(&b, &ViewOpts { cursor: 1, only_current: true, ..Default::default() });
        assert!(p["parts"][0].get("hide").is_none() && p["parts"][1].get("hide").is_none());
        assert_eq!(p["parts"][2]["hide"], json!(true));
    }

    /// 用户 2026-12-22: 底座拖动 = 改静止位置; 拖动排序; 只显示当前步; 装入步的虚线; 重新规划不丢人工顺序。
    #[test]
    fn rest_position_order_and_focus() {
        let scan = bound_scan();
        let lib = crate::parts_lib::Library::default();
        let mut e = crate::bom_table::Edits::default();
        e.pcba = vec!["1".into(), "11".into(), "21".into()];
        e.kit_kind.insert("1".into(), "模组".into());
        e.kit_kind.insert("11".into(), "模组".into());
        let mut nid = 0;
        let steps = plan_bound(&scan, &json!({}), &e, &lib, None, &mut nid).unwrap();
        let mut a = Assembly { steps: steps.clone(), next_id: nid, bom_config: Some(String::new()), ..Default::default() };
        let of = |a: &Assembly, st: &str| (0..a.steps.len()).filter(|&i| a.steps[i].stage == st).collect::<Vec<_>>();
        let m1 = of(&a, "M #1");
        let (b, m) = (m1[0], m1[1]);
        assert!(a.is_base(b) && !a.is_base(m));
        let ci = a.steps.iter().position(|s| s.kit.as_deref() == Some("11#0")).unwrap();
        a.steps[ci].path = vec![seg([0.0, 0.0, 1.0], 30.0)];
        // 静止位置: 整道工序跟着(装好的也跟着), 没有装配动作; 装进上级后不再起作用
        let before = a.offset_full(m, b + 1, 1.0).1;
        a.apply_rest_drag(b, [0.0, 1.0, 0.0], 10.0, 0.5);
        assert_eq!(a.steps[b].rest, [0.0, 20.0, 0.0]);
        assert!(a.steps[b].path.is_empty() && a.steps[b].locked());
        assert_eq!(a.offset_full(b, b + 1, 1.0).1, [0.0, 20.0, 0.0], "装入路径不影响它");
        assert_eq!(a.offset_full(m, b + 1, 1.0).1, add(before, [0.0, 20.0, 0.0]));
        // 后面的工序以它为准: 底板 = 它 − 装入路径; 装入后它到底板那里
        assert_eq!(a.offset_full(of(&a, "P")[0], 0, 1.0).1, [0.0, 20.0, -30.0]);
        assert_eq!(a.offset_full(b, ci + 1, 1.0).1, [0.0, 20.0, -30.0]);
        // 改后面的装入路径, 前面的不动
        let mut c = a.clone();
        c.steps[ci].path = vec![seg([1.0, 0.0, 0.0], 99.0)];
        assert_eq!(c.offset_full(b, 0, 1.0).1, a.offset_full(b, 0, 1.0).1);
        // 装入步: 整组一条虚线, 终点 = 组现在的位置
        let v = show_args(&a, &ViewOpts { cursor: ci, ..Default::default() });
        let p = v["paths"].as_array().unwrap().iter().find(|p| p["ids"].as_array().unwrap().contains(&json!("arm1"))).unwrap();
        assert!(!p["ids"].as_array().unwrap().contains(&json!("arm2")));
        assert_eq!(p["trail"].as_array().unwrap().last().unwrap(), &json!(a.offset_full(b, ci, 1.0).1));
        // 只显示当前步: 模组 #1 的工序里看不到别的工序; 装入步看得到整个模组
        let vis = |a: &Assembly, cur: usize| -> Vec<String> { (0..a.steps.len()).filter(|&j| a.in_focus(j, cur)).flat_map(|j| a.steps[j].items.clone()).collect() };
        assert_eq!(vis(&a, b), a.steps[b].items);
        assert!(!vis(&a, m).contains(&"arm2".to_string()) && !vis(&a, m).contains(&"base".to_string()));
        assert!(vis(&a, ci).contains(&"arm1".to_string()));
        assert_eq!(vis(&a, a.steps.len()).len(), vis(&a, a.steps.len()).iter().collect::<BTreeSet<_>>().len());
        // 排序: 同一工序里可以, 跨工序不行; 工序整体可以换, 但不能挪到装入它的那步后面
        let ids: Vec<String> = m1.iter().map(|&i| a.steps[i].id.clone()).collect();
        let last = ids[ids.len() - 1].clone();
        assert_eq!(a.move_to(&last, &ids[1], false), Ok(m));
        assert_eq!(a.steps[m].id, last);
        let pid = a.steps[of(&a, "P")[0]].id.clone();
        assert!(a.move_to(&last, &pid, true).is_err());
        assert!(a.move_stage("M #1", "P", true).is_err());
        let stage0 = a.steps[0].stage.clone();
        let second = if stage0 == "M #1" { "M #2" } else { "M #1" };
        a.move_stage(second, &stage0, false).unwrap();
        assert_eq!(a.steps[0].stage, second);
        // 重新规划: 人工顺序 / 静止位置留着
        let again = keep_order(&a.steps, plan_bound(&scan, &json!({}), &e, &lib, None, &mut nid).unwrap());
        assert_eq!(again.iter().map(|s| s.items.clone()).collect::<Vec<_>>(), a.steps.iter().map(|s| s.items.clone()).collect::<Vec<_>>());
        // 存档往返
        let t = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<Assembly>(&t).unwrap(), a);
    }

    #[test]
    fn drag_merges_or_appends() {
        let mut a = asm3();
        // 沿最后一段(+X 10)再拖 +5 → 15, manual
        a.apply_drag(2, [1.0, 0.0, 0.0], 5.0, 1.0);
        assert_eq!(a.steps[2].path.len(), 2);
        assert_eq!((a.steps[2].path[1].dist, a.steps[2].path[1].src.as_str()), (15.0, SRC_MANUAL));
        // 反向拖过零 → 翻向
        a.apply_drag(2, [1.0, 0.0, 0.0], -20.0, 1.0);
        assert_eq!((a.steps[2].path[1].dir, a.steps[2].path[1].dist), ([-1.0, 0.0, 0.0], 5.0));
        // 拖回零 → 这段删掉
        a.apply_drag(2, [1.0, 0.0, 0.0], 5.0, 1.0);
        assert_eq!(a.steps[2].path.len(), 1);
        // 别的轴 → 接一段; 系数 0.5 时显示上拖 10 = 实际 20
        a.apply_drag(2, [0.0, 1.0, 0.0], 10.0, 0.5);
        assert_eq!(a.steps[2].path[1], Seg { dir: [0.0, 1.0, 0.0], dist: 20.0, src: SRC_MANUAL.into() });
        assert!(a.steps[2].locked());
        a.release(2);
        assert!(!a.steps[2].path.iter().any(|s| s.manual()));
    }

    #[test]
    fn step_editing_keeps_one_step_per_part() {
        let mut a = asm3();
        // 新建一步拿走螺钉 4 → 原步骤只剩 3
        let i = a.add_step(vec![("4".into(), "螺钉".into())], None);
        assert_eq!(i, 3);
        assert_eq!(a.steps[2].items, vec!["3".to_string()]);
        // 跟随只能指向更早的步: 把盖板挪到最后 → 螺钉的跟随失效
        let j = a.move_step(1, false);
        assert_eq!(j, 2);
        assert_eq!(a.steps[1].follows, None);
        // 删到空的步骤自动去掉
        a.remove_item(1, "3");
        assert!(a.steps.iter().all(|s| !s.items.is_empty()));
        assert_eq!(a.steps.len(), 3);
        // 存档往返
        let t = serde_json::to_string(&a).unwrap();
        let b: Assembly = serde_json::from_str(&t).unwrap();
        assert_eq!(a, b);
        // 旧 / 手写存档缺字段也能读
        let c: Assembly = serde_json::from_str(r#"{"steps":[{"id":"s1","items":["9"],"path":[{"dir":[0,0,1],"dist":5}]}]}"#).unwrap();
        assert_eq!((c.explode_scale, c.trails, c.steps[0].trail, c.steps[0].path[0].src.as_str()), (1.0, true, true, SRC_AUTO));
    }

    fn unit(id: &str, mn: [f64; 3], mx: [f64; 3]) -> Unit {
        Unit { id: id.into(), name: id.into(), bbox: [mn, mx], axis: None, fastener: false, spec: String::new() }
    }

    #[test]
    fn plan_base_cover_screws() {
        // 底板 100×100×10, 盖板压在上面 100×100×5, 两颗 M4 螺钉从上往下穿盖板(轴 Z)
        let base = unit("base", [0.0, 0.0, 0.0], [100.0, 100.0, 10.0]);
        let cover = unit("cover", [0.0, 0.0, 10.0], [100.0, 100.0, 15.0]);
        let mut s1 = unit("sc1", [8.0, 8.0, 5.0], [12.0, 12.0, 19.0]);
        s1.fastener = true;
        s1.axis = Some([0.0, 0.0, -1.0]);
        s1.spec = "screw-cap M4x12".into();
        let mut s2 = s1.clone();
        s2.id = "sc2".into();
        s2.bbox = [[88.0, 88.0, 5.0], [92.0, 92.0, 19.0]];
        // 侧面一块挡板贴在 +X 面
        let side = unit("side", [100.0, 0.0, 0.0], [105.0, 100.0, 15.0]);
        let units = vec![base.clone(), cover, s1, s2, side];
        let mut nid = 0;
        let steps = plan(&units, &[], &mut nid);
        let ids: Vec<Vec<&str>> = steps.iter().map(|s| s.items.iter().map(|x| x.as_str()).collect()).collect();
        assert_eq!(ids[0], vec!["base"], "最大件做基座, 第一步");
        assert!(steps[0].path.is_empty(), "基座不动");
        let ic = ids.iter().position(|x| x == &vec!["cover"]).unwrap();
        let is = ids.iter().position(|x| x.contains(&"sc1")).unwrap();
        assert!(is > ic, "螺钉在它穿过的盖板之后: {ids:?}");
        assert_eq!(ids[is], vec!["sc1", "sc2"], "同规格同方向合成一步");
        assert_eq!(steps[ic].path[0].dir, [0.0, 0.0, 1.0], "盖板朝上拿");
        assert_eq!(steps[is].path[0].dir, [0.0, 0.0, 1.0], "螺钉沿轴线朝外(背离所装零件)");
        assert_eq!(steps[is].follows.as_deref(), Some(steps[ic].id.as_str()), "螺钉跟随盖板");
        let iside = ids.iter().position(|x| x == &vec!["side"]).unwrap();
        assert_eq!(steps[iside].path[0].dir, [1.0, 0.0, 0.0], "侧板朝外(+X)");
        assert!(steps[iside].path[0].dist >= 5.0 + 5.0, "距离 = 尺寸 + 间隙");
        // 保留人定的步骤: 侧板人工拖成 +Y 40, 重新规划不动它, 位置也不变
        let mut keep_step = steps[iside].clone();
        keep_step.path = vec![Seg { dir: [0.0, 1.0, 0.0], dist: 40.0, src: SRC_MANUAL.into() }];
        let again = plan(&units, &[(iside, keep_step.clone())], &mut nid);
        assert_eq!(again[iside], keep_step);
        assert_eq!(again.len(), steps.len());
        // 包围盒一样的两件(重叠 / 嵌套)不互相跟随
        let a1 = unit("big", [0.0, 0.0, 0.0], [100.0, 100.0, 10.0]);
        let b1 = unit("t1", [0.0, 0.0, 10.0], [50.0, 50.0, 60.0]);
        let mut b2 = b1.clone();
        b2.id = "t2".into();
        let st = plan(&[a1, b1, b2], &[], &mut nid);
        assert!(st.iter().all(|s| s.follows.is_none()), "{st:?}");
    }

    #[test]
    fn units_from_scan_groups_pcba_and_fasteners() {
        let scan = json!({ "lines": [
            { "shape": null, "members": [
                { "id": 11, "name": "板", "bbox": [[0, 0, 0], [10, 10, 2]], "gpath": [], "path": [] },
                { "id": 12, "name": "芯片", "bbox": [[1, 1, 2], [3, 3, 3]], "gpath": ["5"], "path": ["主板"] },
                { "id": 13, "name": "接插件", "bbox": [[5, 5, 2], [9, 9, 6]], "gpath": ["5"], "path": ["主板"] } ] } ] });
        let geom = json!({ "solids": [] });
        let u = units_from(&scan, &geom, &["5".to_string()]);
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].id, "11");
        assert_eq!((u[1].id.as_str(), u[1].name.as_str(), u[1].bbox), ("g:5", "主板", [[1.0, 1.0, 2.0], [9.0, 9.0, 6.0]]));
    }

    #[test]
    fn explode_spec_locates_solids_by_bbox() {
        let a = asm3();
        let scan = json!({ "lines": [ { "members": [
            { "id": "2", "bbox": [[0, 0, 10], [100, 100, 15]], "gpath": [] },
            { "id": "3", "bbox": [[8, 8, 5], [12, 12, 19]], "gpath": [] },
            { "id": "4", "bbox": [[88, 88, 5], [92, 92, 19]], "gpath": [] } ] } ] });
        let v = explode_spec(&a, &scan, 1.0);
        let m = v["moves"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[0], json!({ "id": "2", "center": [50.0, 50.0, 12.5], "size": [100.0, 100.0, 5.0], "offset": [0.0, 0.0, 50.0] }));
        let t = v["trails"].as_array().unwrap();
        assert_eq!(t.len(), 3);
        // 螺钉 3: 中心 (10,10,12) → 跟随 +50 → +Z 20 → +X 10
        assert_eq!(t[1]["points"], json!([[10.0, 10.0, 62.0], [10.0, 10.0, 82.0], [20.0, 10.0, 82.0]]));
    }

    #[test]
    fn moves_and_trails_for_exports() {
        let a = asm3();
        let m = moves(&a, 1.0);
        assert_eq!(m, vec![("2".into(), [0.0, 0.0, 50.0]), ("3".into(), [10.0, 0.0, 70.0]), ("4".into(), [10.0, 0.0, 70.0])]);
        let t = trails_all(&a, 1.0);
        assert_eq!(t.len(), 3, "有路径且确定了的步, 每个件一条");
        assert_eq!(t[1].1.last(), Some(&[10.0, 0.0, 70.0]));
        assert_eq!(path_text(&a.steps[2].path), "+Z 20, +X 10");
    }
}
