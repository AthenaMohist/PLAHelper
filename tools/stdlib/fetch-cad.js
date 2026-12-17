#!/usr/bin/env node
// 标准件库下载器(用户 2026-12-17): 用 CDP 驱动一个专用 Chrome 配置, 在嘉立创 FA 上逐个打开零件页、点"下载模型 → 确定下载"(真实鼠标事件),
// 把 STEP 存到 <PLAHelper>/stdlib/<group>/<item>/<sku>.step, 记 manifest; 不经过大模型。
// Standard-parts fetcher: drives a dedicated Chrome profile over CDP (no deps, Node >= 22 WebSocket).
//
//   node fetch-cad.js login                 打开专用 Chrome, 在里面登录嘉立创 FA(只需一次; 登录状态留在 stdlib/.chrome)
//   node fetch-cad.js resolve <code>...     按系列代码(如 EDLW-S1)搜出系列页 id(serial), 打印 JSON
//   node fetch-cad.js run [jobs.json] [--only item,item] [--limit N]   下载(已下过的跳过, 可断点续)
//   node fetch-cad.js import [library.json] 把 manifest 里下好的件写进零件库(不给料号, 供应商料号 + 零件页 URL)
//
// 环境变量: STDLIB_DIR(默认 仓库上一级/stdlib), CHROME(chrome.exe 路径), CDP_PORT(默认 9351), PLA_LIB(零件库 json)
'use strict';
const fs = require('fs');
const path = require('path');
const os = require('os');
const { spawn } = require('child_process');

const REPO = path.resolve(__dirname, '..', '..');
const ROOT = process.env.STDLIB_DIR || path.resolve(REPO, '..', 'stdlib');
const PROFILE = path.join(ROOT, '.chrome');
const INCOMING = path.join(ROOT, '_incoming');
const MANIFEST = path.join(ROOT, 'manifest.json');
const PORT = +(process.env.CDP_PORT || 9351);
const CHROME = process.env.CHROME || 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const JLC = '嘉立创FA';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);

// ---------------- CDP ----------------
async function version() {
  try {
    const r = await fetch(`http://127.0.0.1:${PORT}/json/version`);
    return await r.json();
  } catch {
    return null;
  }
}

async function ensureChrome(startUrl) {
  let v = await version();
  if (!v) {
    fs.mkdirSync(PROFILE, { recursive: true });
    const p = spawn(CHROME, [`--user-data-dir=${PROFILE}`, `--remote-debugging-port=${PORT}`, '--no-first-run', '--no-default-browser-check', startUrl || 'about:blank'], { detached: true, stdio: 'ignore' });
    p.unref();
    for (let i = 0; i < 40 && !v; i++) {
      await sleep(250);
      v = await version();
    }
    if (!v) throw new Error('Chrome did not open the debugging port ' + PORT);
  }
  return v;
}

class Cdp {
  constructor(ws) {
    this.ws = ws;
    this.id = 0;
    this.wait = new Map();
    this.handlers = [];
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.id && this.wait.has(m.id)) {
        const { res, rej } = this.wait.get(m.id);
        this.wait.delete(m.id);
        m.error ? rej(new Error(m.error.message)) : res(m.result);
      } else if (m.method) {
        for (const h of this.handlers) h(m);
      }
    };
  }
  static async open(url) {
    const ws = new WebSocket(url);
    await new Promise((res, rej) => {
      ws.onopen = res;
      ws.onerror = rej;
    });
    return new Cdp(ws);
  }
  send(method, params = {}, sessionId) {
    const id = ++this.id;
    const msg = { id, method, params };
    if (sessionId) msg.sessionId = sessionId;
    this.ws.send(JSON.stringify(msg));
    return new Promise((res, rej) => this.wait.set(id, { res, rej }));
  }
  on(fn) {
    this.handlers.push(fn);
  }
  close() {
    this.ws.close();
  }
}

