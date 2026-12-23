//! pla-mcp: PLAhelper 的 MCP 服务器(stdio, JSON-RPC 2.0, 一行一条)。给 Claude Code 等外部 agent 用:
//! 看零件清单 / 某张图的设置 + 报告 + 预览图, 改出图设置(可一次改多张), 出图, 记长期规则, 在 pla-ui 里打开某个零件。
//!
//! 接入 Claude Code:  claude mcp add plahelper -- "<repo>\src\target\release\pla-mcp.exe"
//! 读直接读文件; 改 / 出图交给正在跑的 pla-ui(见 pla_ui::mcp_bridge)。

// 工具清单是一个很大的 json! 字面量(宏展开深度超过默认 128)
#![recursion_limit = "512"]

use std::io::{BufRead, Write};
use std::time::Duration;

use pla_ui::draw_agent;
use pla_ui::drawing;
use pla_ui::mcp_bridge::{self as bridge, PartInfo};
use serde_json::{json, Value};

const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

fn patch_schema() -> Value {
    let mut s = draw_agent::tools()[0]["input_schema"].clone();
    s["properties"]["parts"] = json!({"type": "array", "items": {"type": "string"}, "description": "Parts to change: key, part number or name (one sentence can change many sheets)"});
    s["properties"]["redraw"] = json!({"type": "boolean", "description": "Recompile the changed sheets afterwards (default false)"});
    s["required"] = json!(["parts", "summary"]);
    s
}

fn tools() -> Value {
    let part = json!({"type": "object", "properties": {"part": {"type": "string", "description": "Part key, part number or name"}}, "required": ["part"]});
    json!([
        {"name": "status", "description": "PLAhelper status: is pla-ui running, current Plasticity document, selected part, drawing job.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_parts", "description": "Parts in the current BOM scope with part number, name, quantity, material, supplier and drawing status (drawn / uploaded+locked / model changed / not drawn).", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "get_drawing", "description": "One part's drawing: current settings, the last compile report (dimension names and values, hole groups, warnings) and the preview image of the sheet. Use the dimension names from here in apply_drawing_changes.", "inputSchema": part},
        {"name": "apply_drawing_changes", "description": "Apply a settings patch to one or more part drawings (orientation, section, hole positions, threads, density, hide/show dims, key dims, dim text, tolerances, technical requirements, title block, datums / geometric tolerances / surface roughness - saved in the sheet settings, so they survive redrawing; never edit <base>.spec.json by hand, PLAhelper rewrites it on every draw). Applies immediately - confirm with the user first when the request was ambiguous. Locked parts (uploaded drawing) are skipped.", "inputSchema": patch_schema()},
        {"name": "draw", "description": "Compile drawings in PLAhelper (re-exports STEP from Plasticity when needed; ~20-90 s per sheet, several sheets compile in parallel). parts = list, or [\"undrawn\"] for every part not drawn yet or changed since. step_only = only export STEP files (no drawing; bought and locked parts allowed), into the drawings folder named after each sheet. Optionally waits.", "inputSchema": {"type": "object", "properties": {
            "parts": {"type": "array", "items": {"type": "string"}},
            "export": {"type": "boolean", "description": "Force STEP re-export (after the model changed)"},
            "step_only": {"type": "boolean", "description": "Only export STEP, don't draw"},
            "wait_seconds": {"type": "integer", "description": "Wait up to this long for the sheets to finish (0 = return at once, max 600)"}
        }, "required": ["parts"]}},
        {"name": "list_rules", "description": "The user's standing drawing rules (applied by the in-app assistant to every drawing).", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "remember_rule", "description": "Save a standing drawing rule for all future drawings (only when the user states a general preference).", "inputSchema": {"type": "object", "properties": {"rule": {"type": "string"}}, "required": ["rule"]}},
        {"name": "show_part", "description": "Open the part in PLAhelper's drawing tab so the user sees its sheet.", "inputSchema": part}
    ])
    .as_array()
    .cloned()
    .unwrap_or_default()
    .into_iter()
    .chain(model_tools().as_array().cloned().unwrap_or_default())
    .collect::<Vec<_>>()
    .into()
}

// ---------------------------------------------------------------- A6 建模工具(直接经 CDP 连 Plasticity, 不经 pla-ui)

/// 前台 Plasticity(用户在用的)/ 后台实例(tools/pla-cdp/pla-bg.js 起的独立隐藏实例)的 CDP 代理端口。
const FG_PORT: u16 = 9333;
const BG_PORT: u16 = 9343;
/// 本次工具调用连哪个(按参数 instance; 每次调用开头设)。
static PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(FG_PORT);
fn port() -> u16 {
    PORT.load(std::sync::atomic::Ordering::Relaxed)
}

/// H15: 给 agent 的使用守则(MCP initialize 的 instructions)。来源: 外部模型建模反馈 docs/AGENT-LESSONS.md。
const INSTRUCTIONS: &str = "PLAhelper: modeling, BOM and Chinese GB part drawings for the user's Plasticity model. The user's model is their real work - follow these rules:\n\
1. Look first: model_state (overview, then faces/edges of one solid), model_outline, model_view (isolate: true to see one part). BOM part names (list_parts, bom_table) are not solid names: use model_locate or {\"part\": ...}. Never guess a part's role from its position.\n\
2. Change the model only when the user asked for that work. Before a batch change (many solids, rename, delete, pattern), list what will change and get the user's OK; model_rename previews by default.\n\
3. If a write call fails or its reply is lost, do NOT retry blindly - it may have been applied (or rolled back). Check with model_state / model_transaction state first, then decide.\n\
4. Never use undo to explore or to 'try and see'. Plan, preview with read-only tools, then write once. To make several calls undoable as one, use model_transaction begin / commit / rollback.\n\
5. Writes need the Plasticity window visible and idle (they cancel a command in progress). If the window is minimized or hidden, ask the user instead of writing; for independent jobs use the background instance (background tool, instance: \"background\").\n\
6. Ids change after every edit of a solid: use the ids in the latest result, not old ones. Hole / shaft positions on cylinder faces: use axisPoint (center is a point on the surface).\n\
7. Use only these tools. Never drive Plasticity through your own CDP / devtools scripts or internal objects (e.g. originator.restore) - that bypasses undo, backups and safety checks and has broken documents before.\n\
8. After changing, verify (model_state / model_measure / model_view) and tell the user what changed. Writes are backed up automatically (path in the reply) only from the last saved file.\n\
Drawings: start with list_parts / get_drawing; use dimension names from get_drawing when changing settings. Drawing / BOM jobs need pla-ui running.";

