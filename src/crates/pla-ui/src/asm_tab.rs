//! A1 装配 / 爆炸图: 生产窗口的「装配」标签(数据与计算在 pla_ui::assembly, 显示由垫片 asm.* 做, 只动显示)。
//!
//! 交互: 步骤列表(自动 / 人工混合) + 光标(已装好几步)+ 爆炸系数滑块 + 逐步播放; 编辑模式下视口里出现三轴把手,
//! 拖动 = 改当前步的路径(人工, 锁定); 点视口里拆开的零件 = 选中它所在的步骤。确定了的步骤画路径虚线(中心到中心, 可开关)。
//! 导出: 作业指导书 PDF(每步一页截图 + 零件表)。

use std::time::{Duration, Instant, SystemTime};

use pla_bridge::i18n::tr;
use pla_bridge::shim::api;
use pla_bridge::t;
use pla_ui::assembly::{self as asm, Assembly, ViewOpts};
use serde_json::{json, Value};

use super::{PlaApp, COL_ACCENT, COL_GREEN, COL_MUTED, COL_RED, COL_TEXT};

/// 当前步着色(作业指导书 / 播放时)。
const TINT: u32 = 0xf0a020;
const POLL: Duration = Duration::from_millis(250);
const ANIM_MS: u32 = 400;
/// 步骤列表里正在拖的: 一步(id)/ 一整道工序(名字)。
#[derive(Clone, Debug, PartialEq)]
enum AsmDrag {
    Step(String),
    Stage(String),
}

const PLAY_EVERY: Duration = Duration::from_millis(1100);

/// asm.geom 回包是给谁的。
#[derive(Debug, Clone, PartialEq)]
pub enum Want {
    /// 新建一步(插到哪个位置; None = 最后)。
    NewStep(Option<usize>),
    /// 加进某步(步骤 id)。
    AddTo(String),
    /// 自动规划。
    Plan,
}

pub struct Book {
    pub i: usize,
    pub pages: Vec<String>,
    pub data: Assembly,
    /// 0 = 等全拆开的包围盒, 1 = 等取景(cam.view), 2 = 逐页截图。
    pub stage: u8,
    /// 取景前的相机(结束后还原)。
    pub frame: Option<Value>,
}

#[derive(Default)]
pub struct AsmUi {
    pub doc: String,
    pub data: Assembly,
    pub mtime: Option<SystemTime>,
    pub checked: Option<Instant>,
    /// 已装好的步数(0 = 全拆开)。
    pub cursor: usize,
    pub sel: Option<usize>,
    /// 视口里正在显示(垫片 asm 活着)。
    pub shown: bool,
    pub edit: bool,
    pub polled: Option<Instant>,
    pub poll_busy: bool,
    pub want: Option<Want>,
    /// 自动规划: 等 bom.scan / asm.geom 两个回包。
    pub plan_geom: Option<Value>,
    pub plan_wait_scan: bool,
    pub play: Option<Instant>,
    /// 滑块拖动中: 上次发送时间(节流)。
    pub slider_sent: Option<Instant>,
    pub slider_dirty: bool,
    pub book: Option<Book>,
    pub book_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// 爆炸 STEP(后台实例 + 文件副本, 由 pla-mcp 做)。
    pub step_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    pub last_missing: usize,
}

