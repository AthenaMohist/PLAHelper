(async () => {
  const MODE = '__MODE__';
  const W = window, e = W.__PLA_EDITOR__, P = W.__PLA__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  if (document.body.getAttribute('command')) return 'BUSY';
  const st = W.__P0;
  const find = (nm) => e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } }).view;
  const a = find('Box.001');
  const out = { mode: MODE };
  const off = () => {
    (st.tr || []).forEach(c => { try { e.helpers.remove(c); } catch (_) { } if (c.parent) c.parent.remove(c); if (c.__own) { try { c.geometry.dispose(); c.material.dispose(); } catch (_) { } } });
    st.tr = []; a.visible = true;
  };
  if (MODE.startsWith('on')) {
    off();
    const lod = a._lods[0];
    const g = lod.faces.mesh.geometry; g.computeBoundingBox();
    const c0 = g.boundingBox.getCenter(g.boundingBox.min.clone());
    const d = c0.clone().set(0.05, -0.03, 0.10); // exploded offset (internal units)
    const clones = [lod.faces.mesh, lod.edges.line].map(p => { const c = p.clone(); c.layers.mask = vp.camera.layers.mask; c.position.copy(d); c.updateMatrixWorld(true); return c; });
    // dashed trail: fat line (LineSegments2 + LineMaterial, same classes Plasticity uses for edges)
    const src = lod.edges.line;
    const geo = new src.geometry.constructor();
    const p1 = c0.clone().add(d);
    const knee = c0.clone().add(d.clone().set(0, 0, d.z)); // polyline: up first, then sideways
    geo.setPositions([c0.x, c0.y, c0.z, knee.x, knee.y, knee.z, knee.x, knee.y, knee.z, p1.x, p1.y, p1.z]);
    const mat = src.material.clone();
    mat.color && mat.color.set(0xd04010);
    mat.linewidth = 2; mat.dashed = true; mat.dashSize = 0.006; mat.gapSize = 0.004; mat.dashScale = 1;
    if (mat.resolution && src.material.resolution) mat.resolution.copy(src.material.resolution);
    mat.depthTest = true; mat.transparent = false; mat.needsUpdate = true;
    const line = new src.constructor(geo, mat);
    line.computeLineDistances && line.computeLineDistances();
    line.layers.mask = vp.camera.layers.mask; line.renderOrder = 997; line.__own = true; line.frustumCulled = false;
    if (MODE.includes('solid')) { mat.dashed = false; mat.needsUpdate = true; }
    if (MODE.includes('wide')) mat.linewidth = 4;
    if (MODE.includes('nodepth')) { mat.depthTest = false; line.renderOrder = 1000; }
    out.p = [c0.toArray(), knee.toArray(), p1.toArray()].map(a => a.map(x => +x.toFixed(4)));
    out.dashedDefine = !!(mat.defines && ('USE_DASH' in mat.defines));
    st.tr = clones.concat([line]);
    const T = e.temps.temporaryObjects;
    st.tr.forEach((c, i) => (MODE.includes('temps') || (MODE.includes('mix') && i < 2)) ? T.add(c) : e.helpers.add(c));
    a.visible = false;
  }
  if (MODE.startsWith('off')) off();
  for (let i = 0; i < 4; i++) { vp.setNeedsRender(); await frame(); }
  out.helpers = e.helpers.scene.children.length;
  return JSON.stringify(out);
})()
