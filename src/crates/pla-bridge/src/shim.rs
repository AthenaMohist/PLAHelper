//! F1: 页面内垫片 `window.__PLA__` 的 Rust 侧（设计见 docs/know-how/cdp-shim-design.md）。
//!
//! 单一来源（R3/R4）：
//!   * 接口名只在 [`api`] 里定义一次，与 `js/pla-shim.js` 的 `def()` 一一对应（契约测试保证）；
//!   * 全局名、编辑器特征、DOM 选择器等常量只在这里定义，经配置注入垫片，其他 crate 引用这里。
//!   * 传参一律 JSON 序列化，不做字符串替换拼代码。

use serde_json::{json, Value};

/// 垫片源码（整个文件是一个函数表达式 `(function (CFG) {...})`）。
pub const SHIM_JS: &str = include_str!("../js/pla-shim.js");

/// 接口契约版本：必须与 `pla-shim.js` 里的 `API_VERSION` 相等（契约测试强制）。
pub const API_VERSION: u32 = 1;

/// 垫片内容哈希（FNV-1a 64，构建期计算）：页面里 rev 不同即热替换。
pub const REV: u64 = fnv1a(SHIM_JS.as_bytes());

/// 代理堆快照定位到 Editor 后挂在页面上的全局名（代理与垫片共用的交接点）。
pub const EDITOR_GLOBAL: &str = "__PLA_EDITOR__";

/// Editor 特征：同时拥有这些属性的对象即 Editor。垫片校验与堆快照搜索共用这一份。
pub const EDITOR_SIGNATURE: &[&str] = &["selection", "shading", "viewports"];

/// N2: 代理按需拍堆快照、把几何工厂类挂到页面上的全局名(代理与垫片的交接点)。
pub const FACTORIES_GLOBAL: &str = "__PLA_FACTORIES__";

/// N2: 堆快照里按闭包名匹配工厂类的正则(JS 语法)。
pub const FACTORY_CLASS_PATTERN: &str = r"^[A-Z]\w*Factory$";

/// N2: 代理(tools/pla-cdp/pla-cdp-v8.js)的自定义 CDP 方法: 拍堆快照 → 按名匹配闭包 → 同会话复活挂到全局。
/// 代理是另一个进程(JS), 那边有同名常量; 改名两边一起改。
pub const PROXY_EXPOSE_CLOSURES: &str = "PLA.exposeClosures";

/// N2: 工厂还没挂上时 `cmd.exec` 抛的错误文字(Rust 据此让代理挂一次再重试)。
pub const NEED_FACTORIES_ERR: &str = "need-factories";

/// N3: 面高亮颜色(0xRRGGBB)。垫片高亮与 pla-ui 面板上的色块共用这一份(经配置注入垫片)。
pub const HIGHLIGHT_PRIMARY: u32 = 0xff8c1a; // 当前对面 / 锚面(橙)
pub const HIGHLIGHT_CANDIDATE: u32 = 0x3aa0ff; // 其它候选(蓝)
pub const HIGHLIGHT_SOURCE: u32 = 0x5ad16a; // 参考面(绿)

/// `PLA.exposeClosures` 的参数。`force` = 页面上已有也重拍(默认有就直接用)。
pub fn expose_closures_params(force: bool) -> Value {
    json!({ "pattern": FACTORY_CLASS_PATTERN, "global": FACTORIES_GLOBAL, "force": force })
}

/// 视口自定义元素（`orbit:rotate:*` / `viewport:*` 命令的监听器挂在它上面；keymap 也用它做选择器）。
pub const VIEWPORT_SELECTOR: &str = "plasticity-viewport";

/// 自检用空命令名（`cmd.ping` 注册并派发它，验证"注册 → 派发 → 回调"整条链）。
pub const PING_COMMAND: &str = "pla:shim:ping";

/// 滚转命令名(垫片在视口元素上注册; pla-ui keymap 把 Alt+←/→ 绑到它们)。
pub const ROLL_LEFT_COMMAND: &str = "pla:roll:left";
pub const ROLL_RIGHT_COMMAND: &str = "pla:roll:right";

