// Spatial D-pad navigation over [data-focusable] elements.
//
// Candidates are compared by layout position (offsetLeft/offsetTop), which
// ignores transforms, so a grid mid-scroll or a scaled focused card does not
// skew the choice. Each [data-region] remembers its last focus, so leaving
// the grid for the rail and coming back lands where you left. A region's
// data-exit-<dir>="other" sends that direction straight to `other`.
//
// Focus is a class toggled directly on two elements: a move never re-renders
// anything, which is what keeps the Pi at 60 fps (spike/README.md).

export type Direction = 'up' | 'down' | 'left' | 'right';

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export type RectOf = (el: HTMLElement) => Rect;

export function layoutRect(el: HTMLElement): Rect {
  let x = 0;
  let y = 0;
  for (let n: HTMLElement | null = el; n; n = n.offsetParent as HTMLElement | null) {
    x += n.offsetLeft;
    y += n.offsetTop;
  }
  return { x, y, w: el.offsetWidth, h: el.offsetHeight };
}

const regionOf = (el: HTMLElement): string | null =>
  el.closest<HTMLElement>('[data-region]')?.dataset.region ?? null;

/** How far `to` lies in `dir` from `from`, or null if it is not that way. */
export function score(from: Rect, to: Rect, dir: Direction): number | null {
  const fcx = from.x + from.w / 2;
  const fcy = from.y + from.h / 2;
  const tcx = to.x + to.w / 2;
  const tcy = to.y + to.h / 2;
  let along: number;
  let across: number;
  switch (dir) {
    case 'right':
      along = to.x - (from.x + from.w);
      across = tcy - fcy;
      break;
    case 'left':
      along = from.x - (to.x + to.w);
      across = tcy - fcy;
      break;
    case 'down':
      along = to.y - (from.y + from.h);
      across = tcx - fcx;
      break;
    case 'up':
      along = from.y - (to.y + to.h);
      across = tcx - fcx;
      break;
  }
  if (along < -1) return null;
  // Off-axis distance weighs more, so "down" prefers the card directly below
  // over a nearer one diagonally.
  return Math.max(along, 0) + Math.abs(across) * 2;
}

export interface Nav {
  focus(el: HTMLElement | null | undefined): void;
  clear(): void;
  available(el: HTMLElement | null | undefined, within?: string): el is HTMLElement;
  /** `within` keeps the move inside one region (the benchmark uses it). */
  move(dir: Direction, within?: string): boolean;
  readonly current: HTMLElement | null;
}

export interface NavOptions {
  root?: ParentNode;
  rectOf?: RectOf;
  onFocus?: (el: HTMLElement) => void;
  region?: () => string | undefined;
}

export function createNav({ root = document, rectOf = layoutRect, onFocus, region = () => undefined }: NavOptions = {}): Nav {
  let current: HTMLElement | null = null;
  const memory = new Map<string, HTMLElement>();

  function clear() {
    current?.classList.remove('focused');
    if (current instanceof HTMLInputElement) current.blur();
    current = null;
  }

  function focus(el: HTMLElement | null | undefined) {
    if (el === current || !available(el)) return;
    current?.classList.remove('focused');
    current = el;
    el.classList.add('focused');
    const region = regionOf(el);
    if (region) memory.set(region, el);
    onFocus?.(el);
  }

  function remembered(region: string): HTMLElement | null {
    const el = memory.get(region);
    if (available(el, region)) return el;
    const candidates = root.querySelectorAll<HTMLElement>(`[data-region="${region}"] [data-focusable], [data-region="${region}"][data-focusable]`);
    return Array.from(candidates).find((candidate) => available(candidate, region)) ?? null;
  }

  function available(el: HTMLElement | null | undefined, within = region()): el is HTMLElement {
    if (!el?.isConnected || el.closest('[inert]') || (within && regionOf(el) !== within)) return false;
    const rect = rectOf(el);
    return rect.w > 0 && rect.h > 0;
  }

  function move(dir: Direction, within = region()): boolean {
    if (!available(current, within)) return false;
    const fromRegion = regionOf(current);
    const from = rectOf(current);
    let best: HTMLElement | null = null;
    let bestScore = Infinity;
    for (const el of root.querySelectorAll<HTMLElement>('[data-focusable]')) {
      if (el === current || el.closest('[inert]')) continue;
      if (within && regionOf(el) !== within) continue;
      const rect = rectOf(el);
      if (rect.w <= 0 || rect.h <= 0) continue;
      const s = score(from, rect, dir);
      if (s !== null && s < bestScore) {
        best = el;
        bestScore = s;
      }
    }
    if (!best) return false;
    const region = regionOf(best);
    if (region !== fromRegion && !within) {
      const exitKey = `exit${dir[0].toUpperCase()}${dir.slice(1)}`;
      const exit = current.closest<HTMLElement>('[data-region]')?.dataset[exitKey];
      // An exit rule goes to that region's memory (or its first item);
      // otherwise the target region's memory, if any, beats the nearest item.
      const target = exit ? remembered(exit) : region ? memory.get(region) : undefined;
      if (available(target)) best = target;
    }
    focus(best);
    return true;
  }

  return {
    focus,
    clear,
    available,
    move,
    get current() {
      return current;
    },
  };
}
