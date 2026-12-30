import { describe, expect, it } from 'vitest';
import { createNav, score, type Rect } from './nav';

// A rail of two items at x=0, and a 3×2 grid of 100×150 cards with 20px gaps
// to its right. Rects come from data attributes: the test DOM has no layout.
function setup() {
  document.body.innerHTML = `
    <nav data-region="rail" data-exit-right="grid">
      <div data-focusable id="home" data-rect="0,0,80,80"></div>
      <div data-focusable id="movies" data-rect="0,100,80,80"></div>
    </nav>
    <div data-region="grid">
      ${[0, 1, 2, 3, 4, 5]
        .map((i) => `<div data-focusable id="c${i}" data-rect="${200 + (i % 3) * 120},${Math.floor(i / 3) * 170},100,150"></div>`)
        .join('')}
    </div>`;
  const rectOf = (el: HTMLElement): Rect => {
    const [x, y, w, h] = el.dataset.rect!.split(',').map(Number);
    return { x, y, w, h };
  };
  const nav = createNav({ rectOf });
  const $ = (id: string) => document.getElementById(id)!;
  return { nav, $ };
}

describe('score', () => {
  const from = { x: 0, y: 0, w: 100, h: 100 };
  it('rejects candidates behind the direction', () => {
    expect(score(from, { x: -200, y: 0, w: 100, h: 100 }, 'right')).toBeNull();
  });
  it('prefers the aligned candidate over a nearer diagonal one', () => {
    const below = score(from, { x: 0, y: 300, w: 100, h: 100 }, 'down')!;
    const diagonal = score(from, { x: 150, y: 120, w: 100, h: 100 }, 'down')!;
    expect(below).toBeLessThan(diagonal);
  });
});

describe('createNav', () => {
  it('moves through the grid', () => {
    const { nav, $ } = setup();
    nav.focus($('c0'));
    expect(nav.move('right')).toBe(true);
    expect(nav.current?.id).toBe('c1');
    nav.move('down');
    expect(nav.current?.id).toBe('c4');
    expect(nav.move('down')).toBe(false);
  });

  it('marks exactly one element focused', () => {
    const { nav, $ } = setup();
    nav.focus($('c0'));
    nav.move('right');
    expect(document.querySelectorAll('.focused').length).toBe(1);
  });

  it('returns to the remembered card when coming back from the rail', () => {
    const { nav, $ } = setup();
    nav.focus($('c4'));
    nav.focus($('movies'));
    nav.move('right');
    expect(nav.current?.id).toBe('c4');
  });

  it('follows the rail exit rule even when another region is nearer', () => {
    const { nav, $ } = setup();
    nav.focus($('home'));
    nav.move('right');
    expect(nav.current?.id).toBe('c0');
  });

  it('stays inside a region when asked', () => {
    const { nav, $ } = setup();
    nav.focus($('c0'));
    expect(nav.move('left', 'grid')).toBe(false);
    expect(nav.current?.id).toBe('c0');
  });

  it('skips an inert page and clears a detached focus ring', () => {
    const { nav, $ } = setup();
    const old = $('c0');
    nav.focus(old);
    old.parentElement!.setAttribute('inert', '');
    expect(nav.available(old)).toBe(false);
    nav.focus($('home'));
    expect(nav.move('right')).toBe(false);
    nav.focus(old);
    expect(nav.current?.id).toBe('home');
    const home = $('home');
    home.remove();
    expect(nav.available(home)).toBe(false);
    nav.clear();
    expect(home.classList.contains('focused')).toBe(false);
  });
});
