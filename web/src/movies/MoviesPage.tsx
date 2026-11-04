import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { MovieCard } from '../api/generated/MovieCard';
import type { PlayerStatus } from '../api/generated/PlayerStatus';
import { nav, onBack, onFocus, setTrap, toast } from '../ui';
import { type GridHandle, MovieGrid } from './MovieGrid';
import { FILTER_LABELS, type Filter, SORT_LABELS, type Sort, clock, fakeMovies, view } from './model';

const SORTS: Sort[] = ['title', 'year', 'added'];
const FILTERS: Filter[] = ['all', 'unwatched', '4k', 'hdr'];
/** Resume points nearer the start than this are not offered (matches the player). */
const MIN_RESUME_S = 30;

export function MoviesPage(props: { host: string }) {
  const params = new URLSearchParams(location.search);
  const fake = Number(params.get('fake') || 0);
  const [movies, setMovies] = createSignal<MovieCard[]>(fake ? fakeMovies(fake) : []);
  const [loaded, setLoaded] = createSignal(fake > 0);
  const [sort, setSort] = createSignal<Sort>('title');
  const [filter, setFilter] = createSignal<Filter>('all');
  const [scanning, setScanning] = createSignal<string | null>(null);
  const [player, setPlayer] = createSignal<PlayerStatus | null>(null);
  const [resume, setResume] = createSignal<MovieCard | null>(null);
  const [focusId, setFocusId] = createSignal<number | null>(null);
  let grid: GridHandle | undefined;

  const shown = createMemo(() => view(movies(), filter(), sort()));

  async function refresh() {
    if (fake) return;
    try {
      setMovies(await api.movies());
      setLoaded(true);
    } catch {
      // The backend restarting: the event socket reconnects and refreshes.
    }
  }

  // Coalesce bursts (a probe pass sends one event per batch).
  let refreshTimer = 0;
  const refreshSoon = () => {
    clearTimeout(refreshTimer);
    refreshTimer = window.setTimeout(refresh, 400);
  };

  async function play(movie: MovieCard, fromStart: boolean) {
    setResume(null);
    setTrap(null);
    try {
      await api.play(movie.id, fromStart);
    } catch (e) {
      toast(`Can't play ${movie.title}: ${(e as Error).message}`, 6000);
    }
  }

  function activateCard(id: number) {
    const movie = movies().find((m) => m.id === id);
    if (!movie || movie.id < 0) return;
    if (!movie.watched && movie.position_s >= MIN_RESUME_S) {
      setResume(movie);
      setTrap('dialog');
      nav.focus(document.querySelector<HTMLElement>('[data-region="dialog"] [data-focusable]'));
    } else {
      void play(movie, true);
    }
  }

  function closeResume(): boolean {
    const movie = resume();
    if (!movie) return false;
    setResume(null);
    setTrap(null);
    nav.focus(grid?.element(movie.id));
    return true;
  }

  // Keep the filter/sort change on the same film when it is still listed.
  function restoreFocus() {
    queueMicrotask(() => {
      const id = focusId();
      const el = (id !== null && grid?.element(id)) || document.querySelector<HTMLElement>('[data-region="grid"] .card');
      if (el && nav.current?.classList.contains('card')) nav.focus(el);
    });
  }

  onMount(() => {
    void refresh();
    const unsubscribe = subscribe(
      (event) => {
        switch (event.type) {
          case 'scanning':
            setScanning(`Scanning ${event.source}… ${event.visited}`);
            break;
          case 'scanned':
            setScanning(null);
            break;
          case 'library':
            refreshSoon();
            break;
          case 'player':
            setPlayer(event.status.state === 'idle' ? null : event.status);
            if (event.status.error) toast(`Playback failed: ${event.status.error}`, 6000);
            break;
        }
      },
      refresh,
    );
    const stopFocus = onFocus((el) => {
      if (!el.classList.contains('card')) return;
      setFocusId(Number(el.dataset.id));
      grid?.focused(el);
    });
    const stopBack = onBack(() => closeResume() || (player() !== null && (void api.stop(), true)));
    onCleanup(() => {
      unsubscribe();
      stopFocus();
      stopBack();
    });
  });

  const count = () => {
    const n = shown().length;
    return `${n} ${n === 1 ? 'film' : 'films'}`;
  };

  return (
    <main class="page">
      <header class="page-head">
        <div>
          <h1>Movies</h1>
          <div class="sub">
            {scanning() ?? count()} · {props.host}
          </div>
        </div>
      </header>

      <div class="chips" data-region="chips">
        <div
          class="chip sort"
          data-focusable
          on:activate={() => {
            setSort(SORTS[(SORTS.indexOf(sort()) + 1) % SORTS.length]);
            restoreFocus();
          }}
        >
          Sort: {SORT_LABELS[sort()]}
        </div>
        <For each={FILTERS}>
          {(f) => (
            <div
              class="chip"
              classList={{ active: filter() === f }}
              data-focusable
              on:activate={() => {
                setFilter(f);
                restoreFocus();
              }}
            >
              {FILTER_LABELS[f]}
            </div>
          )}
        </For>
      </div>

      <Show
        when={shown().length > 0}
        fallback={
          <Show when={loaded()}>
            <div class="empty">
              <Show
                when={movies().length === 0}
                fallback={<p>No films match this filter.</p>}
              >
                <h2>No films yet</h2>
                <p>
                  Add a movies folder to <code>~/.config/rpimc/config.toml</code> as a
                  <code> [[library.sources]]</code> entry with <code>kind = "movies"</code>, then restart rpimc.
                </p>
              </Show>
            </div>
          </Show>
        }
      >
        <div
          class="grid-host"
          on:activate={(e: Event) => {
            const card = (e.target as HTMLElement).closest<HTMLElement>('.card');
            if (card) activateCard(Number(card.dataset.id));
          }}
        >
          <MovieGrid movies={shown()} focusId={focusId()} ref={(h) => (grid = h)} />
        </div>
      </Show>

      <Show when={resume()}>
        {(movie) => (
          <div class="dialog-backdrop">
            <div class="dialog" data-region="dialog">
              <h2>{movie().title}</h2>
              <button class="button primary" data-focusable on:activate={() => void play(movie(), false)}>
                Resume from {clock(movie().position_s)}
              </button>
              <button class="button" data-focusable on:activate={() => void play(movie(), true)}>
                Start from the beginning
              </button>
            </div>
          </div>
        )}
      </Show>

      <Show when={player()}>
        {(status) => (
          <div class="now-playing">
            <div class="eyebrow">{status().state === 'starting' ? 'STARTING' : 'NOW PLAYING'}</div>
            <div class="np-title">{status().title}</div>
            <div class="np-time">
              {clock(status().position_s)}
              {status().duration_s ? ` / ${clock(status().duration_s!)}` : ''}
            </div>
          </div>
        )}
      </Show>
    </main>
  );
}