/// 接口名（与 `pla-shim.js` 的 `def()` 一一对应；新增接口两边同时加，契约测试会检查）。
pub mod api {
    pub const CORE_PROBE: &str = "core.probe";
    pub const CORE_HEALTH: &str = "core.health";
    pub const CORE_APIS: &str = "core.apis";
    pub const SEL_SNAPSHOT: &str = "sel.snapshot";
    pub const HIST_STATE: &str = "hist.state";
    pub const CAM_GET: &str = "cam.get";
    pub const CAM_SET: &str = "cam.set";
    pub const CMD_DISPATCH: &str = "cmd.dispatch";
    pub const CMD_PING: &str = "cmd.ping";
    pub const ERR_LAST: &str = "err.last";
    pub const TREE_LIST: &str = "tree.list";
    pub const SEL_CANCEL_COMMAND: &str = "sel.cancelCommand";
    pub const SEL_CLEAR: &str = "sel.clear";
    pub const SEL_APPLY: &str = "sel.apply";
    pub const CAM_NAVIGATE: &str = "cam.navigateToSelection";
    pub const CAM_RENDER: &str = "cam.render";
    /// R33d: 视口缩略图(页面内渲染后直接读 canvas; 取代会闪黑的 Page.captureScreenshot)。
    pub const CAM_THUMBNAIL: &str = "cam.thumbnail";
    pub const CAM_VP_RECT: &str = "cam.vpRect";
    pub const CAM_SET_ORBIT_STEP: &str = "cam.setOrbitStep";
    pub const CAM_ROLL: &str = "cam.roll";
    pub const KEYMAP_SET_BINDINGS: &str = "keymap.setBindings";
    pub const VP_SAVE: &str = "vp.save";
    pub const VP_RESTORE: &str = "vp.restore";
    /// R34: 材质与颜色状态(材质定义 + 物体指派)。
    pub const MAT_SAVE: &str = "mat.save";
    pub const MAT_RESTORE: &str = "mat.restore";
    /// N2: 命令派发(配方表驱动的几何工厂, 一步一个撤销步)与工厂挂载状态。
    pub const CMD_EXEC: &str = "cmd.exec";
    pub const CMD_FACTORIES: &str = "cmd.factories";
    /// A1: 几何查询(实体 / 面 / 边 / 顶点 + 几何签名, 只读)。
    pub const GEO_QUERY: &str = "geo.query";
    /// A3: 事务(begin 记撤销栈 / rollback 撤到 begin / commit 结束)。
    pub const HIST_BEGIN: &str = "hist.begin";
    pub const HIST_ROLLBACK: &str = "hist.rollback";
    pub const HIST_COMMIT: &str = "hist.commit";
    /// 撤销最近 N 步(同 Ctrl+Z, 逐步确认; 窗口不可见拒绝)。
    pub const HIST_UNDO: &str = "hist.undo";
    /// A2: 吸附点(测量 / 自由移动命令的那批点)与测量(距离 / 角度 / 面积体积质心)。
    pub const GEO_SNAPS: &str = "geo.snaps";
    pub const GEO_MEASURE: &str = "geo.measure";
    /// A5: 指定视角截图(对准物体, 截完还原视角)。
    pub const CAM_VIEW: &str = "cam.view";
    /// A5: cam.view {shot: false} 之后还原相机 + 投影(截图分三步: 摆相机 → 隔一次调用截 → 还原)。
    pub const CAM_VIEW_RESTORE: &str = "cam.viewRestore";
    /// 当前视角 {q, center, halfHeight, aspect}(与窗口大小无关), 可原样作 cam.view 的 pose(装配步骤的指定视角)。
    pub const CAM_POSE: &str = "cam.pose";
    /// N3: 面的可改尺寸(平面厚度 / 圆柱半径 + 偏移系数)。
    pub const DIM_FACE: &str = "dim.face";
    /// N3: 面高亮(叠加网格, 不动选择; 空列表 = 清除)。
    pub const VIEW_HIGHLIGHT: &str = "view.highlight";
    /// N3c: 参考面 → 一组动的面的距离(孔位 / 两面间距), 改值 = 整组平移。
    pub const DIM_DISTANCE: &str = "dim.distance";
    /// N3d: 面的几何签名 / 按签名重新定位(面 id 每次修改都会变)。
    pub const DIM_SIGNATURE: &str = "dim.signature";
    pub const GEO_RESOLVE: &str = "geo.resolve";
    /// N3d: 一条尺寸记录 → 按签名定位 + 读当前尺寸(一次调用, 不经过选择)。
    pub const DIM_RECORD: &str = "dim.record";
    /// N3e: 本体测量(两面面心之间的 Distance 测量, 名字 = 尺寸记录名; 改名同步)。
    pub const DIM_MEASURE: &str = "dim.measure";
    /// N3: 多选面(第一个平面 → 距离; 等半径倒圆 / 圆柱 → 一起改半径)。
    pub const DIM_FACES: &str = "dim.faces";
    /// 右键确认扩展到 Plasticity 窗口: arm 时页面右键被吃掉并计数(计数随 sel.snapshot 轮询带回)。
    pub const UI_RCLICK: &str = "ui.rightClick";
    /// N4: 打孔(简单 / 柱形沉头 / 锥形沉头; 一次原子执行, 回孔的各面签名)。
    pub const HOLE_MAKE: &str = "hole.make";
    /// N5: 已登记的 asset pack 与里面的资产(名字 / 文件夹 / 尺寸)。
    pub const ASSET_LIST: &str = "asset.list";
    /// N5: 按名字 / id 放一个资产(走 Plasticity 拖放导入, 带资产引用)到给定点 / 朝向。
    pub const ASSET_PLACE: &str = "asset.place";
    /// N5: 螺钉改长度 = 只把杆端的面(端面 + 倒角)沿轴平移(pack 里统一 10mm, 放进来再改)。
    pub const PART_STRETCH: &str = "part.stretch";
    /// 大纲树(只读): 文件夹嵌套 + 物体(kind / id / 名字 / 隐藏); args.kinds 过滤物体类别。
    pub const OUTLINE_READ: &str = "outline.read";
    /// H10: 隔离显示(Plasticity 自己的 isolate: 选中 of → 隔离 → 清选择)/ 退出隔离到原来的层数 + 恢复选择。
    pub const VIEW_ISOLATE: &str = "view.isolate";
    pub const VIEW_UNISOLATE: &str = "view.unisolate";
    /// H14: 当前文档的文件路径 {path | null}(写操作前自动备份)。
    pub const DOC_FILE: &str = "doc.file";
    /// H7: 最近一次 cmd.exec 的结果 {token, at, result}(回包丢了时取回实际做了什么)。
    pub const CMD_LAST_RESULT: &str = "cmd.lastResult";
    /// H3: 批量改名预览(只读; 规则同 cmd.exec 的 rename 步骤: name / items / pattern / find+replace / dedupe)。
    pub const RENAME_PLAN: &str = "rename.plan";
    /// N5b 建库: 改名 + 定 pivot + 标成资产 / 导出文档里所有资产成 pack / 登记 · 撤销登记 pack(paths 数组)。
    pub const ASSET_MARK: &str = "asset.mark";
    pub const ASSET_EXPORT_PACK: &str = "asset.exportPack";
    pub const ASSET_REGISTER: &str = "asset.register";
    pub const ASSET_UNREGISTER: &str = "asset.unregister";
    /// N5b: pla-bridge 的建库全流程(不是垫片接口; 只作 CallResult 的名字)。
    pub const ASSET_BUILD_PACK: &str = "asset.buildPack";
    /// S1: File ▸ Import 一个外部文件(STEP)进当前文档; 打开对话框的应答由调用方先在主进程预置。
    pub const FILE_IMPORT: &str = "file.import";
    /// C0: 配置 = 可见性 + 材质指派(抓取 / 恢复; 抓取时附可见实体清单供 BOM)。
    pub const CFG_SAVE: &str = "cfg.save";
    pub const CFG_RESTORE: &str = "cfg.restore";
    /// B1/B2: BOM 扫描(按配置 members 或当前可见; 相同件按几何指纹归并, 镜像件单列, 组路径)。
    pub const BOM_SCAN: &str = "bom.scan";
    /// D: 导出 STEP(走 Plasticity 自己的导出; 主进程"另存为"由 export.rs 事先武装)/ 导完还原用户选择。
    pub const FILE_EXPORT_STEP: &str = "file.exportStep";
    pub const FILE_EXPORT_RESTORE: &str = "file.exportRestore";
    /// A1 爆炸 / 装配显示(只动显示): 摆件(偏移 + 虚线 + 隐藏 + 着色, 可补间)/ 全部复原 / 状态 / 拖动编辑组 / 取事件 / 规划用几何。
    pub const ASM_SHOW: &str = "asm.show";
    pub const ASM_RESET: &str = "asm.reset";
    pub const ASM_STATE: &str = "asm.state";
    pub const ASM_EDIT: &str = "asm.edit";
    pub const ASM_POLL: &str = "asm.poll";
    pub const ASM_GEOM: &str = "asm.geom";

