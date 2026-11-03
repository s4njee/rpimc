import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { api } from './api/client';
import { runBench } from './bench';
import { createNav, type Direction } from './nav/nav';

const THEMES = ['atrium', 'ember'];
const KEY_DIRS: Record<string, Direction> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
};

// Placeholder titles until the library lands (story L1.4); enough cards to
// exercise scrolling and the benchmark.
const WORDS_A = ['Silent', 'Last', 'Hollow', 'Crimson', 'Northern', 'Paper', 'Glass', 'Distant'];
const WORDS_B = ['Harbor', 'Signal', 'Garden', 'Frontier', 'Engine', 'Orchard', 'Station', 'Tide'];

export function App() {
  const params = new URLSearchParams(location.search);
  const count = Number(params.get('cards') || 300);
  const cards = Array.from({ length: count }, (_, i) => ({
    id: i,
    title: `The ${WORDS_A[i % 8]} ${WORDS_B[(i * 3 + (i >> 3)) % 8]}`,
    meta: `${1968 + ((i * 7) % 57)} · ${84 + ((i * 13) % 71)} min`,
  }));

  const [host, setHost] = createSignal('');
  const [clock, setClock] = createSignal('');
  const [hud, setHud] = createSignal<string | null>(null);
  const [toast, setToast] = createSignal<string | null>(null);
  let grid!: HTMLDivElement;
  let benching = false;
  let gridOffset = -1;

  // Keep the focused card on the second visible row; the grid moves by
  // transform so scrolling stays on the compositor.
  function scrollGridTo(card: HTMLElement) {
    const viewport = grid.parentElement!;
    const rowGap = parseFloat(getComputedStyle(grid).rowGap) || 0;
    const max = Math.max(0, grid.offsetHeight - viewport.clientHeight + 96);
    const target = Math.min(max, Math.max(0, card.offsetTop - (card.offsetHeight + rowGap)));
    if (target !== gridOffset) {
      gridOffset = target;
      grid.style.transform = `translate3d(0, ${-target}px, 0)`;
    }
  }

  const nav = createNav({
    onFocus(el) {
      if (el.classList.contains('card')) scrollGridTo(el);
    },
  });

  let toastTimer = 0;
  function showToast(text: string, ms = 4000) {
    setToast(text);
    clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => setToast(null), ms);
  }

  function cycleTheme() {
    const root = document.documentElement;
    root.dataset.theme = THEMES[(THEMES.indexOf(root.dataset.theme ?? '') + 1) % THEMES.length];
    // Column count is a theme token: re-pin the scroll for the new layout.
    const current = nav.current;
    if (current?.classList.contains('card')) requestAnimationFrame(() => scrollGridTo(current));
  }

  // The frame meter only runs while shown: an idle rAF loop costs GPU time.
  function toggleHud() {
    if (hud() !== null) return setHud(null);
    setHud('…');
    let last = performance.now();
    let frames = 0;
    let worst = 0;
    let windowStart = last;
    const tick = (t: number) => {
      if (hud() === null) return;
      worst = Math.max(worst, t - last);
      last = t;
      frames++;
      if (t - windowStart >= 500) {
        const fps = (frames * 1000) / (t - windowStart);
        setHud(`${fps.toFixed(0)} fps  worst ${worst.toFixed(1)} ms\n${innerWidth}×${innerHeight}`);
        frames = 0;
        worst = 0;
        windowStart = t;
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }

  async function bench() {
    if (benching) return;
    benching = true;
    showToast('Benchmark running (B cancels)', 2500);
    const result = await runBench(nav, 'grid', params, () => !benching);
    const done = benching;
    benching = false;
    if (!result || !done) return showToast('Benchmark cancelled', 1500);
    void api.bench(result).catch(() => {});
    showToast(
      `${result.fps} fps · p95 ${result.p95_ms} ms · p99 ${result.p99_ms} ms\n` +
        `${result.missed_1} of ${result.frames} frames missed a refresh`,
      10000,
    );
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape' || e.key === 'Backspace') {
      benching = false;
      e.preventDefault();
      return;
    }
    if (benching) return;
    const dir = KEY_DIRS[e.key];
    if (dir) {
      nav.move(dir);
    } else {
      switch (e.key.toLowerCase()) {
        case 't': cycleTheme(); break;
        case 'f': toggleHud(); break;
        case 'g': void bench(); break;
        default: return;
      }
    }
    e.preventDefault();
  }

  onMount(() => {
    addEventListener('keydown', onKey);
    const tickClock = () =>
      setClock(new Date().toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }));
    tickClock();
    const clockTimer = setInterval(tickClock, 30_000);
    onCleanup(() => {
      removeEventListener('keydown', onKey);
      clearInterval(clockTimer);
    });

    nav.focus(document.querySelector<HTMLElement>('[data-focus-default]'));
    api.health().then((h) => setHost(h.host), () => setHost('offline'));
    void api.ready({ load_ms: Math.round(performance.now()) }).catch(() => {});
    if (params.has('hud')) toggleHud();
    if (params.has('bench')) setTimeout(() => void bench(), 2000);
  });

  return (
    <>
      <div class="app">
        <nav class="rail" data-region="rail" data-exit-right="grid">
          <div class="logo">r</div>
          <RailItem icon="⌂" label="Home" />
          <RailItem icon="▶" label="Movies" active />
          <RailItem icon="▤" label="Shows" />
          <RailItem icon="✦" label="Anime" />
          <RailItem icon="⚙" label="Settings" />
        </nav>

        <main class="page">
          <header class="page-head">
            <div>
              <h1>Movies</h1>
              <div class="sub">
                {count} placeholder titles · {host()}
              </div>
            </div>
            <div class="clock">{clock()}</div>
          </header>

          <div class="chips" data-region="chips">
            <For each={['All', 'Unwatched', '4K', 'HDR', 'Recently added']}>
              {(label, i) => (
                <div class="chip" classList={{ active: i() === 0 }} data-focusable>
                  {label}
                </div>
              )}
            </For>
          </div>

          <div class="viewport">
            <div class="grid" data-region="grid" ref={grid}>
              <For each={cards}>
                {(card) => (
                  <div class="card" data-focusable data-id={card.id}>
                    <div class="poster" />
                    <div class="card-title">{card.title}</div>
                    <div class="card-meta">{card.meta}</div>
                  </div>
                )}
              </For>
            </div>
          </div>
        </main>
      </div>

      <footer class="hints">
        <span><kbd>T</kbd> Theme</span>
        <span><kbd>F</kbd> FPS</span>
        <span><kbd>G</kbd> Benchmark</span>
      </footer>

      <Show when={hud()}>{(text) => <div class="hud">{text()}</div>}</Show>
      <Show when={toast()}>{(text) => <div class="toast">{text()}</div>}</Show>
    </>
  );
}

function RailItem(props: { icon: string; label: string; active?: boolean }) {
  return (
    <div
      class="rail-item"
      classList={{ active: props.active }}
      data-focusable
      data-focus-default={props.active ? '' : undefined}
    >
      <span class="icon">{props.icon}</span>
      <span>{props.label}</span>
    </div>
  );
}
