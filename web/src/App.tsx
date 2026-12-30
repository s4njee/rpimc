import { type JSX, Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { ApiError, api, subscribe } from './api/client';
import type { SourceKind } from './api/generated/SourceKind';
import type { PlayerStatus } from './api/generated/PlayerStatus';
import type { RemoteAction } from './api/generated/RemoteAction';
import { runBench } from './bench';
import { FilesPage } from './files/FilesPage';
import { GamesPage } from './games/GamesPage';
import { LibraryPage, type Selection } from './library/LibraryPage';
import { createSourceStatus } from './library/sourceStatus';
import { MovieDetailPage } from './movies/MovieDetailPage';
import { MoviesPage } from './movies/MoviesPage';
import { clock as playbackTime } from './movies/model';
import { SeriesDetailPage } from './series/SeriesDetailPage';
import { SeriesPage } from './series/SeriesPage';
import { SettingsPage } from './settings/SettingsPage';
import { StreetlightPage } from './streetlight/StreetlightPage';
import type { Direction } from './nav/nav';
import { activate, back, nav, onFocus, toast, toastText, trap } from './ui';

const THEMES = ['atrium', 'ember'];
type Section = SourceKind | 'home' | 'files' | 'stream' | 'search' | 'settings';
const SECTIONS: Section[] = ['home', 'movies', 'shows', 'anime', 'games', 'files', 'stream', 'search', 'settings'];
const VIEW_STATE = 'rpimc.view';
const KEY_DIRS: Partial<Record<string, Direction>> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
};