class Page {
  constructor(cdp, sid, targetId) {
    this.cdp = cdp;
    this.sid = sid;
    this.targetId = targetId;
  }
  send(m, p) {
    return this.cdp.send(m, p, this.sid);
  }
  async eval(expr) {
    const r = await this.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  }
  async goto(url) {
    await this.send('Page.navigate', { url });
    for (let i = 0; i < 80; i++) {
      await sleep(250);
      if ((await this.eval('document.readyState').catch(() => '')) === 'complete') break;
    }
  }
  // 可见、文字完全等于 text 的元素(优先 tag), 滚到视野中间, 返回中心点(CSS px)
  async center(text, tag = '*') {
    return this.eval(`(() => {
      const t = ${JSON.stringify(text)};
      const els = [...document.querySelectorAll(${JSON.stringify(tag)})].filter(e => e.textContent.trim() === t && e.offsetParent && e.getBoundingClientRect().width > 0);
      const e = els[els.length - 1]; if (!e) return null;
      e.scrollIntoView({ block: 'center', inline: 'center' });
      const r = e.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    })()`);
  }
  async click(pt) {
    const base = { x: pt.x, y: pt.y, button: 'left', clickCount: 1 };
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: pt.x, y: pt.y });
    await this.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...base });
    await sleep(40);
    await this.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...base });
  }
  async clickText(text, tag = '*', timeout = 8000) {
    const t0 = Date.now();
    while (Date.now() - t0 < timeout) {
      const c = await this.center(text, tag).catch(() => null);
      if (c) {
        await sleep(150); // 滚动后稳定
        const c2 = (await this.center(text, tag).catch(() => null)) || c;
        await this.click(c2);
        return true;
      }
      await sleep(200);
    }
    return false;
  }
}

// withDownloads: 只有真要下载的命令才设下载目录。setDownloadBehavior 跟着设它的连接走 ——
// 调试命令连上设一次、断开时 Chrome 会把下载行为复位(文件落回默认的"下载"文件夹), 正在跑的 run 就找不到文件了
async function connect(withDownloads = false) {
  const v = await ensureChrome();
  const cdp = await Cdp.open(v.webSocketDebuggerUrl);
  const { targetInfos } = await cdp.send('Target.getTargets');
  let t = targetInfos.find((x) => x.type === 'page' && !x.url.startsWith('devtools'));
  const targetId = t ? t.targetId : (await cdp.send('Target.createTarget', { url: 'about:blank' })).targetId;
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  const page = new Page(cdp, sessionId, targetId);
  await page.send('Page.enable');
  await page.send('Runtime.enable');
  // 下载: 存 _incoming/<guid>, 完成后改名搬走
  fs.mkdirSync(INCOMING, { recursive: true });
  if (withDownloads) await cdp.send('Browser.setDownloadBehavior', { behavior: 'allowAndName', downloadPath: INCOMING, eventsEnabled: true });
  const downloads = new Map();
  cdp.on((m) => {
    if (m.method === 'Browser.downloadWillBegin') downloads.set(m.params.guid, { name: m.params.suggestedFilename, state: 'inProgress' });
    if (m.method === 'Browser.downloadProgress') {
      const d = downloads.get(m.params.guid) || {};
      d.state = m.params.state;
      downloads.set(m.params.guid, d);
    }
  });
  return { cdp, page, downloads };
}

async function waitDownload(downloads, since, timeout = 60000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    for (const [guid, d] of downloads) {
      if (since.has(guid)) continue;
      if (d.state === 'completed') return { guid, name: d.name, file: path.join(INCOMING, guid) };
      if (d.state === 'canceled') return null;
    }
    await sleep(250);
  }
  return null;
}

// ---------------- manifest ----------------
function loadManifest() {
  try {
    return JSON.parse(fs.readFileSync(MANIFEST, 'utf8'));
  } catch {
    return { parts: {} };
  }
}
function saveManifest(m) {
  fs.mkdirSync(ROOT, { recursive: true });
  fs.writeFileSync(MANIFEST + '.tmp', JSON.stringify(m, null, 1));
  fs.renameSync(MANIFEST + '.tmp', MANIFEST);
}

// ---------------- 嘉立创 FA ----------------
const jlcUrl = (serial, code, model) => `https://www.jlcfa.com/serial/${serial}.html?codeModel=${encodeURIComponent(code)}&productModel=${encodeURIComponent(model)}`;