fn model_tools() -> Value {
    let refs = "Topology ids look like '34f9439' (face) / '34e912' (edge) / '34v12' (vertex) - '34' is the solid's version id, which changes after every edit of that solid, so re-query after changes. Solids can also be given as {\"name\": \"<outliner name>\"}.";
    let ro = json!({"readOnlyHint": true});
    let mut tools = json!([
        {"name": "model_state", "annotations": ro, "description": format!("Read the open Plasticity model: undo depth, current selection, and geometry. detail: solids (default, overview) / faces / edges / all (+ vertices). Filter with of (solid ids, {{name}} or {{part}}), surface (Plane/Cylinder/Cone/Torus/…), curve (Line/Circle/…), normal [x,y,z] with angleTol (deg), near [x,y,z] with tol. Solids: name (substring), folder (folder name anywhere in its path), inBox [[x0,y0,z0],[x1,y1,z1]] (bbox centre inside); the solid list is paged: solidLimit (default 50) + offset, the reply says solidsTotal / more. Cylinder / cone faces: center is a point ON the surface; axisPoint is on the axis (use it for hole positions). Lengths in document units. Start with the overview, then query faces/edges of one solid. {refs}"),
         "inputSchema": {"type": "object", "properties": {
            "detail": {"type": "string", "enum": ["solids", "faces", "edges", "all"]},
            "of": {"type": "array", "items": {}}, "surface": {"type": "string"}, "curve": {"type": "string"},
            "normal": {"type": "array", "items": {"type": "number"}}, "angleTol": {"type": "number"},
            "near": {"type": "array", "items": {"type": "number"}}, "tol": {"type": "number"},
            "name": {"type": "string"}, "folder": {"type": "string"}, "inBox": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
            "solidLimit": {"type": "integer"}, "offset": {"type": "integer"},
            "units": {"type": "string"}, "limit": {"type": "integer"}}}},
        {"name": "model_snaps", "annotations": ro, "description": "Snap points Plasticity itself uses (also internal ones): face centers + normals, edge midpoints + tangents, circle centers + axes, points on arcs, vertices, bbox corners. kinds filters (faceCenter|edgeMid|circleCenter|circleQuarter|vertex|bboxCorner); near/tol/of/limit as in model_state.",
         "inputSchema": {"type": "object", "properties": {"of": {"type": "array", "items": {}}, "kinds": {"type": "array", "items": {"type": "string"}}, "near": {"type": "array", "items": {"type": "number"}}, "tol": {"type": "number"}, "units": {"type": "string"}, "limit": {"type": "integer"}}}},
        {"name": "model_outline", "annotations": ro, "description": "Read Plasticity's outliner tree: folders (id, name, hidden, children) and items (kind solid/sheet/curve/instance/measurement/…, name, hidden, locked; solids carry their version id like model_state, other kinds a node key). kinds filters items (e.g. [\"solid\"]); folders are always kept. Change it with model_exec ops folder / moveTo / hide / show / ungroup / rename.",
         "inputSchema": {"type": "object", "properties": {"kinds": {"type": "array", "items": {"type": "string"}}}}},
        {"name": "model_locate", "annotations": ro,
         "description": "Find the solids of a BOM part (name, part number or key from list_parts, e.g. \"磁环座\") in the model: their current solid ids, names, folder paths and bboxes (several = several instances). BOM part names are not solid names; you can also write {\"part\": \"磁环座\"} wherever a solid ref is expected (of / solids / targets / tools). Only visible solids are scanned.",
         "inputSchema": {"type": "object", "properties": {"part": {"type": "string"}}, "required": ["part"]}},
        {"name": "model_rename", "annotations": {"destructiveHint": false},
         "description": "Batch rename solids / folders. Exactly one way: name (all the same) | items [{solid|folder, name}] (one by one) | pattern (\"螺钉M3-{n:02}\": {name} = old name, {n} = number from start (default 1), sort = selection|x|y|z|name by bbox centre) | find + replace (regex: true for a regular expression); dedupe: true appends .001, .002 … where a new name clashes with another solid or within the batch (alone = only dedupe). Without apply it only PREVIEWS old → new (nothing changes) — show the preview to the user, then call again with apply: true (one undo step). Same names make {name} references ambiguous, so dedupe is a good default.",
         "inputSchema": {"type": "object", "properties": {"solids": {"type": "array", "items": {}}, "folders": {"type": "array", "items": {}}, "items": {"type": "array", "items": {"type": "object"}},
            "name": {"type": "string"}, "pattern": {"type": "string"}, "start": {"type": "number"}, "sort": {"type": "string", "enum": ["selection", "x", "y", "z", "name"]},
            "find": {"type": "string"}, "replace": {"type": "string"}, "regex": {"type": "boolean"}, "dedupe": {"type": "boolean"}, "apply": {"type": "boolean"}}}},
        {"name": "model_measure", "annotations": ro, "description": format!("Measure. op=distance: a, b = [x,y,z] | face id | edge id | vertex id → distance, delta, and normalDistance (wall thickness) when both are parallel planes. op=angle: a, b = faces (normals), line edges (directions) or vectors → degrees. op=mass: of (solids) and/or faces → volume, area, centroid (display mesh, curved surfaces ~0.3% low). {refs}"),
         "inputSchema": {"type": "object", "properties": {"op": {"type": "string", "enum": ["distance", "angle", "mass"]}, "a": {}, "b": {}, "of": {"type": "array", "items": {}}, "faces": {"type": "array", "items": {"type": "string"}}, "units": {"type": "string"}}, "required": ["op"]}},
        {"name": "model_view", "annotations": ro, "description": "Screenshot the model from a standard view (front/back/left/right/top/bottom/iso), framed on 'of' solids (default: everything). isolate: true shows ONLY the 'of' solids (Plasticity's own Isolate, so nothing in front hides them; undone afterwards, the user's selection is restored) - use it to look at one part. The user's camera is restored afterwards. Use it to check results visually.",
         "inputSchema": {"type": "object", "properties": {"view": {"type": "string", "enum": ["front", "back", "left", "right", "top", "bottom", "iso"]}, "of": {"type": "array", "items": {}}, "isolate": {"type": "boolean"}, "width": {"type": "integer", "description": "max width px (default 960)"}}}},
        {"name": "model_exec", "annotations": {"destructiveHint": true},
         "description": format!("CHANGES THE USER'S MODEL - only when the user asked for this modeling work. Runs geometry steps through Plasticity's own factories (each step = one undo step, same as manual work). atomic (default true): if a step fails, every step of this call is undone. Cancels any command the user has in progress; the Plasticity window must be visible.\n\
ops (lengths in document units unless units is given; points [x,y,z]):\n\
- box {{p1, p2 (opposite corners of the base rectangle; both with the same z: the base lies parallel to XY), height (along +Z)}} (+ bool, targets) - axis-aligned only; for a tilted box build it, then rotate / move it\n\
- cylinder {{center (base center), axis [x,y,z] (grow direction), radius, height}} (+ bool, targets) - a hole = cylinder with bool 'subtract' and targets [the solid]\n\
- fillet {{edges, distance}} / chamfer {{edges, distance}} (45°)\n\
- offsetFace {{faces, distance}} (+ = grow outward along the face normal; on a hole wall + makes the hole smaller)\n\
- refillet {{faces (fillet faces), distance (= radius change)}}\n\
- moveFaces {{faces, move [dx,dy,dz]}} (move a hole / boss / pocket)\n\
- revolve {{origin, axis, profile [[r, z], ...], degrees?=360}} (+ bool, targets) - solid of revolution: r = distance from the axis (>= 0, never crossing it), z = position along axis from origin; the profile closes itself; points with r = 0 lie on the axis. Screws, shafts, steps, cones, grooves (subtract).\n\
- prism {{center, normal?=[0,0,1] (extrude direction), sides, radius (circumscribed) | flats (across flats), height (negative = opposite), rotate? (deg about normal)}} (+ bool, targets) - regular polygon prism: hex socket (subtract, normal pointing into the head), hex head, nut.\n\
Whole solids (solids = [solid refs]: ids, \"$step\", {{\"name\": ...}}; the result items can be referenced like any step):\n\
- duplicate {{solids}} - copy in place (then move / rotate it: copy a whole part with all its holes, chamfers and screws in one go)\n\
- move {{solids, move [dx,dy,dz]}} / rotate {{solids, pivot, axis, degrees}} (right-hand rule about the axis through pivot)\n\
- mirror {{solids, origin, normal}} - adds a mirrored copy about the plane through origin with that normal (originals stay; their ids change)\n\
- pattern {{solids, dir1, count1, spacing1, dir2?, count2?, spacing2?}} - linear / grid array; counts include the original; result = the new copies\n\
- radialPattern {{solids, center, axis, count, degrees?=360}} - circular array about the axis through center; 360 = evenly around, less = both ends included (3 over 180° = 0/90/180)\n\
- boolean {{targets, tools, operation union|subtract|intersect, keepTools?}} - between existing solids\n\
- delete {{solids}} / rename {{solids? | folders?, name}} (batch: items [{{solid|folder, name}}] / pattern \"M3-{{n:02}}\" ({{name}} = old name, start?, sort? selection|x|y|z|name) / find + replace (regex?) / dedupe: true; preview with model_rename)\n\
Outliner (folders = Plasticity groups; read the tree with model_outline; folder refs = folder id, name (error if several share it), \"$step\" or \"root\" = top level):\n\
- folder {{name, parent?, solids?, folders?}} - new folder (under parent, default top level) and move those into it; result item = {{kind: folder, id, name}}\n\
- moveTo {{solids? | folders?, to}} - move into a folder (\"root\" = top level)\n\
- hide {{solids? | folders?}} / show {{…}} - same as H / unhide (a folder hides everything in it)\n\
- ungroup {{folders}} - dissolve; members go up one level\n\
bool: union | subtract | intersect with targets [solid refs]. Give a step id: \"base\" and later steps of THE SAME call can use \"$base\" (its result); across calls use the real ids from results[].items[].id. IDS CHANGE: move / rotate / mirror / pattern / radialPattern / boolean / fillet / any face edit give the solid a NEW id (results[].items[].id; results[].inputIds = the ids that were used up) - never reuse the old id. Solid refs: id, \"$step\", or {{name}} (error when several solids share the name; {{name, all: true}} = all of them). Edges / faces: topology ids, or {{\"near\": [x,y,z], \"of\": solid ref, \"tol\"?}} = the item whose bbox center is nearest (errors instead of guessing when ambiguous). {refs} After running, verify with model_state / model_measure / model_view. If the call errors, check model_state before retrying - a retried move moves twice."),
         "inputSchema": {"type": "object", "properties": {
            "ops": {"type": "array", "items": {"type": "object"}},
            "atomic": {"type": "boolean"}, "units": {"type": "string"}}, "required": ["ops"]}},
        {"name": "model_hole", "annotations": {"destructiveHint": true},
         "description": "CHANGES THE USER'S MODEL. Hole wizard in one atomic step: face (plane face id where the hole starts), type simple|counterbore|countersink, d (diameter) OR size (\"M4\": d / cbD / cbDepth / cskD / tapD come from the active hole table, see hole_table; usage clearance (default) | tap; table = another hole table; explicit numbers still win), depth (omit = through), cbD/cbDepth (counterbore), cskD (countersink, 90°), position: at [x,y,z] or offset [u,v] from the face center (u/v axes are returned), or points (sketch points; a selected straight line = a slot along it). slots [{from:[x,y,z], to:[x,y,z]}] = slot holes (width d, round ends; counterbore = slot-shaped recess; countersink not supported on slots). stack = further solid ids for a hole through several parts (tapD = diameter in the last one; for a slot the last part gets ONE tap hole at tapAt: mid (default) | from | to | [x,y,z], or at a point given in points that lies on the slot). Returns the created faces per hole (slots: wallFrom / wallTo instead of wall). All holes on one part are cut in one boolean, so many holes at once are fast.",
         "inputSchema": {"type": "object", "properties": {
            "face": {"type": "string"}, "type": {"type": "string", "enum": ["simple", "counterbore", "countersink"]}, "d": {"type": "number"},
            "depth": {"type": "number"}, "cbD": {"type": "number"}, "cbDepth": {"type": "number"}, "cskD": {"type": "number"}, "tapD": {"type": "number"},
            "at": {"type": "array", "items": {"type": "number"}}, "offset": {"type": "array", "items": {"type": "number"}},
            "points": {"type": "array", "items": {"type": "object"}}, "stack": {"type": "array", "items": {"type": "string"}}, "units": {"type": "string"},
            "slots": {"type": "array", "items": {"type": "object", "properties": {"from": {"type": "array", "items": {"type": "number"}}, "to": {"type": "array", "items": {"type": "number"}}}, "required": ["from", "to"]}},
            "tapAt": {"description": "slot + stack: where the single tap hole goes: mid | from | to | [x,y,z]"},
            "size": {"type": "string"}, "usage": {"type": "string", "enum": ["clearance", "tap"]}, "table": {"type": "string"}},
          "required": ["face"]}},
        {"name": "model_assets", "annotations": ro, "description": "List the asset packs registered in Plasticity (Assets panel) and their assets: name, folder, size (document units). Prefer the user's own assets (e.g. their screw pack) over building standard parts with model_part; hole sizes come from the GB tables (model_hole), never from assets.",
         "inputSchema": {"type": "object", "properties": {"pack": {"type": "string", "description": "path or part of it (default: all)"}}}},
        {"name": "model_asset_place", "annotations": {"destructiveHint": true},
         "description": "CHANGES THE USER'S MODEL. Place an asset from a registered pack exactly like dragging it from the Assets panel (keeps the asset reference), at a point with its +Z along `normal`. Drill the hole first (model_hole). Needs the Plasticity window visible. One undo step; a failure undoes itself.",
         "inputSchema": {"type": "object", "properties": {
            "asset": {"type": "string", "description": "asset name (e.g. M4) or id"}, "pack": {"type": "string"},
            "at": {"type": "array", "items": {"type": "number"}, "description": "where the asset's pivot goes (document units)"},
            "normal": {"type": "array", "items": {"type": "number"}, "description": "direction of the asset's +Z (for a screw: the face's outward normal, head outward); default [0,0,1]"},
            "rotate": {"type": "number", "description": "degrees about normal"}},
          "required": ["asset", "at"]}},
        {"name": "model_part_stretch", "annotations": {"destructiveHint": true},
         "description": "CHANGES THE USER'S MODEL. Change a screw's length by moving only its tip faces (end face + chamfer) along xis - never scale. Use after placing a pack screw (packs keep screws at 10 mm). One undo step.",
         "inputSchema": {"type": "object", "properties": {
            "solid": {"description": "solid id"}, "axis": {"type": "array", "items": {"type": "number"}, "description": "direction toward the tip (into the hole)"},
            "delta": {"type": "number", "description": "length change in document units (+ = longer)"}, "zone": {"type": "number", "description": "tip region length (default min(2.5, 0.3 x part length))"}},
          "required": ["solid", "axis", "delta"]}},
        {"name": "model_asset_library", "annotations": {"destructiveHint": true},
         "description": "PLAhelper's GB fastener asset library (one Plasticity asset pack per standard, shipped with PLAhelper). action=series: list buildable series and which packs exist. action=build (series, sizes?): build every size (or the given ones) per the GB tables - screws at 10 mm, pivot on the bearing face, +Z tip->head - mark them as assets, export the pack into the library folder, then roll the document back (the document must hold no other assets; needs the Plasticity window visible) and register the pack. action=install: copy the bundled packs to the user's data folder and register them in Plasticity's Assets panel.",
         "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["series", "build", "install", "build_stdlib"], "description": "build_stdlib (instance background only): import the standard parts downloaded from JLC FA (<PLAHelper>/stdlib/manifest.json, tools/stdlib/fetch-cad.js) as assets, one pack per series in stdlib/packs, then install + register. Pivot / orientation follow the same conventions as the built packs; combination screws get the spring washer rebuilt flattened (GB/T 93) under the head."},
            "series": {"description": "build: one catalog id, e.g. gb70.1, gb818, gb97.1, gb6170. build_stdlib: optional array of stdlib series ids (jobs.json item, e.g. [\"shcs\", \"eu4040\"]); default all"},
            "sizes": {"type": "array", "description": "e.g. [\"M3\", \"M4\"] (default: all)"}},
          "required": ["action"]}},
        {"name": "model_part", "annotations": {"destructiveHint": true},
         "description": format!("CHANGES THE USER'S MODEL. Build a GB standard part in one atomic call (A10 macros; threads not modelled). kind: screw (any catalog standard via std, e.g. gb818 pan cross / gb70.2 button; recesses for cross / slot not modelled) / screw-cap (GB/T 70.1 socket head cap) / screw-csk (GB/T 70.3 countersunk socket, length includes head) / screw-hex (GB/T 5783 hex bolt) / screw-set (GB/T 77 socket set screw, flat point) / nut (std gb6170 default / gb6172.1 / gb889.1) / washer (std gb97.1 default / gb848 / gb96.1 / gb93 spring) / pin (GB/T 119.2 dowel, size = diameter) / shaft (steps [[diameter, length], …], chamfer). Placement: at + axis. Screws: at = centre of the head's bearing face (countersunk: of the head top), axis = from head toward the tip (into the hole). Set screw: at = socket end. Nut / washer / pin / shaft: at = one end face centre, axis = thickness / length direction. Returns the steps' results and the spec key PLAhelper's BOM recognizer will report. Sizes: {}", pla_ui::fasteners::sizes()),
         "inputSchema": {"type": "object", "properties": {
            "kind": {"type": "string", "enum": ["screw", "screw-cap", "screw-csk", "screw-hex", "screw-set", "nut", "washer", "pin", "shaft"]}, "std": {"type": "string", "description": "catalog id (screw: required; nut / washer: optional)"},
            "size": {"description": "\"M4\" (or 4); pin = diameter"}, "length": {"type": "number"},
            "steps": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}}, "chamfer": {"type": "number"},
            "at": {"type": "array", "items": {"type": "number"}}, "axis": {"type": "array", "items": {"type": "number"}}},
          "required": ["kind"]}},
        {"name": "model_build", "annotations": {"destructiveHint": true},
         "description": "CHANGES THE USER'S MODEL. Build a part from a design spec (A7/A8): params (numbers or expressions like \"w - 2*t\"; standard refs M3.clearance / M4.tap / M4.d) + features in order + checks. Everything runs in one transaction: any failing feature or check rolls the whole build back and reports which one.\n\
features (every one needs a unique id; numbers may be expressions):\n\
- box {size [x,y,z], at [x,y,z] (min corner)}\n\
- cylinder {d | r, h, at (base centre), axis?=[0,0,1]}\n\
- revolve / prism - same fields as model_exec\n\
- part {kind, size, length, at, axis} - a GB standard part (see model_part), separate solid\n\
- hole {on: \"face(<feature>.<side>)\", d, depth? (omit = through), kind? simple|counterbore|countersink, cbD, cbDepth, cskD, and at [x,y,z] | positions [[x,y,z],…] | pattern {start, grid [nu,nv], pitch [pu,pv]} (u/v = the hole tool's in-plane axes: for a +Z face u = +X, v = +Y)}\n\
- fillet / chamfer {edges: [\"edge(face(a.top), face(b.right))\", …], r}\n\
box / cylinder / revolve / prism take bool union|subtract|intersect with into: <earlier feature id> (they join that feature's body).\n\
Semantic refs: face(<feature>.<side>), side = top/bottom/left/right/front/back (±Z/±X/±Y), resolved after each step against the live geometry within that feature's own extent - so face(base.top) stays the base's top even after an upright is merged on.\n\
checks: {bbox [[min],[max]], of?, tol?=0.05} · {count {\"Cylinder\": 3}, of?} · {volume {min?, max?}, of?}.\n\
The spec, a map (bodies, solid ids, undo range) and a log are saved under the document's .pla/models/<doc>/specs/. replace: true first undoes this spec's previous build (only if nothing else was done since).",
         "inputSchema": {"type": "object", "properties": {"spec": {"type": "object"}, "replace": {"type": "boolean"}}, "required": ["spec"]}},
        {"name": "model_transaction", "annotations": {"destructiveHint": true},
         "description": "Group several model_exec / model_hole calls so they can be undone together. action=begin (remember the undo depth) → work → commit (keep) or rollback (undo everything since begin, including anything the user did in between; refused if the undo stack below begin was changed). action=undo with steps = undo the last N steps (like Ctrl+Z). action=state = undo / redo depth. The transaction survives shim updates (kept on the page). Undo is for taking back work the user no longer wants - never for trial and error.",
         "inputSchema": {"type": "object", "properties": {"action": {"type": "string", "enum": ["begin", "commit", "rollback", "undo", "state"]}, "steps": {"type": "integer", "description": "for undo: how many steps (default 1)"}}, "required": ["action"]}},
        {"name": "background", "annotations": {"destructiveHint": true},
         "description": "A separate, hidden Plasticity instance for independent jobs, so the user can keep working (browser, or their own Plasticity on another project) undisturbed: it never shows a window, never appears in the taskbar, never takes focus, and never moves the real mouse. action=start (doc?: a .plasticity file to open; uses a copy of the user's login/settings in its own data folder; ~5 s) / open (doc, discard?: drop unsaved changes) / save_as (doc) / status / stop. A document that is open in the user's foreground Plasticity is REFUSED (open / save_as / jobs) - tell the user to close it there first. Jobs on the open document: background_bom / background_draw / background_release. Then pass instance: \"background\" to any model_* tool to work in it. Native dialogs there never show: save dialogs are answered by PLAhelper (pack / STEP export), other message boxes are auto-cancelled and logged (see status).",
         "inputSchema": {"type": "object", "properties": {"action": {"type": "string", "enum": ["start", "status", "stop", "open", "save_as"]}, "doc": {"type": "string"}, "discard": {"type": "boolean"}}, "required": ["action"]}},
        {"name": "bom_table", "annotations": ro,
         "description": "The BOM of a document as PLAhelper computes it (template columns with formulas, user entries, part library, part identity tracking): columns (id, header, editable, formula, default), rows (row key, cells by column id, which cells were overridden, supplier for release, drawing status), totals, excluded rows, document defaults, available templates and suppliers. doc = foreground (default, the document open in the user's Plasticity) / background. scope = a Plasticity configuration name (default: currently visible). rows = the production list (one row per part key; bought kits as one row; parts of contract / in-house kits listed so they get drawings). tree = the kit tree of a BOM configuration (level numbers 1 / 1.1 / …, kit rows with expandable / bought_leaf, qty_per_set = total in one set, per_parent like ×2, parent_kit); config = BOM configuration name for tree (\"\" = model view; default = the active one); configs / active_config list them. Use it before bom_edit to see row keys and column ids.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "scope": {"type": "string"}, "config": {"type": "string"}}}},
        {"name": "bom_edit", "annotations": {"destructiveHint": true},
         "description": "Change BOM entries the way the user would in PLAhelper's BOM tab (saved per document; PLAhelper picks the change up at once). set: [{part, column, value}] (part = row key / part number / name; column = id or header, also a supplier's own columns like finish / color; value null = back to the computed / default value; a role=process / supplier / link column is stored in the active BOM configuration; on a linked row a role=part/type column (origin, type) edits the parts library entry). assign: [{part, supplier}] = which supplier makes it in a release (supplier id or name, \"buy\" = bought, \"\" = unassigned). exclude / include: [part] (leave out of / back into the BOM). add_rows: [{column: value}] (manual rows for parts not in the model, e.g. purchased items). remove_rows: [\"manual:<id>\"]. defaults: {column: value} (document-wide defaults, e.g. sets = 5; null clears). template: BOM template name (\"\" = default; edit templates with bom_template). project: project code for part numbers (e.g. MLX40900 → MLX40900-P-2001; a 3-digit code like 904 keeps the old 904CCCNNN rule). project_name: e.g. OYM. doc_kind: \"jig\" (fixture: made parts get J-1xxx plastic / J-2xxx metal) or \"product\". series: product number block 0 global / 1 thumb / 2 index / 3 pinky. kits (old name pcba also accepted): {mark: [group], unmark: [group], kind: category} (group name or group id; stored by id so a renamed group keeps the mark; kind = a kit category from the parts library, default PCBA / 组件 / 模组, editable in the BOM window; marking again with another kind changes it) = a kit: row key \"@grp:<group id>\" (qty = copies of the group, remark = category). Kits marked inside kits are their children (unmarked groups are not levels). A kit whose origin column says 采购 / 外购 (default for PCBA / 组件) is bought: always a leaf, one row in the production list, no part drawings; 代工 / 自制 kits (default 模组) are expandable and their parts are drawn. config: BOM configuration (levels only in the BOM, never the model): {name?, create?, copy_from?, rename?, delete?, leaf: {kit: bool}, reparent: {kit: parent kit or \"\"}, move: [{row, from, to, qty?}] (qty = how many of the per-set total, default all), new_kit: {name, kind?, parent?, kits?: [kit], parts?: [{row, from, qty?}]} (a kit that exists only in the configuration, id @vk:n, origin 自制), remove_kit: \"@vk:n\", restore_kit: kit, put_back: [{row, at}]}; kits = id or name, \"\" = top level; structural changes on the model view create a configuration automatically. Returns the updated table and what changed.",
         "inputSchema": {"type": "object", "properties": {
            "doc": {"type": "string", "enum": ["foreground", "background"]}, "scope": {"type": "string"},
            "set": {"type": "array", "items": {"type": "object", "properties": {"part": {"type": "string"}, "column": {"type": "string"}, "value": {}}, "required": ["part", "column"]}},
            "assign": {"type": "array", "items": {"type": "object", "properties": {"part": {"type": "string"}, "supplier": {"type": "string"}}, "required": ["part", "supplier"]}},
            "exclude": {"type": "array", "items": {"type": "string"}}, "include": {"type": "array", "items": {"type": "string"}},
            "add_rows": {"type": "array", "items": {"type": "object"}}, "remove_rows": {"type": "array", "items": {"type": "string"}},
            "defaults": {"type": "object"}, "template": {"type": "string"}, "project": {"type": "string"}, "project_name": {"type": "string"},
            "doc_kind": {"type": "string", "enum": ["product", "jig"]}, "series": {"type": "integer"},
            "kits": {"type": "object", "properties": {"mark": {"type": "array", "items": {"type": "string"}}, "unmark": {"type": "array", "items": {"type": "string"}}, "kind": {"type": "string"}}}, "pcba": {"type": "object", "properties": {"mark": {"type": "array", "items": {"type": "string"}}, "unmark": {"type": "array", "items": {"type": "string"}}, "kind": {"type": "string"}}}, "config": {"type": "object"}}}},
        {"name": "assembly", "annotations": {"destructiveHint": true},
         "description": "Assembly steps and exploded views (same data as PLAhelper's Manufacture → Assembly tab, saved next to the document under .pla/assembly; the model is NEVER moved - the shim only hides originals and draws displaced copies, any Plasticity command restores the display). Each step = parts (stable solid id or \"g:<group id>\" for a whole group) + a path from the installed position outward (segments {dir, dist} in document units) + optional follows (an earlier step whose displacement it carries, e.g. screws on a cover). cursor = how many steps are installed (0 = fully exploded). Steps or segments edited by hand are 'manual' and kept by plan. actions: get / plan (auto plan from contacts + bounding boxes; replan_all = also recompute manual steps; when bound to a BOM configuration: one stage per expandable kit copy, deepest level first, same level in parallel, a finished sub-kit installed as a whole by an \"installs_kit\" step that carries its parts - all steps are re-laid out) / bind {config: BOM configuration name, \"\" = model view, null = unbind; the configuration must be one tree: exactly one kit (the product) at the top, no loose parts} / add_step {items, names?, at?} / set_step {step (1-based index or id), title?, note?, confirmed?, trail?, view? (view for its booklet page: null = default isometric fitted to the page, front / back / left / right / top / bottom fitted, \"current\" = remember the foreground viewport's view and zoom), follows? (step or null), path? [{dir: \"+Z\" or [x,y,z], dist}], items?} / remove_step {step} / move_step {step, to} / settings {explode_scale?, trails?, only_current_trail?, trails_on_top?} / show {cursor?, scale?} (display in the viewport) / reset (restore the display) / booklet (assembly instructions PDF: one page per step that moves something, with a before and an after picture; parts that stay put (stays_put) are listed on the next page; screenshots use each step's view, never the user's current one; camera restored) / export_step {scale?} (exploded STEP: copies the last saved file, opens the COPY in the hidden background instance, really moves the parts there, exports; the foreground document is never touched). For an exploded 2D assembly drawing set explode on the assembly sheet in the drawing tab. doc = foreground (default) / background.",
         "inputSchema": {"type": "object", "properties": {
            "doc": {"type": "string", "enum": ["foreground", "background"]},
            "action": {"type": "string", "enum": ["get", "plan", "bind", "add_step", "set_step", "remove_step", "move_step", "settings", "show", "reset", "booklet", "export_step"]},
            "replan_all": {"type": "boolean"}, "step": {}, "to": {"type": "integer"}, "at": {"type": "integer"},
            "items": {"type": "array", "items": {"type": "string"}}, "names": {"type": "array", "items": {"type": "string"}},
            "title": {"type": "string"}, "note": {"type": "string"}, "confirmed": {"type": "boolean"}, "trail": {"type": "boolean"}, "follows": {}, "view": {"type": ["string", "null"]}, "rest": {"type": "array", "items": {"type": "number"}, "description": "set_step: rest position [x,y,z] of a stage (set it on the first, fixed step of the stage); the whole stage sits there, it is not an assembly move"},
            "path": {"type": "array", "items": {"type": "object", "properties": {"dir": {}, "dist": {"type": "number"}}, "required": ["dir", "dist"]}},
            "explode_scale": {"type": "number"}, "trails": {"type": "boolean"}, "only_current_trail": {"type": "boolean"}, "trails_on_top": {"type": "boolean"}, "follow_view": {"type": "boolean", "description": "settings: while playing in the Assembly tab the viewport switches to each step's view (default view when a step has none)"},
            "cursor": {"type": "integer"}, "scale": {"type": "number"}}, "required": ["action"]}},
        {"name": "bom_export", "annotations": {"destructiveHint": true},
         "description": "Export a document's BOM as CSV (next to the document, under .pla/bom). doc = foreground / background; scope = configuration name.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "scope": {"type": "string"}, "config": {"type": "string"}}}},
        {"name": "draw_parts", "annotations": {"destructiveHint": true},
         "description": "Make 2D part drawings directly (STEP export from Plasticity + PLAhelper's compiler, same settings / preferences / revision table as the drawing tab; ~20-90 s per sheet; two or more sheets are also combined into one PDF). parts = [\"undrawn\"] / [\"all\"] / keys, part numbers or names. export = force STEP re-export. doc = foreground (exports from the user's Plasticity: it briefly changes and then restores the selection) / background (the hidden instance). For foreground drawings while the user works, prefer doc=background or the queued draw tool.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "parts": {"type": "array", "items": {"type": "string"}}, "export": {"type": "boolean"}}, "required": ["parts"]}},
        {"name": "release", "annotations": {"destructiveHint": true},
         "description": "Write a release (external) package: records the version (a new release freezes an ECN of everything changed since the last one; amend = true re-sends the same batch with the current state), redraws the drawn parts the ECN touches so their revision table shows it, then writes the master BOM plus one folder (and zip) per supplier with that supplier's BOM columns and files. Reports parts not assigned to any supplier (assign them with bom_edit) and missing files. doc = foreground / background.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "amend": {"type": "boolean"}}}},
        {"name": "release_history", "annotations": ro,
         "description": "A document's release history: versions, ECNs (what changed per part), who opened them. doc = foreground / background.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}}}},
        {"name": "suppliers", "annotations": {"destructiveHint": true},
         "description": "Release suppliers (global, shared by all documents; default: CNC / 3D printing / silicone molding / plastic molding). action=list / add (name, id?, files?: pdf|dxf|step, columns?: master BOM column ids, extra?: [{header, id?, default?}] = the supplier's own BOM columns) / update (id or name, new_name?, files?, columns?, extra?) / remove (id or name).",
         "inputSchema": {"type": "object", "properties": {"action": {"type": "string", "enum": ["list", "add", "update", "remove"]}, "id": {"type": "string"}, "name": {"type": "string"}, "new_name": {"type": "string"},
            "files": {"type": "array", "items": {"type": "string"}}, "columns": {"type": "array", "items": {"type": "string"}}, "extra": {"type": "array", "items": {"type": "object"}}}, "required": ["action"]}},
        {"name": "configs", "annotations": {"destructiveHint": true},
         "description": "Configurations of a document (saved visibility + material assignments; also usable as BOM scope). action=list / apply (name: switch the model to it) / save (name?: capture the current visibility + materials, overwriting a configuration of that name). doc = foreground / background.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "action": {"type": "string", "enum": ["list", "apply", "save"]}, "name": {"type": "string"}}, "required": ["action"]}},
        {"name": "dims", "annotations": {"destructiveHint": true},
         "description": "The document's named dimensions and parameters (PLAhelper's records: D001 / H001 hole features ..., parameters with expressions that drive dimensions). action=list / set (changes: [{name, value}] - changes the model so each named dimension gets that value, in one transaction; a failed step rolls everything back) / set_param (name, expr - change a parameter; every dimension bound to it follows). set / set_param work on the foreground document through PLAhelper (pla-ui must be running). Values in document units.",
         "inputSchema": {"type": "object", "properties": {"doc": {"type": "string", "enum": ["foreground", "background"]}, "action": {"type": "string", "enum": ["list", "set", "set_param"]},
            "changes": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "value": {"type": "number"}}, "required": ["name", "value"]}}, "name": {"type": "string"}, "expr": {}}, "required": ["action"]}},
        {"name": "parts_library", "annotations": {"destructiveHint": true},
         "description": "PLAhelper's parts library (global, all documents): purchase name, part number (rule: <project>-<type>-<4 digits>, e.g. MLX40900-P-2001; types P part / A assembly / E electronic assembly / C standard or purchased component (C-0xxx; tools & consumables are project-independent: MLX00000-C-9xxx) / S semi-assembly / J jig (J-0xxx jig assemblies, J-1xxx plastic, J-2xxx metal jig parts); product blocks 0xxx global / 1xxx thumb / 2xxx index / 3xxx pinky; old 3-digit projects keep prefix + category + serial), BOM fields (model / origin / unit / pcs_unit / ... by BOM column id), suppliers (quotes) with price / currency / MOQ / lead time / price date / process (the manufacturing process the quote is for, empty = any), preferred supplier, aliases, standard-part spec. A BOM row linked to an entry takes its name, fields, type (category) and price (document overrides still win); the price is the quote for the process that row's BOM configuration chose (preferred first), else a quote with no process. action=search (query?, category?, limit?) / get (pn; former numbers and sku:<supplier>:<sku> keys work too) / add (name, category? (guessed when omitted), pn? (auto from category + project / doc_kind / series, or type? = a type letter such as S or A), no_pn? (true = leave the part number empty for now; the entry is keyed by its supplier P/N as sku:<supplier>:<sku>, and an entry with the same supplier P/N is updated instead), project?, fields?, suppliers?: [{name, sku (supplier part number), price, currency, moq, lead, url}], aliases?, spec?, notes?) / update (pn, name?, fields? (null value removes), supplier?: {name, price, ...} (updates that supplier or adds it; a new price stamps today's date), suppliers? (replace all), preferred? (supplier name or index), category? (renumbers, old number kept as former), aliases?, spec?, notes?) / remove (pn) / link (doc?, part, pn; empty pn unlinks) / from_bom (doc?, part: save that BOM row as a new entry and link it) / suggest (doc?: library suggestions per BOM row) / match (doc?, part?: geometry-similarity candidates for unlinked rows - score 0-100, exact / mirror / similar, diff text, suggestMajor - plus each linked row's revision state: unreleased / current / old_revision / modified) / bind (doc?, part, pn, mode: same (geometry joins revision rev? or the current one) | new_rev (major?: true = letter bump B01, else A01->A02; note?) - revisions are only set at release together with the ECN, a human decides minor vs major) / ignore (doc?, part, pn: stop suggesting it for that row) / options (single-choice options of BOM columns - the library is the single source, BOM templates follow: no args = list types (categories), options per column id and renames; column + options [+ renames {old: new}, which also updates values stored in the library] = replace that column's list) / revs (pn: revision history A01, A02, B01... with date, note, drawing path, ECN) / rev_note (pn, rev, note).",
         "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["search", "get", "add", "update", "remove", "link", "from_bom", "suggest", "match", "bind", "ignore", "revs", "rev_note", "options"]},
            "mode": {"type": "string", "enum": ["same", "new_rev"]}, "major": {"type": "boolean"}, "rev": {"type": "string"}, "note": {"type": "string"},
            "query": {"type": "string"}, "category": {"type": "string"}, "limit": {"type": "integer"}, "pn": {"type": "string"}, "no_pn": {"type": "boolean"}, "name": {"type": "string"}, "project": {"type": "string"},
            "doc_kind": {"type": "string", "enum": ["product", "jig"]}, "series": {"type": "integer"}, "type": {"type": "string"},
            "fields": {"type": "object"}, "supplier": {"type": "object"}, "suppliers": {"type": "array", "items": {"type": "object"}}, "preferred": {}, "aliases": {"type": "array", "items": {"type": "string"}},
            "spec": {"type": "string"}, "notes": {"type": "string"}, "doc": {"type": "string", "enum": ["foreground", "background"]}, "part": {"type": "string"}, "scope": {"type": "string"}, "column": {"type": "string"}, "options": {"type": "array", "items": {"type": "string"}}, "renames": {"type": "object"}}, "required": ["action"]}},
        {"name": "bom_template", "annotations": {"destructiveHint": true},
         "description": "BOM templates (global; each is a list of columns that every document's BOM uses; a document picks one with bom_edit template). Column: id, header, source (model data: name / qty / material / volume / group / remark / spec; \"field\" = editable, with default) or formula (e.g. \"ROUNDUP({total_qty}*{redundancy}/{pcs_unit},0)\", {id} = another column; ROUNDUP / CEILING / IF ...), sum (total row), options (non-empty = single choice; once a column has options they live in the parts library - change them with parts_library options, template edits to them are overwritten), role (empty = per document; \"part\" = part property kept in the parts library, e.g. origin - editing it on a linked row edits the library; \"type\" = the library type/category, options follow the library categories; \"process\" = manufacturing process, chosen per BOM configuration, picks the library quote for the price; \"supplier\" = supplier, chosen per BOM configuration like process: the price then comes from that supplier's quote; not chosen = supplier of the quote used; options = the library supplier list; \"link\" = purchase link, per BOM configuration too, independent of the supplier; not set = url of the quote used). action=list / get (name) / create (name, from?: template name or \"builtin\") / rename (name, new_name) / remove (name; not the last) / edit (name; add_columns: [{id, header, source|formula, default?, sum?, after?: column id}], update_columns: [{id, header?, source?, formula?, default?, sum?, options?, role?}] (null clears an item), remove_columns: [id], order: [ids first], columns: [...] replaces all). Checked before saving: unique ids, known sources, formulas only refer to existing columns, no formula loops. Removing a column keeps the documents' entries for it on file (they come back if the column is re-added with the same id). PLAhelper picks changes up within a second.",
         "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["list", "get", "create", "rename", "remove", "edit"]}, "name": {"type": "string"}, "new_name": {"type": "string"}, "from": {"type": "string"},
            "add_columns": {"type": "array", "items": {"type": "object"}}, "update_columns": {"type": "array", "items": {"type": "object"}},
            "remove_columns": {"type": "array", "items": {"type": "string"}}, "order": {"type": "array", "items": {"type": "string"}}, "columns": {"type": "array", "items": {"type": "object"}}}, "required": ["action"]}},
        {"name": "hole_table", "annotations": {"destructiveHint": true},
         "description": "Hole tables (global; PLAhelper's hole panel and model_hole size use the active one): per size (\"M4\") clearance (through-hole ⌀), tap (tap drill ⌀), cbD / cbDepth (counterbore), cskD (90° countersink ⌀), in document units (built-in ISO metric in mm). action=list (tables + active) / get (name?: default active) / create (name, from?: table name / \"builtin\"; default copies the active one) / rename (name, new_name) / remove (name; not the last) / select (name: make it active; the hole panel switches) / edit (name?: default active; set: [{size, clearance?, tap?, cbD?, cbDepth?, cskD?}] updates a size or adds one (a new size needs all five), remove_sizes: [size]). Values are checked (> 0) and suspicious ones reported as warnings (tap ≥ clearance, counterbore / countersink not wider than the clearance hole).",
         "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["list", "get", "create", "rename", "remove", "select", "edit"]}, "name": {"type": "string"}, "new_name": {"type": "string"}, "from": {"type": "string"},
            "set": {"type": "array", "items": {"type": "object", "properties": {"size": {"type": "string"}, "clearance": {"type": "number"}, "tap": {"type": "number"}, "cbD": {"type": "number"}, "cbDepth": {"type": "number"}, "cskD": {"type": "number"}}, "required": ["size"]}},
            "remove_sizes": {"type": "array", "items": {"type": "string"}}}, "required": ["action"]}},
        {"name": "knowledge_bases", "annotations": {"readOnlyHint": true},
         "description": "Professional knowledge bases (Tencent ima, the user's account): list every knowledge base (own + subscribed) with id, name, item count, kind, role. query filters names. searched_by_default = the mechanical-design ones knowledge_search uses when kb is omitted.",
         "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}}},
        {"name": "knowledge_search", "annotations": {"readOnlyHint": true},
         "description": "Search the user's ima knowledge bases (design handbooks, GB standards, material data…) BEFORE answering engineering questions from memory, and cite what you use. ima matches TITLES by keyword: give short keywords (\"联轴器\", \"键连接\", \"GB/T 1095\"); several words are searched one by one and ranked by how many the title contains. kb = knowledge base names (fragments) or ids; omitted = the mechanical-design ones. Returns hits {kb, title, type, media_id, own}. Subscribed knowledge bases only expose titles; files of the user's own knowledge base can be fetched with knowledge_get.",
         "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "kb": {"type": "array", "items": {"type": "string"}}, "limit": {"type": "integer", "description": "max hits (default 30)"}}, "required": ["query"]}},
        {"name": "knowledge_get", "annotations": {"readOnlyHint": true},
         "description": "Look up one knowledge-base item (media_id from knowledge_search): notes come back as text; files return type + a temporary source link (nothing is downloaded - the user only wants queries). Items of subscribed knowledge bases are refused by ima (available: false). ima's API has no question-answering endpoint: answer from the titles you found plus your own engineering calculation, and cite the titles.",
         "inputSchema": {"type": "object", "properties": {"media_id": {"type": "string"}}, "required": ["media_id"]}},
        {"name": "background_bom", "annotations": {"destructiveHint": true},
         "description": "(Same as bom_export with doc=background.) Scan the BOM of the document open in the background instance (same as PLAhelper's BOM tab: template, user entries, part library, part identity tracking) and export it as CSV next to the document. scope = a configuration name (default: currently visible). Refused when the same document is open in the foreground.",
         "inputSchema": {"type": "object", "properties": {"scope": {"type": "string"}}}},
        {"name": "background_draw", "annotations": {"destructiveHint": true},
         "description": "(Same as draw_parts with doc=background.) Make 2D drawings in the background instance: STEP export from the hidden Plasticity + compile (PLAhelper's drawing pipeline, same settings / preferences / revision table as the drawing tab; ~20-90 s per sheet; part drawings, not assembly drawings). parts = [\"undrawn\"] (not drawn or model changed), [\"all\"], or keys / part numbers / names. export = force STEP re-export. Two or more sheets are also combined into one PDF. Refused when the same document is open in the foreground.",
         "inputSchema": {"type": "object", "properties": {"parts": {"type": "array", "items": {"type": "string"}}, "export": {"type": "boolean"}}, "required": ["parts"]}},
        {"name": "background_release", "annotations": {"destructiveHint": true},
         "description": "(Same as release with doc=background.) Write a release (external) package for the background document, like PLAhelper's release tab: records the version (a new release freezes an ECN of everything changed since the last one; amend = true re-sends the same batch), redraws the drawn parts the ECN touches so their revision table shows it, then writes the master BOM plus one folder per supplier (CNC / 3D printing / ... with that supplier's BOM columns and files). Refused when the same document is open in the foreground.",
         "inputSchema": {"type": "object", "properties": {"amend": {"type": "boolean"}}}}
    ]);
    // 所有 model_* 工具都可以指向后台实例
    if let Some(arr) = tools.as_array_mut() {
        for t in arr.iter_mut().filter(|t| t["name"].as_str().is_some_and(|n| n.starts_with("model_"))) {
            t["inputSchema"]["properties"]["instance"] = json!({"type": "string", "enum": ["foreground", "background"], "description": "which Plasticity: foreground (default, the user's) or background (the hidden instance started with the background tool)"});
        }
    }
    tools
}

