(async () => {
  const MODE = '__MODE__';
  const e = window.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const st = window.__P0;
  const out = { mode: MODE };
  if (document.body.getAttribute('command')) return 'BUSY';
  // optional: pick by name
  if (MODE.startsWith('pick:')) {
    const nm = MODE.slice(5);
    const it = e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } });
    if (!it) return 'not found ' + nm;
    st.target = it.view; return 'picked ' + nm;
  }
  if (MODE === 'names') {
    return JSON.stringify(e.geo.items.map(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) + ':' + x.view.constructor.name; } catch (_) { return '?'; } }));
  }
  const v = st.target;
  const objs = [];
  for (const l of v._lods) { if (l.faces && l.faces.mesh) objs.push(l.faces.mesh); if (l.edges) { if (l.edges.line) objs.push(l.edges.line); if (l.edges.occluded) objs.push(l.edges.occluded); } }
  const dz = Number((MODE.match(/dz=(-?\d+)/) || [])[1] || 0);
  if (MODE.startsWith('apply')) { objs.forEach(o => { o.position.set(0, 0, dz); o.updateMatrix(); o.updateMatrixWorld(true); }); }
  if (MODE === 'restore') { objs.forEach(o => { o.position.set(0, 0, 0); o.updateMatrix(); o.updateMatrixWorld(true); }); }
  const n = Number((MODE.match(/frames=(\d+)/) || [])[1] || 2);
  for (let i = 0; i < n; i++) { vp.setNeedsRender(); await frame(); }
  out.pos = objs.map(o => o.position.z);
  out.mw = objs.map(o => o.matrixWorld.elements[14]);
  return JSON.stringify(out);
})()