// 打开零件页, 型号生成成功(页面上出现完整型号 + "型号已生成")→ true
async function jlcOpen(page, serial, code, model) {
  await page.goto(jlcUrl(serial, code, model));
  // 完整型号出现, 且前后不是型号字符(防 M10-L10 命中 M10-L100)
  const probe = `(() => { const t = document.body.innerText, m = ${JSON.stringify(model)}; if (!t.includes('型号已生成')) return false;
    const w = c => !!c && /[A-Za-z0-9._-]/.test(c); for (let i = t.indexOf(m); i >= 0; i = t.indexOf(m, i + 1)) { if (!w(t[i - 1]) && !w(t[i + m.length])) return true; } return false; })()`;
  for (let i = 0; i < 40; i++) {
    const ok = await page.eval(probe).catch(() => false);
    if (ok) return true;
    await sleep(250);
  }
  return false;
}

async function jlcDownload(page, downloads) {
  const before = new Set(downloads.keys());
  // 打开格式框: 用 DOM click(只是开对话框, 不是下载; 小窗口布局下鼠标点这个按钮不稳); 真正下载的"确定下载"用真实鼠标事件
  // 页面刚出型号时按钮的事件可能还没挂上 → 点了等对话框, 没出来再点
  let opened = false;
  for (let k = 0; k < 6 && !opened; k++) {
    const clicked = await page.eval(`(() => { const b = [...document.querySelectorAll('button')].find(e => e.textContent.trim() === '下载模型' && e.offsetParent); if (!b) return false; b.click(); return true; })()`).catch(() => false);
    for (let i = 0; i < 10 && clicked && !opened; i++) {
      await sleep(200);
      opened = !!(await page.center('确定下载', 'button').catch(() => null));
    }
    if (!opened) await sleep(500);
  }
  if (!opened) throw new Error('format dialog did not open');
  const step = await page.eval(`(() => { const r = document.querySelector('input[type=radio][value=step]'); return r ? r.checked : null; })()`);
  if (step === false) await page.clickText('Step', 'label');
  if (!(await page.clickText('确定下载', 'button'))) throw new Error('no 确定下载 button');
  return waitDownload(downloads, before);
}

// 系列代码 → 系列页 id: 搜索代码, 从那一行"去选购"链接的 href 读 serial(链接里带 codeModel), 顺带读标题和"低价型号"示例
async function jlcResolve(page, code) {
  await page.goto(`https://www.jlcfa.com/search?q=${encodeURIComponent(code)}`);
  for (let i = 0; i < 40; i++) {
    const r = await page.eval(`(() => {
      const code = ${JSON.stringify(code)};
      const a = [...document.querySelectorAll('a[href*="/serial/"]')].find(a => { try { return new URL(a.href).searchParams.get('codeModel') === code; } catch { return false; } });
      if (!a) return null;
      const serial = (a.href.match(/\\/serial\\/(\\d+)\\.html/) || [])[1];
      let row = a; while (row && !row.innerText.includes(code + '\\n')) row = row.parentElement;
      const lines = row ? row.innerText.split('\\n').map(s => s.trim()).filter(Boolean) : [];
      const k = lines.indexOf('低价型号');
      return { serial, title: lines[lines.indexOf(code) - 1] || '', example: k >= 0 ? lines[k + 1] : '' };
    })()`).catch(() => null);
    if (r) return { code, ...r };
    await sleep(250);
  }
  return { code, error: 'not found in search' };
}

// ---------------- jobs ----------------
// job: { item, group, name (如 "内六角圆柱头螺钉 GB/T 70.1"), serial, code, pattern ("EDLA-S1-M{d}-L{l}"), d: [..], l: [候选, 按序试], label ("M{d}x{l}") }
//      或 models: [{ label, cands: [...] }]
// pattern 可以是数组(型号格式拿不准时按序试); l 可以是 { "<d>": [..] } 按规格给不同长度候选; label 不含 {l} 时同一规格只下一个
function expandJob(j) {
  if (j.models) return j.models;
  const fill = (s, d, l) => s.replace(/\{d\}/g, d).replace(/\{l\}/g, l);
  const pats = Array.isArray(j.pattern) ? j.pattern : [j.pattern];
  const lens = (d) => (Array.isArray(j.l) ? j.l : j.l && typeof j.l === 'object' ? j.l[d] || j.l['*'] || [''] : ['']);
  return (j.d || ['']).map((d) => ({
    label: String(d), // manifest 里按规格去重的键
    cands: lens(d).flatMap((l) => pats.map((p) => ({ model: fill(p, d, l), label: fill(j.label || '{d}', d, l) }))),
  }));
}