/// tools/pla-cdp/pla-bg.js 在哪: 从程序目录往上找。
fn bg_script() -> Option<std::path::PathBuf> {
    let mut d = std::env::current_exe().ok()?.parent()?.to_path_buf();
    for _ in 0..7 {
        let p = d.join("tools").join("pla-cdp").join("pla-bg.js");
        if p.is_file() {
            return Some(p);
        }
        d = d.parent()?.to_path_buf();
    }
    None
}

/// background 工具: 起 / 查 / 停后台隐藏实例(node pla-bg.js, 一行 JSON)。
fn background_tool(a: &Value) -> Value {
    let action = a["action"].as_str().unwrap_or("status");
    if !matches!(action, "start" | "status" | "stop" | "open" | "save_as") {
        return err(format!("unknown action {action} (start / status / stop / open / save_as)"));
    }
    let Some(script) = bg_script() else { return err(String::from("tools/pla-cdp/pla-bg.js not found next to pla-mcp")) };
    let mut cmd = std::process::Command::new("node");
    cmd.arg(&script).arg(if action == "save_as" { "save-as" } else { action });
    if let Some(doc) = a["doc"].as_str().filter(|_| matches!(action, "start" | "open" | "save_as")) {
        cmd.arg("--doc").arg(doc);
    }
    if a["discard"].as_bool() == Some(true) && action == "open" {
        cmd.arg("--discard");
    }
    if matches!(action, "open" | "save_as") && a["doc"].as_str().is_none() {
        return err(format!("{action} needs doc (a .plasticity path)"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: 不弹控制台
        // 本进程的 stdin / stdout(MCP 客户端的管道)不能被继承: 否则一路传给常驻的后台 Plasticity / 代理,
        // 客户端那头的管道永远关不掉(实测: 调用方等 EOF 就一直挂着)
        for h in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
            unsafe {
                let _ = windows::Win32::Foundation::SetHandleInformation(
                    windows::Win32::Foundation::HANDLE(h as isize),
                    windows::Win32::Foundation::HANDLE_FLAG_INHERIT.0,
                    windows::Win32::Foundation::HANDLE_FLAGS(0),
                );
            }
        }
    }
    // 输出写临时文件、只等 node 退出: 它起的 Plasticity / 代理会继承管道句柄, 用 output() 等管道关闭就永远等不到(实测)
    let out_path = std::env::temp_dir().join(format!("pla-bg-{}.json", std::process::id()));
    let Ok(out_file) = std::fs::File::create(&out_path) else { return err(String::from("cannot create temp file")) };
    cmd.stdout(out_file).stderr(std::process::Stdio::null()).stdin(std::process::Stdio::null());
    match cmd.status() {
        Ok(_) => {
            let s = std::fs::read_to_string(&out_path).unwrap_or_default();
            let _ = std::fs::remove_file(&out_path);
            let line = s.lines().rev().find(|l| l.trim_start().starts_with('{')).unwrap_or("").to_string();
            match serde_json::from_str::<Value>(&line) {
                Ok(v) if v.get("error").is_some() => err(v["error"].as_str().unwrap_or("").to_string()),
                Ok(v) => text(serde_json::to_string_pretty(&v).unwrap_or_default()),
                Err(_) => err(format!("pla-bg.js said: {}", s.trim())),
            }
        }
        Err(e) => err(format!("cannot run node: {e}")),
    }
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio"))
}

/// 连哪个 Plasticity 窗口: pla-ui 在跑就用它吸附的那个, 否则 0(代理挑唯一的那个)。
fn hwnd() -> isize {
    bridge::read_state().map(|s| s.hwnd).unwrap_or(0)
}

/// 连不上才提示 CDP 模式; 垫片报的参数 / 几何错误原样给。
fn cdp_err(e: impl std::fmt::Display) -> Value {
    let m = format!("{e:#}");
    let conn = ["connect", "timeout", "refused", "json/list", "no page", "no ws url"].iter().any(|k| m.to_lowercase().contains(k));
    if conn {
        err(format!("Cannot reach Plasticity over CDP (port {}): {m}. Is Plasticity running in CDP mode (PLAhelper settings → CDP MODE) with a document open? For instance=background, start it first with the background tool.", port()))
    } else {
        err(m)
    }
}

/// 参数对象里只留这些键(不认识的直接丢, 免得原样传进垫片)。
fn pick(a: &Value, keys: &[&str]) -> Value {
    let mut m = serde_json::Map::new();
    for k in keys {
        if let Some(v) = a.get(*k).filter(|v| !v.is_null()) {
            m.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(m)
}

/// H9: BOM 零件(名字 / 编号 / key)→ 模型里它的实体(当前可见的; 按 bom.scan 的零件指纹 key 对)。
fn locate_part(h: isize, part: &str) -> Result<Value, String> {
    let st = state()?;
    let p = bridge::resolve(&st.parts, part)?.clone();
    let scan = rt().block_on(pla_bridge::query::call_once(port(), h, pla_bridge::shim::api::BOM_SCAN, &json!({}))).map_err(|e| format!("{e:#}"))?;
    let line = scan["lines"].as_array().into_iter().flatten().find(|l| l["key"].as_str() == Some(p.key.as_str()));
    let Some(line) = line else {
        return Err(format!(
            "{} {}: not found among the visible solids (hidden solids are not scanned; or the part's geometry changed since the BOM was made — refresh the BOM in PLAhelper)",
            p.pn, p.name
        ));
    };
    let solids: Vec<Value> = line["members"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| json!({ "solid": m["solid"], "name": m["name"], "path": m["path"], "bbox": m["bbox"] }))
        .collect();
    Ok(json!({ "part": { "key": p.key, "pn": p.pn, "name": p.name, "qty": line["qty"] }, "units": scan["units"], "solids": solids }))
}

/// H9: 参数里的 {part: "磁环座"}(数组元素)换成该零件的实体 id(可能多个)。
fn expand_part_refs(h: isize, v: &Value) -> Result<Value, String> {
    Ok(match v {
        Value::Array(items) => {
            let mut out = Vec::new();
            for it in items {
                match it.as_object().filter(|o| o.len() == 1).and_then(|o| o.get("part")).and_then(|p| p.as_str()) {
                    Some(part) => {
                        let r = locate_part(h, part)?;
                        out.extend(r["solids"].as_array().into_iter().flatten().map(|s| s["solid"].clone()));
                    }
                    None => out.push(expand_part_refs(h, it)?),
                }
            }
            Value::Array(out)
        }
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), expand_part_refs(h, x)?))).collect::<Result<_, String>>()?),
        x => x.clone(),
    })
}

/// H14: 本进程里已经备份过的文档(每个文档第一次写之前备份一次)。
static BACKED_UP: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);
/// 一次调用里步骤数 ≥ 这个也备份(大批量改动前)。
const BACKUP_BIG_OPS: usize = 20;
const BACKUP_KEEP: usize = 10;

/// H14: 改模型之前自动备份文档文件(外部反馈: 模型没先备份就批量改、撤销试错, 做完的活全丢)。
/// 规则: 本进程第一次改这个文档 / 一次调用 ≥ BACKUP_BIG_OPS 步 / 撤销 · 回滚之前 → 复制到 %LOCALAPPDATA%\PLAhelper\backups\<文档名>\, 每个文档留最近 BACKUP_KEEP 份。
/// 备份的是磁盘上的文件(上次保存的状态), 没保存的改动不在里面。没存过的新文档没法备份 → 提示。
fn backup_before_write(h: isize, name: &str, a: &Value) -> Option<String> {
    let ops = a["ops"].as_array().map(|x| x.len()).unwrap_or(1);
    let risky = name == "model_transaction";
    let v = rt().block_on(pla_bridge::query::call_once(port(), h, pla_bridge::shim::api::DOC_FILE, &Value::Null)).ok()?;
    let Some(path) = v["path"].as_str().filter(|p| !p.is_empty()) else {
        return Some("backup: not possible — the document has never been saved (save it once so changes can be backed up)".into());
    };
    let first = BACKED_UP.lock().ok().map(|mut g| g.get_or_insert_with(Default::default).insert(path.to_lowercase())).unwrap_or(false);
    if !first && ops < BACKUP_BIG_OPS && !risky {
        return None;
    }
    let src = std::path::Path::new(path);
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let base = std::env::var("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("PLAhelper").join("backups").join(pla_ui::snapshot::sanitize_filename(&stem));
    // 毫秒: 同一秒里连着两次写(大批量 + 回滚)也不会互相覆盖
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let dest = dir.join(format!("{}-{}-{ms}.plasticity", pla_ui::snapshot::sanitize_filename(&stem), pla_ui::parts_lib::today()));
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(src, &dest)) {
        return Some(format!("backup FAILED ({e}) — consider saving a copy by hand before continuing"));
    }
    // 只留最近几份
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "plasticity"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        files.sort_by(|x, y| y.0.cmp(&x.0));
        for (_, p) in files.into_iter().skip(BACKUP_KEEP) {
            let _ = std::fs::remove_file(p);
        }
    }
    Some(format!("backup: {} (the file as last saved; unsaved changes are not in it)", dest.display()))
}

fn call_model_tool(name: &str, a: &Value) -> Option<Value> {
    let writes = matches!(name, "model_exec" | "model_hole" | "model_asset_place" | "model_part_stretch" | "model_part" | "model_build")
        || (name == "model_rename" && a["apply"].as_bool() == Some(true))
        || (name == "model_transaction" && matches!(a["action"].as_str(), Some("undo" | "rollback")));
    let note = if writes {
        PORT.store(if a["instance"].as_str() == Some("background") { BG_PORT } else { FG_PORT }, std::sync::atomic::Ordering::Relaxed);
        backup_before_write(if a["instance"].as_str() == Some("background") { 0 } else { hwnd() }, name, a)
    } else {
        None
    };
    let mut r = call_model_tool_inner(name, a)?;
    if let (Some(n), Some(c)) = (note, r["content"].as_array_mut()) {
        c.insert(0, json!({"type": "text", "text": n}));
    }
    // H15: 写操作失败 → 提醒先核实再决定, 别盲目重试(外部模型重试 move 移了两次)
    if writes && r["isError"] == true {
        if let Some(c) = r["content"].as_array_mut() {
            c.push(json!({"type": "text", "text": "Do not retry blindly: the change may have been applied or rolled back. Check with model_state (and model_transaction state) first."}));
        }
    }
    // H9: "找不到实体 X" 而 X 其实是 BOM 零件名 → 提示怎么引用
    if r["isError"] == true {
        let t = r["content"][0]["text"].as_str().unwrap_or("").to_string();
        let cap = ["no solid named \\\"", "solid not found: \\\"", "no solid named \"", "solid not found: \""].iter().find_map(|pre| {
            t.find(pre).map(|i| t[i + pre.len()..].split(['"', '\\']).next().unwrap_or("").to_string())
        });
        if let (Some(x), Ok(st)) = (cap.filter(|x| !x.is_empty()), state()) {
            if bridge::resolve(&st.parts, &x).is_ok() {
                return Some(err(format!("{t}\n\"{x}\" is a BOM part name, not a solid name: use {{\"part\": \"{x}\"}} in of / solids, or model_locate {{part}} to get its solid ids.")));
            }
        }
    }
    Some(r)
}

fn call_model_tool_inner(name: &str, a: &Value) -> Option<Value> {
    use pla_bridge::shim::api;
    // instance = background → 后台隐藏实例(代理里只有它一个窗口, hwnd 0 = 让代理挑)
    let bg = a["instance"].as_str() == Some("background");
    PORT.store(if bg { BG_PORT } else { FG_PORT }, std::sync::atomic::Ordering::Relaxed);
    let h = if bg { 0 } else { hwnd() };
    if name == "background" {
        return Some(background_tool(a));
    }
    if DOC_TOOLS.contains(&name) {
        return Some(doc_tool(name, a));
    }
    let json_text = |v: &Value| text(serde_json::to_string_pretty(v).unwrap_or_default());
    if name == "model_locate" {
        return Some(match locate_part(h, a["part"].as_str().unwrap_or("")) {
            Ok(v) => json_text(&v),
            Err(e) => err(e),
        });
    }
    // H9: {part: "…"} 引用 → 实体 id(只在出现时才扫 BOM)
    let expanded;
    let a = if a.to_string().contains("\"part\"") && name.starts_with("model_") {
        expanded = match expand_part_refs(h, a) {
            Ok(v) => v,
            Err(e) => return Some(err(e)),
        };
        &expanded
    } else {
        a
    };
    let call = |api_name: &str, args: Value| match rt().block_on(pla_bridge::query::call_once(port(), h, api_name, &args)) {
        Ok(v) if v.get("err").is_some() => err(v["err"].to_string()),
        Ok(v) => json_text(&v),
        Err(e) => cdp_err(e),
    };
    Some(match name {
        "model_state" => {
            let mut args = pick(a, &["detail", "of", "surface", "curve", "normal", "angleTol", "near", "tol", "units", "limit", "name", "folder", "inBox", "solidLimit", "offset"]);
            // H12: 概览默认只列 50 个实体(404 个实体全列约 100 KB); 回包带 solidsTotal / more, 用 offset 翻页或用过滤
            if args.get("solidLimit").is_none() && args.get("of").is_none() {
                args["solidLimit"] = json!(50);
            }
            match rt().block_on(pla_bridge::query::state_once(port(), h, &args)) {
                Ok(v) => json_text(&v),
                Err(e) => cdp_err(e),
            }
        }
        "model_outline" => call(api::OUTLINE_READ, pick(a, &["kinds"])),
        "model_rename" => {
            let spec = pick(a, &["solids", "folders", "items", "name", "pattern", "start", "sort", "find", "replace", "regex", "dedupe"]);
            if !a["apply"].as_bool().unwrap_or(false) {
                call(api::RENAME_PLAN, spec)
            } else {
                let mut op = spec;
                op["op"] = json!("rename");
                match rt().block_on(pla_bridge::exec::run_once(port(), h, &json!({ "atomic": true, "ops": [op] }))) {
                    Ok(v) => {
                        let (ok, msg) = pla_bridge::exec::summary(&v);
                        if ok { text(msg) } else { err(msg) }
                    }
                    Err(e) => err(&format!("{e:#}")),
                }
            }
        }
        "model_snaps" => call(api::GEO_SNAPS, pick(a, &["of", "kinds", "near", "tol", "units", "limit"])),
        "model_measure" => call(api::GEO_MEASURE, pick(a, &["op", "a", "b", "of", "faces", "units"])),
        "model_view" => {
            let mut args = pick(a, &["view", "of", "isolate"]);
            if let Some(w) = a["width"].as_u64() {
                args["maxWidth"] = json!(w);
            }
            match rt().block_on(pla_bridge::query::view_png_once(port(), h, &args)) {
                Ok((png, meta)) => json!({"content": [{"type": "image", "data": b64(&png), "mimeType": "image/png"}, {"type": "text", "text": meta.to_string()}]}),
                Err(e) => cdp_err(e),
            }
        }
        "model_exec" => {
            let mut script = pick(a, &["ops", "units"]);
            script["atomic"] = json!(a["atomic"].as_bool().unwrap_or(true));
            match rt().block_on(pla_bridge::exec::run_once(port(), h, &script)) {
                Ok(v) => {
                    let (ok, msg) = pla_bridge::exec::summary(&v);
                    let mut r = json_text(&v);
                    r["content"].as_array_mut().map(|c| c.insert(0, json!({"type": "text", "text": msg})));
                    if !ok {
                        r["isError"] = json!(true);
                    }
                    r
                }
                Err(e) => cdp_err(e),
            }
        }
        "model_part" => {
            let q: pla_ui::fasteners::PartReq = match serde_json::from_value(a.clone()) {
                Ok(q) => q,
                Err(e) => return Some(err(format!("bad arguments: {e}"))),
            };
            let x = match pla_ui::fasteners::expand(&q) {
                Ok(x) => x,
                Err(e) => return Some(err(e)),
            };
            let script = json!({"ops": x.ops, "atomic": true});
            match rt().block_on(pla_bridge::exec::run_once(port(), h, &script)) {
                Ok(v) => {
                    let (ok, msg) = pla_bridge::exec::summary(&v);
                    let part = v["results"].as_array().and_then(|r| r.last()).map(|r| r["items"].clone()).unwrap_or(Value::Null);
                    let mut r = json_text(&json!({"part": part, "spec": x.spec, "standard": x.text, "steps": v}));
                    r["content"].as_array_mut().map(|c| c.insert(0, json!({"type": "text", "text": format!("{} — {msg}", x.text)})));
                    if !ok {
                        r["isError"] = json!(true);
                    }
                    r
                }
                Err(e) => cdp_err(e),
            }
        }
        "model_assets" => call(api::ASSET_LIST, pick(a, &["pack", "units"])),
        "model_asset_place" => call(api::ASSET_PLACE, pick(a, &["asset", "pack", "at", "normal", "rotate", "units"])),
        "model_part_stretch" => call(api::PART_STRETCH, pick(a, &["solid", "axis", "delta", "zone", "units"])),
        "model_asset_library" => {
            let register = |paths: Vec<String>| rt().block_on(pla_bridge::query::call_once(port(), h, api::ASSET_REGISTER, &json!({ "paths": paths })));
            match a["action"].as_str().unwrap_or("series") {
                "series" => {
                    let dir = pla_ui::asset_lib::build_dir();
                    let list: Vec<Value> = pla_ui::asset_lib::series()
                        .into_iter()
                        .map(|(id, code, zh, en)| {
                            let file = pla_ui::asset_lib::pack_file(id).unwrap_or_default();
                            json!({ "series": id, "code": code, "name": zh, "en": en, "built": dir.join(&file).is_file(), "pack": file })
                        })
                        .collect();
                    json_text(&json!({ "dir": dir.display().to_string(), "series": list }))
                }
                "install" => match pla_ui::asset_lib::install() {
                    Ok(ps) if ps.is_empty() => err(String::from("no packs built yet - build a series first")),
                    Ok(ps) => match register(ps.iter().map(|p| p.display().to_string()).collect()) {
                        Ok(v) => json_text(&json!({ "registered": ps.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(), "packs": v["packs"] })),
                        Err(e) => cdp_err(e),
                    },
                    Err(e) => err(e),
                },
                "build" => {
                    let id = a["series"].as_str().unwrap_or("");
                    let sizes: Vec<f64> = a["sizes"].as_array().map(|s| s.iter().filter_map(|x| x.as_f64().or_else(|| x.as_str().and_then(|t| t.trim_start_matches(['M', 'm']).parse().ok()))).collect()).unwrap_or_default();
                    let (Some(file), Ok(items)) = (pla_ui::asset_lib::pack_file(id), pla_ui::asset_lib::build_items(id, &sizes)) else {
                        return Some(err(pla_ui::asset_lib::build_items(id, &sizes).err().unwrap_or_else(|| format!("unknown series {id}"))));
                    };
                    let path = pla_ui::asset_lib::build_dir().join(file).display().to_string();
                    match rt().block_on(pla_bridge::query::build_pack_once(port(), h, &items, &path)) {
                        Ok(v) => {
                            let reg: Result<Value, String> = pla_ui::asset_lib::install().and_then(|ps| register(ps.iter().map(|p| p.display().to_string()).collect()).map_err(|e| e.to_string()));
                            json_text(&json!({ "built": v, "registered": reg.is_ok(), "registerError": reg.err() }))
                        }
                        Err(e) => cdp_err(e),
                    }
                }
                // S1: 嘉立创标准件(stdlib/manifest.json)→ 每系列一个 pack(stdlib/packs, 不进仓库)→ 装进 asset-packs 并登记。只在后台实例。
                "build_stdlib" => {
                    if port() != BG_PORT {
                        return Some(err("build_stdlib imports STEP files and runs in the background instance only (instance: \"background\")"));
                    }
                    let Some(root) = pla_ui::stdlib_assets::root() else {
                        return Some(err("stdlib folder not found (<PLAHelper>/stdlib/manifest.json, or set STDLIB_DIR)"));
                    };
                    let only: Vec<String> = a["series"].as_array().map(|s| s.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                    let packs = match pla_ui::stdlib_assets::packs_from_manifest(&root, &only) {
                        Ok(p) if p.is_empty() => return Some(err("no downloaded parts match")),
                        Ok(p) => p,
                        Err(e) => return Some(err(e)),
                    };
                    let dir = pla_ui::stdlib_assets::pack_dir(&root);
                    let plan: &pla_bridge::cdp::ImportPlan = &pla_ui::stdlib_assets::plan;
                    let mut done = Vec::new();
                    let mut failed = Vec::new();
                    for (series, file, items) in &packs {
                        let path = dir.join(file).display().to_string();
                        match rt().block_on(pla_bridge::query::build_pack_import_once(port(), h, items, &path, plan)) {
                            Ok(v) => done.push(json!({ "series": series, "pack": path, "assets": v["assets"] })),
                            Err(e) => failed.push(json!({ "series": series, "error": format!("{e:#}") })),
                        }
                    }
                    let inst = pla_ui::asset_lib::installed_dir();
                    let reg: Result<Value, String> = pla_ui::asset_lib::install_from(&dir, &inst).and_then(|ps| register(ps.iter().map(|p| p.display().to_string()).collect()).map_err(|e| e.to_string()));
                    let mut r = json_text(&json!({ "built": done, "failed": failed, "dir": dir.display().to_string(), "registered": reg.is_ok(), "registerError": reg.err() }));
                    if !failed.is_empty() {
                        r["isError"] = json!(done.is_empty());
                    }
                    r
                }
                x => err(format!("unknown action {x} (series / build / install / build_stdlib)")),
            }
        }
        "model_build" => match build_spec(h, a) {
            Ok(v) => json_text(&v),
            Err(e) => err(e),
        },
        "model_hole" => match hole_from_table(a) {
            Ok(a) if a["d"].is_number() => call(api::HOLE_MAKE, pick(&a, &["face", "type", "d", "depth", "cbD", "cbDepth", "cskD", "tapD", "at", "offset", "points", "slots", "tapAt", "stack", "units"])),
            Ok(_) => err("model_hole needs d or size"),
            Err(e) => err(e),
        },
        "model_transaction" => match a["action"].as_str().unwrap_or("") {
            "begin" => call(api::HIST_BEGIN, Value::Null),
            "commit" => call(api::HIST_COMMIT, Value::Null),
            "rollback" => call(api::HIST_ROLLBACK, Value::Null),
            "undo" => call(api::HIST_UNDO, json!({"steps": a["steps"].as_u64().unwrap_or(1)})),
            "state" => call(api::HIST_STATE, Value::Null),
            x => err(format!("unknown action {x}")),
        },
        _ => return None,
    })
}

fn text(t: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": t.into()}]})
}

fn err(t: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": t.into()}], "isError": true})
}

/// pla-ui 的状态; 零件清单空(还没扫过 BOM)→ 让它扫一次(只读), 最多等 30 s。
fn state() -> Result<bridge::State, String> {
    let st = bridge::read_state()?;
    if !st.parts.is_empty() {
        return Ok(st);
    }
    bridge::call(&json!({"op": "scan"}), Duration::from_secs(10))?;
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(500));
        let s = bridge::read_state()?;
        if !s.parts.is_empty() {
            return Ok(s);
        }
    }
    Ok(bridge::read_state()?)
}