    /// 全部接口名（契约测试用）。
    pub const ALL: &[&str] = &[
        CORE_PROBE, CORE_HEALTH, CORE_APIS, SEL_SNAPSHOT, HIST_STATE, CAM_GET, CAM_SET, CMD_DISPATCH,
        CMD_PING, ERR_LAST, TREE_LIST, SEL_CANCEL_COMMAND, SEL_CLEAR, SEL_APPLY, CAM_NAVIGATE, CAM_RENDER, CAM_THUMBNAIL, CAM_VP_RECT,
        CAM_SET_ORBIT_STEP, CAM_ROLL, KEYMAP_SET_BINDINGS, VP_SAVE, VP_RESTORE, MAT_SAVE, MAT_RESTORE, CMD_EXEC, CMD_FACTORIES,
        GEO_QUERY, HIST_BEGIN, HIST_ROLLBACK, HIST_COMMIT, HIST_UNDO, GEO_SNAPS, GEO_MEASURE, CAM_VIEW, CAM_VIEW_RESTORE, CAM_POSE, DIM_FACE, VIEW_HIGHLIGHT, DIM_DISTANCE, DIM_SIGNATURE, GEO_RESOLVE,
        DIM_RECORD, DIM_MEASURE, DIM_FACES, UI_RCLICK, HOLE_MAKE, ASSET_LIST, ASSET_PLACE, PART_STRETCH, OUTLINE_READ, RENAME_PLAN, CMD_LAST_RESULT, DOC_FILE, VIEW_ISOLATE, VIEW_UNISOLATE, ASSET_MARK, ASSET_EXPORT_PACK, ASSET_REGISTER, ASSET_UNREGISTER, CFG_SAVE, CFG_RESTORE, BOM_SCAN, FILE_EXPORT_STEP, FILE_EXPORT_RESTORE,
        ASM_SHOW, ASM_RESET, ASM_STATE, ASM_EDIT, ASM_POLL, ASM_GEOM, FILE_IMPORT,
    ];
}