impl PlaApp {
    /// 本文档的装配数据按需载入; 外部(pla-mcp)改了存档 → 重读(每秒查一次修改时间)。
    pub(crate) fn asm_tick(&mut self) {
        if self.asm.doc != self.doc_key {
            if self.asm.shown {
                self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_RESET, args: Value::Null });
            }
            let doc = self.doc_key.clone();
            self.asm = AsmUi { doc: doc.clone(), data: asm::load(&doc), mtime: asm::mtime(&doc), ..Default::default() };
            self.asm.cursor = 0;
        } else if self.asm.checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            self.asm.checked = Some(Instant::now());
            let m = asm::mtime(&self.doc_key);
            if m.is_some() && m != self.asm.mtime {
                self.asm.mtime = m;
                let d = asm::load(&self.doc_key);
                if d != self.asm.data {
                    self.asm.data = d;
                    self.asm.cursor = self.asm.cursor.min(self.asm.data.steps.len());
                    self.asm.sel = self.asm.sel.filter(|&i| i < self.asm.data.steps.len());
                    if self.asm.shown {
                        self.asm_push(0);
                    }
                }
            }
        }
        // 视口事件(拖动 / 点选 / 被命令复位)
        if self.asm.shown && !self.asm.poll_busy && self.asm.polled.is_none_or(|t| t.elapsed() >= POLL) {
            self.asm.polled = Some(Instant::now());
            self.asm.poll_busy = true;
            self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_POLL, args: Value::Null });
        }
        // 播放
        if let Some(t) = self.asm.play {
            if t.elapsed() >= PLAY_EVERY {
                if self.asm.cursor < self.asm.data.steps.len() {
                    self.asm.cursor += 1;
                    self.asm.play = Some(Instant::now());
                    self.asm_sel_cursor();
                    self.asm_push(ANIM_MS);
                } else {
                    self.asm.play = None;
                }
            }
        }
        // 滑块: 拖动中最多每 60 ms 发一次
        if self.asm.slider_dirty && self.asm.slider_sent.is_none_or(|t| t.elapsed() >= Duration::from_millis(60)) {
            self.asm.slider_dirty = false;
            self.asm.slider_sent = Some(Instant::now());
            self.asm_push(0);
        }
        if let Some(rx) = &self.asm.step_job {
            if let Ok(r) = rx.try_recv() {
                self.asm.step_job = None;
                match r {
                    Ok(p) => self.set_notice((false, t!("爆炸 STEP 已导出: {p}", "Exploded STEP written: {p}"))),
                    Err(e) => self.set_notice((true, t!("爆炸 STEP 失败: {e}", "Exploded STEP failed: {e}"))),
                }
            }
        }
        // 作业指导书合订(后台线程)
        if let Some(rx) = &self.asm.book_job {
            if let Ok(r) = rx.try_recv() {
                self.asm.book_job = None;
                match r {
                    Ok(p) => self.set_notice((false, t!("作业指导书已生成: {p}", "Assembly instructions written: {p}"))),
                    Err(e) => self.set_notice((true, t!("作业指导书合成失败: {e}", "Assembly instructions failed: {e}"))),
                }
            }
        }
    }

    fn asm_save(&mut self) {
        match asm::save(&self.doc_key, &self.asm.data) {
            Ok(()) => self.asm.mtime = asm::mtime(&self.doc_key),
            Err(e) => self.set_notice((true, t!("装配步骤保存失败: {e}", "Saving assembly steps failed: {e}"))),
        }
    }

    /// 选中 = 光标指着的那步(下一个要装的)。
    fn asm_sel_cursor(&mut self) {
        self.asm.sel = Some(self.asm.cursor).filter(|&i| i < self.asm.data.steps.len());
    }

    /// 选中一步; 「只显示当前步」时光标也跟过去(当前步 = 选中的步)。
    fn asm_focus(&mut self, i: usize) {
        self.asm.sel = Some(i);
        if self.asm.data.only_current_trail {
            self.asm.cursor = i;
            self.asm.play = None;
            self.asm_push(0);
        } else if !self.asm.shown {
            self.asm_push(0);
        } else if self.asm.edit {
            self.asm_send_edit();
        }
    }

    fn asm_opts(&self, anim: u32) -> ViewOpts {
        ViewOpts { cursor: self.asm.cursor, k: self.asm.data.explode_scale, hide_after: false, only_current: self.asm.data.only_current_trail, tint_current: None, anim_ms: anim }
    }

    /// 按当前光标 / 系数发一次 asm.show(编辑模式下再刷新把手)。
    fn asm_push(&mut self, anim: u32) {
        let args = asm::show_args(&self.asm.data, &self.asm_opts(anim));
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_SHOW, args });
        self.asm.shown = true;
        if self.asm.edit {
            self.asm_send_edit();
        }
    }

    fn asm_send_edit(&mut self) {
        let ids: Vec<String> = self.asm.sel.filter(|&i| i < self.asm.data.steps.len()).map(|i| self.asm.data.refs_of(i)).unwrap_or_default();
        let on = self.asm.edit && !ids.is_empty();
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_EDIT, args: json!({ "on": on, "ids": ids }) });
    }

    fn asm_reset(&mut self) {
        self.asm.play = None;
        self.asm.edit = false;
        self.asm.shown = false;
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_RESET, args: Value::Null });
    }

    /// 这个回包归装配标签处理吗。
    pub(crate) fn asm_wants(&self, name: &str) -> bool {
        matches!(name, api::ASM_SHOW | api::ASM_RESET | api::ASM_EDIT | api::ASM_POLL | api::ASM_GEOM | api::ASM_STATE)
            || ((name == api::CAM_THUMBNAIL || name == api::CAM_VIEW) && self.asm.book.is_some())
    }

    pub(crate) fn asm_on_result(&mut self, name: &'static str, result: Result<Value, String>) {
        match name {
            api::ASM_POLL => {
                self.asm.poll_busy = false;
                match result {
                    Ok(v) => {
                        for e in v["events"].as_array().cloned().unwrap_or_default() {
                            self.asm_event(&e);
                        }
                        if v["active"] == json!(false) && self.asm.book.is_none() {
                            self.asm.shown = false;
                            self.asm.edit = false;
                        }
                    }
                    Err(e) => {
                        pla_ui::diag::log(&format!("asm.poll failed: {e}"));
                        self.asm.shown = false;
                    }
                }
            }
            api::ASM_SHOW => match result {
                Ok(v) => {
                    let missing = v["missing"].as_array().map(|a| a.len()).unwrap_or(0);
                    if missing > 0 && missing != self.asm.last_missing {
                        self.set_notice((true, t!("{missing} 个零件在文档里找不到了(删了?), 已跳过", "{missing} part(s) no longer in the document (deleted?) — skipped")));
                    }
                    self.asm.last_missing = missing;
                    match self.asm.book.as_ref().map(|b| b.stage) {
                        Some(0) => {
                            if v["bbox"].is_array() {
                                if let Some(b) = self.asm.book.as_mut() {
                                    b.stage = 1;
                                }
                                self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::CAM_VIEW, args: json!({ "view": "current", "bbox": v["bbox"], "shot": false, "margin": 1.08 }) });
                            } else {
                                if let Some(b) = self.asm.book.as_mut() {
                                    b.stage = 2;
                                }
                                self.asm_book_show();
                            }
                        }
                        Some(_) => self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::CAM_THUMBNAIL, args: json!({ "maxWidth": 1800 }) }),
                        None => {}
                    }
                }
                Err(e) => {
                    self.asm_book_end();
                    self.set_notice((true, t!("爆炸显示失败: {e}", "Explode display failed: {e}")));
                }
            },
            api::CAM_THUMBNAIL => self.asm_book_shot(result),
            api::CAM_VIEW => {
                if let Some(b) = self.asm.book.as_mut() {
                    b.stage = 2;
                    b.frame = result.ok();
                }
                self.asm_book_show();
            }
            api::ASM_GEOM => self.asm_geom(result),
            api::ASM_EDIT => {
                if let Err(e) = result {
                    self.asm.edit = false;
                    self.set_notice((true, t!("编辑模式失败: {e}", "Edit mode failed: {e}")));
                }
            }
            _ => {
                if let Err(e) = result {
                    self.set_notice((true, t!("{name} 失败: {e}", "{name} failed: {e}")));
                }
            }
        }
    }

    fn asm_event(&mut self, e: &Value) {
        match e["type"].as_str().unwrap_or("") {
            "drag" => {
                let Some(i) = self.asm.sel.filter(|&i| i < self.asm.data.steps.len()) else { return };
                let d = e["dir"].as_array().map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0)]).unwrap_or([0.0; 3]);
                let dist = e["dist"].as_f64().unwrap_or(0.0);
                // 工序的底座: 没有装配动作, 拖的是静止位置(整道工序跟着; 用户 2026-12-22)
                if self.asm.data.is_base(i) {
                    self.asm.data.apply_rest_drag(i, d, dist, self.asm.data.explode_scale);
                    self.asm_save();
                    self.asm_push(0);
                    return;
                }
                // 半成品当底座: 它在哪由前面的步骤定, 这里不能挪
                if self.asm.data.is_kit_base(i) {
                    self.asm_push(0);
                    self.set_notice((false, tr("这个半成品的位置由前面的步骤决定, 留在装好的地方。要整体挪: 拖第一道工序的第一步", "This sub-kit stays where the earlier steps put it. To move everything, drag the first step of the first stage").to_string()));
                    return;
                }
                // 已装好的步拖不动(偏移为零的显示是"装好"的): 拖它 = 把光标退到它, 让它拆开
                if i < self.asm.cursor {
                    self.asm.cursor = i;
                }
                self.asm.data.apply_drag(i, d, dist, self.asm.data.explode_scale);
                self.asm_save();
                self.asm_push(0);
            }
            "pick" => {
                let r = e["ref"].as_str().map(String::from).or_else(|| e["id"].as_str().map(String::from));
                match r.and_then(|r| self.asm.data.step_of_item(&r)) {
                    // 只显示当前步时, 点到已装的零件不跳走
                    Some(i) if self.asm.data.only_current_trail && i != self.asm.cursor => {}
                    Some(i) => {
                        self.asm.sel = Some(i);
                        if self.asm.edit {
                            self.asm_send_edit();
                        }
                    }
                    None if self.asm.edit => {}
                    None => self.asm.sel = None,
                }
            }
            "restored" => {
                let why = e["reason"].as_str().unwrap_or("").to_string();
                self.asm.shown = false;
                self.asm.edit = false;
                self.asm.play = None;
                if self.asm.book.is_some() {
                    self.asm_book_end();
                    self.set_notice((true, t!("作业指导书中断: Plasticity 开始了命令({why})", "Instructions aborted: Plasticity started a command ({why})")));
                } else if why.starts_with("command") {
                    self.set_notice((false, t!("开始了 Plasticity 命令, 爆炸显示已复位", "A Plasticity command started — explode display reset")));
                }
            }
            "dropped" => {
                self.set_notice((true, t!("零件 {} 被删除或改了, 已不再显示", "Part {} was deleted or changed — no longer shown", e["id"].as_str().unwrap_or("?"))));
            }
            _ => {}
        }
    }

    // ---------------- 新建步骤 / 自动规划 ----------------

    fn asm_geom(&mut self, result: Result<Value, String>) {
        let want = self.asm.want.take();
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                self.asm.plan_wait_scan = false;
                self.set_notice((true, t!("读几何失败: {e}", "Reading geometry failed: {e}")));
                return;
            }
        };
        match want {
            Some(Want::NewStep(_)) | Some(Want::AddTo(_)) if Self::asm_sel_items(&v).is_empty() => {
                self.set_notice((true, tr("先在 Plasticity 里选中零件(或大纲里的组)", "Select parts (or a group in the outliner) in Plasticity first").to_string()));
            }
            Some(Want::NewStep(at)) => {
                let items = Self::asm_sel_items(&v);
                let i = self.asm.data.add_step(items, at);
                self.asm.sel = Some(i);
                self.asm_save();
                if self.asm.shown {
                    self.asm_push(0);
                }
            }
            Some(Want::AddTo(id)) => {
                if let Some(i) = self.asm.data.index_of(&id) {
                    self.asm.data.add_items(i, Self::asm_sel_items(&v));
                    self.asm.sel = self.asm.data.index_of(&id);
                    self.asm_save();
                    if self.asm.shown {
                        self.asm_push(0);
                    }
                }
            }
            Some(Want::Plan) => {
                self.asm.plan_geom = Some(v);
                self.asm_try_plan();
            }
            None => {}
        }
    }

    fn asm_sel_items(v: &Value) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = v["groups"].as_array().into_iter().flatten().filter_map(|g| Some((g["id"].as_str()?.to_string(), g["name"].as_str().unwrap_or("").to_string()))).collect();
        for s in v["solids"].as_array().into_iter().flatten() {
            if let Some(id) = s["id"].as_str() {
                out.push((id.to_string(), s["name"].as_str().unwrap_or("").to_string()));
            }
        }
        out
    }

    fn asm_start_plan(&mut self) {
        self.asm.plan_geom = None;
        self.asm.plan_wait_scan = true;
        self.asm.want = Some(Want::Plan);
        self.bom_scan(None);
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_GEOM, args: json!({}) });
    }

    /// bom.scan 回包到了(BOM 那边已存好结果)。
    pub(crate) fn asm_after_scan(&mut self) {
        if self.asm.plan_wait_scan {
            self.asm_try_plan();
        }
    }

    fn asm_try_plan(&mut self) {
        if !self.asm.plan_wait_scan || self.bom_busy || self.asm.plan_geom.is_none() {
            return;
        }
        self.asm.plan_wait_scan = false;
        let geom = self.asm.plan_geom.take().unwrap_or_default();
        let scan = match &self.bom_result {
            Some(Ok(v)) => v.clone(),
            Some(Err(e)) => {
                let e = e.clone();
                self.set_notice((true, t!("自动规划: BOM 扫描失败: {e}", "Auto plan: BOM scan failed: {e}")));
                return;
            }
            None => return,
        };
        // 绑定了 BOM 配置 → 按组件树分层(最深一层先装); 否则全局按接触规划
        let edits = pla_ui::bom_table::load_edits(&self.doc_key);
        let (n, kept) = match asm::replan(&self.doc_key.clone(), &mut self.asm.data, &scan, &geom, &edits, &self.lib) {
            Ok(r) => r,
            Err(e) => {
                self.set_notice((true, t!("自动规划: {e}", "Auto plan: {e}")));
                return;
            }
        };
        self.asm.cursor = 0;
        self.asm.sel = None;
        self.asm_save();
        self.asm_push(ANIM_MS);
        let stages = self.asm.data.steps.iter().map(|s| s.stage.as_str()).filter(|s| !s.is_empty()).collect::<std::collections::BTreeSet<_>>().len();
        if self.asm.data.bom_config.is_some() {
            self.set_notice((false, t!("自动规划: {n} 步, {stages} 个工序(按 BOM 配置分层, 最深一层先装)", "Auto plan: {n} steps in {stages} stages (layered by the BOM configuration, deepest first)")));
        } else {
            self.set_notice((false, t!("自动规划: {n} 步(保留人工 {kept} 步)", "Auto plan: {n} steps ({kept} manual kept)")));
        }
    }

    // ---------------- 作业指导书 ----------------

    fn asm_book_start(&mut self) {
        if self.asm.data.steps.is_empty() {
            return;
        }
        if !self.require_saved(tr("作业指导书", "Assembly instructions")) {
            return;
        }
        let dir = asm::book_dir(&self.doc_key);
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.set_notice((true, t!("建目录失败: {e}", "Creating folder failed: {e}")));
            return;
        }
        self.asm.edit = false;
        self.asm.play = None;
        let mut data = self.asm.data.clone();
        for s in data.steps.iter_mut() {
            s.confirmed = true;
        }
        data.trails = true;
        data.only_current_trail = true;
        data.explode_scale = 1.0;
        // 先全拆开一次拿总包围盒 → 按它取景(保持当前朝向) → 逐页
        let args = asm::show_args(&data, &ViewOpts { cursor: 0, k: 1.0, ..Default::default() });
        self.asm.book = Some(Book { i: 0, pages: Vec::new(), data, stage: 0, frame: None });
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_SHOW, args });
        self.asm.shown = true;
    }

    /// 结束 / 中断: 还原取景前的相机。
    fn asm_book_end(&mut self) {
        if let Some(f) = self.asm.book.take().and_then(|b| b.frame) {
            self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::CAM_VIEW_RESTORE, args: json!({ "prev": f["prev"], "toggled": f["toggled"] }) });
        }
    }

    fn asm_book_show(&mut self) {
        let Some(b) = &self.asm.book else { return };
        let o = ViewOpts { cursor: b.i, k: 1.0, hide_after: true, only_current: false, tint_current: Some(TINT), anim_ms: 0 };
        let args = asm::show_args(&b.data, &o);
        self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_SHOW, args });
        self.asm.shown = true;
    }

    fn asm_book_shot(&mut self, result: Result<Value, String>) {
        let Some(mut b) = self.asm.book.take() else { return };
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                self.asm.book = Some(b);
                self.asm_book_end();
                self.set_notice((true, t!("截图失败: {e}", "Screenshot failed: {e}")));
                self.asm_push(0);
                return;
            }
        };
        let n = b.data.steps.len();
        let doc = self.doc_key.rsplit(['/', '\\']).next().unwrap_or("").to_string();
        let svg = asm::book_page_svg(&doc, b.i + 1, n, &b.data.steps[b.i], v["data"].as_str().unwrap_or(""), v["width"].as_u64().unwrap_or(1) as u32, v["height"].as_u64().unwrap_or(1) as u32);
        let p = asm::book_dir(&self.doc_key).join(format!("step{:03}.svg", b.i + 1));
        if let Err(e) = std::fs::write(&p, svg) {
            self.asm.book = Some(b);
            self.asm_book_end();
            self.set_notice((true, t!("写页面失败: {e}", "Writing page failed: {e}")));
            self.asm_push(0);
            return;
        }
        b.pages.push(p.display().to_string());
        b.i += 1;
        if b.i < n {
            self.asm.book = Some(b);
            self.asm_book_show();
            return;
        }
        // 全部截完: 还原相机和显示, 后台合订
        let pages = std::mem::take(&mut b.pages);
        self.asm.book = Some(b);
        self.asm_book_end();
        self.asm_push(0);
        let Some(tools) = pla_ui::drawing::tools_dir() else {
            self.set_notice((true, tr("找不到 tools/drawing(book.ps1)", "tools/drawing (book.ps1) not found").to_string()));
            return;
        };
        let out = asm::book_file(&self.doc_key);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = pla_ui::drawing::book(&tools, &out, &pages).map(|_| out.display().to_string());
            let _ = tx.send(r);
        });
        self.asm.book_job = Some(rx);
        self.set_notice((false, t!("已截 {n} 页, 正在合成 PDF…", "{n} pages captured, building the PDF…")));
    }

    // ---------------- 界面 ----------------

    pub(crate) fn asm_ui(&mut self, ui: &mut egui::Ui) {
        self.asm_tick();
        if let Some(why) = self.feature_block(pla_ui::features::Feature::Assembly) {
            ui.label(egui::RichText::new(why).small().color(COL_RED));
            return;
        }
        let n = self.asm.data.steps.len();
        let busy = self.asm.book.is_some() || self.asm.plan_wait_scan;
        // ---- 第一行: 规划 / 新建 / 复位 ----
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new(tr("自动规划", "Auto plan")))
                .on_hover_text(tr("按接触关系和包围盒排顺序、定方向和距离; 人工改过的步骤保留", "Order, direction and distance from contacts and bounding boxes; manually edited steps are kept"))
                .clicked()
            {
                self.asm_start_plan();
            }
            if ui
                .add_enabled(!busy && n > 0, egui::Button::new(tr("全部重新自动", "Re-plan all")))
                .on_hover_text(tr("清掉人工标记后重新规划(人工拖的路径会丢)", "Clear manual flags and plan again (dragged paths are lost)"))
                .clicked()
            {
                for i in 0..n {
                    self.asm.data.release(i);
                }
                self.asm_start_plan();
            }
            if ui
                .add_enabled(!busy, egui::Button::new(tr("+ 新建步骤(用选择)", "+ New step (from selection)")))
                .on_hover_text(tr("在 Plasticity 里选中零件或大纲里的组, 再点这里", "Select parts (or an outliner group) in Plasticity, then click"))
                .clicked()
            {
                let at = self.asm.sel.map(|i| i + 1);
                self.asm.want = Some(Want::NewStep(at));
                self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_GEOM, args: json!({ "selected": true }) });
            }
            if ui.add_enabled(self.asm.shown && !busy, egui::Button::new(tr("复位显示", "Reset display"))).on_hover_text(tr("零件回到原位、显示原样(数据不动)", "Parts back in place, display restored (data kept)")).clicked() {
                self.asm_reset();
            }
            if busy {
                ui.spinner();
            }
        });
        // ---- 绑定 BOM 配置(用户 2026-12-20): 配置是一棵树(根 = 成品), 每层一个工序, 最深的先装, 同层并行 ----
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(tr("绑定 BOM 配置", "Bind BOM configuration")).color(COL_MUTED));
            let model = tr("模型(按标记的层级)", "Model (marked levels)");
            let none = tr("不绑定(按接触规划)", "Not bound (plan by contact)");
            let cur = self.asm.data.bom_config.clone();
            let lbl = match &cur {
                None => none.to_string(),
                Some(s) if s.is_empty() => model.to_string(),
                Some(s) => s.clone(),
            };
            let mut pick = cur.clone();
            egui::ComboBox::from_id_salt("asm-bom-cfg").selected_text(lbl).width(170.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut pick, None, none);
                ui.selectable_value(&mut pick, Some(String::new()), model);
                for c in &self.bom_edits.configs {
                    ui.selectable_value(&mut pick, Some(c.name.clone()), &c.name);
                }
            });
            if pick != cur && !busy {
                // 先查是不是一棵树(有扫描结果时; 没有就等规划时再查)
                let why = match (&pick, &self.bom_result) {
                    (Some(name), Some(Ok(scan))) => {
                        let cfg = self.bom_edits.config_named(name);
                        let tree = pla_ui::bom_table::kit_tree(scan, &self.bom_edits, &self.lib, cfg);
                        // 按当前可见扫的才能查可见性前提(按模型配置扫的, 规划时再查)
                        let vis = if self.bom_result_scope.is_none() { asm::bind_scope_check(&self.doc_key, scan, cfg).err() } else { None };
                        vis.or_else(|| asm::bind_check(&tree).err())
                    }
                    _ => None,
                };
                match why {
                    Some(e) => self.set_notice((true, t!("不能绑定: {e}", "Can't bind: {e}"))),
                    None => {
                        self.asm.data.bom_config = pick;
                        self.asm_save();
                        self.set_notice((false, tr("已绑定: 点「自动规划」按层重排步骤", "Bound: click Auto plan to lay the steps out by levels").to_string()));
                    }
                }
            }
            if self.asm.data.bom_config.is_some() {
                ui.label(egui::RichText::new(tr("自动规划按层: 最深一层先装, 同层并行; 下级组件装好后整体装进上级(「装入 …」步)", "Auto plan by levels: deepest first, same level in parallel; a finished sub-kit goes into its parent as a whole (\"Install …\" steps)")).size(11.0).color(COL_MUTED));
            }
        });
        ui.add_space(4.0);
        // ---- 光标 / 播放 / 爆炸系数 ----
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0 && !busy, egui::Button::new("⏮")).on_hover_text(tr("全部拆开", "All exploded")).clicked() {
                self.asm.cursor = 0;
                self.asm.play = None;
                self.asm_sel_cursor();
                self.asm_push(ANIM_MS);
            }
            if ui.add_enabled(self.asm.cursor > 0 && !busy, egui::Button::new("◀")).on_hover_text(tr("上一步", "Previous step")).clicked() {
                self.asm.cursor -= 1;
                self.asm_sel_cursor();
                self.asm_push(ANIM_MS);
            }
            ui.label(egui::RichText::new(t!("已装 {} / {n}", "Installed {} / {n}", self.asm.cursor)).color(COL_TEXT));
            if ui.add_enabled(self.asm.cursor < n && !busy, egui::Button::new("▶")).on_hover_text(tr("装下一步", "Install next step")).clicked() {
                self.asm.cursor += 1;
                self.asm_sel_cursor();
                self.asm_push(ANIM_MS);
            }
            if ui.add_enabled(n > 0 && !busy, egui::Button::new("⏭")).on_hover_text(tr("全部装好", "All installed")).clicked() {
                self.asm.cursor = n;
                self.asm.sel = None;
                self.asm.play = None;
                self.asm_push(ANIM_MS);
            }
            let playing = self.asm.play.is_some();
            if ui.add_enabled(n > 0 && !busy, egui::Button::new(if playing { "⏸" } else { "⏯" })).on_hover_text(tr("从全拆开开始逐步装配演示", "Play the assembly from fully exploded")).clicked() {
                if playing {
                    self.asm.play = None;
                } else {
                    if self.asm.cursor >= n {
                        self.asm.cursor = 0;
                    }
                    self.asm_push(ANIM_MS);
                    self.asm.play = Some(Instant::now());
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(tr("爆炸", "Explode")).color(COL_MUTED));
            let mut k = self.asm.data.explode_scale * 100.0;
            let r = ui.add_enabled(!busy, egui::Slider::new(&mut k, 0.0..=150.0).suffix(" %").fixed_decimals(0));
            if r.changed() {
                self.asm.data.explode_scale = (k / 100.0).max(0.0);
                self.asm.slider_dirty = true;
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                self.asm_save();
            }
            let mut edit = self.asm.edit;
            if ui
                .add_enabled(self.asm.sel.is_some() && !busy, egui::Checkbox::new(&mut edit, tr("视口拖动", "Drag in viewport")))
                .on_hover_text(tr(
                    "选中的步骤在视口里出现三轴箭头: 拖箭头 = 改它的装配路径(1 个单位吸附, 按住 Shift 0.1); 工序的第一步(不动的底座)拖的是它的静止位置, 整道工序跟着走; 编辑时视口左键只用于拖动 / 点选零件",
                    "The selected step gets three axis arrows in the viewport: drag one to edit its path (snaps to 1 unit, Shift = 0.1); for the first, fixed step of a stage this moves its rest position and the whole stage with it; while editing, left clicks in the viewport only drag / pick parts",
                ))
                .changed()
            {
                self.asm.edit = edit;
                if edit && !self.asm.shown {
                    self.asm_push(0);
                } else {
                    self.asm_send_edit();
                }
            }
        });
        // ---- 虚线 ----
        ui.horizontal_wrapped(|ui| {
            let mut changed = false;
            changed |= ui.checkbox(&mut self.asm.data.trails, tr("路径虚线", "Path lines")).changed();
            if ui
                .checkbox(&mut self.asm.data.only_current_trail, tr("只显示当前步", "Current step only"))
                .on_hover_text(tr("视口里只留当前这一步和它要装到的零件(同一工序里已经装上的), 其余先藏起来; 虚线也只画这一步。全部装好时显示全部", "Shows only the current step and the parts it goes onto (already installed in the same stage); everything else is hidden and only this step gets its path line. With everything installed, all parts are shown"))
                .changed()
            {
                changed = true;
                if let (true, Some(i)) = (self.asm.data.only_current_trail, self.asm.sel) {
                    self.asm.cursor = i;
                }
            }
            changed |= ui
                .add_enabled(self.asm.data.trails, egui::Checkbox::new(&mut self.asm.data.trails_on_top, tr("透过零件", "Through parts")))
                .on_hover_text(tr("虚线画在最前面, 不被零件挡住", "Draw lines on top, never hidden by parts"))
                .changed();
            if changed {
                self.asm_save();
                if self.asm.shown {
                    self.asm_push(0);
                }
            }
        });
        ui.separator();
        // ---- 步骤列表 ----
        if n == 0 {
            ui.label(egui::RichText::new(tr(
                "还没有步骤: 点「自动规划」, 或选中零件后「新建步骤」。数据存在文档旁的 .pla/assembly 里, 不改模型。",
                "No steps yet: click Auto plan, or select parts and click New step. Data lives in .pla/assembly next to the document; the model is never changed.",
            )).color(COL_MUTED));
        }
        let mut click: Option<usize> = None;
        let mut toggles: Vec<(usize, bool)> = Vec::new();
        // 拖动排序(用户 2026-12-22): (拖的, 放到哪步(id)/ 哪道工序上, 后面?)
        let mut drop_act: Option<(AsmDrag, String, String, bool)> = None;
        let mut menu_act: Option<(usize, &str)> = None;
        if n > 1 {
            ui.label(egui::RichText::new(tr("前面的步骤决定后面的位置; 每道工序的第一步是底座, 不动。拖步骤换顺序(拖到最前 = 当底座), 拖工序标题挪整道工序, 右键有更多", "Earlier steps decide where later ones go; the first step of a stage is its base and stays put. Drag a step to reorder it (to the top = base), drag a stage title to move the stage, right-click for more")).size(11.0).color(COL_MUTED));
        }
        egui::ScrollArea::vertical().id_salt("asm-steps").max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
            let mut prev_stage = "";
            let dragging = egui::DragAndDrop::payload::<AsmDrag>(ui.ctx());
            // 拖到列表上下边缘 → 自动滚
            if let (true, Some(p)) = (dragging.is_some(), ui.ctx().pointer_interact_pos()) {
                let c = ui.clip_rect();
                let d = if p.y < c.top() + 18.0 { 6.0 } else if p.y > c.bottom() - 18.0 { -6.0 } else { 0.0 };
                if d != 0.0 {
                    ui.scroll_with_delta(egui::vec2(0.0, d));
                    ui.ctx().request_repaint();
                }
            }
            // 一行: 可拖的部分 grab, 整行是放置目标
            let mut row_dnd = |ui: &mut egui::Ui, grab: &egui::Response, row: egui::Rect, me: AsmDrag, step: &str, stage: &str, text: &str| {
                grab.dnd_set_drag_payload(me.clone());
                let pos = ui.ctx().pointer_interact_pos();
                if let (true, Some(p)) = (grab.dragged(), pos) {
                    let pt = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("asm-ghost")));
                    pt.text(p + egui::vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), COL_ACCENT);
                }
                let row = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range());
                let over = ui.interact(row, grab.id.with("drop"), egui::Sense::hover());
                let after = pos.is_some_and(|p| p.y > row.center().y);
                if over.dnd_hover_payload::<AsmDrag>().is_some_and(|p| *p != me) {
                    ui.painter().hline(row.x_range(), if after { row.bottom() } else { row.top() }, egui::Stroke::new(2.0_f32, COL_ACCENT));
                }
                if let Some(p) = over.dnd_release_payload::<AsmDrag>().filter(|p| **p != me) {
                    drop_act = Some(((*p).clone(), step.to_string(), stage.to_string(), after));
                }
            };
            for (i, s) in self.asm.data.steps.iter().enumerate() {
                let selected = self.asm.sel == Some(i);
                let installed = i < self.asm.cursor;
                // 工序标题(绑定 BOM 配置时)
                if !s.stage.is_empty() && s.stage != prev_stage {
                    let r = ui.add(egui::Label::new(egui::RichText::new(t!("工序: {}", "Stage: {}", s.stage)).strong().color(COL_ACCENT)).selectable(false).sense(egui::Sense::click_and_drag()));
                    row_dnd(ui, &r, r.rect, AsmDrag::Stage(s.stage.clone()), &s.id, &s.stage, &s.stage);
                }
                prev_stage = s.stage.as_str();
                let row = ui.horizontal(|ui| {
                    let mut tr_on = s.trail;
                    if ui.add_enabled(!s.path.is_empty(), egui::Checkbox::without_text(&mut tr_on)).on_hover_text(tr("这一步的路径虚线", "Path line of this step")).changed() {
                        toggles.push((i, tr_on));
                    }
                    let num = egui::RichText::new(format!("{:>2}", i + 1)).monospace().color(if installed { COL_GREEN } else { COL_MUTED });
                    ui.label(num);
                    let mut text = egui::RichText::new(s.label());
                    if selected {
                        text = text.color(egui::Color32::WHITE).strong(); // 选中底色是橙的, 字不能也用橙
                    }
                    let lab = ui.selectable_label(selected, text);
                    // 同一块上再收拖动(点击也由它收)
                    let grab = ui.interact(lab.rect, ui.id().with(("asm-step", &s.id)), egui::Sense::click_and_drag());
                    if grab.clicked() {
                        click = Some(i);
                    }
                    grab.context_menu(|ui| {
                        for (id, zh, en) in [("up", "上移", "Move up"), ("down", "下移", "Move down"), ("del", "删除步骤", "Delete step")] {
                            if ui.button(tr(zh, en)).clicked() {
                                menu_act = Some((i, id));
                                ui.close_menu();
                            }
                        }
                    });
                    let mut meta = if self.asm.data.is_kit_base(i) { tr("底座, 留在原处", "base, stays in place").to_string() } else if s.path.is_empty() { tr("不动", "fixed").to_string() } else { asm::path_text(&s.path) };
                    if s.has_rest() {
                        meta.push_str(&t!(" · 摆在 ({}, {}, {})", " · rests at ({}, {}, {})", asm::fmt_num(s.rest[0]), asm::fmt_num(s.rest[1]), asm::fmt_num(s.rest[2])));
                    }
                    if let Some(f) = s.follows.as_ref().and_then(|f| self.asm.data.index_of(f)) {
                        meta.push_str(&t!("  ↳跟随 {}", "  ↳follows {}", f + 1));
                    }
                    ui.label(egui::RichText::new(meta).small().color(COL_MUTED));
                    let badge = if s.locked() { (tr("人工", "manual"), COL_ACCENT) } else { (tr("自动", "auto"), COL_MUTED) };
                    ui.label(egui::RichText::new(badge.0).small().color(badge.1));
                    if s.confirmed {
                        ui.label(egui::RichText::new("✔").small().color(COL_GREEN)).on_hover_text(tr("已确定", "Confirmed"));
                    }
                    grab
                });
                row_dnd(ui, &row.inner, row.response.rect, AsmDrag::Step(s.id.clone()), &s.id, &s.stage, &s.label());
            }
        });
        for (i, on) in toggles {
            self.asm.data.steps[i].trail = on;
            self.asm_save();
            if self.asm.shown {
                self.asm_push(0);
            }
        }
        if let Some(i) = click {
            if self.asm.sel == Some(i) && !self.asm.data.only_current_trail {
                self.asm.sel = None;
                if self.asm.edit {
                    self.asm_send_edit();
                }
            } else {
                self.asm_focus(i);
            }
        }
        if let Some((d, step, stage, after)) = drop_act {
            let sel = self.asm.sel.and_then(|i| self.asm.data.steps.get(i)).map(|s| s.id.clone());
            let r = match &d {
                AsmDrag::Step(id) => self.asm.data.move_to(id, &step, after).map(|_| ()),
                AsmDrag::Stage(s) => self.asm.data.move_stage(s, &stage, after),
            };
            self.asm_reordered(r, sel);
        }
        if let Some((i, a)) = menu_act {
            if a == "del" {
                self.asm_delete(i);
            } else {
                self.asm_shift(i, a == "up");
            }
        }
        let n = self.asm.data.steps.len();
        // ---- 选中步骤的详情 ----
        if let Some(i) = self.asm.sel.filter(|&i| i < n) {
            ui.separator();
            self.asm_step_ui(ui, i, busy);
        }
        ui.separator();
        // ---- 导出 ----
        ui.horizontal_wrapped(|ui| {
            let can = n > 0 && !busy && self.asm.book_job.is_none();
            if ui
                .add_enabled(can, egui::Button::new(tr("作业指导书 PDF", "Instructions PDF")))
                .on_hover_text(tr("每步一页: 用当前视角截图(已装的 + 本步着色拆开 + 虚线, 后面的步骤隐藏)+ 零件表 + 说明", "One page per step: screenshot from the current view (installed parts + this step tinted and exploded with its path; later steps hidden) + parts table + notes"))
                .clicked()
            {
                self.asm_book_start();
            }
            if ui
                .add_enabled(n > 0 && self.asm.step_job.is_none(), egui::Button::new(tr("爆炸 STEP", "Exploded STEP")))
                .on_hover_text(tr(
                    "复制最后一次存盘的文件, 在隐藏的后台 Plasticity 里打开这份副本、真的把零件移开、导出 STEP(约 30 s); 前台文档不动",
                    "Copies the last saved file, opens the COPY in the hidden background Plasticity, really moves the parts there and exports a STEP (~30 s); the foreground document is untouched",
                ))
                .clicked()
                && self.require_saved(tr("爆炸 STEP", "Exploded STEP"))
            {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(run_mcp_tool("assembly", json!({ "action": "export_step" })).and_then(|v| v["step"].as_str().map(String::from).ok_or_else(|| v.to_string())));
                });
                self.asm.step_job = Some(rx);
            }
            if ui.add_enabled(true, egui::Button::new(tr("打开文件夹", "Open folder"))).clicked() {
                let d = asm::STORE.dir(&self.doc_key);
                let _ = std::fs::create_dir_all(&d);
                let _ = std::process::Command::new("explorer").arg(&d).spawn();
            }
            if self.asm.book_job.is_some() || self.asm.step_job.is_some() {
                ui.spinner();
            }
        });
    }

    /// 换过顺序: 选中的步跟着走, 存盘, 刷新显示; 不允许的 → 说明原因。
    fn asm_reordered(&mut self, r: Result<(), String>, sel: Option<String>) {
        if let Err(e) = r {
            self.set_notice((true, e));
            return;
        }
        self.asm.sel = sel.and_then(|id| self.asm.data.index_of(&id));
        if let (true, Some(i)) = (self.asm.data.only_current_trail, self.asm.sel) {
            self.asm.cursor = i;
        }
        self.asm_save();
        if self.asm.shown {
            self.asm_push(0);
        }
    }

    /// 上移 / 下移一格(同一工序里)。
    fn asm_shift(&mut self, i: usize, up: bool) {
        let st = &self.asm.data.steps;
        let to = if up { i.checked_sub(1) } else { Some(i + 1) };
        let (Some(me), Some(t)) = (st.get(i).map(|s| s.id.clone()), to.and_then(|j| st.get(j)).map(|s| s.id.clone())) else { return };
        let r = self.asm.data.move_to(&me, &t, !up).map(|_| ());
        self.asm_reordered(r, Some(me));
    }

    fn asm_delete(&mut self, i: usize) {
        self.asm.data.remove_step(i);
        self.asm.sel = None;
        self.asm.cursor = self.asm.cursor.min(self.asm.data.steps.len());
        self.asm_save();
        if self.asm.shown {
            self.asm_push(0);
        }
    }

    fn asm_step_ui(&mut self, ui: &mut egui::Ui, i: usize, busy: bool) {
        let n = self.asm.data.steps.len();
        let mut changed = false;
        let mut repush = false;
        let mut act: Option<&'static str> = None;
        let mut rm_item: Option<String> = None;
        let base = self.asm.data.is_base(i);
        {
            let ids: Vec<(String, String)> = self.asm.data.steps.iter().take(i).map(|s| (s.id.clone(), s.label())).collect();
            let s = &mut self.asm.data.steps[i];
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t!("步骤 {}", "Step {}", i + 1)).strong());
                let r = ui.add(egui::TextEdit::singleline(&mut s.title).hint_text(tr("标题(空 = 用零件名)", "Title (empty = part names)")).desired_width(200.0));
                changed |= r.lost_focus() && r.changed() || r.changed();
            });
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut s.confirmed, tr("已核对", "Checked")).changed() {
                    changed = true;
                    repush = true;
                }
                ui.label(egui::RichText::new(tr("跟随", "Follows")).color(COL_MUTED));
                let cur = s.follows.as_ref().and_then(|f| ids.iter().position(|x| &x.0 == f));
                let label = cur.map(|j| format!("{} {}", j + 1, ids[j].1)).unwrap_or_else(|| tr("(无)", "(none)").to_string());
                egui::ComboBox::from_id_salt(("asm-follow", i)).width(150.0).selected_text(label).show_ui(ui, |ui| {
                    if ui.selectable_label(cur.is_none(), tr("(无)", "(none)")).clicked() {
                        s.follows = None;
                        s.manual = true;
                        changed = true;
                        repush = true;
                    }
                    for (j, (id, l)) in ids.iter().enumerate() {
                        if ui.selectable_label(cur == Some(j), format!("{} {l}", j + 1)).clicked() {
                            s.follows = Some(id.clone());
                            s.manual = true;
                            changed = true;
                            repush = true;
                        }
                    }
                })
                .response
                .on_hover_text(tr("那一步拆开时本步跟着一起走(如盖板上的螺钉跟盖板)", "Moves along when that step is exploded (e.g. screws on a cover)"));
            });
            // 静止位置(工序的底座): 摆在哪, 不是装配动作
            if base || s.has_rest() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(tr("静止位置", "Rest position")).color(COL_MUTED)).on_hover_text(tr("这道工序摆在哪(离装好的位置多远): 同一工序的零件都跟着它; 不算装配动作, 不画虚线。也可以勾「视口拖动」直接拖箭头", "Where this stage sits (offset from the assembled position); parts of the same stage follow it. Not an assembly move, no path line. You can also tick Drag in viewport and drag an arrow"));
                    for (k, ax) in ["X", "Y", "Z"].iter().enumerate() {
                        ui.label(*ax);
                        if ui.add(egui::DragValue::new(&mut s.rest[k]).speed(0.5).max_decimals(2)).changed() {
                            changed = true;
                            repush = true;
                        }
                    }
                    if ui.add_enabled(s.has_rest(), egui::Button::new(tr("归零", "Zero")).small()).clicked() {
                        s.rest = [0.0; 3];
                        changed = true;
                        repush = true;
                    }
                });
            }
            // 路径段: 每段可改长度 / 删
            let mut del: Option<usize> = None;
            for (k, g) in s.path.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(asm::dir_text(g.dir)).monospace());
                    let r = ui.add(egui::DragValue::new(&mut g.dist).speed(0.5).range(0.0..=1.0e6).max_decimals(2));
                    if r.changed() {
                        g.src = asm::SRC_MANUAL.into();
                        changed = true;
                        repush = true;
                    }
                    ui.label(egui::RichText::new(if g.manual() { tr("人工", "manual") } else { tr("自动", "auto") }).small().color(COL_MUTED));
                    if ui.small_button("✕").on_hover_text(tr("删掉这段", "Delete this segment")).clicked() {
                        del = Some(k);
                    }
                });
            }
            if let Some(k) = del {
                s.path.remove(k);
                s.manual = true;
                changed = true;
                repush = true;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(tr("加一段", "Add segment")).color(COL_MUTED));
                for (lab, d) in [("+X", [1.0, 0.0, 0.0]), ("-X", [-1.0, 0.0, 0.0]), ("+Y", [0.0, 1.0, 0.0]), ("-Y", [0.0, -1.0, 0.0]), ("+Z", [0.0, 0.0, 1.0]), ("-Z", [0.0, 0.0, -1.0])] {
                    if ui.small_button(lab).clicked() {
                        s.path.push(asm::Seg { dir: d, dist: 20.0, src: asm::SRC_MANUAL.into() });
                        changed = true;
                        repush = true;
                    }
                }
            });
            ui.label(egui::RichText::new(tr("说明(作业指导书上显示)", "Note (shown in the instructions)")).color(COL_MUTED));
            if ui.add(egui::TextEdit::multiline(&mut s.note).desired_rows(2).desired_width(f32::INFINITY)).changed() {
                changed = true;
            }
            // 零件
            ui.label(egui::RichText::new(t!("零件 {}", "Parts {}", s.items.len())).color(COL_MUTED));
            s.names.resize(s.items.len(), String::new());
            let mut rm: Option<String> = None;
            ui.horizontal_wrapped(|ui| {
                for (k, it) in s.items.iter().enumerate() {
                    let nm = if s.names[k].is_empty() { it.clone() } else { s.names[k].clone() };
                    if ui.small_button(format!("{nm} ✕")).on_hover_text(tr("从这一步拿掉", "Remove from this step")).clicked() {
                        rm = Some(it.clone());
                    }
                }
            });
            if let Some(r) = rm {
                act = Some("rm");
                rm_item = Some(r);
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(tr("+ 加入选择", "+ Add selection"))).clicked() {
                act = Some("add");
            }
            if ui.add_enabled(i > 0, egui::Button::new("⬆")).on_hover_text(tr("上移", "Move up")).clicked() {
                act = Some("up");
            }
            if ui.add_enabled(i + 1 < n, egui::Button::new("⬇")).on_hover_text(tr("下移", "Move down")).clicked() {
                act = Some("down");
            }
            if ui.add_enabled(self.asm.data.steps[i].locked(), egui::Button::new(tr("还给自动", "Back to auto"))).on_hover_text(tr("下次自动规划时重算这一步", "Recomputed on the next auto plan")).clicked() {
                act = Some("release");
            }
            if ui.button(egui::RichText::new(tr("删除步骤", "Delete step")).color(COL_RED)).clicked() {
                act = Some("del");
            }
        });
        match act {
            Some("add") => {
                self.asm.want = Some(Want::AddTo(self.asm.data.steps[i].id.clone()));
                self.cdp.send(pla_bridge::cdp::CdpCmd::Call { name: api::ASM_GEOM, args: json!({ "selected": true }) });
            }
            Some("rm") => {
                if let Some(r) = rm_item.take() {
                    self.asm.data.remove_item(i, &r);
                    self.asm.sel = self.asm.sel.filter(|&j| j < self.asm.data.steps.len());
                    changed = true;
                    repush = true;
                }
            }
            Some("up") | Some("down") => {
                self.asm_shift(i, act == Some("up"));
                return;
            }
            Some("release") => {
                self.asm.data.release(i);
                changed = true;
                repush = true;
            }
            Some("del") => {
                self.asm_delete(i);
                return;
            }
            _ => {}
        }
        if changed {
            if let Some(s) = self.asm.sel.and_then(|j| self.asm.data.steps.get_mut(j)) {
                if act.is_none() && !repush {
                    // 只改了标题 / 说明: 不算改了位置
                } else if act == Some("rm") {
                    s.manual = true;
                }
            }
            self.asm_save();
        }
        if repush && self.asm.shown {
            self.asm_push(0);
        }
    }
}

/// 调一次 pla-mcp(同目录的 pla-mcp.exe, stdio 一问一答)的工具: 后台实例相关的流程只在那边实现一份。
fn run_mcp_tool(name: &str, args: Value) -> Result<Value, String> {
    use std::io::Write;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("pla-mcp.exe");
    let mut cmd = std::process::Command::new(&exe);
    cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    {
        let mut si = child.stdin.take().ok_or("no stdin")?;
        let init = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "pla-ui", "version": "1" } } });
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        writeln!(si, "{init}\n{call}").map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    for l in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        if v["id"] != json!(1) {
            continue;
        }
        let body = v["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
        if v["result"]["isError"] == json!(true) {
            return Err(body);
        }
        return serde_json::from_str(&body).map_err(|_| body);
    }
    Err(format!("pla-mcp gave no answer: {}", text.trim()))
}