fn sheets(st: &bridge::State) -> drawing::Sheets {
    drawing::load_in(std::path::Path::new(&st.drawings_dir))
}

fn status_of(sh: &drawing::Sheets, key: &str) -> String {
    match sh.get(key) {
        Some(s) if s.locked() => "uploaded (locked)".into(),
        Some(s) if s.model_changed => "model changed, redraw".into(),
        Some(s) if !s.compiled.is_empty() => format!("drawn {}", s.compiled),
        _ => "not drawn".into(),
    }
}

fn resolve_many(st: &bridge::State, qs: &[String]) -> Result<Vec<PartInfo>, String> {
    qs.iter().map(|q| bridge::resolve(&st.parts, q).cloned()).collect()
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

fn call_tool(name: &str, a: &Value) -> Value {
    // 建模工具不需要 pla-ui(直接连 Plasticity)
    if let Some(r) = call_model_tool(name, a) {
        return r;
    }
    let st = match state() {
        Ok(s) => s,
        Err(e) => return err(e),
    };
    let ask = |req: Value, secs: u64| bridge::call(&req, Duration::from_secs(secs));
    match name {
        "status" => text(
            json!({"document": st.doc_key, "parts": st.parts.len(), "selected": st.selected, "drawing_now": st.drawing, "queued": st.queued, "drawings_dir": st.drawings_dir}).to_string(),
        ),
        "list_parts" => {
            let sh = sheets(&st);
            let rows: Vec<Value> = st
                .parts
                .iter()
                .map(|p| json!({"key": p.key, "pn": p.pn, "name": p.name, "qty": p.qty, "material": p.material, "supplier": p.supplier, "bought_or_standard": p.bought, "drawing": status_of(&sh, &p.key)}))
                .collect();
            text(serde_json::to_string_pretty(&rows).unwrap_or_default())
        }
        "get_drawing" | "show_part" => {
            let p = match bridge::resolve(&st.parts, a["part"].as_str().unwrap_or("")) {
                Ok(p) => p.clone(),
                Err(e) => return err(e),
            };
            if name == "show_part" {
                return match ask(json!({"op": "show", "key": p.key}), 10) {
                    Ok(v) if v["ok"] == true => text(format!("Opened {} {} in PLAhelper.", p.pn, p.name)),
                    Ok(v) => err(v["error"].as_str().unwrap_or("failed").to_string()),
                    Err(e) => err(e),
                };
            }
            let sh = sheets(&st);
            let dir = std::path::Path::new(&st.drawings_dir);
            let Some(s) = sh.get(&p.key) else {
                return text(format!("{} {}: no drawing yet. Use draw to create it.", p.pn, p.name));
            };
            let rep = drawing::load_report(dir, s);
            let mut title = std::collections::BTreeMap::new();
            for (k, v) in [("pn", &p.pn), ("name", &p.name), ("material", &p.material)] {
                if !v.is_empty() {
                    title.insert(k.to_string(), v.clone());
                }
            }
            title.insert("qty".into(), p.qty.to_string());
            let mut out = draw_agent::context(s, rep.as_ref(), &title, s.locked());
            out.push_str(&format!("\n[Status] {}\n[PDF] {}", status_of(&sh, &p.key), drawing::file(dir, s, "pdf").display()));
            if let Some(r) = &rep {
                let stale = drawing::stale_refs(s, r);
                if !stale.is_empty() {
                    out.push_str(&format!("\n[Stale corrections - names not in the current report] {}", stale.join(", ")));
                }
            }
            let mut content = vec![json!({"type": "text", "text": out})];
            let png = s
                .uploaded
                .as_ref()
                .filter(|u| u.locked && !u.pages.is_empty())
                .map(|u| dir.join(&u.pages[0].png))
                .unwrap_or_else(|| drawing::file(dir, s, "png"));
            if let Ok(b) = std::fs::read(&png) {
                content.push(json!({"type": "image", "data": b64(&b), "mimeType": "image/png"}));
            }
            json!({"content": content})
        }
        "apply_drawing_changes" => {
            let qs: Vec<String> = serde_json::from_value(a["parts"].clone()).unwrap_or_default();
            let parts = match resolve_many(&st, &qs) {
                Ok(p) if !p.is_empty() => p,
                Ok(_) => return err("parts is empty"),
                Err(e) => return err(e),
            };
            let mut patch = a.clone();
            if let Some(o) = patch.as_object_mut() {
                o.remove("parts");
                o.remove("redraw");
            }
            if let Err(e) = serde_json::from_value::<draw_agent::Patch>(patch.clone()) {
                return err(format!("invalid patch: {e}"));
            }
            match ask(json!({"op": "apply", "keys": parts.iter().map(|p| &p.key).collect::<Vec<_>>(), "patch": patch, "redraw": a["redraw"].as_bool().unwrap_or(false)}), 20) {
                Ok(v) => text(serde_json::to_string_pretty(&v["results"]).unwrap_or_default()),
                Err(e) => err(e),
            }
        }
        "draw" => {
            let qs: Vec<String> = serde_json::from_value(a["parts"].clone()).unwrap_or_default();
            let sh = sheets(&st);
            let keys: Vec<String> = if qs.iter().any(|q| q == "undrawn") {
                st.parts.iter().filter(|p| !p.bought && sh.get(&p.key).map_or(true, |s| !s.locked() && (s.compiled.is_empty() || s.model_changed))).map(|p| p.key.clone()).collect()
            } else {
                match resolve_many(&st, &qs) {
                    Ok(p) => p.into_iter().map(|p| p.key).collect(),
                    Err(e) => return err(e),
                }
            };
            if keys.is_empty() {
                return text("Nothing to draw.");
            }
            let dir = std::path::PathBuf::from(&st.drawings_dir);
            let step_only = a["step_only"].as_bool().unwrap_or(false);
            let ext = if step_only { "step" } else { "report.json" };
            let before: Vec<Option<std::time::SystemTime>> = keys.iter().map(|k| out_mtime(&dir, &sh, k, ext)).collect();
            let r = match ask(json!({"op": "draw", "keys": keys, "export": a["export"].as_bool().unwrap_or(false), "step_only": step_only}), 20) {
                Ok(v) => v,
                Err(e) => return err(e),
            };
            if r["ok"] != true {
                return err(r["error"].as_str().unwrap_or("failed").to_string());
            }
            if r["waiting_save"] == true {
                return text(format!(
                    "Queued {} item(s), but the document is not saved yet (PLAhelper cannot find its file, and drawings / STEP go into the .pla folder next to it). PLAhelper is showing the user a dialog asking them to save in Plasticity; the queue starts by itself once the file is saved. Tell the user. Skipped: {}",
                    keys.len(),
                    r["skipped"]
                ));
            }
            let wait = a["wait_seconds"].as_u64().unwrap_or(0).min(600);
            let t0 = std::time::Instant::now();
            let done = loop {
                let sh2 = drawing::load_in(&dir);
                let done: Vec<String> = keys.iter().zip(&before).filter(|(k, b)| out_mtime(&dir, &sh2, k, ext) != **b).map(|(k, _)| k.clone()).collect();
                if done.len() == keys.len() || t0.elapsed().as_secs() >= wait {
                    break done;
                }
                std::thread::sleep(Duration::from_secs(2));
            };
            text(format!(
                "Queued {} sheet(s); {} finished{}. Skipped: {}",
                keys.len(),
                done.len(),
                if done.len() < keys.len() { " (the rest are still compiling; call get_drawing later)" } else { "" },
                r["skipped"]
            ))
        }
        "list_rules" => {
            let p = drawing::Prefs::load();
            text(if p.agent_rules.is_empty() { "(no rules yet)".to_string() } else { p.agent_rules.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n") })
        }
        "remember_rule" => match ask(json!({"op": "rule", "rule": a["rule"]}), 10) {
            Ok(v) if v["ok"] == true => text("Saved."),
            Ok(v) => err(v["error"].as_str().unwrap_or("failed").to_string()),
            Err(e) => err(e),
        },
        _ => err(format!("unknown tool {name}")),
    }
}

// ---------------------------------------------------------------- A7 / A8: 按规格建模(逐特征执行 + 语义引用 + 验收 + 回滚 + 存档)

fn shim(h: isize, name: &str, args: Value) -> Result<Value, String> {
    let v = rt().block_on(pla_bridge::query::call_once(port(), h, name, &args)).map_err(|e| format!("{e:#}"))?;
    if let Some(e) = v.get("err") {
        return Err(e.to_string());
    }
    Ok(v)
}

fn specs_dir(doc_key: &str) -> std::path::PathBuf {
    pla_ui::dims::STORE.dir(doc_key).join("specs")
}

fn build_spec(h: isize, a: &Value) -> Result<Value, String> {
    use pla_bridge::shim::api;
    use pla_ui::spec::{self, Action, Params, State};
    let sp: spec::Spec = serde_json::from_value(a["spec"].clone()).map_err(|e| format!("bad spec: {e}"))?;
    if sp.name.trim().is_empty() || sp.features.is_empty() {
        return Err("spec needs a name and at least one feature".into());
    }
    let safe: String = sp.name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let doc = bridge::read_state().ok().map(|s| s.doc_key);
    let dir = doc.as_deref().map(specs_dir);
    let units = sp.units.clone();
    let with_units = |mut v: Value| {
        if let Some(u) = &units {
            v["units"] = json!(u);
        }
        v
    };
    // replace: 上一次按这份规格建的东西还在撤销栈顶 → 先撤掉
    if a["replace"].as_bool() == Some(true) {
        let map: Option<Value> = dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(format!("{safe}.map.json"))).ok()).and_then(|t| serde_json::from_str(&t).ok());
        if let Some(m) = map {
            let (s0, s1) = (m["undo_start"].as_u64().unwrap_or(0), m["undo_end"].as_u64().unwrap_or(0));
            let now = shim(h, api::HIST_STATE, Value::Null)?["undo"].as_u64().unwrap_or(0);
            if now != s1 {
                return Err(format!("replace: the previous build of {} ended at undo depth {s1}, now {now} - something else happened since; undo it yourself or build without replace", sp.name));
            }
            if s1 > s0 {
                shim(h, api::HIST_UNDO, json!({"steps": s1 - s0}))?;
            }
        }
    }
    let start = shim(h, api::HIST_BEGIN, Value::Null)?["depth"].as_u64().unwrap_or(0);
    let p = Params::new(&sp.params);
    let mut st = State::default();
    let mut log: Vec<Value> = Vec::new();
    let query = |st: &State, detail: &str| -> Result<Value, String> {
        let of: Vec<i64> = st.bodies.values().copied().collect();
        if of.is_empty() {
            return Ok(json!({}));
        }
        shim(h, api::GEO_QUERY, with_units(json!({"detail": detail, "of": of})))
    };
    let fail = |msg: String| -> Result<Value, String> {
        let rb = shim(h, api::HIST_ROLLBACK, Value::Null).map(|v| format!("rolled back {} step(s)", v["undone"])).unwrap_or_else(|e| format!("ROLLBACK FAILED: {e}"));
        Err(format!("{msg} — {rb}"))
    };
    let mut last_body = String::new();
    for f in &sp.features {
        let fid = f["id"].as_str().unwrap_or("?").to_string();
        let ty = f["type"].as_str().unwrap_or("");
        let geo = if matches!(ty, "fillet" | "chamfer") {
            match query(&st, "all") {
                Ok(g) => g,
                Err(e) => return fail(format!("{fid}: query failed: {e}")),
            }
        } else {
            json!({})
        };
        let c = match spec::compile(f, &p, &st, &geo) {
            Ok(c) => c,
            Err(e) => return fail(e),
        };
        st.features.insert(fid.clone(), (c.body.clone(), c.bbox));
        for act in c.actions {
            match act {
                Action::Exec { ops, body } => {
                    let script = with_units(json!({"ops": ops}));
                    let v = match rt().block_on(pla_bridge::exec::run_once(port(), h, &script)) {
                        Ok(v) => v,
                        Err(e) => return fail(format!("{fid}: {e:#}")),
                    };
                    if !v["failed"].is_null() {
                        return fail(format!("{fid}: {}", v["failed"]["err"]));
                    }
                    let solid = v["results"].as_array().and_then(|r| r.last()).and_then(|r| r["items"].as_array()).and_then(|i| i.last()).and_then(|i| i["id"].as_i64());
                    match solid {
                        Some(s) => {
                            st.bodies.insert(body.clone(), s);
                        }
                        None => return fail(format!("{fid}: the step produced no solid")),
                    }
                    log.push(json!({"feature": fid, "ops": ops, "solid": solid}));
                    last_body = body;
                }
                Action::Hole { face, mut args } => {
                    let geo = match query(&st, "faces") {
                        Ok(g) => g,
                        Err(e) => return fail(format!("{fid}: query failed: {e}")),
                    };
                    let (face_id, body) = match spec::resolve_face(&face, &st, &geo) {
                        Ok(x) => x,
                        Err(e) => return fail(format!("{fid}: {e}")),
                    };
                    args["face"] = json!(face_id);
                    let v = match shim(h, api::HOLE_MAKE, with_units(args.clone())) {
                        Ok(v) => v,
                        Err(e) => return fail(format!("{fid}: hole failed: {e}")),
                    };
                    if let Some(new) = v["solids"].as_object().and_then(|m| m.values().last()).and_then(|x| x.as_i64()) {
                        st.bodies.insert(body.clone(), new);
                    }
                    log.push(json!({"feature": fid, "hole": args}));
                    last_body = body;
                }
            }
        }
    }
    // 验收
    let geo = match query(&st, "faces") {
        Ok(g) => g,
        Err(e) => return fail(format!("checks: query failed: {e}")),
    };
    let mass = |solid: i64| -> Option<f64> { shim(h, api::GEO_MEASURE, with_units(json!({"op": "mass", "of": [solid]}))).ok().and_then(|v| v["solids"][0]["volume"].as_f64()) };
    let fails = spec::check(&sp.checks, &p, &st, &geo, &mass, &last_body);
    if !fails.is_empty() {
        return fail(format!("checks failed: {}", fails.join("; ")));
    }
    shim(h, api::HIST_COMMIT, Value::Null)?;
    let end = shim(h, api::HIST_STATE, Value::Null)?["undo"].as_u64().unwrap_or(0);
    let map = json!({"name": sp.name, "bodies": st.bodies, "features": st.features, "undo_start": start, "undo_end": end, "date": pla_ui::parts_lib::today()});
    let mut saved = Value::Null;
    if let Some(d) = &dir {
        let _ = std::fs::create_dir_all(d);
        let w = |n: &str, v: &Value| std::fs::write(d.join(n), serde_json::to_vec_pretty(v).unwrap_or_default());
        let ok = w(&format!("{safe}.spec.json"), &serde_json::to_value(&sp).unwrap_or_default()).is_ok() && w(&format!("{safe}.map.json"), &map).is_ok();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join(format!("{safe}.log.jsonl"))) {
            use std::io::Write;
            let _ = writeln!(f, "{}", json!({"date": pla_ui::parts_lib::today(), "steps": log, "map": map}));
        }
        saved = json!(if ok { d.display().to_string() } else { "save failed".into() });
    }
    Ok(json!({"built": sp.name, "bodies": st.bodies, "steps": end.saturating_sub(start), "checks": format!("{} passed", sp.checks.len()), "saved": saved}))
}

/// 一张图的产物(report.json = 出完了; step = 导出完了)的修改时间。
fn out_mtime(dir: &std::path::Path, sh: &drawing::Sheets, key: &str, ext: &str) -> Option<std::time::SystemTime> {
    let s = sh.get(key)?;
    std::fs::metadata(dir.join(format!("{}.{ext}", s.base))).and_then(|m| m.modified()).ok()
}

fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let result = match method {
        "initialize" => {
            let want = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let v = if SUPPORTED.contains(&want) { want } else { SUPPORTED[0] };
            json!({"protocolVersion": v, "capabilities": {"tools": {}}, "serverInfo": {"name": "plahelper", "version": env!("CARGO_PKG_VERSION")},
                   "instructions": INSTRUCTIONS})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => call_tool(msg["params"]["name"].as_str().unwrap_or(""), &msg["params"]["arguments"]),
        _ if id.is_none() => return None, // 通知(notifications/initialized 等)不回
        _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})),
    };
    id.map(|id| json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}')) {
            Ok(m) => handle(&m),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = reply {
            let _ = writeln!(out, "{r}");
            let _ = out.flush();
        }
    }
}

// ---------------------------------------------------------------- 文档作业(前台 / 后台; 用户 2026-11-18: 用语言描述就能完成任务 —— BOM 读改、出图、外发包、配置、尺寸)
// doc = "foreground"(默认, 用户正在用的文档)/ "background"(后台实例里开着的已保存文档)。
// 后台: 每次先确认前台没开同名文档(同名就报警拒绝)。逻辑与 pla-ui 共用 pla_ui::doc_jobs; 数据写进该文档的 .pla/… 存档,
// pla-ui 按修改时间重读 BOM 填写 / 供应商, 所以前台改了界面里马上看得到。

/// 后台实例的状态文件(pla-bg.js 写)。
fn bg_state() -> Value {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let p = std::path::Path::new(&base).join("PLAhelper").join("bg-plasticity").join("state.json");
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn doc_stem(p: &str) -> String {
    let b = std::path::Path::new(p).file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let b = b.trim_start_matches('*').trim();
    let lower = b.to_lowercase();
    lower.strip_suffix(".plasticity").unwrap_or(&lower).trim().to_string()
}

/// 前台 Plasticity 各窗口的标题(前台没开 = 空)。
fn foreground_titles() -> Vec<String> {
    let js = "(() => JSON.stringify(process.mainModule.require('electron').BrowserWindow.getAllWindows().map((w) => w.getTitle())))()";
    match rt().block_on(pla_bridge::export::main_eval_once(pla_bridge::export::INSPECT_PORT, js)) {
        Ok(v) => serde_json::from_str::<Vec<String>>(v.as_str().unwrap_or("[]")).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn title_key(t: &str) -> String {
    let base = t.split(" - ").next().unwrap_or(t).trim().trim_start_matches('*').trim();
    base.strip_suffix(".plasticity").unwrap_or(base).to_string()
}

/// 作业对象。
struct Doc {
    key: String,
    port: u16,
    hwnd: isize,
    bg: bool,
    label: String,
}

/// 后台文档: (doc_key, 路径)。没开文档 / 前台开着同名 → 错误(后者是报警)。
fn bg_doc() -> Result<(String, std::path::PathBuf), String> {
    let st = bg_state();
    let Some(doc) = st["doc"].as_str().filter(|d| !d.is_empty()) else {
        return Err("the background instance has no saved document open - background {action: open, doc} (or start with doc) first".into());
    };
    let js = "(() => { const e = process.mainModule.require('electron'); return JSON.stringify((e.BaseWindow || e.BrowserWindow).getAllWindows().filter((w) => w.webContents).map((w) => w.webContents.getTitle())); })()";
    let titles: Vec<String> = rt()
        .block_on(pla_bridge::export::main_eval_once(pla_bridge::export::inspect_port_for(BG_PORT), js))
        .ok()
        .and_then(|v| serde_json::from_str(v.as_str().unwrap_or("[]")).ok())
        .ok_or("the background instance is not running - background {action: start} first")?;
    let stem = doc_stem(doc);
    if !titles.iter().any(|t| doc_stem(&title_key(t)) == stem) {
        return Err(format!("the background instance no longer shows {doc} (titles: {titles:?}) - open it again"));
    }
    if foreground_titles().iter().any(|t| doc_stem(&title_key(t)) == stem) {
        return Err(format!(
            "REFUSED: \"{}\" is also open in your foreground Plasticity - background jobs must not work on a document that is open in the foreground (both would write the same files). Close it in the foreground first. / 拒绝执行: 前台 Plasticity 也开着这个文档, 后台不能同时处理同一个文档。请先在前台关掉它。",
            std::path::Path::new(doc).file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default()
        ));
    }
    let key = std::path::Path::new(doc).file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let path = std::path::PathBuf::from(doc);
    pla_ui::snapshot::pin_doc_path(&key, &path);
    Ok((key, path))
}

fn doc_target(a: &Value) -> Result<Doc, String> {
    if a["doc"].as_str() == Some("background") {
        let (key, path) = bg_doc()?;
        return Ok(Doc { key, port: BG_PORT, hwnd: 0, bg: true, label: path.display().to_string() });
    }
    // 前台: pla-ui 在跑就用它绑定的文档 / 窗口; 否则看前台窗口标题
    if let Ok(st) = bridge::read_state() {
        if !st.doc_key.is_empty() && st.doc_key != "untitled" && bridge::now().saturating_sub(st.ts) < 30 {
            return Ok(Doc { label: st.doc_key.clone(), key: st.doc_key, port: FG_PORT, hwnd: st.hwnd, bg: false });
        }
    }
    let titles: Vec<String> = foreground_titles().into_iter().filter(|t| !matches!(doc_stem(&title_key(t)).as_str(), "" | "untitled" | "plasticity")).collect();
    match titles.as_slice() {
        [] => Err("no saved document open in the foreground Plasticity (or it is not running in CDP mode)".into()),
        [t] => Ok(Doc { key: title_key(t), port: FG_PORT, hwnd: 0, bg: false, label: title_key(t) }),
        _ => Err(format!("several foreground documents are open ({}); start PLAhelper (pla-ui) so it knows which one is current", titles.join(", "))),
    }
}

/// 扫 BOM + 零件身份迁移。scope = 配置名(None = 当前可见)。
fn doc_scan(d: &Doc, scope: Option<&str>) -> Result<(Value, pla_ui::doc_jobs::Migrated), String> {
    let args = match scope {
        None => json!({}),
        Some(cf) => {
            let st = pla_ui::configs::STORE.load(&d.key, cf).ok_or_else(|| format!("configuration {cf} not found for {}", d.key))?;
            json!({ "members": pla_ui::configs::members(&st).into_iter().map(|m| m.0).collect::<Vec<_>>() })
        }
    };
    let scan = rt().block_on(pla_bridge::query::call_once(d.port, d.hwnd, pla_bridge::shim::api::BOM_SCAN, &args)).map_err(|e| format!("BOM scan: {e:#}"))?;
    let m = pla_ui::doc_jobs::identity_migrate(&d.key, &scan)?;
    Ok((scan, m))
}

const DOC_TOOLS: &[&str] = &[
    "bom_table", "bom_edit", "bom_export", "assembly", "draw_parts", "release", "release_history", "suppliers", "configs", "dims", "parts_library",
    "bom_template", "hole_table", "background_bom", "background_draw", "background_release",
    "knowledge_bases", "knowledge_search", "knowledge_get",
];

/// K1 专业知识库(腾讯 ima, 只读)
fn knowledge_tool(name: &str, a: &Value) -> Result<Value, String> {
    use pla_ui::knowledge as k;
    let list = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(xs) => xs.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            _ => vec![],
        }
    };
    match name {
        "knowledge_bases" => {
            let all = k::bases(a["query"].as_str().unwrap_or(""))?;
            let default: Vec<Value> = k::pick_bases(&all, &[]).iter().map(|b| b["name"].clone()).collect();
            Ok(json!({"bases": all, "searched_by_default": default}))
        }
        "knowledge_search" => k::search(a["query"].as_str().unwrap_or(""), &list(&a["kb"]), a["limit"].as_u64().unwrap_or(30) as usize),
        "knowledge_get" => k::get(a["media_id"].as_str().unwrap_or("")),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn doc_tool(name: &str, a: &Value) -> Value {
    let r = (|| -> Result<Value, String> {
        // 旧名字 = 后台
        let (name, a) = match name.strip_prefix("background_") {
            Some(rest) => {
                let mut a2 = a.clone();
                a2["doc"] = json!("background");
                (match rest { "bom" => "bom_export", "draw" => "draw_parts", x => x }.to_string(), a2)
            }
            None => (name.to_string(), a.clone()),
        };
        if name == "suppliers" {
            return suppliers_tool(&a);
        }
        if name == "parts_library" {
            return parts_library_tool(&a);
        }
        if name == "bom_template" {
            return bom_template_tool(&a);
        }
        if name == "hole_table" {
            return hole_table_tool(&a);
        }
        if name.starts_with("knowledge_") {
            return knowledge_tool(&name, &a);
        }
        let d = doc_target(&a)?;
        match name.as_str() {
            "bom_table" => bom_table_tool(&d, &a),
            "bom_edit" => bom_edit_tool(&d, &a),
            "bom_export" => bom_export_tool(&d, &a),
            "draw_parts" => draw_tool(&d, &a),
            "release" => release_tool(&d, &a),
            "release_history" => release_history_tool(&d),
            "configs" => configs_tool(&d, &a),
            "dims" => dims_tool(&d, &a),
            "assembly" => assembly_tool(&d, &a),
            x => Err(format!("unknown tool {x}")),
        }
    })();
    match r {
        Ok(v) => text(serde_json::to_string_pretty(&v).unwrap_or_default()),
        Err(e) => err(e),
    }
}

// ---- A1 装配 / 爆炸图

fn asm_step_index(a: &pla_ui::assembly::Assembly, v: &Value) -> Result<usize, String> {
    let n = a.steps.len();
    match v {
        Value::Number(x) => x.as_u64().map(|i| i as usize).filter(|&i| i >= 1 && i <= n).map(|i| i - 1).ok_or_else(|| format!("step {x} out of range 1..{n}")),
        Value::String(s) => a.index_of(s).or_else(|| s.parse::<usize>().ok().filter(|&i| i >= 1 && i <= n).map(|i| i - 1)).ok_or_else(|| format!("no step {s}")),
        _ => Err("step required (1-based index or id)".into()),
    }
}

fn asm_dir(v: &Value) -> Result<[f64; 3], String> {
    if let Some(s) = v.as_str() {
        let s = s.trim().to_uppercase();
        let (sg, ax) = match s.chars().next() {
            Some('-') => (-1.0, &s[1..]),
            Some('+') => (1.0, &s[1..]),
            _ => (1.0, &s[..]),
        };
        let i = match ax {
            "X" => 0,
            "Y" => 1,
            "Z" => 2,
            _ => return Err(format!("bad dir {s} (use +X / -Y / [x,y,z])")),
        };
        let mut d = [0.0; 3];
        d[i] = sg;
        return Ok(d);
    }
    let a = v.as_array().filter(|a| a.len() == 3).ok_or("dir must be \"+Z\" or [x,y,z]")?;
    let d = [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0)];
    let n = pla_ui::assembly::norm(d);
    if n < 1e-9 {
        return Err("dir is zero".into());
    }
    Ok(pla_ui::assembly::scale(d, 1.0 / n))
}

fn asm_json(a: &pla_ui::assembly::Assembly) -> Value {
    use pla_ui::assembly as asm;
    let nums = a.numbers();
    let steps: Vec<Value> = a
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({ "index": i + 1, "step_no": nums[i], "stays_put": nums[i].is_none(), "view": s.view, "id": s.id, "label": s.label(), "title": s.title, "items": s.items, "names": s.names,
                "path": s.path, "path_text": asm::path_text(&s.path), "follows": s.follows.as_ref().and_then(|f| a.index_of(f)).map(|j| j + 1),
                "confirmed": s.confirmed, "trail": s.trail, "manual": s.locked(), "rest": s.rest, "note": s.note,
                "stage": s.stage, "installs_kit": s.kit, "carried_by": s.carrier.as_ref().and_then(|c| a.index_of(c)).map(|j| j + 1),
                "offset_exploded": a.offset_full(i, 0, 1.0).1 })
        })
        .collect();
    json!({ "steps": steps, "explode_scale": a.explode_scale, "trails": a.trails, "only_current_trail": a.only_current_trail, "trails_on_top": a.trails_on_top, "follow_view": a.follow_view, "bom_config": a.bom_config })
}