/// 能力名（与 `pla-shim.js` 的 `CAPS` 键一一对应；契约测试检查）。功能 → 能力的映射在 pla-ui `features.rs`。
pub mod cap {
    pub const EDITOR: &str = "editor";
    pub const SEL_READ: &str = "sel.read";
    pub const SEL_WRITE: &str = "sel.write";
    pub const HIST_READ: &str = "hist.read";
    pub const CAM_READ: &str = "cam.read";
    pub const CAM_WRITE: &str = "cam.write";
    pub const CAM_NAV: &str = "cam.nav";
    pub const CAM_STEP: &str = "cam.step";
    pub const CAM_ROLL: &str = "cam.roll";
    pub const SEL_APPLY: &str = "sel.apply";
    pub const VP_STATE: &str = "vp.state";
    pub const KEYMAP: &str = "keymap";
    pub const CMD_DISPATCH: &str = "cmd.dispatch";
    pub const ERR_HOOK: &str = "err.hook";
    pub const TREE: &str = "tree";
    /// R34: 材质状态读写(memento)。
    pub const MAT_STATE: &str = "mat.state";
    pub const MAT_SET: &str = "mat.set";
    pub const CMD_EXEC: &str = "cmd.exec";
    /// A1: 几何查询(只读)。
    pub const GEO_READ: &str = "geo.read";
    /// A3: 事务回滚(撤销栈 + edit:undo)。
    pub const HIST_WRITE: &str = "hist.write";
    /// A2: 吸附点读取(SnapScene)。
    pub const SNAP_READ: &str = "snap.read";
    /// N3: 面高亮(辅助场景叠加网格)。
    pub const VIEW_HIGHLIGHT: &str = "view.highlight";
    /// N3e: 本体测量(建测量 + 写大纲名字)。
    pub const MEASURE_WRITE: &str = "measure.write";
    /// 大纲树读取(组库 + 节点表)。
    pub const OUTLINE_READ: &str = "outline.read";
    /// C0: 配置(可见性 + 材质指派)。
    pub const CFG_STATE: &str = "cfg.state";
    /// B1/B2: BOM(实体指纹 + 组路径 + 材质)。
    pub const BOM_READ: &str = "bom.read";
    /// D: 导出 STEP(导出入口 + 选择增删 + 站内对话框)。
    pub const FILE_EXPORT: &str = "file.export";
    pub const BOOL_RUN: &str = "bool.run";
    pub const ASSET_PLACE: &str = "asset.place";
    /// N5b: 建库(标资产 / 导出 pack / 登记)。
    pub const ASSET_LIB: &str = "asset.lib";
    /// A1: 爆炸 / 装配显示(临时物体场景 + 辅助场景 + 稳定 id)。
    pub const ASM_VIEW: &str = "asm.view";
    /// S1: File ▸ Import(后台实例导入 STEP 建标准件库)。
    pub const FILE_IMPORT: &str = "file.import";

