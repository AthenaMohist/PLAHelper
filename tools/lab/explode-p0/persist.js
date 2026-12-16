(async () => {
  const W = window, e = W.__PLA_EDITOR__;
  const vp = [...e.viewports][0];
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const st = W.__P0;
  const find = (nm) => e.geo.items.find(x => { try { return e.nodes.getName(e.nodes.item2key(x.view)) === nm; } catch (_) { return false; } }).view;
  const a = find('Box.001'), b = find('Box.006');
  const T = e.temps.temporaryObjects;
  const state = (tag) => ({ tag, aVis: a.visible, temps: T.children.length, sel: e.selection.selected.solids.size });
  const log = [state('start')];
  // selection change (programmatic, then cleared — doc had empty selection)
  try { e.selection.selected.add(b); } catch (x) { log.push('addErr ' + x); }
  for (let i = 0; i < 6; i++) { vp.setNeedsRender(); await frame(); }
  log.push(state('afterSelect'));
  try { e.selection.selected.removeAll(); } catch (x) { log.push('rmErr ' + x); }
  for (let i = 0; i < 6; i++) { vp.setNeedsRender(); await frame(); }
  log.push(state('afterDeselect'));
  try { e.scene.update(); } catch (x) { log.push('updErr ' + x); }
  for (let i = 0; i < 6; i++) { vp.setNeedsRender(); await frame(); }
  log.push(state('afterSceneUpdate'));
  return JSON.stringify(log);
})()