fn assembly_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    use pla_ui::assembly as asm;
    let call = |api: &'static str, args: &Value| -> Result<Value, String> { rt().block_on(pla_bridge::query::call_once(d.port, d.hwnd, api, args)).map_err(|e| format!("{api}: {e:#}")) };
    let mut data = asm::load(&d.key);
    let action = a["action"].as_str().unwrap_or("get");
    let save = |data: &asm::Assembly| asm::save(&d.key, data);
    match action {
        "get" => Ok(json!({ "doc": d.label, "file": asm::path(&d.key).display().to_string(), "assembly": asm_json(&data) })),
        "plan" => {
            if a["replan_all"].as_bool() == Some(true) {
                for i in 0..data.steps.len() {
                    data.release(i);
                }
            }
            let (scan, _) = doc_scan(d, None)?;
            let geom = call(pla_bridge::shim::api::ASM_GEOM, &json!({}))?;
            let edits = pla_ui::bom_table::load_edits(&d.key);
            let lib = pla_ui::parts_lib::load_in(&pla_ui::parts_lib::dir());
            let (n, kept) = asm::replan(&d.key, &mut data, &scan, &geom, &edits, &lib)?;
            save(&data)?;
            Ok(json!({ "planned": n, "kept_manual": kept, "bound_bom_config": data.bom_config, "assembly": asm_json(&data) }))
        }
        "bind" => {
            // config: BOM 配置名 / "" = 模型视图 / null = 不绑定
            let pick = match &a["config"] {
                Value::Null => None,
                v => Some(v.as_str().ok_or("config is a BOM configuration name, \"\" (model view) or null (unbind)")?.to_string()),
            };
            if let Some(name) = &pick {
                let edits = pla_ui::bom_table::load_edits(&d.key);
                if !name.is_empty() && edits.config_named(name).is_none() {
                    return Err(format!("no BOM configuration {name:?} (configurations: {})", edits.configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
                }
                let (scan, _) = doc_scan(d, None)?;
                let lib = pla_ui::parts_lib::load_in(&pla_ui::parts_lib::dir());
                asm::bind_scope_check(&d.key, &scan, edits.config_named(name))?;
                let tree = pla_ui::bom_table::kit_tree(&scan, &edits, &lib, edits.config_named(name));
                asm::bind_check(&tree)?;
            }
            data.bom_config = pick;
            save(&data)?;
            Ok(json!({ "bound_bom_config": data.bom_config, "note": "run action plan to lay the steps out by levels (deepest kit first)" }))
        }
        "add_step" => {
            let items: Vec<String> = a["items"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
            if items.is_empty() {
                return Err("items required (stable solid ids or g:<group id>)".into());
            }
            let names: Vec<String> = a["names"].as_array().into_iter().flatten().map(|x| x.as_str().unwrap_or("").to_string()).collect();
            let pairs: Vec<(String, String)> = items.iter().enumerate().map(|(i, x)| (x.clone(), names.get(i).cloned().unwrap_or_default())).collect();
            let at = a["at"].as_u64().map(|x| (x as usize).saturating_sub(1));
            let i = data.add_step(pairs, at);
            save(&data)?;
            Ok(json!({ "added": i + 1, "assembly": asm_json(&data) }))
        }
        "set_step" => {
            let i = asm_step_index(&data, &a["step"])?;
            let ids: Vec<String> = data.steps.iter().take(i).map(|s| s.id.clone()).collect();
            let follows = match &a["follows"] {
                Value::Null if a.get("follows").is_some() => Some(None),
                Value::Null => None,
                v => {
                    let j = asm_step_index(&data, v)?;
                    if j >= i {
                        return Err("follows must be an earlier step".into());
                    }
                    Some(Some(ids[j].clone()))
                }
            };
            // view: null = 默认, 标准视角名, "current" = 记下前台现在的视角
            let view = match a.get("view") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(v)) if v == asm::DEFAULT_VIEW => Some(None),
                Some(Value::String(v)) if v == "current" => Some(Some(asm::StepView::custom(call(pla_bridge::shim::api::CAM_POSE, &json!({}))?, data.explode_scale))),
                Some(Value::String(v)) if asm::VIEWS.iter().any(|x| x.0 == v) => Some(Some(asm::StepView::named(v))),
                Some(v) => return Err(format!("bad view {v} (null / iso = default, current, {})", asm::VIEWS.iter().map(|x| x.0).collect::<Vec<_>>().join(", "))),
            };
            let s = &mut data.steps[i];
            if let Some(v) = view {
                s.view = v;
            }
            if let Some(t) = a["title"].as_str() {
                s.title = t.into();
            }
            if let Some(t) = a["note"].as_str() {
                s.note = t.into();
            }
            if let Some(r) = a["rest"].as_array().filter(|r| r.len() == 3) {
                s.rest = [r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(0.0), r[2].as_f64().unwrap_or(0.0)];
            }
            if let Some(b) = a["confirmed"].as_bool() {
                s.confirmed = b;
            }
            if let Some(b) = a["trail"].as_bool() {
                s.trail = b;
            }
            if let Some(f) = follows {
                s.follows = f;
                s.manual = true;
            }
            if let Some(p) = a["path"].as_array() {
                let mut segs = Vec::new();
                for g in p {
                    let dist = g["dist"].as_f64().ok_or("path segment needs dist")?;
                    let mut dir = asm_dir(&g["dir"])?;
                    let mut dist = dist;
                    if dist < 0.0 {
                        dir = asm::scale(dir, -1.0);
                        dist = -dist;
                    }
                    segs.push(asm::Seg { dir, dist, src: asm::SRC_MANUAL.into() });
                }
                s.path = segs;
                s.manual = true;
            }
            if let Some(it) = a["items"].as_array() {
                s.items = it.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                s.names.resize(s.items.len(), String::new());
                s.manual = true;
            }
            data.fix_follows();
            save(&data)?;
            Ok(json!({ "step": i + 1, "assembly": asm_json(&data) }))
        }
        "remove_step" => {
            let i = asm_step_index(&data, &a["step"])?;
            data.remove_step(i);
            save(&data)?;
            Ok(json!({ "removed": i + 1, "assembly": asm_json(&data) }))
        }
        "move_step" => {
            let mut i = asm_step_index(&data, &a["step"])?;
            let to = a["to"].as_u64().map(|x| (x as usize).clamp(1, data.steps.len()) - 1).ok_or("to required (1-based)")?;
            while i != to {
                i = data.move_step(i, to < i);
            }
            save(&data)?;
            Ok(json!({ "moved_to": i + 1, "assembly": asm_json(&data) }))
        }
        "settings" => {
            if let Some(x) = a["explode_scale"].as_f64() {
                data.explode_scale = x.max(0.0);
            }
            if let Some(b) = a["trails"].as_bool() {
                data.trails = b;
            }
            if let Some(b) = a["only_current_trail"].as_bool() {
                data.only_current_trail = b;
            }
            if let Some(b) = a["trails_on_top"].as_bool() {
                data.trails_on_top = b;
            }
            if let Some(b) = a["follow_view"].as_bool() {
                data.follow_view = b;
            }
            save(&data)?;
            Ok(json!({ "assembly": asm_json(&data) }))
        }
        "show" => {
            let cursor = a["cursor"].as_u64().map(|x| x as usize).unwrap_or(0).min(data.steps.len());
            let k = a["scale"].as_f64().unwrap_or(data.explode_scale);
            let args = asm::show_args(&data, &asm::ViewOpts { cursor, k, only_current: data.only_current_trail, ..Default::default() });
            let r = call(pla_bridge::shim::api::ASM_SHOW, &args)?;
            Ok(json!({ "cursor": cursor, "scale": k, "shown": r["shown"], "hidden": r["hidden"], "missing": r["missing"] }))
        }
        "reset" => call(pla_bridge::shim::api::ASM_RESET, &Value::Null),
        "booklet" => {
            if data.steps.is_empty() {
                return Err("no steps".into());
            }
            let tools = pla_ui::drawing::tools_dir().ok_or("tools/drawing (book.ps1) not found")?;
            let dir = asm::book_dir(&d.key);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let plan = asm::book_plan(&data);
            if plan.is_empty() {
                return Err("no step moves anything - give the steps a path first".into());
            }
            let n = plan.len();
            let docname = d.key.rsplit(['/', '\\']).next().unwrap_or("").to_string();
            let mut pages = Vec::new();
            // 每页: 摆零件 → 按步骤的视角 / 默认视角取景 → 截图; 结束后还原第一次取景前的相机
            let mut framed: Option<Value> = None;
            let res = (|| -> Result<(), String> {
                for (i, pg) in plan.iter().enumerate() {
                    // 装配前、装配后各一张
                    let mut shots: [asm::Shot; 2] = Default::default();
                    for (k, s) in shots.iter_mut().enumerate() {
                        let shown = call(pla_bridge::shim::api::ASM_SHOW, &asm::book_show(&data, pg.step, k == 1, 0xf0a020))?;
                        let f = call(pla_bridge::shim::api::CAM_VIEW, &asm::book_cam(&data.steps[pg.step], &shown["bbox"]))?;
                        framed.get_or_insert(f);
                        *s = asm::Shot::from(&call(pla_bridge::shim::api::CAM_THUMBNAIL, &asm::book_shot())?);
                    }
                    let svg = asm::book_page_svg(&docname, i + 1, n, &data, pg, &shots);
                    let p = dir.join(format!("step{:03}.svg", i + 1));
                    std::fs::write(&p, svg).map_err(|e| e.to_string())?;
                    pages.push(p.display().to_string());
                }
                Ok(())
            })();
            let _ = call(pla_bridge::shim::api::ASM_RESET, &Value::Null);
            if let Some(f) = framed {
                let _ = call(pla_bridge::shim::api::CAM_VIEW_RESTORE, &json!({ "prev": f["prev"], "toggled": f["toggled"] }));
            }
            res?;
            let out = asm::book_file(&d.key);
            pla_ui::drawing::book(&tools, &out, &pages)?;
            Ok(json!({ "pdf": out.display().to_string(), "pages": n }))
        }
        "export_step" => asm_export_step(d, &data, a["scale"].as_f64().unwrap_or(1.0)),
        x => Err(format!("unknown action {x}")),
    }
}

/// A1 P5 爆炸 STEP: 文档(最后一次存盘的)复制一份 → 后台实例打开这份副本(绝不打开前台那个文件)→ 零件真的平移 → 导出 STEP。
/// 前台文档和它的文件都不动。
fn asm_export_step(d: &Doc, data: &pla_ui::assembly::Assembly, k: f64) -> Result<Value, String> {
    use pla_ui::assembly as asm;
    if d.bg {
        return Err("export_step works from the foreground document's assembly steps (it opens a copy in the background itself)".into());
    }
    if data.steps.is_empty() {
        return Err("no assembly steps".into());
    }
    let src = pla_ui::snapshot::latest_doc_cached(&d.key).ok_or("the document has not been saved - save it first")?;
    let dir = asm::STORE.dir(&d.key);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = format!("{}-exploded", d.key.rsplit(['/', '\\']).next().unwrap_or("model"));
    // 副本放本机临时目录: 只是工作文件, 不留在文档旁边(常在网盘里, 每次几十 MB)
    let work = std::env::temp_dir().join("PLAhelper-explode");
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let copy = work.join(format!("{stem}.plasticity"));
    std::fs::copy(&src, &copy).map_err(|e| format!("copy {} → {}: {e}", src.display(), copy.display()))?;
    let copy_s = copy.display().to_string();
    let same = |st: &Value| st["doc"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(&copy_s));
    let said = |r: &Value| r["content"][0]["text"].as_str().unwrap_or("").to_string();
    let failed = |r: &Value| r["isError"] == json!(true) || !same(&bg_state());
    let mut r = background_tool(&json!({ "action": "open", "doc": copy_s, "discard": true }));
    if failed(&r) && said(&r).contains("not running") {
        r = background_tool(&json!({ "action": "start", "doc": copy_s }));
    }
    if failed(&r) {
        return Err(format!("后台 Plasticity 没能打开副本 / the background instance could not open the copy: {}", said(&r)));
    }
    let (_, _) = bg_doc()?; // 前台开着同名文档 → 拒绝(副本名不同, 正常不会)
    let call = |api: &'static str, args: &Value| -> Result<Value, String> { rt().block_on(pla_bridge::query::call_once(BG_PORT, 0, api, args)).map_err(|e| format!("{api}: {e:#}")) };
    let scan = call(pla_bridge::shim::api::BOM_SCAN, &json!({}))?;
    let ex = asm::explode_spec(data, &scan, k);
    let moves = ex["moves"].as_array().cloned().unwrap_or_default();
    let ids: Vec<String> = moves.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect();
    let geom = call(pla_bridge::shim::api::ASM_GEOM, &json!({ "ids": ids }))?;
    let vid: std::collections::HashMap<String, Value> = geom["solids"].as_array().into_iter().flatten().filter_map(|s| Some((s["id"].as_str()?.to_string(), s["solid"].clone()))).collect();
    // 同一偏移的一起移(一条命令)
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut missing = 0;
    for m in &moves {
        let Some(v) = m["id"].as_str().and_then(|i| vid.get(i)) else {
            missing += 1;
            continue;
        };
        match groups.iter_mut().find(|g| g.0 == m["offset"]) {
            Some(g) => g.1.push(v.clone()),
            None => groups.push((m["offset"].clone(), vec![v.clone()])),
        }
    }
    let ops: Vec<Value> = groups.iter().map(|(off, s)| json!({ "op": "move", "solids": s, "move": off })).collect();
    if !ops.is_empty() {
        let r = call(pla_bridge::shim::api::CMD_EXEC, &json!({ "ops": ops }))?;
        if !r["failed"].is_null() {
            return Err(format!("move failed in the background copy: {}", r["failed"]));
        }
    }
    let out = dir.join(format!("{stem}.step"));
    rt().block_on(pla_bridge::query::export_step_once(BG_PORT, 0, &out.display().to_string(), &[], Some("AP214"))).map_err(|e| format!("STEP export: {e:#}"))?;
    Ok(json!({ "step": out.display().to_string(), "moved": moves.len() - missing, "not_found": missing, "commands": ops.len(),
        "copy": copy_s, "note": "made from the last SAVED version of the document; the foreground document and its file were not touched" }))
}

// ---- BOM

/// 树形 BOM(组件树 + 配置): cfg = None → 当前配置; Some("") → 模型视图; Some(名字) → 那个配置。
fn tree_json(scan: &Value, st: &pla_ui::doc_jobs::DocState, cfg: Option<&str>) -> Value {
    let name = cfg.map(str::to_string).unwrap_or_else(|| st.edits.active_config.clone());
    let c = st.edits.config_named(&name);
    let (rows, _) = pla_ui::bom_table::build_tree(scan, &st.tpl, &st.edits, &st.lib, c);
    let ni = st.tpl.columns.iter().position(|c| c.source.as_deref() == Some("name"));
    let levels = pla_ui::bom_table::level_numbers(&rows);
    let list: Vec<Value> = rows
        .iter()
        .zip(&levels)
        .map(|(r, lv)| {
            json!({ "level": lv, "row": r.key, "name": ni.map(|i| r.cells[i].clone()), "qty_per_set": r.total, "per_parent": r.per_parent, "parent_kit": r.parent_kit,
                    "kit": r.kit_id, "expandable": r.expandable, "bought_leaf": r.forced_leaf, "manual": r.manual })
        })
        .collect();
    json!({ "config": if c.is_some() { name } else { "(model)".to_string() }, "rows": list })
}

fn table_json(d: &Doc, scan: &Value, st: &pla_ui::doc_jobs::DocState) -> Value {
    let (rows, totals) = pla_ui::bom_table::build(scan, &st.tpl, &st.edits, &st.lib);
    let cols: Vec<Value> = st
        .tpl
        .columns
        .iter()
        .map(|c| json!({ "id": c.id, "header": c.header, "editable": c.source.as_deref() == Some("field") || c.source.is_none() && c.formula.is_none(), "source": c.source, "formula": c.formula, "default": c.default }))
        .collect();
    let parts = pla_ui::doc_jobs::bom_parts(scan, &st.tpl, &st.edits, &st.lib, &st.sheets.purchased);
    let rows_j: Vec<Value> = rows
        .iter()
        .map(|r| {
            let cells: serde_json::Map<String, Value> = st.tpl.columns.iter().zip(&r.cells).map(|(c, v)| (c.id.clone(), json!(v))).collect();
            let over: Vec<&str> = st.tpl.columns.iter().zip(&r.overridden).filter(|(_, o)| **o).map(|(c, _)| c.id.as_str()).collect();
            let sup = pla_ui::release::process_of(&st.edits, &r.key);
            let sh = st.sheets.get(&r.key);
            json!({
                "row": r.key, "manual": r.manual, "cells": cells, "overridden": over,
                "supplier": sup, "bought": parts.iter().any(|p| p.2.key == r.key && p.2.bought),
                "drawing": sh.map(|s| if s.locked() { "uploaded (locked)".to_string() } else if s.model_changed { "model changed".into() } else if !s.compiled.is_empty() { format!("drawn {}", s.compiled) } else { "not drawn".into() }).unwrap_or_else(|| "not drawn".into()),
            })
        })
        .collect();
    json!({
        "document": d.label, "template": if st.edits.template.is_empty() { "(default)".to_string() } else { st.edits.template.clone() },
        "templates": pla_ui::bom_table::list_in(&pla_ui::bom_table::dir()), "columns": cols, "rows": rows_j,
        "totals": st.tpl.columns.iter().zip(&totals).filter(|(_, t)| !t.is_empty()).map(|(c, t)| json!({ c.id.clone(): t })).collect::<Vec<_>>(),
        "excluded": st.edits.excluded, "defaults": st.edits.defaults, "project": st.edits.project, "project_name": st.edits.project_name,
        "doc_kind": if st.edits.doc_kind == "jig" { "jig" } else { "product" }, "series": st.edits.series,
        "suppliers": st.suppliers.list.iter().map(|s| json!({ "id": s.id, "name": s.name })).collect::<Vec<_>>(),
        "processColumn": pla_ui::release::PROCESS_COL,
        "configs": st.edits.configs.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), "active_config": st.edits.active_config,
        // 每个 BOM 配置属于哪个模型配置(可见性前提; "" = 还没认领)
        "config_model_configs": st.edits.configs.iter().map(|c| (c.name.clone(), Value::String(c.model_config.clone()))).collect::<serde_json::Map<_, _>>(),
        "tree": tree_json(scan, st, None),
    })
}

