(() => {
  const e = window.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const cam = vp.camera;
  const rect = vp.container.getBoundingClientRect();
  const out = [];
  for (const it of e.geo.items) {
    const v = it.view;
    if (v.constructor.name !== 'Solid') continue;
    const m = v._lods[0] && v._lods[0].faces && v._lods[0].faces.mesh;
    if (!m || !m.geometry) continue;
    if (!m.geometry.boundingBox) m.geometry.computeBoundingBox();
    const bb = m.geometry.boundingBox;
    const c = bb.getCenter(bb.min.clone());
    const p = c.clone().project(cam);
    out.push({ n: e.nodes.getName(e.nodes.item2key(v)), sx: Math.round((p.x + 1) / 2 * rect.width), sy: Math.round((1 - p.y) / 2 * rect.height), size: bb.getSize(bb.min.clone()).toArray().map(Math.round), vis: v.visible, nodeVis: e.nodes.isVisible(e.nodes.item2key(v)) });
  }
  return JSON.stringify({ rect: [rect.x, rect.y, rect.width, rect.height], out });
})()
