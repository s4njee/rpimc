import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { MovieCard } from '../api/generated/MovieCard';
import type { PlayerStatus } from '../api/generated/PlayerStatus';
import { nav, onBack, onFocus, toast } from '../ui';
import { type GridCard, type GridHandle, PosterGrid } from './PosterGrid';
import { FILTER_LABELS, type Filter, SORT_LABELS, type Sort, badges, clock, fakeMovies, progress, view } from './model';

const SORTS: Sort[] = ['title', 'year', 'added'];
const FILTERS: Filter[] = ['all', 'unwatched', '4k', 'hdr', 'unmatched'];

/**
 * The Movies grid. It stays mounted (hidden) while a film's page is open,
 * so Back returns to the same card and scroll position.
 */
export function MoviesPage(props: { host: string; hidden: boolean; onOpen: (id: number) => void; ref: (h: { focusCard: (id: number) => void }) => void }) {
  const params = new URLSearchParams(location.search);
  const fake = Number(params.get('fake') || 0);
  const [movies, setMovies] = createSignal<MovieCard[]>(fake ? fakeMovies(fake) : []);
  const [loaded, setLoaded] = createSignal(fake > 0);
  const [sort, setSort] = createSignal<Sort>('title');
  const [filter, setFilter] = createSignal<Filter>('all');
  const [scanning, setScanning] = createSignal<string | null>(null);
  const [matching, setMatching] = createSignal(0);
  const [player, setPlayer] = createSignal<PlayerStatus | null>(null);
  const [focusId, setFocusId] = createSignal<number | null>(null);
  let grid: GridHandle | undefined;

  const shown = createMemo(() => view(movies(), filter(), sort()));
  const cards = createMemo((): GridCard[] =>
    shown().map((m) => ({
      id: m.id,
      title: m.title,
      meta: [m.year, m.duration_s ? `${Math.round(m.duration_s / 60)} min` : null].filter(Boolean).join(' · '),
      posterUrl: m.has_poster ? api.posterUrl(m.id) : null,
      badges: badges(m),
      progress: progress(m),
      watched: m.watched,
    })),
  );

  async function refresh() {
    if (fake) return;
    try {
      setMovies(await api.movies());
      setLoaded(true);
      // The cards were replaced, the focused one with them.
      restoreFocus();
    } catch {
      // The backend restarting: the event socket reconnects and refreshes.
    }
  }

  // Coalesce bursts (the scraper and probe passes send one event per film).
  let refreshTimer = 0;
  const refreshSoon = () => {
    clearTimeout(refreshTimer);
    refreshTimer = window.setTimeout(refresh, 400);
  };

  // Keep a filter or sort change on the same film when it is still listed.
  function restoreFocus() {
    queueMicrotask(() => {
      const id = focusId();
      const el = (id !== null && grid?.element(id)) || document.querySelector<HTMLElement>('[data-region="grid"] .card');
      if (el && nav.current?.classList.contains('card')) nav.focus(el);
    });
  }

  onMount(() => {
    props.ref({
      focusCard(id) {
        // The film may have merged or been filtered out: fall back to any card.
        queueMicrotask(() => nav.focus(grid?.element(id) ?? document.querySelector<HTMLElement>('[data-region="grid"] .card')));
      },
    });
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
          case 'matching':
            if (event.provider === 'tmdb') setMatching(event.pending);
            break;
          case 'provider_problem':
            toast(`${event.message}. Check ~/.config/rpimc/secrets.toml.`, 10000);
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
    const stopBack = onBack(() => player() !== null && (void api.stop(), true));
    onCleanup(() => {
      unsubscribe();
      stopFocus();
      stopBack();
    });
  });

  const status = () => {
    if (scanning()) return scanning();
    const n = shown().length;
    const films = `${n} ${n === 1 ? 'film' : 'films'}`;
    return matching() > 0 ? `${films} · matching ${matching()}…` : films;
  };

  return (
    <main class="page" style={{ display: props.hidden ? 'none' : undefined }}>
      <header class="page-head">
        <div>
          <h1>Movies</h1>
          <div class="sub">
            {status()} · {props.host}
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
              <Show when={movies().length === 0} fallback={<p>No films match this filter.</p>}>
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
            const id = Number(card?.dataset.id);
            if (id > 0) props.onOpen(id);
          }}
          on:togglewatched={(e: Event) => {
            const id = Number((e.target as HTMLElement).closest<HTMLElement>('.card')?.dataset.id);
            const movie = movies().find((m) => m.id === id);
            if (movie && id > 0) void api.setWatched(id, !movie.watched);
          }}
        >
          <PosterGrid movies={cards()} focusId={focusId()} ref={(h) => (grid = h)} />
        </div>
      </Show>

      <Show when={player()}>
        {(s) => (
          <div class="now-playing">
            <div class="eyebrow">{s().state === 'starting' ? 'STARTING' : 'NOW PLAYING'}</div>
            <div class="np-title">{s().title}</div>
            <div class="np-time">
              {clock(s().position_s)}
              {s().duration_s ? ` / ${clock(s().duration_s!)}` : ''}
            </div>
          </div>
        )}
      </Show>
    </main>
  );
}