fn bom_table_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    let (scan, _) = doc_scan(d, a["scope"].as_str().filter(|s| !s.is_empty()))?;
    let st = pla_ui::doc_jobs::DocState::load(&d.key);
    let mut out = table_json(d, &scan, &st);
    if let Some(c) = a["config"].as_str() {
        if !c.is_empty() && st.edits.config_named(c).is_none() {
            return Err(format!("no BOM configuration {c:?} (configurations: {})", st.edits.configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
        out["tree"] = tree_json(&scan, &st, Some(c));
    }
    Ok(out)
}

/// bom_edit 的 config 参数: 新建 / 复制 / 改名 / 删除 / 切换配置, 底层设置, 组件改挂, 挪零件, 新建 / 删除虚拟组件, 放回原处。
/// 组件写组件 id(组 id / @vk:n)或名字, "" = 根; 零件写行 key / 料号 / 名字。
fn config_ops(st: &mut pla_ui::doc_jobs::DocState, scan: &Value, c: &Value, mscope: &Result<String, String>, log: &mut Vec<String>) -> Result<(), String> {
    use pla_ui::bom_table::{build, build_tree};
    let s = |k: &str| c[k].as_str().map(str::trim);
    let new_cfg = |st: &mut pla_ui::doc_jobs::DocState| -> Result<String, String> {
        let m = mscope.clone().map_err(|e| format!("can't create a BOM configuration: {e}"))?;
        let made = st.edits.add_config(s("copy_from").filter(|x| !x.is_empty()));
        if let Some(cf) = st.edits.configs.iter_mut().find(|x| x.name == made) {
            cf.model_config = m;
        }
        Ok(made)
    };
    if let Some(n) = s("name") {
        if !n.is_empty() && st.edits.config_named(n).is_none() {
            if c["create"].as_bool() != Some(true) {
                return Err(format!("no BOM configuration {n:?} - pass create: true (configurations: {})", st.edits.configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
            }
            let made = new_cfg(st)?;
            st.edits.rename_config(&made, n)?;
            log.push(format!("configuration {n} created (model configuration {})", mscope.as_deref().unwrap_or("")));
        }
        st.edits.active_config = n.to_string();
    } else if c["create"].as_bool() == Some(true) {
        let made = new_cfg(st)?;
        log.push(format!("configuration {made} created (model configuration {})", mscope.as_deref().unwrap_or("")));
    }
    // 结构修改: 可见性前提必须满足, 且 BOM 配置记的模型配置就是当前范围
    let structural = ["leaf", "reparent", "move", "new_kit", "remove_kit", "restore_kit", "put_back"].iter().any(|k| !c[*k].is_null());
    if structural {
        let m = mscope.as_ref().map_err(|e| format!("BOM configuration unchanged: {e}"))?;
        if let Some(cf) = st.edits.config() {
            if !cf.model_config.is_empty() && cf.model_config != *m {
                return Err(format!("BOM configuration {} belongs to model configuration {}, but the scope is {m}: pass scope: {:?}", cf.name, cf.model_config, cf.model_config));
            }
        }
    }
    if c["delete"].as_bool() == Some(true) {
        let n = st.edits.active_config.clone();
        if n.is_empty() {
            return Err("the model view can't be deleted".into());
        }
        st.edits.remove_config(&n);
        log.push(format!("configuration {n} deleted"));
        return Ok(());
    }
    if let Some(new) = s("rename") {
        let old = st.edits.active_config.clone();
        st.edits.rename_config(&old, new)?;
        log.push(format!("configuration {old} renamed to {new}"));
    }
    let cfg_name = st.edits.active_config.clone();
    // 按当前配置的树认组件(id / 名字)
    let (trows, _) = build_tree(scan, &st.tpl, &st.edits, &st.lib, st.edits.config());
    let ni = st.tpl.columns.iter().position(|c| c.source.as_deref() == Some("name"));
    let kit = |q: &str| -> Result<String, String> {
        if q.is_empty() {
            return Ok(String::new());
        }
        let hits: Vec<&String> = trows.iter().filter_map(|r| r.kit_id.as_ref().filter(|k| *k == q || ni.is_some_and(|i| r.cells[i] == q))).collect();
        match hits.as_slice() {
            [k] => Ok((*k).clone()),
            [] => Err(format!("no kit {q:?} in this BOM view (kits: {})", trows.iter().filter_map(|r| r.kit_id.as_ref().map(|k| format!("{} ({k})", ni.map(|i| r.cells[i].as_str()).unwrap_or("")))).collect::<Vec<_>>().join(", "))),
            many => Err(format!("{q:?} names {} kits - use the id: {}", many.len(), many.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", "))),
        }
    };
    let (prows, _) = build(scan, &st.tpl, &st.edits, &st.lib);
    let part = |q: &str| find_row(&prows, &st.tpl, q);
    // 模型视图只能改底层设置; 其它改结构的操作自动新建配置
    if let Some(m) = c["leaf"].as_object() {
        for (k, v) in m {
            let id = kit(k)?;
            let on = v.as_bool().ok_or("leaf values are true / false")?;
            if st.edits.kit_bought(&st.lib, &id) && !on {
                return Err(format!("{k} is a bought kit (origin 采购 / 外购) - always a leaf; set its origin to 代工 / 自制 first"));
            }
            match st.edits.configs.iter_mut().find(|c| !cfg_name.is_empty() && c.name == cfg_name) {
                Some(cf) => cf.leaf.insert(id.clone(), on),
                None => st.edits.leaf.insert(id.clone(), on),
            };
            log.push(format!("kit {k}: {}", if on { "leaf" } else { "expandable" }));
        }
    }
    let structural = ["reparent", "move", "new_kit", "remove_kit", "restore_kit", "put_back"].iter().any(|k| !c[*k].is_null());
    if !structural {
        return Ok(());
    }
    // 先把引用都认出来(借用 trows / prows), 再改
    let mut reparent: Vec<(String, String)> = Vec::new();
    for (k, to) in c["reparent"].as_object().into_iter().flatten() {
        reparent.push((kit(k)?, kit(to.as_str().unwrap_or(""))?));
    }
    let mut moves: Vec<(String, String, String, u64)> = Vec::new();
    for m in c["move"].as_array().into_iter().flatten() {
        let key = part(m["row"].as_str().unwrap_or(""))?;
        let from = kit(m["from"].as_str().unwrap_or(""))?;
        let to = kit(m["to"].as_str().unwrap_or(""))?;
        let have = trows.iter().find(|r| r.key == key && r.parent_kit == from).map(|r| r.total).ok_or_else(|| format!("{} is not under {:?} in this view", m["row"], m["from"]))?;
        let q = m["qty"].as_u64().unwrap_or(have).min(have);
        moves.push((key, from, to, q));
    }
    let new_kit = if c["new_kit"].is_object() {
        let nk = &c["new_kit"];
        let name = nk["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("new_kit needs a name")?.to_string();
        let kind = nk["kind"].as_str().unwrap_or(pla_ui::parts_lib::KIT_DEFAULT).to_string();
        if st.lib.kit_kind(&kind).is_none() {
            return Err(format!("unknown kit category {kind:?}"));
        }
        let parent = kit(nk["parent"].as_str().unwrap_or(""))?;
        let kits: Vec<String> = nk["kits"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(&kit).collect::<Result<_, _>>()?;
        let mut parts = Vec::new();
        for p in nk["parts"].as_array().into_iter().flatten() {
            let key = part(p["row"].as_str().unwrap_or(""))?;
            let from = kit(p["from"].as_str().unwrap_or(""))?;
            let have = trows.iter().find(|r| r.key == key && r.parent_kit == from).map(|r| r.total).ok_or_else(|| format!("{} is not under {:?} in this view", p["row"], p["from"]))?;
            parts.push((key, from, p["qty"].as_u64().unwrap_or(have).min(have)));
        }
        Some((name, kind, parent, kits, parts))
    } else {
        None
    };
    let remove_kit = match s("remove_kit") {
        Some(q) => Some(kit(q)?).filter(|k| k.starts_with(pla_ui::bom_table::VKIT_PREFIX)).ok_or("remove_kit only removes kits made in a configuration (@vk:…)").map(Some)?,
        None => None,
    };
    let restore_kit = match s("restore_kit") {
        Some(q) => Some(kit(q)?),
        None => None,
    };
    let mut put_back = Vec::new();
    for p in c["put_back"].as_array().into_iter().flatten() {
        put_back.push((part(p["row"].as_str().unwrap_or(""))?, kit(p["at"].as_str().unwrap_or(""))?));
    }
    drop(trows);
    let new_id = new_kit.as_ref().map(|_| st.edits.new_vkit_id());
    if let (Some(id), Some((_, kind, _, _, _))) = (&new_id, &new_kit) {
        st.edits.kit_kind.insert(id.clone(), kind.clone());
        st.edits.parts.entry(id.clone()).or_default().insert("origin".into(), "自制".into());
    }
    let (cf, created) = st.edits.config_for_edit();
    if let Some(n) = created {
        log.push(format!("the model view keeps its levels - created configuration {n}"));
    }
    if let (true, Ok(m)) = (cf.model_config.is_empty(), mscope) {
        cf.model_config = m.clone();
    }
    for (k, to) in reparent {
        cf.reparent(&k, &to);
        if !to.is_empty() {
            cf.leaf.insert(to.clone(), false);
        }
        log.push(format!("kit {k} now under {}", if to.is_empty() { "the top level".to_string() } else { to }));
    }
    for (key, from, to, q) in moves {
        cf.move_part(&key, &from, &to, q);
        if !to.is_empty() {
            cf.leaf.insert(to.clone(), false);
        }
        log.push(format!("moved {q} × {key} from {from:?} to {to:?}"));
    }
    if let (Some(id), Some((name, _, parent, kits, parts))) = (new_id, new_kit) {
        cf.add_virtual(&id, &name, &parent);
        cf.leaf.insert(id.clone(), false);
        for k in kits {
            cf.reparent(&k, &id);
        }
        for (key, from, q) in parts {
            cf.move_part(&key, &from, &id, q);
        }
        log.push(format!("new kit {name} = {id}"));
    }
    if let Some(k) = remove_kit {
        cf.remove_virtual(&k);
        log.push(format!("kit {k} removed (its rows went back)"));
    }
    if let Some(k) = restore_kit {
        cf.restore_kit(&k);
        log.push(format!("kit {k} back at its model level"));
    }
    for (key, at) in put_back {
        cf.restore_part(&key, &at);
        log.push(format!("{key} put back from {at:?}"));
    }
    Ok(())
}

/// 行: key / "manual:<id>" / 料号 / 名字(名字按当前表里算好的 name 列)。
fn find_row(rows: &[pla_ui::bom_table::Row], tpl: &pla_ui::bom_table::Template, q: &str) -> Result<String, String> {
    let col = |id: &str| tpl.columns.iter().position(|c| c.id == id);
    let (pn, name) = (col("pn"), col("name"));
    let hit: Vec<&pla_ui::bom_table::Row> = rows
        .iter()
        .filter(|r| r.key == q || pn.is_some_and(|i| !r.cells[i].is_empty() && r.cells[i] == q) || name.is_some_and(|i| r.cells[i] == q))
        .collect();
    match hit.as_slice() {
        [r] => Ok(r.key.clone()),
        [] => Err(format!("no BOM row matches {q:?} (use the row key, part number or name from bom_table)")),
        _ => Err(format!("{q:?} matches {} rows - use the row key", hit.len())),
    }
}

fn find_col(tpl: &pla_ui::bom_table::Template, extra: &[pla_ui::bom_table::Col], q: &str) -> Result<String, String> {
    if q == pla_ui::release::PROCESS_COL {
        return Ok(q.to_string());
    }
    let low = q.to_lowercase();
    tpl.columns
        .iter()
        .chain(extra.iter())
        .find(|c| c.id == q || c.header.to_lowercase() == low)
        .map(|c| c.id.clone())
        .ok_or_else(|| format!("no column {q:?} (columns: {})", tpl.columns.iter().map(|c| format!("{}={}", c.id, c.header)).collect::<Vec<_>>().join(", ")))
}

fn bom_edit_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    let (scan, _) = doc_scan(d, a["scope"].as_str().filter(|s| !s.is_empty()))?;
    let mut st = pla_ui::doc_jobs::DocState::load(&d.key);
    let mut log: Vec<String> = Vec::new();
    // 改了零件自身属性(已链接行的来源 / 类型)→ 最后存零件库
    let mut lib_dirty = false;
    // 模板
    if let Some(t) = a["template"].as_str() {
        // "" = 回到默认(列表第一个)
        if !t.is_empty() && !pla_ui::bom_table::list_in(&pla_ui::bom_table::dir()).iter().any(|x| x == t) {
            return Err(format!("no BOM template {t}"));
        }
        st.edits.template = t.to_string();
        log.push(format!("template = {t}"));
        st = pla_ui::doc_jobs::DocState { edits: st.edits.clone(), ..pla_ui::doc_jobs::DocState::load(&d.key) };
        let dir = pla_ui::bom_table::dir();
        let name = if t.is_empty() { pla_ui::bom_table::list_in(&dir).first().cloned().unwrap_or_default() } else { t.to_string() };
        st.tpl = pla_ui::bom_table::load_in(&dir, &name).unwrap_or_else(|_| pla_ui::bom_table::builtin());
    }
    if let Some(p) = a["project"].as_str() {
        st.edits.project = p.to_string();
        log.push(format!("project = {p}"));
    }
    if let Some(p) = a["project_name"].as_str() {
        st.edits.project_name = p.to_string();
        log.push(format!("project_name = {p}"));
    }
    if let Some(k) = a["doc_kind"].as_str() {
        st.edits.doc_kind = if k == "jig" { "jig".into() } else { String::new() };
        log.push(format!("doc_kind = {k}"));
    }
    if let Some(s) = a["series"].as_u64() {
        st.edits.series = s.min(9) as u32;
        log.push(format!("series = {s}"));
    }
    // PCBA 组: 整组一个零件
    // 组 (id, 名): 名字或 id 都认, 存 id(组改名后标记跟着走)
    let mut groups: Vec<(String, String)> = Vec::new();
    for l in scan["lines"].as_array().into_iter().flatten() {
        for m in l["members"].as_array().into_iter().flatten() {
            for g in pla_ui::bom_table::member_groups(m) {
                if !groups.contains(&g) {
                    groups.push(g);
                }
            }
        }
    }
    let resolve = |q: &str| -> Result<(String, String), String> {
        let hit: Vec<&(String, String)> = groups.iter().filter(|(id, n)| id == q || n == q).collect();
        match hit.as_slice() {
            [g] => Ok((*g).clone()),
            [] => Err(format!("no group {q:?} in this BOM (groups: {})", groups.iter().map(|(id, n)| format!("{n} (id {id})")).collect::<Vec<_>>().join(", "))),
            many => Err(format!("{q:?} names {} groups - use the id: {}", many.len(), many.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", "))),
        }
    };
    // 组件(老参数名 pcba 照样认); kind = 类别(零件库 kit_kinds 里的名字, 默认 PCBA)
    let kits_arg = if a["kits"].is_object() { &a["kits"] } else { &a["pcba"] };
    let kind = kits_arg["kind"].as_str().map(str::trim).filter(|k| !k.is_empty());
    if let Some(k) = kind {
        let lib = pla_ui::parts_lib::load_in(&pla_ui::parts_lib::dir());
        if lib.kit_kind(k).is_none() {
            return Err(format!("unknown kit category {k:?} (categories: {})", lib.kit_kinds.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
    }
    for q in kits_arg["mark"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let (id, name) = resolve(q)?;
        if !st.edits.pcba.contains(&id) {
            st.edits.pcba.push(id.clone());
        }
        st.edits.pcba_names.insert(id.clone(), name.clone());
        if let Some(k) = kind {
            st.edits.kit_kind.insert(id.clone(), k.to_string());
        }
        log.push(format!("kit {name} = {} (row {})", st.edits.kind_of(&id), pla_ui::bom_table::group_key(&id)));
    }
    for q in kits_arg["unmark"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let id = resolve(q).map(|g| g.0).unwrap_or_else(|_| q.to_string());
        st.edits.pcba.retain(|x| *x != id && x != q);
        st.edits.pcba_names.remove(&id);
        st.edits.kit_kind.remove(&id);
        log.push(format!("{q} no longer a kit"));
    }
    // BOM 配置(组件树的层级 / 底层 / 虚拟组件; 只在 BOM 里, 不动模型)
    if a["config"].is_object() {
        // 可见性前提: 按模型配置扫的 = 那个配置; 按当前可见扫的 = 可见集合恰好等于的配置(对不上 = 不能建 / 改 BOM 配置)
        let mscope = match a["scope"].as_str().filter(|s| !s.is_empty()) {
            Some(cf) => Ok(cf.to_string()),
            None => pla_ui::configs::match_visible(&d.key, &pla_ui::configs::scan_ids(&scan)),
        };
        config_ops(&mut st, &scan, &a["config"], &mscope, &mut log)?;
    }
    // 供应商自有列也能当列名用(填表面处理 / 颜色 …)
    let extra: Vec<pla_ui::bom_table::Col> = st.suppliers.list.iter().flat_map(|s| s.extra.clone()).collect();
    if let Some(m) = a["defaults"].as_object() {
        for (k, v) in m {
            let id = find_col(&st.tpl, &extra, k)?;
            match v.as_str().map(String::from).or_else(|| v.as_f64().map(|x| x.to_string())) {
                Some(val) => {
                    st.edits.defaults.insert(id.clone(), val.clone());
                    log.push(format!("default {id} = {val}"));
                }
                None => {
                    st.edits.defaults.remove(&id);
                    log.push(format!("default {id} cleared"));
                }
            }
        }
    }
    // 手动行
    for r in a["add_rows"].as_array().into_iter().flatten() {
        let id = st.edits.add_manual();
        for (k, v) in r.as_object().into_iter().flatten() {
            let col = find_col(&st.tpl, &extra, k)?;
            let val = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
            st.edits.set_cell(&format!("manual:{id}"), &col, &val, "\u{0}");
        }
        log.push(format!("added row manual:{id}"));
    }
    for r in a["remove_rows"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let id = r.trim_start_matches("manual:");
        let n = st.edits.manual.len();
        st.edits.manual.retain(|m| m.id != id);
        if st.edits.manual.len() == n {
            return Err(format!("no manual row {r}"));
        }
        log.push(format!("removed row manual:{id}"));
    }
    let (rows, _) = pla_ui::bom_table::build(&scan, &st.tpl, &st.edits, &st.lib);
    // 排除 / 恢复
    for q in a["exclude"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let k = find_row(&rows, &st.tpl, q)?;
        if !st.edits.excluded.contains(&k) {
            st.edits.excluded.push(k.clone());
        }
        log.push(format!("excluded {q}"));
    }
    for q in a["include"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let before = st.edits.excluded.len();
        st.edits.excluded.retain(|k| k != q && find_row(&rows, &st.tpl, q).ok().as_deref() != Some(k.as_str()));
        if st.edits.excluded.len() == before {
            return Err(format!("{q} is not excluded"));
        }
        log.push(format!("included {q}"));
    }
    // 单元格
    for c in a["set"].as_array().into_iter().flatten() {
        let q = c["part"].as_str().ok_or("each set entry needs part")?;
        let k = find_row(&rows, &st.tpl, q)?;
        let col = find_col(&st.tpl, &extra, c["column"].as_str().ok_or("each set entry needs column")?)?;
        if c["value"].is_null() {
            if st.tpl.columns.iter().any(|x| x.id == col && x.per_config()) && !k.starts_with("manual:") {
                // 加工方式: 去掉当前 BOM 配置里选的(模型视图 = 本文档的)
                st.edits.set_config_cell(&k, &col, "");
            } else if let Some(mid) = k.strip_prefix("manual:") {
                if let Some(m) = st.edits.manual.iter_mut().find(|m| m.id == mid) {
                    m.fields.remove(&col);
                }
            } else if let Some(m) = st.edits.parts.get_mut(&k) {
                m.remove(&col);
                if m.is_empty() {
                    st.edits.parts.remove(&k);
                }
            }
            log.push(format!("{q}.{col} reset"));
        } else {
            let val = c["value"].as_str().map(String::from).unwrap_or_else(|| c["value"].to_string());
            // 有候选的列(如来源)只能填候选里的值; 要新值先改模板(bom_template 的 options)。类型列的候选 = 零件库分类表(码 / 名都认)
            if let Some(tc) = st.tpl.columns.iter().find(|x| x.id == col && !x.options.is_empty() && x.role != pla_ui::bom_table::ROLE_TYPE) {
                if !val.is_empty() && !tc.options.contains(&val) {
                    return Err(format!("{} must be one of: {} (add new values to the column's options in the template)", tc.header, tc.options.join(" / ")));
                }
            }
            if st.tpl.columns.iter().any(|x| x.id == col) {
                // 加工方式 → 当前 BOM 配置; 已链接行的来源 / 类型 → 零件库; 其它 → 本文档(同界面)
                match pla_ui::doc_jobs::apply_cell_edit(&mut st.lib, &mut st.edits, &st.tpl, &k, &col, &val)? {
                    pla_ui::doc_jobs::CellTarget::Library(pn) => {
                        lib_dirty = true;
                        log.push(format!("{q}.{col} = {val} (part property: library {pn} updated)"));
                    }
                    pla_ui::doc_jobs::CellTarget::Config => log.push(format!("{q}.{col} = {val} (this BOM configuration)")),
                    pla_ui::doc_jobs::CellTarget::Doc => log.push(format!("{q}.{col} = {val}")),
                }
            } else {
                st.edits.set_cell(&k, &col, &val, "\u{0}");
                log.push(format!("{q}.{col} = {val}"));
            }
        }
    }
    // 归哪家(外发): 供应商 id 或名字 / "buy" = 外购 / "" = 不分配
    for c in a["assign"].as_array().into_iter().flatten() {
        let q = c["part"].as_str().ok_or("each assign entry needs part")?;
        let k = find_row(&rows, &st.tpl, q)?;
        let s = c["supplier"].as_str().unwrap_or("");
        let id = if s.is_empty() || s == pla_ui::release::BUY {
            s.to_string()
        } else {
            st.suppliers.list.iter().find(|x| x.id == s || x.name.eq_ignore_ascii_case(s)).map(|x| x.id.clone()).ok_or_else(|| {
                format!("no supplier {s} (have: {}, or buy)", st.suppliers.list.iter().map(|x| format!("{}={}", x.id, x.name)).collect::<Vec<_>>().join(", "))
            })?
        };
        if id.is_empty() {
            if let Some(m) = st.edits.parts.get_mut(&k) {
                m.remove(pla_ui::release::PROCESS_COL);
            }
        } else {
            st.edits.set_cell(&k, pla_ui::release::PROCESS_COL, &id, "\u{0}");
        }
        log.push(format!("{q} → {}", if id.is_empty() { "unassigned" } else { &id }));
    }
    if log.is_empty() {
        return Err("nothing to change (set / assign / exclude / include / add_rows / remove_rows / defaults / template / project)".into());
    }
    if lib_dirty {
        pla_ui::parts_lib::save_in(&pla_ui::parts_lib::dir(), &st.lib)?;
    }
    pla_ui::bom_table::save_edits(&d.key, &st.edits)?;
    let mut out = table_json(d, &scan, &st);
    out["changed"] = json!(log);
    Ok(out)
}

fn bom_export_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    require_saved(d, "导出 BOM / BOM export")?;
    let scope = a["scope"].as_str().filter(|s| !s.is_empty());
    let (scan, m) = doc_scan(d, scope)?;
    let st = pla_ui::doc_jobs::DocState::load(&d.key);
    let (rows, totals) = pla_ui::bom_table::build(&scan, &st.tpl, &st.edits, &st.lib);
    let label = scope.map_or_else(|| "当前可见".to_string(), |s| format!("配置 {s}"));
    let csv = pla_ui::bom::export_text(&d.key, &label, &pla_ui::bom_table::to_csv(&st.tpl, &rows, &totals))?;
    let parts: Vec<Value> = pla_ui::doc_jobs::bom_parts(&scan, &st.tpl, &st.edits, &st.lib, &st.sheets.purchased).into_iter().map(|p| json!(p.2)).collect();
    Ok(json!({ "document": d.label, "scope": label, "parts": parts, "csv": csv.display().to_string(), "identityRenames": m.renames.len() }))
}

// ---- 出图

/// 出一张零件图(导 STEP → 编译)。返回 (图名, PDF 路径)。
fn draw_one(d: &Doc, st: &mut pla_ui::doc_jobs::DocState, part: &pla_ui::doc_jobs::Part, export: bool, prefs: &pla_ui::drawing::Prefs, tools: &std::path::Path) -> Result<(String, String), String> {
    let (title, member, info) = part;
    if pla_ui::doc_jobs::ensure_sheet(&mut st.sheets, &info.key, title, member) {
        st.save_sheets()?;
    }
    let s = st.sheets.get(&info.key).cloned().ok_or("sheet vanished")?;
    if s.locked() {
        return Err(format!("{} is locked to an uploaded drawing", s.base));
    }
    let dir = pla_ui::drawing::dir(&d.key);
    let step = pla_ui::drawing::file(&dir, &s, "step");
    if export || !step.exists() {
        if s.member.is_empty() {
            return Err(format!("{}: no model solid (rescan the BOM)", s.base));
        }
        let v = rt()
            .block_on(pla_bridge::query::export_step_once(d.port, d.hwnd, &step.display().to_string(), std::slice::from_ref(&s.member), Some("AP214")))
            .map_err(|e| format!("{}: STEP export: {e:#}", s.base))?;
        let mut s2 = s.clone();
        if let Some(p) = v["parts"].as_array().filter(|a| a.len() == 1).and_then(|a| a.first()) {
            s2.volume = p["volume"].as_f64();
            s2.area = p["area"].as_f64();
        }
        s2.exported = pla_ui::parts_lib::today();
        st.sheets.upsert(s2);
        st.save_sheets()?;
    }
    let mut t = title.clone();
    t.extend(s.title.clone());
    let spec = pla_ui::doc_jobs::write_part_spec(&d.key, &info.key, &st.sheets, prefs, &t)?;
    pla_ui::drawing::compile(tools, &spec).map_err(|e| format!("{}: {e}", s.base))?;
    let mut s3 = st.sheets.get(&info.key).cloned().ok_or("sheet vanished")?;
    s3.compiled = pla_ui::parts_lib::today();
    s3.model_changed = false;
    let pdf = pla_ui::drawing::file(&dir, &s3, "pdf").display().to_string();
    let base = s3.base.clone();
    st.sheets.upsert(s3);
    st.save_sheets()?;
    Ok((base, pdf))
}

/// 选零件: ["all"] = 全部自制件, ["undrawn"] = 没出过 / 模型改过的, 否则按 key / 料号 / 名字。
fn pick_parts<'p>(parts: &'p [pla_ui::doc_jobs::Part], sheets: &pla_ui::drawing::Sheets, want: &[String]) -> (Vec<&'p pla_ui::doc_jobs::Part>, Vec<String>) {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    let own = |p: &&pla_ui::doc_jobs::Part| !p.2.bought;
    if want.iter().any(|w| w == "all") {
        out.extend(parts.iter().filter(own));
    } else if want.iter().any(|w| w == "undrawn") {
        out.extend(parts.iter().filter(own).filter(|p| sheets.get(&p.2.key).is_none_or(|s| !s.locked() && (s.compiled.is_empty() || s.model_changed))));
    } else {
        for w in want {
            match parts.iter().find(|p| p.2.key == *w || (!p.2.pn.is_empty() && p.2.pn == *w) || p.2.name == *w) {
                Some(p) => out.push(p),
                None => missing.push(w.clone()),
            }
        }
    }
    (out, missing)
}

fn draw_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    let want: Vec<String> = a["parts"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    if want.is_empty() {
        return Err("parts is required: [\"undrawn\"], [\"all\"], or keys / part numbers / names".into());
    }
    let tools = pla_ui::drawing::tools_dir().ok_or("drawing needs the tools/drawing compiler")?;
    if pla_ui::drawing::freecad_bin().is_none() {
        return Err("drawing needs FreeCAD 1.1".into());
    }
    let (scan, m) = doc_scan(d, None)?;
    let mut st = pla_ui::doc_jobs::DocState::load(&d.key);
    let parts = pla_ui::doc_jobs::bom_parts(&scan, &st.tpl, &st.edits, &st.lib, &st.sheets.purchased);
    let (picked, missing) = pick_parts(&parts, &st.sheets, &want);
    let picked: Vec<pla_ui::doc_jobs::Part> = picked.into_iter().cloned().collect();
    let prefs = pla_ui::drawing::Prefs::load();
    let export = a["export"].as_bool().unwrap_or(false);
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for p in &picked {
        match draw_one(d, &mut st, p, export, &prefs, &tools) {
            Ok((base, pdf)) => done.push(json!({ "part": base, "pdf": pdf })),
            Err(e) => failed.push(e),
        }
    }
    let mut book = Value::Null;
    if done.len() >= 2 {
        let dir = pla_ui::drawing::dir(&d.key);
        let pages: Vec<String> = picked.iter().filter_map(|p| st.sheets.get(&p.2.key)).flat_map(|s| pla_ui::drawing::book_pages(&dir, s)).collect();
        let out = pla_ui::drawing::book_file(&dir, &d.key);
        book = match pla_ui::drawing::book(&tools, &out, &pages) {
            Ok(_) => json!(out.display().to_string()),
            Err(e) => json!(format!("combine failed: {e}")),
        };
    }
    Ok(json!({ "document": d.label, "drawn": done, "failed": failed, "notFound": missing, "book": book, "identityRenames": m.renames.len(), "folder": pla_ui::drawing::dir(&d.key).display().to_string() }))
}

// ---- 外发

/// 前台文档没存盘(找不到文件): 写出的东西会落到 PLAhelper 安装目录 → 不做, 请 pla-ui 弹窗让用户先保存(用户 2026-12-16)。
fn require_saved(d: &Doc, what: &str) -> Result<(), String> {
    if d.bg || pla_ui::snapshot::latest_doc_cached(&d.key).is_some() {
        return Ok(());
    }
    let _ = bridge::call(&json!({"op": "save_ask", "what": what}), Duration::from_secs(5));
    Err(format!("{} is not saved yet (PLAhelper cannot find its file; output goes into the .pla folder next to it). PLAhelper is asking the user to save it in Plasticity - tell the user, and retry after they saved.", d.label))
}

fn release_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    use pla_ui::release as rel;
    require_saved(d, "生成外发包 / release package")?;
    let (scan, _) = doc_scan(d, None)?;
    let mut st = pla_ui::doc_jobs::DocState::load(&d.key);
    let parts = pla_ui::doc_jobs::bom_parts(&scan, &st.tpl, &st.edits, &st.lib, &st.sheets.purchased);
    let prefs = pla_ui::drawing::Prefs::load();
    let root = rel::STORE.dir(&d.key);
    let mut hist = rel::History::load(&root);
    if hist.open_by.trim().is_empty() {
        hist.open_by = prefs.title.get("designer").cloned().unwrap_or_default();
    }
    let amend = a["amend"].as_bool().unwrap_or(false) && hist.last().is_some();
    // B5: 料号随外发定版(与 ECN 一起)
    let snap = pla_ui::doc_jobs::rel_snapshot(&d.key, &parts, &st.sheets);
    let (ver, no, revs) = pla_ui::doc_jobs::rel_record(&mut hist, snap, amend, &d.key, &d.key, &mut st.lib, &mut st.edits, &st.sheets);
    hist.save(&root).map_err(|e| format!("saving the version history: {e}"))?;
    if !revs.is_empty() {
        pla_ui::parts_lib::save_in(&pla_ui::parts_lib::dir(), &st.lib)?;
        pla_ui::bom_table::save_edits(&d.key, &st.edits)?;
    }
    let ecn = no.as_ref().and_then(|n| hist.ecns.iter().find(|e| &e.no == n).cloned());
    let redraw: Vec<String> = ecn
        .as_ref()
        .map(|e| {
            e.items
                .iter()
                .filter(|i| !i.kinds.iter().any(|k| k == "removed"))
                .filter(|i| st.sheets.get(&i.key).is_some_and(|s| !s.locked() && (!s.compiled.is_empty() || s.model_changed)))
                .map(|i| i.key.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut redrawn = Vec::new();
    let mut failed = Vec::new();
    if !redraw.is_empty() {
        let tools = pla_ui::drawing::tools_dir().ok_or("redrawing needs the tools/drawing compiler")?;
        for k in &redraw {
            if let Some(p) = parts.iter().find(|p| &p.2.key == k).cloned() {
                match draw_one(d, &mut st, &p, false, &prefs, &tools) {
                    Ok((base, _)) => redrawn.push(base),
                    Err(e) => failed.push(e),
                }
            }
        }
    }
    let (rows, totals) = pla_ui::bom_table::build(&scan, &st.tpl, &st.edits, &st.lib);
    let (packs, total) = pla_ui::doc_jobs::rel_packs(&d.key, &st.suppliers, &st.tpl, &rows, &totals, &st.edits, &st.sheets);
    let out = rel::write(&root, &ver, &pla_ui::parts_lib::today(), &total, &packs, ecn.as_ref())?;
    let unassigned: Vec<String> = parts.iter().filter(|p| !p.2.bought && p.2.supplier.is_empty()).map(|p| p.2.name.clone()).collect();
    Ok(json!({
        "document": d.label, "version": ver, "ecn": no, "amend": amend,
        "package": out.display().to_string(), "suppliers": packs.iter().map(|p| p.supplier.name.clone()).collect::<Vec<_>>(),
        "missingFiles": packs.iter().flat_map(|p| p.missing.iter().map(move |(part, m)| format!("{}: {} ({})", p.supplier.name, part, m.join(", ")))).collect::<Vec<_>>(),
        "unassignedParts": unassigned, "redrawn": redrawn, "redrawFailed": failed,
        "revisionsSet": revs.iter().map(|(p, r)| format!("{p} {r}")).collect::<Vec<_>>(),
    }))
}

fn release_history_tool(d: &Doc) -> Result<Value, String> {
    let root = pla_ui::release::STORE.dir(&d.key);
    let hist = pla_ui::release::History::load(&root);
    Ok(json!({ "document": d.label, "folder": root.display().to_string(), "history": serde_json::to_value(&hist).unwrap_or(Value::Null) }))
}

/// 供应商(全局): list / add / update / remove。
fn suppliers_tool(a: &Value) -> Result<Value, String> {
    use pla_ui::release as rel;
    let mut s = rel::Suppliers::load();
    let action = a["action"].as_str().unwrap_or("list");
    let cols = |v: &Value| -> Option<Vec<pla_ui::bom_table::Col>> {
        v.as_array().map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    let header = c["header"].as_str().or_else(|| c.as_str())?.to_string();
                    let id = c["id"].as_str().map(String::from).unwrap_or_else(|| header.to_lowercase().chars().map(|ch| if ch.is_alphanumeric() { ch } else { '_' }).collect());
                    Some(pla_ui::bom_table::Col { id, header, source: Some("field".into()), formula: None, default: c["default"].as_str().map(String::from), sum: false, options: Vec::new(), role: String::new() })
                })
                .collect()
        })
    };
    let strs = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
    match action {
        "list" => {}
        "add" => {
            let name = a["name"].as_str().ok_or("add needs name")?;
            let id = a["id"].as_str().map(String::from).unwrap_or_else(|| s.next_id());
            if s.get(&id).is_some() {
                return Err(format!("supplier id {id} exists"));
            }
            s.list.push(rel::Supplier {
                id,
                name: name.into(),
                files: strs(&a["files"]).unwrap_or_else(|| vec!["pdf".into(), "step".into()]),
                columns: strs(&a["columns"]).unwrap_or_else(|| vec!["pn".into(), "name".into(), "total_qty".into()]),
                extra: cols(&a["extra"]).unwrap_or_default(),
            });
            s.save()?;
        }
        "update" | "remove" => {
            let q = a["id"].as_str().or(a["name"].as_str()).ok_or("needs id or name")?;
            let i = s.list.iter().position(|x| x.id == q || x.name.eq_ignore_ascii_case(q)).ok_or_else(|| format!("no supplier {q}"))?;
            if action == "remove" {
                s.list.remove(i);
            } else {
                let x = &mut s.list[i];
                if let Some(n) = a["new_name"].as_str() {
                    x.name = n.into();
                }
                if let Some(f) = strs(&a["files"]) {
                    if let Some(bad) = f.iter().find(|k| !rel::FILE_KINDS.contains(&k.as_str())) {
                        return Err(format!("file kind {bad} (pdf / dxf / step)"));
                    }
                    x.files = f;
                }
                if let Some(c) = strs(&a["columns"]) {
                    x.columns = c;
                }
                if let Some(e) = cols(&a["extra"]) {
                    x.extra = e;
                }
            }
            s.save()?;
        }
        x => return Err(format!("unknown action {x} (list / add / update / remove)")),
    }
    Ok(json!({ "suppliers": serde_json::to_value(&s.list).unwrap_or(Value::Null), "file": rel::Suppliers::path().display().to_string() }))
}

// ---- 配置(可见性 + 材质指派)

fn configs_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    let store = pla_ui::configs::STORE;
    match a["action"].as_str().unwrap_or("list") {
        "list" => {
            let list: Vec<Value> = store
                .list(&d.key)
                .into_iter()
                .map(|m| {
                    let brief = store.load(&d.key, &m.name).map(|s| pla_ui::configs::brief(&s)).unwrap_or_default();
                    json!({ "name": m.name, "summary": brief })
                })
                .collect();
            Ok(json!({ "document": d.label, "configs": list }))
        }
        "apply" => {
            let name = a["name"].as_str().ok_or("apply needs name")?;
            let st = store.load(&d.key, name).ok_or_else(|| format!("no configuration {name}"))?;
            let args: Value = serde_json::from_str(&st).map_err(|e| format!("configuration {name} is unreadable: {e}"))?;
            let r = rt().block_on(pla_bridge::query::call_once(d.port, d.hwnd, pla_bridge::shim::api::CFG_RESTORE, &args)).map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "document": d.label, "applied": name, "result": r }))
        }
        "save" => {
            let v = rt().block_on(pla_bridge::query::call_once(d.port, d.hwnd, pla_bridge::shim::api::CFG_SAVE, &Value::Null)).map_err(|e| format!("{e:#}"))?;
            let state = v.to_string();
            let name = match a["name"].as_str() {
                Some(n) if store.load(&d.key, n).is_some() => {
                    store.update(&d.key, n, &state, None)?;
                    n.to_string()
                }
                Some(n) => {
                    let got = store.save(&d.key, &state, None)?;
                    if got != n {
                        store.rename(&d.key, &got, n)?;
                    }
                    n.to_string()
                }
                None => store.save(&d.key, &state, None)?,
            };
            Ok(json!({ "document": d.label, "saved": name, "summary": pla_ui::configs::brief(&state) }))
        }
        x => Err(format!("unknown action {x} (list / apply / save)")),
    }
}

