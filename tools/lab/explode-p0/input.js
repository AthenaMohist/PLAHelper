(async () => {
  const MODE = '__MODE__'; // capture=0|1
  const W = window;
  const e = W.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const oc = vp.orbitControls;
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  if (document.body.getAttribute('command')) return 'BUSY';
  const lp = vp.lastPointerEvent;
  if (lp && lp.isTrusted && performance.now() - lp.timeStamp < 3000) return 'USER ACTIVE';
  const capture = MODE.includes('capture=1');
  const canvas = vp.renderer ? vp.renderer.domElement : vp.container.querySelector('canvas');
  const rect = canvas.getBoundingClientRect();
  // target: Box.006 center on screen
  const find = (nm) => e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } }).view;
  const g = find('Box.006')._lods[0].faces.mesh.geometry; g.computeBoundingBox();
  const p = g.boundingBox.getCenter(g.boundingBox.min.clone()).project(vp.camera);
  const ox = rect.left + (p.x + 1) / 2 * rect.width, oy = rect.top + (1 - p.y) / 2 * rect.height;
  const ex = rect.left + rect.width * 0.15, ey = rect.top + rect.height * 0.2; // empty area
  const log = { capture, obj: [Math.round(ox), Math.round(oy)] };
  // capture layer: what an "explode edit mode" would install
  let swallowed = 0;
  const types = ['pointerdown', 'pointermove', 'pointerup', 'mousedown', 'mousemove', 'mouseup', 'click', 'dblclick', 'contextmenu', 'wheel'];
  const guard = (ev) => { if (ev.target === canvas || canvas.contains(ev.target)) { swallowed++; ev.stopImmediatePropagation(); ev.preventDefault(); } };
  if (capture) types.forEach(t => W.addEventListener(t, guard, { capture: true, passive: false }));
  const fire = (type, x, y, button, buttons) => {
    const init = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, button, buttons, pointerId: 1, pointerType: 'mouse', isPrimary: true, view: W };
    const Ctor = type.startsWith('pointer') ? W.PointerEvent : W.MouseEvent;
    canvas.dispatchEvent(new Ctor(type, init));
  };
  const drag = async (x0, y0, x1, y1, button) => {
    const bs = button === 0 ? 1 : button === 1 ? 4 : 2;
    fire('pointerdown', x0, y0, button, bs); fire('mousedown', x0, y0, button, bs);
    for (let i = 1; i <= 10; i++) { const x = x0 + (x1 - x0) * i / 10, y = y0 + (y1 - y0) * i / 10; fire('pointermove', x, y, -1, bs); fire('mousemove', x, y, -1, bs); await frame(); }
    fire('pointerup', x1, y1, button, 0); fire('mouseup', x1, y1, button, 0);
    await sleep(80);
  };
  const q0 = oc.quaternion.clone(), qe0 = oc.quaternionEnd.clone();
  const t0 = oc.target && oc.target.clone(), te0 = oc.targetEnd && oc.targetEnd.clone();
  const z0 = [oc.zoom, oc.zoomEnd, oc.radius, oc.radiusEnd];
  const sel0 = e.selection.selected.solids.size;
  const camSaved = W.__PLA__.call('cam.get');
  try {
    // 1) middle / right drag on empty area (orbit or pan, whichever Plasticity binds)
    for (const b of [1, 2]) {
      await drag(ex, ey, ex + 120, ey + 60, b);
      for (let i = 0; i < 6; i++) await frame();
      log['drag' + b] = { dq: +(1 - Math.abs(oc.quaternion.dot(q0))).toFixed(6), dt: t0 ? +oc.target.distanceTo(t0).toFixed(6) : null };
      oc.quaternion.copy(q0); oc.quaternionEnd.copy(qe0); if (t0) { oc.target.copy(t0); oc.targetEnd.copy(te0); }
    }
    // 2) left click on the object
    for (let i = 0; i < 3; i++) { fire('pointermove', ox + i, oy, -1, 0); fire('mousemove', ox + i, oy, -1, 0); await frame(); } await sleep(120);
    fire('pointerdown', ox, oy, 0, 1); fire('mousedown', ox, oy, 0, 1); await sleep(30);
    fire('pointerup', ox, oy, 0, 0); fire('mouseup', ox, oy, 0, 0); fire('click', ox, oy, 0, 0);
    await sleep(250); for (let i = 0; i < 4; i++) await frame();
    log.selAfterClick = e.selection.selected.solids.size;
    // 3) wheel
    canvas.dispatchEvent(new W.WheelEvent('wheel', { bubbles: true, cancelable: true, clientX: ex, clientY: ey, deltaY: 120 }));
    for (let i = 0; i < 6; i++) await frame();
    log.wheel = { dz: +(oc.zoom - z0[0]).toFixed(6), dr: +(oc.radius - z0[2]).toFixed(6) };
  } finally {
    if (capture) types.forEach(t => W.removeEventListener(t, guard, { capture: true }));
    // restore camera + selection
    oc.quaternion.copy(q0); oc.quaternionEnd.copy(qe0); if (t0) { oc.target.copy(t0); oc.targetEnd.copy(te0); }
    oc.zoom = z0[0]; oc.zoomEnd = z0[1]; oc.radius = z0[2]; oc.radiusEnd = z0[3];
    try { const o = JSON.parse(camSaved).v; W.__PLA__.call('cam.set', o); } catch (x) { log.camErr = String(x); }
    for (let i = 0; i < 20; i++) { try { oc.update(); } catch (_) { } vp.setNeedsRender(); await frame(); }
    if (e.selection.selected.solids.size !== sel0 && sel0 === 0) { try { e.selection.selected.removeAll(); } catch (x) { log.selRestoreErr = String(x); } }
    for (let i = 0; i < 6; i++) { vp.setNeedsRender(); await frame(); }
  }
  log.swallowed = swallowed;
  log.selFinal = e.selection.selected.solids.size;
  log.camBack = +(1 - Math.abs(oc.quaternion.dot(q0))).toFixed(8);
  log.cmd = document.body.getAttribute('command');
  return JSON.stringify(log);
})()