async function run(jobsFile, only, limit) {
  const jobs = JSON.parse(fs.readFileSync(jobsFile, 'utf8')).jobs.filter((j) => !only || only.includes(j.item));
  const man = loadManifest();
  const { cdp, page, downloads } = await connect(true);
  // 下载要登录(没登录点"下载模型"只会弹登录): 先确认页头有"客编"
  await page.goto('https://www.jlcfa.com/');
  let signed = false;
  for (let i = 0; i < 30 && !signed; i++) {
    await sleep(300);
    signed = await page.eval(`/客编/.test(document.body.innerText)`).catch(() => false);
  }
  if (!signed) {
    cdp.close();
    throw new Error('Not signed in to jlcfa.com in the dedicated Chrome (' + PROFILE + '). Run "node fetch-cad.js login", sign in, then run again.');
  }
  let n = 0;
  for (const j of jobs) {
    // 没写 serial 的任务: 按 code 去搜索页查一次, 记进 manifest(下次不用再查)
    if (!j.serial) {
      man.serials = man.serials || {};
      if (!man.serials[j.code]) {
        const r = await jlcResolve(page, j.code);
        if (!r.serial) {
          log('MISS', j.item, 'series', j.code, r.error || 'no serial');
          continue;
        }
        man.serials[j.code] = r.serial;
        saveManifest(man);
      }
      j.serial = man.serials[j.code];
    }
    for (const size of expandJob(j)) {
      const done = Object.values(man.parts).find((p) => p.item === j.item && p.size === size.label && p.status === 'ok');
      if (done) continue;
      if (limit && n >= limit) break;
      let got = null;
      let failed = null;
      for (const c of size.cands) {
        const cand = typeof c === 'string' ? { model: c, label: size.label } : c;
        if (!(await jlcOpen(page, j.serial, j.code, cand.model))) {
          log('  -', cand.model, 'not offered');
          continue;
        }
        // 有这个型号但下载失败 → 不再试别的长度(下次 run 重试这一规格)
        const d = await jlcDownload(page, downloads).catch((e) => (log('  !', cand.model, e.message), null));
        if (!d) {
          failed = cand.model;
          break;
        }
        const dir = path.join(ROOT, j.group, j.item);
        fs.mkdirSync(dir, { recursive: true });
        const ext = (path.extname(d.name) || '.step').toLowerCase();
        const file = path.join(dir, cand.model + ext);
        // 下载行为被别的连接复位过 → 文件在默认"下载"文件夹, 用原文件名找回来
        const src = fs.existsSync(d.file) ? d.file : path.join(os.homedir(), 'Downloads', d.name);
        if (!fs.existsSync(src)) {
          log('  !', cand.model, 'download finished but file not found');
          failed = cand.model;
          break;
        }
        fs.renameSync(src, file);
        got = { item: j.item, group: j.group, size: size.label, label: cand.label, name: `${j.name} ${cand.label}`.trim(), supplier: JLC, sku: cand.model, url: jlcUrl(j.serial, j.code, cand.model), file: path.relative(ROOT, file), bytes: fs.statSync(file).size, status: 'ok', date: new Date().toISOString().slice(0, 10) };
        break;
      }
      const key = `${j.item}|${size.label}`;
      man.parts[key] = got || (failed ? { item: j.item, group: j.group, size: size.label, supplier: JLC, status: 'failed', sku: failed } : { item: j.item, group: j.group, size: size.label, supplier: JLC, status: 'missing', tried: size.cands.map((c) => (typeof c === 'string' ? c : c.model)) });
      saveManifest(man);
      log(got ? 'ok  ' : failed ? 'FAIL' : 'MISS', j.item, size.label, got ? got.sku : failed || '');
      n++;
      await sleep(800); // 别太快
    }
  }
  cdp.close();
}

