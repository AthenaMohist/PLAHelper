(async () => {
  const MODE = '__MODE__'; // save | orbit dx=.. dy=.. | zoom | restore
  const W = window, e = W.__PLA_EDITOR__, P = W.__PLA__;
  const vp = [...e.viewports][0];
  const oc = vp.orbitControls;
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const st = W.__P0;
  const settle = async () => { for (let i = 0; i < 20; i++) { try { oc.update(); } catch (_) { } vp.setNeedsRender(); await frame(); } };
  if (MODE === 'save') { st.camSaved = P.call('cam.get'); return 'saved'; }
  if (MODE === 'restore') { P.call('cam.set', JSON.parse(st.camSaved).v); await settle(); return 'restored'; }
  const canvas = vp.renderer ? vp.renderer.domElement : vp.container.querySelector('canvas');
  const r = canvas.getBoundingClientRect();
  const fire = (type, x, y, button, buttons) => canvas.dispatchEvent(new (type.startsWith('pointer') ? W.PointerEvent : W.MouseEvent)(type, { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, button, buttons, pointerId: 1, pointerType: 'mouse', isPrimary: true, view: W }));
  if (MODE.startsWith('orbit')) {
    const dx = Number((MODE.match(/dx=(-?\d+)/) || [])[1] || 150), dy = Number((MODE.match(/dy=(-?\d+)/) || [])[1] || 0);
    const x0 = r.left + r.width * 0.15, y0 = r.top + r.height * 0.2;
    fire('pointerdown', x0, y0, 1, 4); fire('mousedown', x0, y0, 1, 4);
    for (let i = 1; i <= 12; i++) { fire('pointermove', x0 + dx * i / 12, y0 + dy * i / 12, -1, 4); fire('mousemove', x0 + dx * i / 12, y0 + dy * i / 12, -1, 4); await frame(); }
    fire('pointerup', x0 + dx, y0 + dy, 1, 0); fire('mouseup', x0 + dx, y0 + dy, 1, 0);
  }
  await settle();
  return MODE + ' done';
})()
