(() => {
  const W = window, e = W.__PLA_EDITOR__;
  let hidden = 0, moved = 0, viewMoved = 0;
  for (const it of e.geo.items) {
    const v = it.view;
    if (v.visible === false) hidden++;
    if (v.position && (v.position.x || v.position.y || v.position.z)) viewMoved++;
    for (const l of (v._lods || [])) for (const o of [l.faces && l.faces.mesh, l.edges && l.edges.line, l.edges && l.edges.occluded]) if (o && (o.position.x || o.position.y || o.position.z)) moved++;
  }
  const doc = JSON.parse(W.__PLA__.call('doc.state') || '{}');
  delete W.__P0;
  return JSON.stringify({ hidden, moved, viewMoved, temps: e.temps.temporaryObjects.children.length, helpers: e.helpers.scene.children.length, sel: e.selection.selected.solids.size, doc, cmd: document.body.getAttribute('command'), title: document.title });
})()