    /// 全部能力名（契约测试用）。
    pub const ALL: &[&str] = &[
        EDITOR, SEL_READ, SEL_WRITE, HIST_READ, CAM_READ, CAM_WRITE, CAM_NAV, CAM_STEP, CAM_ROLL, SEL_APPLY,
        VP_STATE, KEYMAP, CMD_DISPATCH, ERR_HOOK, TREE, MAT_STATE, MAT_SET, CMD_EXEC, GEO_READ, HIST_WRITE, SNAP_READ, VIEW_HIGHLIGHT, MEASURE_WRITE, OUTLINE_READ, CFG_STATE, BOM_READ, FILE_EXPORT, BOOL_RUN, ASSET_PLACE, ASSET_LIB,
        ASM_VIEW, FILE_IMPORT,
    ];
}

/// 一项能力的探测结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapState {
    pub ok: bool,
    /// 缺失的必需内部结构（垫片 LOC 表键）。
    pub missing: Vec<String>,
    /// 缺失的可选内部结构（能力降级但可用）。
    pub optional_missing: Vec<String>,
    /// 路线图预留、尚未实现（值 = 待办编号，如 "N1"）。
    pub todo: Option<String>,
}

/// F2: 一次能力探测的结果（`core.probe` 回包的结构化形式）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapsReport {
    /// 是否找到 Editor。
    pub editor: bool,
    /// 找到 Editor 的途径（global / preact）。
    pub finder: Option<String>,
    /// 垫片 rev。
    pub rev: String,
    pub caps: std::collections::BTreeMap<String, CapState>,
    /// 走了备选路径的表键 → 实际命中的路径（Plasticity 改过名的痕迹）。
    pub alt_paths: std::collections::BTreeMap<String, String>,
    /// 官方 Bridge 服务端状态（环境诊断，不是能力）。
    pub bridge_server: Option<BridgeServer>,
}

/// Plasticity 内置 Bridge（WebSocket 服务端）状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BridgeServer {
    /// ws 库 `_state`：0 运行中 / 1 关闭中 / 2 已关闭；None = 读不到。
    pub state: Option<i64>,
    pub port: Option<i64>,
    /// 偏好设置里 Server 开关。
    pub enabled: bool,
}

