(async () => {
  const W = window, e = W.__PLA_EDITOR__, P = W.__PLA__;
  const vp = [...e.viewports][0];
  const oc = vp.orbitControls;
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const find = (nm) => e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } }).view;
  const g = find('Box.001')._lods[0].faces.mesh.geometry; g.computeBoundingBox();
  const c = g.boundingBox.getCenter(g.boundingBox.min.clone()); c.z += 0.05;
  const canvas = vp.renderer ? vp.renderer.domElement : vp.container.querySelector('canvas');
  const r = canvas.getBoundingClientRect();
  const TA = [r.left + r.width * 0.45, r.top + r.height * 0.5];
  const proj = () => { const p = c.clone().project(vp.camera); return [r.left + (p.x + 1) / 2 * r.width, r.top + (1 - p.y) / 2 * r.height]; };
  const base = JSON.parse(P.call('cam.get')).v;
  const settle = async () => { for (let i = 0; i < 25; i++) { try { oc.update(); } catch (_) { } vp.setNeedsRender(); await frame(); } };
  const Z = base.orbit.zoom * 6;
  const apply = async (fx, fy) => { const o = JSON.parse(JSON.stringify(base)); o.orbit.zoom = o.orbit.zoomEnd = Z; o.zoom = Z; o.orbit.focal = o.orbit.focalEnd = [fx, fy, 0]; P.call('cam.set', o); await settle(); return proj(); };
  let fx = base.orbit.focal[0], fy = base.orbit.focal[1];
  let pa = await apply(fx, fy);
  for (let it = 0; it < 4; it++) {
    const h = 0.01;
    const px = await apply(fx + h, fy), py = await apply(fx, fy + h);
    const J = [[(px[0] - pa[0]) / h, (py[0] - pa[0]) / h], [(px[1] - pa[1]) / h, (py[1] - pa[1]) / h]];
    const det = J[0][0] * J[1][1] - J[0][1] * J[1][0];
    const r0 = TA[0] - pa[0], r1 = TA[1] - pa[1];
    fx += (J[1][1] * r0 - J[0][1] * r1) / det; fy += (-J[1][0] * r0 + J[0][0] * r1) / det;
    pa = await apply(fx, fy);
    if (Math.hypot(TA[0] - pa[0], TA[1] - pa[1]) < 1) break;
  }
  return JSON.stringify({ pa: pa.map(Math.round), TA: TA.map(Math.round), zoom: vp.camera.zoom });
})()