export function App() {
  const params = new URLSearchParams(location.search);
  const [host, setHost] = createSignal('');
  const [clock, setClock] = createSignal('');
  const [player, setPlayer] = createSignal<PlayerStatus | null>(null);
  const [requestingPlay, setRequestingPlay] = createSignal(false);
  const playbackActive = () => requestingPlay() || player() !== null;
  const playbackStarting = () => !player() || player()?.state === 'starting';
  const [streetlight, setStreetlight] = createSignal(false);
  const [hud, setHud] = createSignal<string | null>(null);
  const [theme, setTheme] = createSignal(THEMES[0]);
  const [accent, setAccent] = createSignal('');
  const benchmark = params.has('bench') || params.has('fake');
  const developer = params.has('dev') || params.has('hud') || benchmark;
  const sourceStatus = createSourceStatus(!benchmark);
  const [setupKind, setSetupKind] = createSignal<SourceKind>();
  const [focus, setFocus] = createSignal<HTMLElement>();
  let saved: { section?: Section; selection?: Selection; theme?: string; accent?: string } = {};
  if (!benchmark) {
    try { saved = JSON.parse(localStorage.getItem(VIEW_STATE) ?? '{}') ?? {}; } catch { /* Storage may be disabled. */ }
  }
  const [section, setSection] = createSignal<Section>(benchmark ? 'movies' : SECTIONS.includes(saved.section!) ? saved.section! : 'home');
  const [selection, setSelection] = createSignal<Selection | null>(saved.selection ?? null);
  if (saved.theme && THEMES.includes(saved.theme)) setTheme(saved.theme);
  if (saved.accent && /^#[0-9a-f]{6}$/i.test(saved.accent)) setAccent(saved.accent);
  let page: { focusCard: (id: number) => void } | undefined;
  let focusShelf: ((s: Selection) => void) | undefined;
  let benching = false;
  let sourceReturn: Section | undefined;

  createEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = theme();
    for (const token of ['--accent-ring', '--accent-text']) {
      if (accent()) root.style.setProperty(token, accent());
      else root.style.removeProperty(token);
    }
    if (benchmark) return;
    const current = { section: section(), selection: selection(), theme: theme(), accent: accent() };
    try { localStorage.setItem(VIEW_STATE, JSON.stringify(current)); } catch { /* Storage may be disabled. */ }
  });

  function closeDetail() {
    const previous = selection();
    setSelection(null);
    if (!previous) return;
    if (section() === 'home' || section() === 'search' || section() === 'settings') focusShelf?.(previous);
    else page?.focusCard(previous.id);
  }

  function show(s: Section) {
    sourceReturn = undefined;
    setSetupKind(undefined);
    setSelection(null);
    setSection(s);
  }

  function openSources(kind: SourceKind) {
    sourceReturn = section();
    setSetupKind(kind);
    setSection('settings');
  }

  function openLibrary(kind: SourceKind) {
    show(kind);
    queueMicrotask(() => nav.focus(document.querySelector<HTMLElement>('[data-focus-default]')));
  }

  function cycleTheme() {
    setTheme(THEMES[(THEMES.indexOf(theme()) + 1) % THEMES.length]);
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

  function focusDefault() {
    nav.focus(document.querySelector<HTMLElement>('[data-focus-default]'));
  }

  function repairFocus() {
    if (nav.available(nav.current)) return;
    nav.clear();
    setFocus(undefined);
    if (trap()) nav.focus(Array.from(document.querySelectorAll<HTMLElement>('[data-focusable]')).find((el) => nav.available(el)));
    else focusDefault();
  }

  createEffect(() => {
    selection();
    trap();
    queueMicrotask(repairFocus);
  });

  async function play(request: () => Promise<unknown>) {
    if (playbackActive()) return;
    setRequestingPlay(true);
    try {
      await request();
    } catch (error) {
      // Accepted attempts publish their errors to every kiosk, including
      // the replacement Chromium after a handoff.
      if (!(error instanceof ApiError && error.status === 422)) {
        toast(`Can't play: ${(error as Error).message}`, 6000);
      }
    } finally {
      setRequestingPlay(false);
    }
  }

  function stopPlayback() {
    void api.stop().catch((error) => toast((error as Error).message));
  }

  function control(action: RemoteAction) {
    if (benching) {
      if (action === 'back') benching = false;
      return;
    }
    if (playbackActive()) {
      if (action === 'back') stopPlayback();
      return;
    }
    if (action === 'back') {
      if (back()) return;
      if (sourceReturn) show(sourceReturn);
      else if (nav.current?.closest('.rail') && section() !== 'home') show('home');
      queueMicrotask(focusDefault);
      return;
    }
    const region = trap();
    const current = nav.current;
    if (!nav.available(current)) {
      repairFocus();
      // A press during a layout change may restore focus to a new control.
      // Require a fresh Select press before activating it.
      return;
    }
    if (action === 'select') activate(current);
    else nav.move(action, region ?? undefined);
  }

  function onKey(e: KeyboardEvent) {
    if (e.defaultPrevented || e.isComposing || e.altKey || e.ctrlKey || e.metaKey) return;
    const typing = e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement;
    const dir = KEY_DIRS[e.key];
    if (typing && (dir === 'left' || dir === 'right' || e.key === 'Backspace')) return;
    if (dir || ['Enter', 'Escape', 'Backspace', 'BrowserBack', 'GoBack'].includes(e.key)) {
      if (dir || !e.repeat) control(dir ?? (e.key === 'Enter' ? 'select' : 'back'));
      e.preventDefault();
      return;
    }
    if (benching || playbackActive() || typing || e.repeat) return;
    switch (e.key.toLowerCase()) {
      case 't': cycleTheme(); break;
      case 'f': if (!developer) return; toggleHud(); break;
      case 'g': if (!developer) return; void bench(); break;
      case 'r': void api.rescan().then(() => toast('Rescanning the library', 2000), (err) => toast(err.message)); break;
      case 'w':
        nav.current?.dispatchEvent(new CustomEvent('togglewatched', { bubbles: true }));
        break;
      default: return;
    }
    e.preventDefault();
  }

  onMount(() => {
    addEventListener('keydown', onKey);
    const stopFocus = onFocus(setFocus);
    let lastPlaybackError: string | null = null;
    const stopEvents = subscribe((event) => {
      if (event.type === 'remote' && document.hasFocus()) control(event.action);
      if (event.type === 'player') {
        setPlayer(event.status.state === 'idle' ? null : event.status);
        const error = event.status.error;
        if (error && error !== lastPlaybackError) toast(event.status.item ? `Playback failed: ${error}` : error, 6000);
        lastPlaybackError = error;
      }
    });
    const tickClock = () =>
      setClock(new Date().toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }));
    tickClock();
    const clockTimer = setInterval(tickClock, 30_000);
    let frame = 0;
    const mutations = new MutationObserver(() => {
      if (!frame && !nav.current?.isConnected) frame = requestAnimationFrame(() => {
        frame = 0;
        repairFocus();
      });
    });
    mutations.observe(document.body, { subtree: true, childList: true });
    onCleanup(() => {
      removeEventListener('keydown', onKey);
      clearInterval(clockTimer);
      stopFocus();
      stopEvents();
      mutations.disconnect();
      cancelAnimationFrame(frame);
    });

    focusDefault();
    api.health().then((h) => setHost(h.host), () => setHost('offline'));
    api.streetlight().then((s) => {
      setStreetlight(s.installed);
      // The saved section may be this one, from before it was removed.
      if (!s.installed && section() === 'stream') show('home');
    }, () => {});
    void api.ready({ load_ms: Math.round(performance.now()) }).catch(() => {});
    if (params.has('hud')) toggleHud();
    if (params.has('bench')) setTimeout(() => void bench(), 2500);
  });

  return (
    <>
      <div class="app" inert={selection() !== null}>
        <nav class="rail" data-region="rail" data-exit-right="grid">
          <div class="logo">r</div>
          <RailItem icon="⌂" label="Home" active={section() === 'home'} onActivate={() => show('home')} />
          <RailItem icon="▶" label="Movies" active={section() === 'movies'} onActivate={() => show('movies')} />
          <RailItem icon="▤" label="Shows" active={section() === 'shows'} onActivate={() => show('shows')} />
          <RailItem icon="✦" label="Anime" active={section() === 'anime'} onActivate={() => show('anime')} />
          <RailItem icon="✚" label="Games" active={section() === 'games'} onActivate={() => show('games')} />
          <RailItem icon={<span class="folder-glyph" />} label="Files" active={section() === 'files'} onActivate={() => show('files')} />
          <Show when={streetlight()}>
            <RailItem icon={<span class="screen-glyph" />} label="Stream" active={section() === 'stream'} onActivate={() => show('stream')} />
          </Show>
          <RailItem icon="⌕" label="Search" active={section() === 'search'} onActivate={() => show('search')} />
          <RailItem icon="⚙" label="Settings" active={section() === 'settings'} onActivate={() => show('settings')} />
        </nav>
        <Show when={section() === 'movies'}>
          <MoviesPage sourceStatus={sourceStatus} onSetup={() => openSources('movies')} host={host()} hidden={selection() !== null} onOpen={(id) => setSelection({ section: 'movies', id })} ref={(h) => (page = h)} />
        </Show>
        <Show when={(section() === 'shows' || section() === 'anime') && section()} keyed>
          {(kind) => (
            <SeriesPage
              kind={kind as 'shows' | 'anime'}
              sourceStatus={sourceStatus}
              onSetup={openSources}
              host={host()}
              hidden={selection() !== null}
              onOpen={(id) => setSelection({ section: kind as 'shows' | 'anime', id })}
              ref={(h) => (page = h)}
            />
          )}
        </Show>
        <Show when={(section() === 'home' || section() === 'search') && section()} keyed>
          {(mode) => <LibraryPage sourceStatus={sourceStatus} onSetup={openSources} mode={mode as 'home' | 'search'} hidden={selection() !== null} onOpen={setSelection} ref={(focus) => (focusShelf = focus)} />}
        </Show>
        <Show when={section() === 'games'}>
          <GamesPage sourceStatus={sourceStatus} onSetup={() => openSources('games')} host={host()} onPlay={(id) => void play(() => api.playGame(id))} />
        </Show>
        <Show when={section() === 'files'}>
          <FilesPage onPlay={(request) => void play(request)} />
        </Show>
        <Show when={section() === 'stream'}>
          <StreetlightPage onOpen={() => void play(api.openStreetlight)} />
        </Show>
        <Show when={section() === 'settings'}>
          <SettingsPage sourceStatus={sourceStatus} setupKind={setupKind()} onOpenLibrary={openLibrary} hidden={selection() !== null} theme={theme()} onTheme={cycleTheme} accent={accent()} onAccent={setAccent} onOpen={(s) => setSelection({ ...s, fixMatch: true })} ref={(focus) => (focusShelf = focus)} />
        </Show>
        <div class="clock">{clock()}</div>
      </div>

      <Show when={selection()} keyed>
        {(current) =>
          current.section === 'movies' ? (
            <MovieDetailPage id={current.id} onPlay={(fromStart, fileId) => void play(() => api.play(current.id, fromStart, fileId))} fixMatch={current.fixMatch} onClose={closeDetail} onMoved={(id) => setSelection({ ...current, id, fixMatch: false })} />
          ) : (
            <SeriesDetailPage id={current.id} onPlay={(episodeId, fromStart) => void play(() => api.playEpisode(episodeId, fromStart))} episodeId={current.episodeId} restorePlace={current === saved.selection} fixMatch={current.fixMatch} onClose={closeDetail} onMoved={(id) => setSelection({ ...current, id, episodeId: undefined, fixMatch: false })} />
          )
        }
      </Show>

      <footer class="hints" classList={{ 'detail-hints': selection() !== null }}>
        <span><kbd>↑ ↓ ← →</kbd> Move</span>
        <span><kbd>OK</kbd> {focus()?.dataset.action ?? 'Select'}</span>
        <Show when={trap() || section() !== 'home' || !focus()?.closest('.rail')}>
          <span><kbd>Back</kbd> {trap() && trap() !== 'detail' ? 'Close' : selection() || setupKind() ? 'Library' : focus()?.closest('.rail') ? 'Home' : 'Menu'}</span>
        </Show>
        <Show when={developer}>
          <span><kbd>F</kbd> FPS</span>
          <span><kbd>G</kbd> Benchmark</span>
        </Show>
      </footer>

      <Show when={hud()}>{(text) => <div class="hud">{text()}</div>}</Show>
      <Show when={playbackActive()}>
        <div class="now-playing">
          <div class="eyebrow" role="status">{playbackStarting() ? (player() && !player()!.item ? 'Starting…' : 'Starting playback…') : player()?.state === 'paused' ? 'Paused' : player()?.item ? 'Now playing' : 'Running'}</div>
          <Show when={player()?.title}>{(title) => <div class="np-title">{title()}</div>}</Show>
          <Show when={!playbackStarting() && player()?.item && player()}>
            {(status) => <div class="np-time">
              {playbackTime(status().position_s)}
              {status().duration_s ? ` / ${playbackTime(status().duration_s!)}` : ''}
            </div>}
          </Show>
          <div class="np-actions">
            <button type="button" class="button" onClick={stopPlayback}
              onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); stopPlayback(); } }}>Stop</button>
          </div>
        </div>
      </Show>
      <Show when={toastText()}>{(text) => <div class="toast" role="status">{text()}</div>}</Show>
    </>
  );
}

function RailItem(props: { icon: JSX.Element; label: string; active?: boolean; onActivate?: () => void }) {
  return (
    <div
      class="rail-item"
      classList={{ active: props.active }}
      data-focusable
      data-action={`Open ${props.label}`}
      data-focus-default={props.active ? '' : undefined}
      onClick={(event) => { nav.focus(event.currentTarget); props.onActivate?.(); }}
      on:activate={() => props.onActivate?.()}
    >
      <span class="icon">{props.icon}</span>
      <span>{props.label}</span>
    </div>
  );
}