impl BridgeServer {
    /// 设置里开着、服务端却已关闭（典型：启动时端口被占用，监听失败）。
    pub fn closed_while_enabled(&self) -> bool {
        self.enabled && matches!(self.state, Some(1) | Some(2))
    }
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

impl CapsReport {
    /// 由 `core.probe` 的 v 构造。
    pub fn from_probe(v: &Value) -> Self {
        let caps = v["caps"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, c)| {
                        (
                            k.clone(),
                            CapState {
                                ok: c["ok"].as_bool() == Some(true),
                                missing: str_list(&c["missing"]),
                                optional_missing: str_list(&c["optionalMissing"]),
                                todo: c["todo"].as_str().map(String::from),
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let alt_paths = v["altPaths"]
            .as_object()
            .map(|m| m.iter().map(|(k, p)| (k.clone(), p.as_str().unwrap_or("").to_string())).collect())
            .unwrap_or_default();
        CapsReport {
            editor: v["editor"]["ok"].as_bool() == Some(true),
            finder: v["editor"]["finder"].as_str().map(String::from),
            rev: v["rev"].as_str().unwrap_or("").to_string(),
            caps,
            alt_paths,
            bridge_server: v["env"]["bridge"].as_object().map(|b| BridgeServer {
                state: b.get("state").and_then(|x| x.as_i64()),
                port: b.get("port").and_then(|x| x.as_i64()),
                enabled: b.get("enabled").and_then(|x| x.as_bool()) == Some(true),
            }),
        }
    }

    /// 给定一组能力，返回不可用的那些：(能力名, 缺失的内部结构)。
    /// 报告里没有的能力名视为不可用（垫片版本不含该能力），缺失列表写 `未知能力`。
    pub fn blocked(&self, caps: &[&str]) -> Vec<(String, Vec<String>)> {
        caps.iter()
            .filter_map(|c| match self.caps.get(*c) {
                Some(s) if s.ok => None,
                Some(s) if s.todo.is_some() => Some((c.to_string(), vec![format!("尚未实现({})", s.todo.as_deref().unwrap_or(""))])),
                Some(s) => Some((c.to_string(), s.missing.clone())),
                None => Some((c.to_string(), vec!["未知能力".into()])),
            })
            .collect()
    }

    /// 已实现能力里失效的数量（todo 不计）。
    pub fn failed_count(&self) -> usize {
        self.caps.values().filter(|s| !s.ok && s.todo.is_none()).count()
    }
}

const fn fnv1a(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// rev 的字符串形（JS 数字装不下 u64，按十六进制字符串传）。
pub fn rev_str() -> String {
    format!("{REV:016x}")
}

/// 注入配置（R4：常量从这里流向垫片）。
pub fn config_json() -> Value {
    json!({
        "rev": rev_str(),
        "editorGlobal": EDITOR_GLOBAL,
        "editorSignature": EDITOR_SIGNATURE,
        "viewportSelector": VIEWPORT_SELECTOR,
        "pingCommand": PING_COMMAND,
        "rollCommands": { "left": ROLL_LEFT_COMMAND, "right": ROLL_RIGHT_COMMAND },
        "factoriesGlobal": FACTORIES_GLOBAL,
        "needFactoriesErr": NEED_FACTORIES_ERR,
        "highlightColors": { "primary": HIGHLIGHT_PRIMARY, "candidate": HIGHLIGHT_CANDIDATE, "source": HIGHLIGHT_SOURCE },
    })
}

/// 安装表达式：`<垫片>(<配置>)`，返回 JSON 字符串 `{installed, api, rev, editor}` 或 `{installed:false, same:true}`。
pub fn install_expr() -> String {
    format!("{SHIM_JS}({})", config_json())
}

/// 探活表达式：`ok` = 垫片在且找得到 editor；`noed` = 垫片在但没有 editor；`stale` = 无垫片或接口版本不符。
pub fn probe_expr() -> String {
    format!(
        "(function(){{var p=window.__PLA__;if(!p||p.api!=={API_VERSION})return 'stale';return p.hasEditor()?'ok':'noed'}})()"
    )
}

/// 单次调用表达式。
pub fn call_expr(name: &str, args: &Value) -> String {
    format!(
        "(function(){{var p=window.__PLA__;return p?p.call({},{}):JSON.stringify({{ok:false,err:'no-shim'}})}})()",
        Value::String(name.into()),
        args
    )
}

/// 批量调用表达式：每项独立成败，回包是以接口名为键的对象。
pub fn batch_expr(calls: &[(&str, Value)]) -> String {
    let list: Vec<Value> = calls.iter().map(|(n, a)| json!([n, a])).collect();
    format!(
        "(function(){{var p=window.__PLA__;return p?p.batch({}):JSON.stringify({{__noShim:true}})}})()",
        Value::Array(list)
    )
}

/// 垫片调用失败的分类（面板据此显示"哪项能力失效、缺什么内部结构"）。
#[derive(Debug, Clone, PartialEq)]
pub enum ShimErr {
    /// 页面里没有垫片（刚重载 / 未注入）。
    NoShim,
    /// 找不到 Editor。
    NoEditor,
    /// 能力失效：cap = 能力名，missing = 缺失的内部结构表键。
    Cap { cap: String, missing: Vec<String> },
    /// 垫片内抛异常。
    Exc(String),
    /// 回包格式不对 / 未知接口。
    Bad(String),
}

impl std::fmt::Display for ShimErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShimErr::NoShim => write!(f, "垫片未注入"),
            ShimErr::NoEditor => write!(f, "未找到 Plasticity 编辑器"),
            ShimErr::Cap { cap, missing } => write!(f, "能力 {cap} 不可用(缺 {})", missing.join(", ")),
            ShimErr::Exc(m) => write!(f, "垫片异常: {m}"),
            ShimErr::Bad(m) => write!(f, "垫片回包异常: {m}"),
        }
    }
}

impl std::error::Error for ShimErr {}

/// 解析一项 `{ok, v | err, missing}`。
pub fn parse_one(v: &Value) -> Result<Value, ShimErr> {
    if v["ok"].as_bool() == Some(true) {
        return Ok(v.get("v").cloned().unwrap_or(Value::Null));
    }
    let err = v["err"].as_str().unwrap_or("");
    if err == "no-shim" {
        return Err(ShimErr::NoShim);
    }
    if err == "cap:editor" {
        return Err(ShimErr::NoEditor);
    }
    if let Some(cap) = err.strip_prefix("cap:") {
        let missing = v["missing"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        return Err(ShimErr::Cap { cap: cap.to_string(), missing });
    }
    if let Some(m) = err.strip_prefix("exc:") {
        return Err(ShimErr::Exc(m.to_string()));
    }
    Err(ShimErr::Bad(if err.is_empty() { v.to_string() } else { err.to_string() }))
}

/// 解析单次调用回包（JSON 字符串）。
pub fn parse_reply(raw: &str) -> Result<Value, ShimErr> {
    let v: Value = serde_json::from_str(raw).map_err(|e| ShimErr::Bad(format!("{e}: {raw:.120}")))?;
    parse_one(&v)
}

/// 解析批量回包：返回 (接口名 → 结果)。整包缺垫片 → 每项都是 NoShim。
pub fn parse_batch(raw: &str, names: &[&str]) -> Vec<(String, Result<Value, ShimErr>)> {
    let v: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return names
                .iter()
                .map(|n| (n.to_string(), Err(ShimErr::Bad(format!("{e}")))))
                .collect()
        }
    };
    names
        .iter()
        .map(|n| {
            let r = if v["__noShim"].as_bool() == Some(true) {
                Err(ShimErr::NoShim)
            } else {
                match v.get(*n) {
                    Some(item) => parse_one(item),
                    None => Err(ShimErr::Bad(format!("缺少 {n} 的回包"))),
                }
            };
            (n.to_string(), r)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shim_source_is_function_expression() {
        let s = SHIM_JS.trim_start_matches('\u{feff}');
        let body: String = s.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        assert!(body.trim_start().starts_with("(function (CFG)"), "垫片必须是函数表达式");
        assert!(body.trim_end().ends_with("})"), "垫片必须以 }}) 结尾, 便于拼接 (配置)");
        assert!(SHIM_JS.contains(&format!("var API_VERSION = {API_VERSION};")), "JS 与 Rust 的 API_VERSION 不一致");
    }

    #[test]
    fn exprs_are_json_safe() {
        let e = call_expr("cam.get", &json!({"a": "x'y\"z"}));
        assert!(e.contains(r#"p.call("cam.get",{"a":"x'y\"z"})"#), "{e}");
        let b = batch_expr(&[(api::SEL_SNAPSHOT, json!({})), (api::CAM_GET, json!(null))]);
        assert!(b.contains(r#"[["sel.snapshot",{}],["cam.get",null]]"#), "{b}");
        assert!(install_expr().ends_with(&format!("({})", config_json())));
    }

    #[test]
    fn parse_errors_are_classified() {
        assert_eq!(parse_reply(r#"{"ok":true,"v":3}"#), Ok(json!(3)));
        assert_eq!(parse_reply(r#"{"ok":false,"err":"no-shim"}"#), Err(ShimErr::NoShim));
        assert_eq!(parse_reply(r#"{"ok":false,"err":"cap:editor","missing":["editor"]}"#), Err(ShimErr::NoEditor));
        assert_eq!(
            parse_reply(r#"{"ok":false,"err":"cap:hist.read","missing":["ed.undoStack"]}"#),
            Err(ShimErr::Cap { cap: "hist.read".into(), missing: vec!["ed.undoStack".into()] })
        );
        assert_eq!(parse_reply(r#"{"ok":false,"err":"exc:boom"}"#), Err(ShimErr::Exc("boom".into())));
        assert!(matches!(parse_reply("nope"), Err(ShimErr::Bad(_))));
    }

    #[test]
    fn parse_batch_isolates_items() {
        let raw = r#"{"sel.snapshot":{"ok":true,"v":{"size":0,"items":[]}},"hist.state":{"ok":false,"err":"cap:hist.read","missing":["ed.undoStack"]}}"#;
        let r = parse_batch(raw, &[api::SEL_SNAPSHOT, api::HIST_STATE, api::CAM_GET]);
        assert!(r[0].1.is_ok());
        assert!(matches!(r[1].1, Err(ShimErr::Cap { .. })));
        assert!(matches!(r[2].1, Err(ShimErr::Bad(_))));
        let none = parse_batch(r#"{"__noShim":true}"#, &[api::CAM_GET]);
        assert_eq!(none[0].1, Err(ShimErr::NoShim));
    }

    #[test]
    fn caps_report_from_probe() {
        let v = json!({
            "rev": "ab", "editor": {"ok": true, "finder": "preact"},
            "caps": {
                "sel.read": {"ok": true, "missing": []},
                "sel.write": {"ok": false, "missing": ["ed.click.addById"]},
                "vp.state": {"ok": true, "missing": [], "optionalMissing": ["vp.settings.grid"]},
                "mat.set": {"ok": false, "missing": [], "todo": "N1"}
            },
            "altPaths": {"ed.undoStack": "history.undoStack"},
            "env": {"bridge": {"state": 2, "port": 8980, "enabled": true}}
        });
        let r = CapsReport::from_probe(&v);
        let b = r.bridge_server.clone().unwrap();
        assert!(b.closed_while_enabled(), "设置开着但服务端已关闭");
        assert_eq!(b.port, Some(8980));
        assert!(r.editor);
        assert_eq!(r.finder.as_deref(), Some("preact"));
        assert_eq!(r.failed_count(), 1, "todo 不计入失效");
        assert_eq!(r.caps["vp.state"].optional_missing, vec!["vp.settings.grid".to_string()]);
        assert_eq!(r.alt_paths["ed.undoStack"], "history.undoStack");
        assert!(r.blocked(&[cap::SEL_READ, cap::VP_STATE]).is_empty());
        let b = r.blocked(&[cap::SEL_READ, cap::SEL_WRITE, cap::MAT_SET, "nope"]);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0], ("sel.write".into(), vec!["ed.click.addById".into()]));
        assert!(b[1].1[0].contains("N1"));
        assert_eq!(b[2].1, vec!["未知能力".to_string()]);
    }

    /// 契约测试（R3）：用 node 在模拟页面里执行 Rust 生成的安装表达式，逐项校验接口与能力探测。
    /// 本机无 node 时跳过（打印提示，不算失败）。
    #[test]
    fn shim_contract_node() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("js");
        let tmp = std::env::temp_dir().join(format!("pla-shim-install-{}.js", std::process::id()));
        std::fs::write(&tmp, install_expr()).unwrap();
        let out = std::process::Command::new("node")
            .arg(dir.join("test").join("shim-contract.test.js"))
            .arg(&tmp)
            .arg(serde_json::to_string(api::ALL).unwrap())
            .arg(API_VERSION.to_string())
            .arg(serde_json::to_string(cap::ALL).unwrap())
            .output();
        let _ = std::fs::remove_file(&tmp);
        match out {
            Err(e) => eprintln!("[skip] node 不可用, 跳过垫片契约测试: {e}"),
            Ok(o) => {
                let so = String::from_utf8_lossy(&o.stdout);
                let se = String::from_utf8_lossy(&o.stderr);
                eprintln!("{so}{se}");
                assert!(o.status.success(), "垫片契约测试失败:\n{so}\n{se}");
            }
        }
    }
}