// ---- 尺寸记录 / 参数

fn dims_tool(d: &Doc, a: &Value) -> Result<Value, String> {
    let f = pla_ui::dims::load_file(&d.key);
    let list = |f: &pla_ui::dims::DimsFile| {
        json!({
            "document": d.label,
            "dims": f.dims.iter().map(|r| json!({ "name": r.name, "kind": r.kind, "value": r.value, "units": r.units, "expr": r.expr })).collect::<Vec<_>>(),
            "params": f.params.iter().map(|p| json!({ "name": p.name, "kind": p.kind, "expr": p.expr, "note": p.note })).collect::<Vec<_>>(),
        })
    };
    match a["action"].as_str().unwrap_or("list") {
        "list" => Ok(list(&f)),
        act @ ("set" | "set_param") => {
            if d.bg {
                return Err("changing dimensions runs through PLAhelper (pla-ui) on the foreground document only".into());
            }
            let req = if act == "set" {
                let ch = a["changes"].as_array().filter(|c| !c.is_empty()).ok_or("set needs changes: [{name, value}]")?;
                json!({ "op": "dims_set", "changes": ch })
            } else {
                json!({ "op": "param_set", "name": a["name"], "expr": a["expr"].as_str().map(String::from).or_else(|| a["expr"].as_f64().map(|x| x.to_string())) })
            };
            let r = bridge::call(&req, Duration::from_secs(10))?;
            if r["ok"] != true {
                return Err(r["error"].as_str().unwrap_or("failed").to_string());
            }
            // 等改完(记录里的值到位, 或没有绑定可改)
            let want: Vec<(String, f64)> = a["changes"].as_array().into_iter().flatten().filter_map(|c| Some((c["name"].as_str()?.to_string(), c["value"].as_f64()?))).collect();
            let t0 = std::time::Instant::now();
            let mut last = pla_ui::dims::load_file(&d.key);
            while t0.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(700));
                last = pla_ui::dims::load_file(&d.key);
                let done = if act == "set" {
                    want.iter().all(|(n, v)| last.dims.iter().any(|r| &r.name == n && (r.value - v).abs() < 1e-3))
                } else {
                    t0.elapsed() > Duration::from_secs(5)
                };
                if done {
                    break;
                }
            }
            let mut out = list(&last);
            out["note"] = json!("check PLAhelper's message if a value did not change (a failed step rolls the whole change back)");
            Ok(out)
        }
        x => Err(format!("unknown action {x} (list / set / set_param)")),
    }
}

// ---- 零件库(全局; 用户 2026-11-18: 要能访问和改动)

fn lib_entry_json(e: &pla_ui::parts_lib::Entry, full: bool) -> Value {
    let pref = e.suppliers.get(e.preferred).or_else(|| e.suppliers.first());
    let mut v = json!({
        "pn": e.pn, "key": e.key(), "sku": e.sku(), "name": e.name, "category": e.category, "fields": e.fields,
        "price": pref.map(|s| s.price.clone()), "supplier": pref.map(|s| s.name.clone()), "spec": e.spec,
    });
    if full {
        v["suppliers"] = json!(e.suppliers.iter().map(|s| json!({ "name": s.name, "sku": s.sku, "url": s.url, "price": s.price, "currency": s.currency, "moq": s.moq, "lead": s.lead, "date": s.date, "process": s.process })).collect::<Vec<_>>());
        v["preferred"] = json!(e.preferred);
        v["aliases"] = json!(e.aliases);
        v["keys"] = json!(e.keys.len());
        v["notes"] = json!(e.notes);
        v["former"] = json!(e.former);
        v["revs"] = json!(e.revs.iter().map(|r| json!({ "rev": r.rev, "date": r.date, "note": r.note, "drawing": r.drawing, "ecn": r.ecn, "keys": r.keys.len() })).collect::<Vec<_>>());
    }
    v["rev"] = json!(e.revs.last().map(|r| r.rev.clone()));
    v
}

/// B5: 一行的版本状态 → JSON。
fn row_rev_json(r: &pla_ui::part_revs::RowRev) -> Value {
    use pla_ui::part_revs::RowRev;
    match r {
        RowRev::None => Value::Null,
        RowRev::Unreleased { pending: None } => json!({ "state": "unreleased", "note": "linked; revision A01 is set at the first release" }),
        RowRev::Unreleased { pending: Some(major) } => json!({ "state": "unreleased", "pendingMajor": major,
            "note": format!("marked as a new {} revision: at the first release the original geometry gets A01 and this one {}", if *major { "major" } else { "minor" }, if *major { "B01" } else { "A02" }) }),
        RowRev::At { rev, current } => json!({ "state": if rev == current { "current" } else { "old_revision" }, "rev": rev, "current": current }),
        RowRev::Modified { current, next, suggest_major, diff } => {
            json!({ "state": "modified", "current": current, "pendingNext": next, "suggestMajor": suggest_major, "diff": diff })
        }
    }
}

fn lib_supplier(v: &Value, old: Option<&pla_ui::parts_lib::Supplier>) -> pla_ui::parts_lib::Supplier {
    let mut s = old.cloned().unwrap_or_default();
    let get = |k: &str| v[k].as_str().map(String::from).or_else(|| v[k].as_f64().map(|x| x.to_string()));
    if let Some(x) = get("name") { s.name = x; }
    if let Some(x) = get("url") { s.url = x; }
    if let Some(x) = get("sku") { s.sku = x; }
    if let Some(x) = get("price") {
        if x != s.price {
            s.date = pla_ui::parts_lib::today();
        }
        s.price = x;
    }
    if let Some(x) = get("currency") { s.currency = x; }
    if let Some(x) = get("moq") { s.moq = x; }
    if let Some(x) = get("lead") { s.lead = x; }
    // 这条报价对应的加工方式("" = 未定)
    if let Some(x) = get("process") { s.process = x; }
    s
}

fn strs_of(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
}

