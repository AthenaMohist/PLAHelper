(async () => {
  const MODE = '__MODE__';
  const e = window.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const st = window.__P0;
  const find = (nm) => e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } }).view;
  const ctr = (v) => { const g = v._lods[0].faces.mesh.geometry; g.computeBoundingBox(); return g.boundingBox.getCenter(g.boundingBox.min.clone()); };
  const a = find('Box.001'), b = find('Box.006');
  const d = ctr(b).sub(ctr(a)).multiplyScalar(0.6);
  const tscene = e.temps.temporaryObjects;
  if (MODE.startsWith('on')) {
    const where = MODE.includes('helpers') ? 'helpers' : 'temps';
    const lod = a._lods[0];
    st.ov = [lod.faces.mesh, lod.edges.line].map(p => { const c = p.clone(); c.layers.mask = vp.camera.layers.mask; c.position.copy(d); c.updateMatrixWorld(true); return c; });
    st.ov.forEach(c => where === 'helpers' ? e.helpers.add(c) : tscene.add(c));
    a.visible = false;
  } else {
    (st.ov || []).forEach(c => { if (c.parent) c.parent.remove(c); try { e.helpers.remove(c); } catch (_) { } });
    st.ov = []; a.visible = true;
  }
  for (let i = 0; i < 4; i++) { vp.setNeedsRender(); await frame(); }
  return JSON.stringify({ mode: MODE, d: d.toArray().map(x => +x.toFixed(4)), temps: tscene.children.length, helpers: e.helpers.scene.children.length });
})()