// ---------------- 零件库导入 ----------------
const CATEGORY = { screw: '004', combo: '004', nut: '004', washer: '004', pin: '004', circlip: '004', spring: '007', profile: '007', profile_acc: '007' };
function today() {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}
function importLib(libFile) {
  const lib = JSON.parse(fs.readFileSync(libFile, 'utf8').replace(/^\uFEFF/, ''));
  lib.entries = lib.entries || [];
  const man = loadManifest();
  let added = 0,
    updated = 0;
  for (const p of Object.values(man.parts).filter((p) => p.status === 'ok')) {
    let e = lib.entries.find((e) => (e.suppliers || []).some((s) => s.name === p.supplier && s.sku === p.sku));
    const sup = { name: p.supplier, sku: p.sku, url: p.url, price: '', currency: 'CNY', moq: '', lead: '', date: today() };
    if (!e) {
      e = { pn: '', name: p.name, category: CATEGORY[p.group] || '004', fields: { model: p.sku }, suppliers: [sup], preferred: 0, aliases: [], keys: [], notes: `stdlib ${p.item} · ${p.file}` };
      lib.entries.push(e);
      added++;
    } else {
      const s = e.suppliers.find((s) => s.name === p.supplier && s.sku === p.sku);
      s.url = p.url;
      if (!e.name) e.name = p.name;
      updated++;
    }
  }
  fs.writeFileSync(libFile + '.tmp', JSON.stringify(lib, null, 2));
  fs.renameSync(libFile + '.tmp', libFile);
  log(`library ${libFile}: +${added}, updated ${updated}, total ${lib.entries.length}`);
}

// ---------------- main ----------------
(async () => {
  const [cmd, ...args] = process.argv.slice(2);
  const opt = (k) => {
    const i = args.indexOf(k);
    return i >= 0 ? args.splice(i, 2)[1] : null;
  };
  if (cmd === 'login') {
    await ensureChrome('https://www.jlcfa.com/');
    log('Chrome open with profile', PROFILE, '- sign in to jlcfa.com there, then run "run".');
  } else if (cmd === 'resolve') {
    const { cdp, page } = await connect();
    const out = [];
    for (const c of args) {
      const r = await jlcResolve(page, c);
      log(JSON.stringify(r));
      out.push(r);
    }
    console.log(JSON.stringify(out));
    cdp.close();
  } else if (cmd === 'spec') {
    // spec <serial> <code> ...: 系列页的型号模板 + 左侧参数及可选值(写 jobs 用)
    const { cdp, page } = await connect();
    for (let i = 0; i + 1 < args.length; i += 2) {
      await page.goto(`https://www.jlcfa.com/serial/${args[i]}.html?codeModel=${encodeURIComponent(args[i + 1])}`);
      await sleep(2500);
      const r = await page.eval(`(() => { const t = document.body.innerText; const k = t.indexOf('产品型号'); const a = t.indexOf('常规选型'), b = t.indexOf('查看参数含义');
        return { model: t.slice(k, k + 120).replace(/\\s+/g, ' '), params: (a >= 0 && b > a ? t.slice(a, b) : '').replace(/\\n+/g, ' ').slice(0, 900) }; })()`);
      console.log(args[i + 1], JSON.stringify(r));
    }
    cdp.close();
  } else if (cmd === 'click') {
    // 调试: 在当前页 (x, y) 发一次真实鼠标点击, 报告点到的元素和 8 s 内的下载
    const { cdp, page, downloads } = await connect(true);
    const pt = { x: +args[0], y: +args[1] };
    console.log('hit', await page.eval(`(() => { const e = document.elementFromPoint(${pt.x}, ${pt.y}); return e ? e.tagName + ' ' + e.textContent.trim().slice(0, 30) : null; })()`));
    await page.click(pt);
    console.log('download', JSON.stringify(await waitDownload(downloads, new Set(), 8000)));
    cdp.close();
  } else if (cmd === 'eval') {
    // 调试: 在当前页执行一段 JS, 打印结果
    const { cdp, page } = await connect();
    console.log(JSON.stringify(await page.eval(args.join(' ')), null, 1));
    cdp.close();
  } else if (cmd === 'run') {
    const only = opt('--only');
    const limit = +opt('--limit') || 0;
    await run(args[0] || path.join(__dirname, 'jobs.json'), only && only.split(','), limit);
  } else if (cmd === 'import') {
    importLib(args[0] || process.env.PLA_LIB || path.join(REPO, 'src', 'target', 'release', 'parts-library', 'library.json'));
  } else {
    console.log('usage: node fetch-cad.js login | resolve <code>... | run [jobs.json] [--only a,b] [--limit N] | import [library.json]');
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
