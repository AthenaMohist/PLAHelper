(async () => {
  const MODE = '__MODE__';
  const e = window.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  if (document.body.getAttribute('command')) return 'BUSY';
  const lp = vp.lastPointerEvent;
  if (!MODE.startsWith('off') && lp && performance.now() - lp.timeStamp < 3000) return 'USER ACTIVE';
  const st = window.__P0;
  const v = st.target;
  const out = { mode: MODE };
  const dz = Number((MODE.match(/dz=(-?[\d.]+)/) || [])[1] || 0.08);
  const where = (MODE.match(/in=(\w+)/) || [])[1] || 'helpers';
  const tscene = e.temps && e.temps.temporaryObjects;
  const addTo = (c) => where === 'temps' ? tscene.add(c) : where === 'helpersNoDepth' || where === 'helpers' ? e.helpers.add(c) : null;
  const rmFrom = (c) => { try { if (c.parent) c.parent.remove(c); } catch (_) { } try { e.helpers.remove(c); } catch (_) { } };
  if (MODE.startsWith('on')) {
    const lod = v._lods[0];
    const parts = [lod.faces.mesh, lod.edges.line].filter(Boolean);
    st.clones = parts.map(p => {
      const c = p.clone();
      if (where === 'helpersNoDepth') { c.material = p.material.clone(); c.material.depthTest = false; c.renderOrder = 998; }
      c.matrixAutoUpdate = true; c.position.set(0, 0, dz); c.updateMatrixWorld(true); c.visible = true; c.layers.mask = vp.camera.layers.mask;
      return c;
    });
    out.layers = parts.map(p => p.layers.mask);
    out.drawRange = parts.map(p => p.geometry.drawRange && [p.geometry.drawRange.start, p.geometry.drawRange.count]);
    out.groups = parts.map(p => p.geometry.groups && p.geometry.groups.length);
    st.clones.forEach(addTo);
    st.where = where;
    v.visible = false;
    out.helperKids = e.helpers.scene.children.length; out.tempKids = tscene && tscene.children.length;
  }
  if (MODE.startsWith('move')) { (st.clones || []).forEach(c => { c.position.set(0, 0, dz); c.updateMatrixWorld(true); }); }
  if (MODE.startsWith('off')) {
    (st.clones || []).forEach(rmFrom);
    (st.clones || []).forEach(c => { if (st.where === 'helpersNoDepth') try { c.material.dispose(); } catch (_) { } });
    st.clones = [];
    v.visible = true;
    out.helperKids = e.helpers.scene.children.length; out.tempKids = tscene && tscene.children.length;
  }
  for (let i = 0; i < 4; i++) { vp.setNeedsRender(); await frame(); }
  return JSON.stringify(out);
})()