fn parts_library_tool(a: &Value) -> Result<Value, String> {
    use pla_ui::parts_lib as pl;
    let dir = pl::dir();
    let mut lib = pl::load_in(&dir);
    let action = a["action"].as_str().unwrap_or("search");
    let need_pn = |lib: &pl::Library| -> Result<String, String> {
        let q = a["pn"].as_str().ok_or("needs pn")?;
        lib.find_any(q).map(|e| e.key()).ok_or_else(|| format!("no library entry {q}"))
    };
    match action {
        // 单选列的候选(类型 = 分类表; 其它按 BOM 列 id): 以零件库为准, BOM 模板跟着写成一样
        "options" => {
            if let Some(col) = a["column"].as_str().filter(|s| !s.is_empty()) {
                if let Some(xs) = a["options"].as_array() {
                    let list: Vec<String> = xs.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    let renames: Vec<(String, String)> = a["renames"].as_object().map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect()).unwrap_or_default();
                    lib.set_choices(col, list, &renames)?;
                    pl::save_in(&dir, &lib)?;
                }
            }
            Ok(json!({ "types": lib.pn_rule.categories, "options": lib.choices, "renamed": lib.choices_renamed }))
        }
        "search" => {
            let q = a["query"].as_str().unwrap_or("").to_lowercase();
            let cat = a["category"].as_str();
            let limit = a["limit"].as_u64().unwrap_or(50) as usize;
            let hits: Vec<Value> = lib
                .entries
                .iter()
                .filter(|e| cat.is_none_or(|c| e.category == c))
                .filter(|e| {
                    q.is_empty()
                        || e.pn.to_lowercase().contains(&q)
                        || e.suppliers.iter().any(|s| s.sku.to_lowercase().contains(&q))
                        || e.name.to_lowercase().contains(&q)
                        || e.spec.to_lowercase().contains(&q)
                        || e.aliases.iter().any(|x| x.to_lowercase().contains(&q))
                        || e.former.iter().any(|x| x.to_lowercase().contains(&q))
                        || e.fields.values().any(|x| x.to_lowercase().contains(&q))
                })
                .take(limit)
                .map(|e| lib_entry_json(e, false))
                .collect();
            Ok(json!({ "file": dir.join("library.json").display().to_string(), "count": lib.entries.len(), "hits": hits, "categories": lib.pn_rule.categories, "prefix": lib.pn_rule.prefix }))
        }
        "get" => {
            let pn = need_pn(&lib)?;
            Ok(lib_entry_json(lib.find(&pn).unwrap(), true))
        }
        "add" => {
            let name = a["name"].as_str().ok_or("add needs name")?.to_string();
            let fields: std::collections::BTreeMap<String, String> =
                a["fields"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str().map(String::from).or_else(|| v.as_f64().map(|x| x.to_string()))?))).collect()).unwrap_or_default();
            let g = |k: &str| fields.get(k).cloned().unwrap_or_default();
            let category = a["category"].as_str().map(String::from).unwrap_or_else(|| pl::guess_category(&name, &g("model"), &g("material"), &g("origin")).unwrap_or("009").to_string());
            if !lib.pn_rule.categories.contains_key(&category) {
                return Err(format!("unknown category {category} (have: {})", lib.pn_rule.categories.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")));
            }
            let suppliers: Vec<pl::Supplier> = a["suppliers"].as_array().into_iter().flatten().map(|s| lib_supplier(s, None)).collect();
            // no_pn = 先不给料号, 按供应商料号区分(标准件库, 用户 2026-12-17); 同一供应商料号已在库里 → 更新那条
            let no_pn = a["no_pn"].as_bool().unwrap_or(false);
            let existing = if no_pn {
                let s = suppliers.iter().find(|s| !s.sku.is_empty()).ok_or("no_pn needs a supplier with sku")?;
                lib.find_sku(&s.name, &s.sku).cloned()
            } else {
                None
            };
            let pn = match (no_pn, a["pn"].as_str()) {
                (true, _) => existing.as_ref().map(|e| e.pn.clone()).unwrap_or_default(),
                (false, Some(p)) if lib.find_any(p).is_some() => return Err(format!("part number {p} is taken")),
                (false, Some(p)) => p.to_string(),
                (false, None) => {
                    let ctx = pl::PnCtx {
                        project: a["project"].as_str().unwrap_or("").to_string(),
                        jig: a["doc_kind"].as_str() == Some("jig"),
                        series: a["series"].as_u64().unwrap_or(0) as u32,
                    };
                    match a["type"].as_str().and_then(|t| t.chars().next()) {
                        Some(t) => lib.auto_pn_typed(&ctx, t.to_ascii_uppercase()),
                        None => lib.auto_pn(&ctx, &category),
                    }
                }
            };
            if let Some(old) = &existing {
                lib.remove(&old.key());
            }
            let e = pl::Entry {
                pn, name, category, fields, suppliers, preferred: 0,
                aliases: strs_of(&a["aliases"]).unwrap_or_default(), spec: a["spec"].as_str().unwrap_or("").to_string(),
                notes: a["notes"].as_str().unwrap_or("").to_string(),
                keys: existing.as_ref().map(|o| o.keys.clone()).unwrap_or_default(),
                former: existing.as_ref().map(|o| o.former.clone()).unwrap_or_default(),
                ..Default::default()
            };
            let key = e.key();
            lib.upsert(e);
            pl::save_in(&dir, &lib)?;
            Ok(json!({ (if existing.is_some() { "updated" } else { "added" }): lib_entry_json(lib.find(&key).unwrap(), true) }))
        }
        "update" => {
            let mut pn = need_pn(&lib)?;
            // 改分类 = 按新分类重新编号(旧号记进 former)
            if let Some(c) = a["category"].as_str() {
                if !lib.pn_rule.categories.contains_key(c) {
                    return Err(format!("unknown category {c}"));
                }
                if let Some(n) = lib.reclassify(&pn, c) {
                    pn = n;
                }
            }
            let e = lib.find_mut(&pn).unwrap();
            if let Some(n) = a["name"].as_str() {
                e.name = n.into();
            }
            for (k, v) in a["fields"].as_object().into_iter().flatten() {
                match v.as_str().map(String::from).or_else(|| v.as_f64().map(|x| x.to_string())) {
                    Some(x) => {
                        e.fields.insert(k.clone(), x);
                    }
                    None => {
                        e.fields.remove(k);
                    }
                }
            }
            if let Some(s) = a["suppliers"].as_array() {
                e.suppliers = s.iter().map(|x| lib_supplier(x, None)).collect();
                e.preferred = 0;
            }
            // 改 / 加一家: supplier = {name, price, …}(按名字找, 没有就加)
            if a["supplier"].is_object() {
                let nm = a["supplier"]["name"].as_str().unwrap_or("");
                match e.suppliers.iter().position(|s| !nm.is_empty() && s.name == nm) {
                    Some(i) => e.suppliers[i] = lib_supplier(&a["supplier"], Some(&e.suppliers[i])),
                    None => e.suppliers.push(lib_supplier(&a["supplier"], None)),
                }
            }
            if let Some(p) = a["preferred"].as_str() {
                e.preferred = e.suppliers.iter().position(|s| s.name == p).ok_or_else(|| format!("no supplier {p} on {pn}"))?;
            } else if let Some(i) = a["preferred"].as_u64() {
                e.preferred = (i as usize).min(e.suppliers.len().saturating_sub(1));
            }
            if let Some(x) = strs_of(&a["aliases"]) {
                e.aliases = x;
            }
            if let Some(x) = a["spec"].as_str() {
                e.spec = x.into();
            }
            if let Some(x) = a["notes"].as_str() {
                e.notes = x.into();
            }
            pl::save_in(&dir, &lib)?;
            Ok(json!({ "updated": lib_entry_json(lib.find(&pn).unwrap(), true) }))
        }
        "remove" => {
            let pn = need_pn(&lib)?;
            lib.remove(&pn);
            pl::save_in(&dir, &lib)?;
            Ok(json!({ "removed": pn }))
        }
        // B5: 料号的版本记录
        "revs" => {
            let pn = need_pn(&lib)?;
            let e = lib.find(&pn).unwrap();
            Ok(json!({ "pn": pn, "name": e.name, "current": e.revs.last().map(|r| r.rev.clone()),
                       "revs": e.revs.iter().map(|r| json!({ "rev": r.rev, "date": r.date, "note": r.note, "drawing": r.drawing, "ecn": r.ecn, "keys": r.keys })).collect::<Vec<_>>() }))
        }
        "rev_note" => {
            let pn = need_pn(&lib)?;
            let rv = a["rev"].as_str().ok_or("rev_note needs rev")?;
            let e = lib.find_mut(&pn).unwrap();
            let r = e.revs.iter_mut().find(|r| r.rev == rv).ok_or_else(|| format!("{pn} has no revision {rv}"))?;
            r.note = a["note"].as_str().unwrap_or("").to_string();
            pl::save_in(&dir, &lib)?;
            Ok(json!({ "pn": pn, "rev": rv, "note": a["note"] }))
        }
        // BOM 行 ↔ 库: link(pn; pn 为空 = 取消链接)/ from_bom(把这一行存成新条目并链接)/ suggest(库给的建议)
        // B5: match(相似候选 + 版本状态)/ bind(same | new_rev)/ ignore
        "link" | "from_bom" | "suggest" | "match" | "bind" | "ignore" => {
            let d = doc_target(a)?;
            let (scan, _) = doc_scan(&d, a["scope"].as_str().filter(|s| !s.is_empty()))?;
            let mut st = pla_ui::doc_jobs::DocState::load(&d.key);
            st.lib = lib;
            let (rows, _) = pla_ui::bom_table::build(&scan, &st.tpl, &st.edits, &st.lib);
            if action == "suggest" {
                let out: Vec<Value> = rows.iter().map(|r| json!({ "row": r.key, "linked": r.link, "suggest": r.suggest })).collect();
                return Ok(json!({ "document": d.label, "rows": out }));
            }
            if action == "match" {
                use pla_ui::part_match as pm;
                let pool = pm::pool_of(&st.lib);
                let names: std::collections::HashMap<&str, &str> = scan["lines"].as_array().into_iter().flatten().filter_map(|l| Some((l["key"].as_str()?, l["name"].as_str().unwrap_or("")))).collect();
                let only = a["part"].as_str().map(|q| find_row(&rows, &st.tpl, q)).transpose()?;
                let out: Vec<Value> = rows
                    .iter()
                    .filter(|r| !r.manual && only.as_ref().is_none_or(|k| &r.key == k))
                    .filter_map(|r| {
                        let name = names.get(r.key.as_str()).copied().unwrap_or("");
                        let rev = pla_ui::part_revs::row_rev(&st.lib, &st.edits, &r.key);
                        let cands: Vec<Value> = if r.spec.is_some() {
                            Vec::new()
                        } else {
                            pla_ui::part_revs::row_candidates(&pool, &st.edits, &r.key, name)
                                .iter()
                                .map(|c| json!({ "pn": c.pn, "rev": c.rev, "currentRev": c.current, "score": (c.score.score * 10.0).round() / 10.0,
                                                 "kind": c.score.kind, "tier": pm::tier(c), "suggestMajor": c.score.suggest_major(), "diff": c.diff,
                                                 "name": st.lib.find(&c.pn).map(|e| e.name.clone()) }))
                                .collect()
                        };
                        if cands.is_empty() && rev == pla_ui::part_revs::RowRev::None {
                            return None;
                        }
                        Some(json!({ "row": r.key, "name": name, "linked": r.link, "revision": row_rev_json(&rev), "candidates": cands }))
                    })
                    .collect();
                return Ok(json!({ "document": d.label, "thresholds": { "recommend": pm::RECOMMEND, "candidate": pm::CANDIDATE }, "rows": out }));
            }
            let q = a["part"].as_str().ok_or("needs part (row key / part number / name)")?;
            let k = find_row(&rows, &st.tpl, q)?;
            let row = rows.iter().find(|r| r.key == k).unwrap();
            if action == "bind" || action == "ignore" {
                let p = a["pn"].as_str().ok_or("needs pn")?;
                let msg = if action == "ignore" {
                    pla_ui::part_revs::ignore(&mut st.edits, &k, p);
                    format!("{q}: no longer suggesting {p}")
                } else {
                    let how = match a["mode"].as_str().unwrap_or("same") {
                        "same" => pla_ui::part_revs::Bind::Same { rev: a["rev"].as_str().unwrap_or("").to_string() },
                        "new_rev" => pla_ui::part_revs::Bind::NewRev { major: a["major"].as_bool().unwrap_or(false), note: a["note"].as_str().unwrap_or("").to_string() },
                        m => return Err(format!("mode must be same | new_rev (got {m})")),
                    };
                    let pn = pla_ui::part_revs::bind(&mut st.lib, &mut st.edits, &k, p, how)?;
                    pl::save_in(&dir, &st.lib)?;
                    format!("{q} → {pn}")
                };
                pla_ui::bom_table::save_edits(&d.key, &st.edits)?;
                let rev = pla_ui::part_revs::row_rev(&st.lib, &st.edits, &k);
                return Ok(json!({ "document": d.label, "changed": [msg], "row": k, "revision": row_rev_json(&rev) }));
            }
            let pn = if action == "link" {
                match a["pn"].as_str().filter(|p| !p.is_empty()) {
                    Some(p) => {
                        let pn = st.lib.find_any(p).map(|e| e.key()).ok_or_else(|| format!("no library entry {p}"))?;
                        st.edits.links.insert(k.clone(), pn.clone());
                        Some(pn)
                    }
                    None => {
                        st.edits.links.remove(&k);
                        None
                    }
                }
            } else {
                let parts = pla_ui::doc_jobs::bom_parts(&scan, &st.tpl, &st.edits, &st.lib, &st.sheets.purchased);
                let model_name = parts.iter().find(|p| p.2.key == k).map(|p| p.1 .1.clone()).unwrap_or_default();
                let pn = pla_ui::doc_jobs::lib_add_from_row(&mut st.lib, &mut st.edits, &st.tpl, row, &model_name);
                pl::save_in(&dir, &st.lib)?;
                Some(pn)
            };
            pla_ui::bom_table::save_edits(&d.key, &st.edits)?;
            let mut out = table_json(&d, &scan, &st);
            out["changed"] = json!([format!("{q} → {}", pn.clone().unwrap_or_else(|| "unlinked".into()))]);
            if let Some(p) = pn.as_ref().and_then(|p| st.lib.find(p)) {
                out["entry"] = lib_entry_json(p, true);
            }
            Ok(out)
        }
        x => Err(format!("unknown action {x} (search / get / add / update / remove / link / from_bom / suggest / match / bind / ignore / revs / rev_note)")),
    }
}

// ---- BOM 模板(全局; 用户 2026-11-18)

fn val_str(v: &Value) -> Option<String> {
    v.as_str().map(String::from).or_else(|| v.as_f64().map(|x| x.to_string()))
}

/// 一列的 JSON → Col(在 old 上改; null = 去掉该项)。
fn tpl_col(v: &Value, old: Option<&pla_ui::bom_table::Col>) -> Result<pla_ui::bom_table::Col, String> {
    let mut c = old.cloned().unwrap_or(pla_ui::bom_table::Col { id: String::new(), header: String::new(), source: None, formula: None, default: None, sum: false, options: Vec::new(), role: String::new() });
    if let Some(x) = v["id"].as_str() {
        c.id = x.trim().to_string();
    }
    if let Some(x) = v["header"].as_str() {
        c.header = x.to_string();
    }
    let opt = |k: &str, cur: &mut Option<String>| {
        if let Some(o) = v.as_object().and_then(|m| m.get(k)) {
            *cur = val_str(o).filter(|s| !s.is_empty());
        }
    };
    opt("source", &mut c.source);
    opt("formula", &mut c.formula);
    opt("default", &mut c.default);
    // 给了公式就是公式列; 改成 source 就不再是公式列
    if v.get("formula").is_some_and(|f| f.is_string()) && v.get("source").is_none() {
        c.source = None;
    }
    if v.get("source").is_some_and(|s| s.is_string()) && v.get("formula").is_none() {
        c.formula = None;
    }
    if let Some(b) = v["sum"].as_bool() {
        c.sum = b;
    }
    // 候选值: 非空 = 单选(BOM 里只能从这里选), [] = 自由填写
    if let Some(xs) = v["options"].as_array() {
        c.options = xs.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect();
    }
    // 角色: "" 本文档 / part 零件自身属性(和零件库同步)/ type 零件库类型 / process 加工方式(每个 BOM 配置各自)
    if let Some(r) = v["role"].as_str() {
        if !pla_ui::bom_table::ROLES.contains(&r) {
            return Err(format!("role must be one of: (empty) / {}", pla_ui::bom_table::ROLES[1..].join(" / ")));
        }
        c.role = r.to_string();
    }
    if c.header.is_empty() {
        c.header = c.id.clone();
    }
    if c.source.is_none() && c.formula.is_none() {
        c.source = Some("field".into());
    }
    Ok(c)
}

fn tpl_json(name: &str, t: &pla_ui::bom_table::Template) -> Value {
    json!({
        "name": name,
        "columns": t.columns.iter().map(|c| json!({ "id": c.id, "header": c.header, "source": c.source, "formula": c.formula, "default": c.default, "sum": c.sum, "options": c.options, "role": c.role })).collect::<Vec<_>>(),
    })
}

fn bom_template_tool(a: &Value) -> Result<Value, String> {
    use pla_ui::bom_table as bt;
    let dir = bt::dir();
    let list = bt::list_in(&dir);
    let action = a["action"].as_str().unwrap_or("list");
    let need = |k: &str| -> Result<String, String> {
        let n = a[k].as_str().ok_or_else(|| format!("needs {k}"))?;
        list.iter().find(|x| x.as_str() == n).cloned().ok_or_else(|| format!("no BOM template {n} (have: {})", list.join(", ")))
    };
    let note = "Documents pick a template by name (bom_edit template); a document whose template is gone falls back to the first one.";
    match action {
        "list" => Ok(json!({ "dir": dir.display().to_string(), "templates": list, "builtin": bt::BUILTIN_NAME, "sources": bt::SOURCES })),
        "get" => {
            let n = need("name")?;
            Ok(tpl_json(&n, &bt::load_in(&dir, &n)?))
        }
        "create" => {
            let n = a["name"].as_str().ok_or("needs name")?.trim().to_string();
            if !bt::valid_name(&n) || list.contains(&n) {
                return Err(format!("bad or taken template name {n:?}"));
            }
            let t = match a["from"].as_str() {
                Some(f) if f == "builtin" => bt::builtin(),
                Some(_) => bt::load_in(&dir, &need("from")?)?,
                None => bt::builtin(),
            };
            bt::write_in(&dir, &n, &t)?;
            let first = bt::list_in(&dir).first() == Some(&n);
            Ok(json!({ "created": tpl_json(&n, &t), "note": if first { "This name sorts first, so documents that never picked a template now use it (the default = first by name)." } else { "" } }))
        }
        "rename" => {
            let n = need("name")?;
            let nn = a["new_name"].as_str().ok_or("needs new_name")?.trim().to_string();
            if !bt::valid_name(&nn) || list.contains(&nn) {
                return Err(format!("bad or taken template name {nn:?}"));
            }
            std::fs::rename(bt::path_in(&dir, &n), bt::path_in(&dir, &nn)).map_err(|e| e.to_string())?;
            Ok(json!({ "renamed": format!("{n} → {nn}"), "note": note }))
        }
        "remove" => {
            let n = need("name")?;
            bt::remove_in(&dir, &n)?;
            Ok(json!({ "removed": n, "note": note }))
        }
        "edit" => {
            let n = need("name")?;
            let mut t = bt::load_in(&dir, &n)?;
            let mut log = Vec::new();
            if let Some(cols) = a["columns"].as_array() {
                t.columns = cols.iter().map(|c| tpl_col(c, None)).collect::<Result<_, _>>()?;
                log.push(format!("columns replaced ({})", t.columns.len()));
            }
            for c in a["remove_columns"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
                let before = t.columns.len();
                t.columns.retain(|x| x.id != c);
                if t.columns.len() == before {
                    return Err(format!("no column {c}"));
                }
                log.push(format!("removed {c}"));
            }
            for u in a["update_columns"].as_array().into_iter().flatten() {
                let id = u["id"].as_str().ok_or("update_columns items need id")?;
                let i = t.columns.iter().position(|c| c.id == id).ok_or_else(|| format!("no column {id}"))?;
                let mut u2 = u.clone();
                if let Some(o) = u2.as_object_mut() {
                    o.remove("id");
                }
                t.columns[i] = tpl_col(&u2, Some(&t.columns[i]))?;
                log.push(format!("updated {id}"));
            }
            for c in a["add_columns"].as_array().into_iter().flatten() {
                let col = tpl_col(c, None)?;
                let at = match c["after"].as_str() {
                    Some(x) => t.columns.iter().position(|c| c.id == x).map(|i| i + 1).ok_or_else(|| format!("no column {x} (after)"))?,
                    None => t.columns.len(),
                };
                log.push(format!("added {}", col.id));
                t.columns.insert(at, col);
            }
            if let Some(order) = a["order"].as_array() {
                let ids: Vec<&str> = order.iter().filter_map(|x| x.as_str()).collect();
                let mut out = Vec::new();
                for id in &ids {
                    let i = t.columns.iter().position(|c| c.id == *id).ok_or_else(|| format!("no column {id} (order)"))?;
                    out.push(t.columns.remove(i));
                }
                out.append(&mut t.columns); // 没列到的保持原顺序排在后面
                t.columns = out;
                log.push("reordered".into());
            }
            bt::check(&t)?;
            bt::write_in(&dir, &n, &t)?;
            Ok(json!({ "template": tpl_json(&n, &t), "changed": log, "note": "PLAhelper picks the change up within a second; see the result with bom_table." }))
        }
        x => Err(format!("unknown action {x} (list / get / create / rename / remove / edit)")),
    }
}

// ---- 孔规格方案(全局; 用户 2026-11-18)

fn hole_size_json(s: &pla_ui::hole_presets::HoleSize) -> Value {
    serde_json::to_value(s).unwrap_or_default()
}

fn hole_table_tool(a: &Value) -> Result<Value, String> {
    use pla_ui::hole_presets as hp;
    let dir = hp::dir();
    let list = hp::list_in(&dir);
    let active = hp::active_in(&dir);
    let action = a["action"].as_str().unwrap_or("list");
    let pick = |k: &str| -> Result<String, String> {
        match a[k].as_str() {
            None if k == "name" => Ok(active.clone()),
            None => Err(format!("needs {k}")),
            Some(n) => list.iter().find(|x| x.as_str() == n).cloned().ok_or_else(|| format!("no hole table {n} (have: {})", list.join(", "))),
        }
    };
    let bad_name = |n: &str| n.trim().is_empty() || n.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || list.iter().any(|x| x == n);
    match action {
        "list" => Ok(json!({ "dir": dir.display().to_string(), "tables": list, "active": active, "builtin": hp::BUILTIN_NAME })),
        "get" => {
            let n = pick("name")?;
            Ok(json!({ "name": n, "active": n == active, "sizes": hp::load_in(&dir, &n)?.iter().map(hole_size_json).collect::<Vec<_>>() }))
        }
        "create" => {
            let n = a["name"].as_str().ok_or("needs name")?.trim().to_string();
            if bad_name(&n) {
                return Err(format!("bad or taken hole table name {n:?}"));
            }
            // from: 省略 = 复制当前方案; "builtin" = 内置 ISO; 其它 = 那个方案
            let sizes = match a["from"].as_str() {
                None => hp::load_in(&dir, &active).unwrap_or_else(|_| hp::builtin()),
                Some("builtin") => hp::builtin(),
                Some(_) => hp::load_in(&dir, &pick("from")?)?,
            };
            hp::write_in(&dir, &n, &sizes)?;
            Ok(json!({ "created": n, "sizes": sizes.len() }))
        }
        "rename" => {
            let n = pick("name")?;
            let nn = a["new_name"].as_str().ok_or("needs new_name")?.trim().to_string();
            hp::rename_in(&dir, &n, &nn)?;
            if n == active {
                pla_ui::prefs::save_value("hole_preset", json!(nn))?;
            }
            Ok(json!({ "renamed": format!("{n} → {nn}") }))
        }
        "remove" => {
            let n = pick("name")?;
            if a["name"].is_null() {
                return Err("remove needs an explicit name".into());
            }
            hp::remove_in(&dir, &n)?;
            Ok(json!({ "removed": n, "active": hp::active_in(&dir) }))
        }
        "select" => {
            let n = pick("name")?;
            pla_ui::prefs::save_value("hole_preset", json!(n))?;
            Ok(json!({ "active": n, "note": "PLAhelper's hole panel switches within a second." }))
        }
        "edit" => {
            let n = pick("name")?;
            let mut sizes = hp::load_in(&dir, &n)?;
            let mut log = Vec::new();
            let num = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())));
            for v in a["set"].as_array().into_iter().flatten() {
                let size = v["size"].as_str().ok_or("set items need size")?.trim().to_string();
                let i = sizes.iter().position(|s| s.size.eq_ignore_ascii_case(&size));
                let mut s = match i {
                    Some(i) => sizes[i].clone(),
                    None => {
                        let all = ["clearance", "tap", "cbD", "cbDepth", "cskD"].iter().all(|k| num(v, k).is_some());
                        if !all {
                            return Err(format!("new size {size} needs clearance, tap, cbD, cbDepth and cskD"));
                        }
                        hp::HoleSize { size: size.clone(), clearance: 0.0, tap: 0.0, cb_d: 0.0, cb_depth: 0.0, csk_d: 0.0 }
                    }
                };
                for (k, f) in [("clearance", &mut s.clearance), ("tap", &mut s.tap), ("cbD", &mut s.cb_d), ("cbDepth", &mut s.cb_depth), ("cskD", &mut s.csk_d)] {
                    if let Some(x) = num(v, k) {
                        *f = x;
                    }
                }
                match i {
                    Some(i) => {
                        log.push(format!("updated {size}"));
                        sizes[i] = s;
                    }
                    None => {
                        log.push(format!("added {size}"));
                        sizes.push(s);
                    }
                }
            }
            for r in a["remove_sizes"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
                let before = sizes.len();
                sizes.retain(|s| !s.size.eq_ignore_ascii_case(r));
                if sizes.len() == before {
                    return Err(format!("no size {r} in {n}"));
                }
                log.push(format!("removed {r}"));
            }
            // 按公称直径排(M2 < M2.5 < M10), 认不出的放后面
            let dia = |s: &str| s.trim_start_matches(['M', 'm']).split(['x', 'X', '×']).next().and_then(|x| x.parse::<f64>().ok()).unwrap_or(f64::MAX);
            sizes.sort_by(|x, y| dia(&x.size).total_cmp(&dia(&y.size)));
            let warn = hp::check(&sizes)?;
            hp::write_in(&dir, &n, &sizes)?;
            Ok(json!({ "name": n, "changed": log, "warnings": warn, "sizes": sizes.iter().map(hole_size_json).collect::<Vec<_>>() }))
        }
        x => Err(format!("unknown action {x} (list / get / create / rename / remove / select / edit)")),
    }
}

/// model_hole 的 size → 按当前孔规格方案填 d / cbD / cbDepth / cskD / tapD(显式给的数值优先)。
fn hole_from_table(a: &Value) -> Result<Value, String> {
    let Some(size) = a["size"].as_str().map(|s| s.trim().to_string()).or_else(|| a["size"].as_f64().map(|d| format!("M{d}"))) else {
        return Ok(a.clone());
    };
    use pla_ui::hole_presets as hp;
    let dir = hp::dir();
    let name = a["table"].as_str().map(String::from).unwrap_or_else(|| hp::active_in(&dir));
    let sizes = hp::load_in(&dir, &name)?;
    hole_params(a, &size, &name, &sizes)
}

fn hole_params(a: &Value, size: &str, name: &str, sizes: &[pla_ui::hole_presets::HoleSize]) -> Result<Value, String> {
    let s = sizes.iter().find(|s| s.size.eq_ignore_ascii_case(&size)).ok_or_else(|| format!("no size {size} in hole table {name} (have: {})", sizes.iter().map(|s| s.size.as_str()).collect::<Vec<_>>().join(", ")))?;
    let tap = a["usage"].as_str() == Some("tap");
    let mut out = a.clone();
    let mut fill = |k: &str, v: f64| {
        if out.get(k).is_none_or(|x| x.is_null()) {
            out[k] = json!(v);
        }
    };
    let has_stack = a["stack"].as_array().is_some_and(|x| !x.is_empty());
    fill("d", if tap && !has_stack { s.tap } else { s.clearance });
    match a["type"].as_str() {
        Some("counterbore") => {
            fill("cbD", s.cb_d);
            fill("cbDepth", s.cb_depth);
        }
        Some("countersink") => fill("cskD", s.csk_d),
        _ => {}
    }
    if has_stack {
        fill("tapD", s.tap);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hole_size_from_table() {
        let sizes = pla_ui::hole_presets::builtin();
        let p = |a: Value| hole_params(&a, a["size"].as_str().unwrap(), "ISO metric", &sizes);
        let cb = p(json!({"face": "f", "size": "M4", "type": "counterbore"})).unwrap();
        assert_eq!((cb["d"].as_f64(), cb["cbD"].as_f64(), cb["cbDepth"].as_f64()), (Some(4.5), Some(8.0), Some(4.4)));
        assert!(cb.get("cskD").is_none());
        let tap = p(json!({"face": "f", "size": "m4", "usage": "tap"})).unwrap();
        assert_eq!(tap["d"].as_f64(), Some(3.3));
        // 组合孔: d = 过孔, 最后一件 tapD = 底孔
        let st = p(json!({"face": "f", "size": "M5", "usage": "tap", "stack": ["7"]})).unwrap();
        assert_eq!((st["d"].as_f64(), st["tapD"].as_f64()), (Some(5.5), Some(4.2)));
        // 显式数值优先
        let ex = p(json!({"face": "f", "size": "M3", "type": "countersink", "d": 3.2})).unwrap();
        assert_eq!((ex["d"].as_f64(), ex["cskD"].as_f64()), (Some(3.2), Some(6.7)));
        assert!(p(json!({"face": "f", "size": "M7"})).unwrap_err().contains("M7"));
    }
}
