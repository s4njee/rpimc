// Spatial D-pad navigation over [data-focusable] elements.
//
// Candidates are compared by layout position (offsetLeft/offsetTop), which
// ignores transforms, so a grid mid-scroll-animation or a scaled focused card
// does not skew the choice. Each [data-region] remembers its last focus, so
// leaving the grid for the rail and coming back lands where you left. A
// region's data-exit-<dir>="other" sends that direction straight to `other`.

function layoutRect(el) {
  let x = 0, y = 0;
  for (let n = el; n; n = n.offsetParent) {
    x += n.offsetLeft;
    y += n.offsetTop;
  }
  return { x, y, w: el.offsetWidth, h: el.offsetHeight };
}

const regionOf = (el) => el.closest('[data-region]')?.dataset.region ?? null;

// How far `to` lies in `dir` from `from`, or null if it is not in that direction.
function score(from, to, dir) {
  const fcx = from.x + from.w / 2, fcy = from.y + from.h / 2;
  const tcx = to.x + to.w / 2, tcy = to.y + to.h / 2;
  let along, across;
  switch (dir) {
    case 'right': along = to.x - (from.x + from.w); across = tcy - fcy; break;
    case 'left': along = from.x - (to.x + to.w); across = tcy - fcy; break;
    case 'down': along = to.y - (from.y + from.h); across = tcx - fcx; break;
    case 'up': along = from.y - (to.y + to.h); across = tcx - fcx; break;
  }
  if (along < -1) return null;
  // Off-axis distance weighs more, so "down" prefers the card directly below
  // over a nearer one diagonally.
  return Math.max(along, 0) + Math.abs(across) * 2;
}

export function createNav({ onFocus }) {
  let current = null;
  const memory = new Map();

  function focus(el) {
    if (!el || el === current) return;
    current?.classList.remove('focused');
    current = el;
    el.classList.add('focused');
    const region = regionOf(el);
    if (region) memory.set(region, el);
    onFocus?.(el);
  }

  // `within` keeps the move inside one region (the benchmark uses it).
  function move(dir, within = null) {
    if (!current) return false;
    const from = layoutRect(current);
    let best = null, bestScore = Infinity;
    for (const el of document.querySelectorAll('[data-focusable]')) {
      if (el === current || el.offsetParent === null) continue;
      if (within && regionOf(el) !== within) continue;
      const s = score(from, layoutRect(el), dir);
      if (s !== null && s < bestScore) {
        best = el;
        bestScore = s;
      }
    }
    if (!best) return false;
    const region = regionOf(best);
    // A region can name where leaving it in a direction goes, e.g. the rail
    // always hands Right to the grid rather than to whatever is nearest.
    const exit = current.closest('[data-region]')?.dataset[`exit${dir[0].toUpperCase()}${dir.slice(1)}`];
    if (exit && region !== regionOf(current) && !within) {
      const target = memory.get(exit)?.isConnected ? memory.get(exit)
        : document.querySelector(`[data-region="${exit}"] [data-focusable]`);
      if (target) { focus(target); return true; }
    }
    if (region !== regionOf(current)) {
      const remembered = memory.get(region);
      if (remembered?.isConnected) best = remembered;
    }
    focus(best);
    return true;
  }

  return { focus, move, get current() { return current; } };
}
