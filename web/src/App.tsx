import { type JSX, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { api } from './api/client';
import { runBench } from './bench';
import { FilesPage } from './files/FilesPage';
import { MovieDetailPage } from './movies/MovieDetailPage';
import { MoviesPage } from './movies/MoviesPage';
import { SeriesDetailPage } from './series/SeriesDetailPage';
import { SeriesPage } from './series/SeriesPage';
import type { Direction } from './nav/nav';
import { activate, back, nav, toast, toastText, trap } from './ui';

const THEMES = ['atrium', 'ember'];
const KEY_DIRS: Record<string, Direction> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
};

export function App() {
  const params = new URLSearchParams(location.search);
  const [host, setHost] = createSignal('');
  const [clock, setClock] = createSignal('');
  const [hud, setHud] = createSignal<string | null>(null);
  /** The film whose page is open, over the (still mounted) grid. */
  type Section = 'movies' | 'shows' | 'anime' | 'files';
  const [section, setSection] = createSignal<Section>('movies');
  /** The film or series whose page is open, over the (still mounted) grid. */
  const [openId, setOpenId] = createSignal<number | null>(null);
  let page: { focusCard: (id: number) => void } | undefined;
  let benching = false;

  function closeDetail() {
    const id = openId();
    setOpenId(null);
    if (id !== null) page?.focusCard(id);
  }

  function show(s: Section) {
    setOpenId(null);
    setSection(s);
  }

  function cycleTheme() {
    const root = document.documentElement;
    root.dataset.theme = THEMES[(THEMES.indexOf(root.dataset.theme ?? '') + 1) % THEMES.length];
    // Column count and spacing are theme tokens: layouts re-measure.
    dispatchEvent(new Event('resize'));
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
    toast('Benchmark running (Esc cancels)', 2500);
    const result = await runBench(nav, 'grid', params, () => !benching);
    const done = benching;
    benching = false;
    if (!result || !done) return toast('Benchmark cancelled', 1500);
    void api.bench(result).catch(() => {});
    toast(
      `${result.fps} fps · p95 ${result.p95_ms} ms · p99 ${result.p99_ms} ms\n` +
        `${result.missed_1} of ${result.frames} frames missed a refresh`,
      10000,
    );
  }

  function onKey(e: KeyboardEvent) {
    // A text field keeps the keys typing needs; Up/Down still move on,
    // Enter activates (searches) and Esc leaves.
    const typing = e.target instanceof HTMLInputElement;
    if (typing && !['ArrowUp', 'ArrowDown', 'Enter', 'Escape'].includes(e.key)) return;
    if (e.key === 'Escape' || e.key === 'Backspace') {
      if (benching) benching = false;
      else back();
      e.preventDefault();
      return;
    }
    if (benching) return;
    const dir = KEY_DIRS[e.key];
    if (dir) {
      nav.move(dir, trap() ?? undefined);
    } else if (e.key === 'Enter') {
      if (nav.current) activate(nav.current);
    } else {
      switch (e.key.toLowerCase()) {
        case 't': cycleTheme(); break;
        case 'f': toggleHud(); break;
        case 'g': void bench(); break;
        case 'r': void api.rescan().then(() => toast('Rescanning the library', 2000)); break;
        // Whatever has focus (a film card, an episode row) decides what
        // watched means for it.
        case 'w':
          nav.current?.dispatchEvent(new CustomEvent('togglewatched', { bubbles: true }));
          break;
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
    if (params.has('bench')) setTimeout(() => void bench(), 2500);
  });

  return (
    <>
      <div class="app">
        <nav class="rail" data-region="rail" data-exit-right="grid">
          <div class="logo">r</div>
          <RailItem icon="⌂" label="Home" />
          <RailItem icon="▶" label="Movies" active={section() === 'movies'} onActivate={() => show('movies')} />
          <RailItem icon="▤" label="Shows" active={section() === 'shows'} onActivate={() => show('shows')} />
          <RailItem icon="✦" label="Anime" active={section() === 'anime'} onActivate={() => show('anime')} />
          <RailItem icon={<span class="folder-glyph" />} label="Files" active={section() === 'files'} onActivate={() => show('files')} />
          <RailItem icon="⚙" label="Settings" />
        </nav>
        <Show when={section() === 'movies'}>
          <MoviesPage host={host()} hidden={openId() !== null} onOpen={setOpenId} ref={(h) => (page = h)} />
        </Show>
        <Show when={section() === 'files'}>
          <FilesPage />
        </Show>
        <Show when={section() !== 'movies' && section() !== 'files' && section()} keyed>
          {(kind) => (
            <SeriesPage
              kind={kind as 'shows' | 'anime'}
              host={host()}
              hidden={openId() !== null}
              onOpen={setOpenId}
              ref={(h) => (page = h)}
            />
          )}
        </Show>
        <div class="clock">{clock()}</div>
      </div>

      <Show when={openId()} keyed>
        {(id) =>
          section() === 'movies' ? (
            <MovieDetailPage id={id} onClose={closeDetail} onMoved={(to) => setOpenId(to)} />
          ) : (
            <SeriesDetailPage id={id} onClose={closeDetail} onMoved={(to) => setOpenId(to)} />
          )
        }
      </Show>

      <footer class="hints">
        <span><kbd>A</kbd> Play</span>
        <span><kbd>W</kbd> Watched</span>
        <span><kbd>T</kbd> Theme</span>
        <span><kbd>R</kbd> Rescan</span>
        <span><kbd>F</kbd> FPS</span>
      </footer>

      <Show when={hud()}>{(text) => <div class="hud">{text()}</div>}</Show>
      <Show when={toastText()}>{(text) => <div class="toast">{text()}</div>}</Show>
    </>
  );
}

function RailItem(props: { icon: JSX.Element; label: string; active?: boolean; onActivate?: () => void }) {
  return (
    <div
      class="rail-item"
      classList={{ active: props.active }}
      data-focusable
      data-focus-default={props.active ? '' : undefined}
      on:activate={() => props.onActivate?.()}
    >
      <span class="icon">{props.icon}</span>
      <span>{props.label}</span>
    </div>
  );
}
