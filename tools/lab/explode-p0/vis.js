(async () => {
  const MODE = '__MODE__';
  const e = window.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  if (document.body.getAttribute('command')) return 'BUSY';
  const st = window.__P0;
  const v = st.target;
  const objs = [];
  for (const l of v._lods) { if (l.faces && l.faces.mesh) objs.push(l.faces.mesh); if (l.edges) { if (l.edges.line) objs.push(l.edges.line); if (l.edges.occluded) objs.push(l.edges.occluded); } }
  const out = { mode: MODE };
  if (MODE.startsWith('hide')) v.visible = false;
  if (MODE.startsWith('show')) v.visible = true;
  if (MODE.startsWith('meshoff')) objs.forEach(o => { o.position.set(0, 0, 80); o.updateMatrixWorld(true); });
  if (MODE.startsWith('meshon')) objs.forEach(o => { o.position.set(0, 0, 0); o.updateMatrixWorld(true); });
  if (MODE === 'update' || /\+u/.test(MODE)) { try { e.scene.update(); out.updated = true; } catch (x) { out.uerr = String(x).slice(0, 200); } }
  for (let i = 0; i < 4; i++) { vp.setNeedsRender(); await frame(); }
  out.vis = v.visible; out.meshz = objs.map(o => o.position.z);
  return JSON.stringify(out);
})()
